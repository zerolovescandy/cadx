use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use acadrust::objects::ObjectType;
use acadrust::{
    CadDocument, DwgReadOptions, DwgReader, DwgWriter, DxfReader, DxfReaderConfiguration, DxfVersion,
    DxfWriter, EntityType,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::cad::cache;
use crate::error::CadxError;
use crate::output::round4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CadFormat {
    Dwg,
    Dxf,
    DxfBinary,
}

impl CadFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Dwg => "dwg",
            Self::Dxf => "dxf",
            Self::DxfBinary => "dxf_binary",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    Failsafe,
    Strict,
    Recover,
}

/// Target CAD space selector (`model`, `paper`, `all`, or `layout:<name>`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SpaceSelector {
    #[default]
    Model,
    Paper,
    Layout(String),
    All,
}

impl SpaceSelector {
    pub fn parse(raw: &str) -> Result<Self, CadxError> {
        let trimmed = raw.trim();
        let lower = trimmed.to_ascii_lowercase();
        match lower.as_str() {
            "" | "model" | "*model_space" => Ok(Self::Model),
            "paper" | "*paper_space" => Ok(Self::Paper),
            "all" => Ok(Self::All),
            _ if lower.starts_with("layout:") => {
                let name = trimmed[7..].trim();
                if name.is_empty() {
                    return Err(CadxError::InvalidFilter(
                        "layout selector 'layout:<name>' requires a non-empty layout name"
                            .to_string(),
                    ));
                }
                Ok(Self::Layout(name.to_string()))
            }
            _ => Ok(Self::Layout(trimmed.to_string())),
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Model => "model".to_string(),
            Self::Paper => "paper".to_string(),
            Self::Layout(name) => format!("layout:{name}"),
            Self::All => "all".to_string(),
        }
    }
}

impl Serialize for SpaceSelector {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.label())
    }
}

impl<'de> Deserialize<'de> for SpaceSelector {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LayoutInfo {
    pub name: String,
    pub block_name: String,
    pub entities: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paper_size: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paper_width_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paper_height_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margins_mm: Option<[f64; 4]>,
}

fn recognize_iso_label(w_mm: f64, h_mm: f64) -> String {
    let a = w_mm.min(h_mm);
    let b = w_mm.max(h_mm);
    for (name, sw, lw) in [
        ("A4", 210.0, 297.0),
        ("A3", 297.0, 420.0),
        ("A2", 420.0, 594.0),
        ("A1", 594.0, 841.0),
        ("A0", 841.0, 1189.0),
    ] {
        if (a - sw).abs() <= 5.0 && (b - lw).abs() <= 5.0 {
            return name.to_string();
        }
    }
    format!("{}x{}mm", round4(w_mm), round4(h_mm))
}

/// List all `Layout` objects in the document with their backing block name, entity counts, and plot settings.
pub fn list_layouts(doc: &CadDocument) -> Vec<LayoutInfo> {
    let mut out = Vec::new();
    for obj in doc.objects.values() {
        if let ObjectType::Layout(layout) = obj {
            let block_name = doc
                .block_records
                .iter()
                .find(|br| br.handle == layout.block_record)
                .map(|br| br.name.clone())
                .unwrap_or_else(|| {
                    if layout.name.eq_ignore_ascii_case("Model") {
                        "*Model_Space".to_string()
                    } else {
                        "*Paper_Space".to_string()
                    }
                });
            let entities = doc.entities_in_block(&block_name).count();
            let unit_to_mm = if layout.plot_paper_units == 0 {
                25.4
            } else {
                1.0
            };
            let w_mm = layout.paper_width * unit_to_mm;
            let h_mm = layout.paper_height * unit_to_mm;
            let has_paper = w_mm.is_finite() && h_mm.is_finite() && w_mm > 10.0 && h_mm > 10.0;
            let (paper_size, paper_width_mm, paper_height_mm, margins_mm) = if has_paper {
                let raw_name = layout.paper_size.trim();
                let label = if !raw_name.is_empty() {
                    raw_name.to_string()
                } else {
                    recognize_iso_label(w_mm, h_mm)
                };
                (
                    Some(label),
                    Some(round4(w_mm)),
                    Some(round4(h_mm)),
                    Some([
                        round4((layout.plot_margin_top * unit_to_mm).max(0.0)),
                        round4((layout.plot_margin_right * unit_to_mm).max(0.0)),
                        round4((layout.plot_margin_bottom * unit_to_mm).max(0.0)),
                        round4((layout.plot_margin_left * unit_to_mm).max(0.0)),
                    ]),
                )
            } else {
                (None, None, None, None)
            };
            out.push(LayoutInfo {
                name: layout.name.clone(),
                block_name,
                entities,
                paper_size,
                paper_width_mm,
                paper_height_mm,
                margins_mm,
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Resolve the backing `BlockRecord` name(s) corresponding to a [`SpaceSelector`].
pub fn resolve_space_blocks(
    doc: &CadDocument,
    space: &SpaceSelector,
) -> Result<Vec<String>, CadxError> {
    match space {
        SpaceSelector::Model => Ok(vec!["*Model_Space".to_string()]),
        SpaceSelector::Paper => {
            let mut names: Vec<String> = doc
                .block_records
                .iter()
                .filter(|br| br.name.to_ascii_uppercase().starts_with("*PAPER_SPACE"))
                .map(|br| br.name.clone())
                .collect();
            names.sort();
            if names.is_empty() {
                names.push("*Paper_Space".to_string());
            }
            Ok(names)
        }
        SpaceSelector::Layout(target) => {
            for obj in doc.objects.values() {
                if let ObjectType::Layout(layout) = obj {
                    if layout.name.eq_ignore_ascii_case(target) {
                        if let Some(br) = doc
                            .block_records
                            .iter()
                            .find(|br| br.handle == layout.block_record)
                        {
                            return Ok(vec![br.name.clone()]);
                        }
                        if layout.name.eq_ignore_ascii_case("Model") {
                            return Ok(vec!["*Model_Space".to_string()]);
                        }
                        if layout.name.eq_ignore_ascii_case("Layout1") {
                            return Ok(vec!["*Paper_Space".to_string()]);
                        }
                    }
                }
            }
            if doc.block_records.contains(target) {
                return Ok(vec![target.clone()]);
            }
            Err(CadxError::InvalidFilter(format!(
                "layout '{target}' not found in drawing"
            )))
        }
        SpaceSelector::All => {
            let mut names = vec!["*Model_Space".to_string()];
            let mut paper: Vec<String> = doc
                .block_records
                .iter()
                .filter(|br| br.name.to_ascii_uppercase().starts_with("*PAPER_SPACE"))
                .map(|br| br.name.clone())
                .collect();
            paper.sort();
            names.extend(paper);
            Ok(names)
        }
    }
}

/// Collect drawable entities belonging to the selected space (`Model`, `Paper`, `Layout`, or `All`).
pub fn collect_space_entities<'a>(
    doc: &'a CadDocument,
    space: &SpaceSelector,
) -> Result<Vec<&'a EntityType>, CadxError> {
    let blocks = resolve_space_blocks(doc, space)?;
    let mut entities = Vec::new();
    for block_name in blocks {
        entities.extend(doc.entities_in_block(&block_name));
    }
    Ok(entities)
}

#[derive(Debug, Clone, Serialize)]
pub struct DiagnosticDigest {
    pub code: String,
    pub stage: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record_type: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ReadDiagnostics {
    pub skipped_records: usize,
    pub recovered_errors: usize,
    pub total_diagnostics: usize,
    pub sample_diagnostics: Vec<DiagnosticDigest>,
    pub repair_actions: usize,
}

pub struct LoadedDocument {
    pub document: CadDocument,
    pub format: CadFormat,
    pub diagnostics: ReadDiagnostics,
}

#[derive(Debug, Clone, Default)]
pub struct SaveOptions {
    pub overwrite: bool,
    pub version: Option<DxfVersion>,
    pub binary_dxf: bool,
}

#[derive(Debug, Clone)]
pub struct SaveOutcome {
    pub path: PathBuf,
    pub format: CadFormat,
    pub version: DxfVersion,
    pub bytes_written: u64,
}

/// Compute lowercase hex SHA-256 digest for a file on disk.
pub fn file_sha256(path: &Path) -> Result<String, CadxError> {
    if !path.exists() {
        return Err(CadxError::FileNotFound(path.display().to_string()));
    }
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// Detect whether a CAD file is DWG, Binary DXF, or ASCII DXF via magic bytes + extension fallback.
pub fn detect_format(path: &Path) -> Result<CadFormat, CadxError> {
    if !path.exists() {
        return Err(CadxError::FileNotFound(path.display().to_string()));
    }

    let mut file = File::open(path)?;
    let mut header = [0u8; 24];
    let n = file.read(&mut header)?;
    let slice = &header[..n];

    if slice.starts_with(b"AC10") {
        return Ok(CadFormat::Dwg);
    }
    if slice.starts_with(b"AutoCAD Binary DXF") {
        return Ok(CadFormat::DxfBinary);
    }

    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("dwg") => Ok(CadFormat::Dwg),
        Some("dxf") => Ok(CadFormat::Dxf),
        _ => Err(CadxError::UnsupportedFormat(format!(
            "cannot identify CAD format for {}",
            path.display()
        ))),
    }
}

/// Infer output format from target extension (`dwg` or `dxf`).
pub fn format_from_output_path(path: &Path, binary_dxf: bool) -> Result<CadFormat, CadxError> {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("dwg") => Ok(CadFormat::Dwg),
        Some("dxf") => Ok(if binary_dxf {
            CadFormat::DxfBinary
        } else {
            CadFormat::Dxf
        }),
        _ => Err(CadxError::UnsupportedFormat(format!(
            "output path must end in .dwg or .dxf: {}",
            path.display()
        ))),
    }
}

/// Parse AutoCAD version string (`R12`, `R2000`, `R2018`, `AC1015`, `AC1032`, etc.).
pub fn parse_version(input: &str) -> Result<DxfVersion, CadxError> {
    let norm = input.trim().to_ascii_uppercase();
    match norm.as_str() {
        "AC1009" | "R11" | "R12" | "R11/R12" => Ok(DxfVersion::AC1009),
        "AC1012" | "R13" => Ok(DxfVersion::AC1012),
        "AC1014" | "R14" => Ok(DxfVersion::AC1014),
        "AC1015" | "R2000" | "2000" => Ok(DxfVersion::AC1015),
        "AC1018" | "R2004" | "2004" => Ok(DxfVersion::AC1018),
        "AC1021" | "R2007" | "2007" => Ok(DxfVersion::AC1021),
        "AC1024" | "R2010" | "2010" => Ok(DxfVersion::AC1024),
        "AC1027" | "R2013" | "2013" => Ok(DxfVersion::AC1027),
        "AC1032" | "R2018" | "2018" => Ok(DxfVersion::AC1032),
        _ => Err(CadxError::InvalidOperation(format!(
            "unsupported CAD version '{input}' (expected R12, R14, R2000, R2004, R2007, R2010, R2013, R2018, or AC1009..AC1032)"
        ))),
    }
}

/// Format `DxfVersion` consistently as code + friendly AutoCAD release.
pub fn version_label(version: DxfVersion) -> String {
    match version {
        DxfVersion::Unknown => "Unknown".to_string(),
        DxfVersion::AC1009 => "AC1009 (R12)".to_string(),
        DxfVersion::AC1012 => "AC1012 (R13)".to_string(),
        DxfVersion::AC1014 => "AC1014 (R14)".to_string(),
        DxfVersion::AC1015 => "AC1015 (2000)".to_string(),
        DxfVersion::AC1018 => "AC1018 (2004)".to_string(),
        DxfVersion::AC1021 => "AC1021 (2007)".to_string(),
        DxfVersion::AC1024 => "AC1024 (2010)".to_string(),
        DxfVersion::AC1027 => "AC1027 (2013)".to_string(),
        DxfVersion::AC1032 => "AC1032 (2018)".to_string(),
    }
}

/// Open a `.dwg` or `.dxf` file using strict, failsafe, or recovery mode.
pub fn open_document(path: &Path, mode: OpenMode) -> Result<LoadedDocument, CadxError> {
    let format = detect_format(path)?;
    match format {
        CadFormat::Dwg => open_dwg(path, mode),
        CadFormat::Dxf | CadFormat::DxfBinary => open_dxf(path, format, mode),
    }
}

fn open_dwg(path: &Path, mode: OpenMode) -> Result<LoadedDocument, CadxError> {
    let options = match mode {
        OpenMode::Strict => DwgReadOptions::default(),
        OpenMode::Failsafe | OpenMode::Recover => DwgReadOptions::failsafe(),
    };

    // Prefer memory-mapped I/O for fast DWG section seeks, falling back to standard buffered file I/O.
    match DwgReader::from_mmap(path) {
        Ok(mut reader) => {
            reader.options = options;
            read_dwg_with_reader(&mut reader, mode)
        }
        Err(_) => {
            let mut reader = DwgReader::from_file_with_options(path, options)
                .map_err(|e| CadxError::ParseError(e.to_string()))?;
            read_dwg_with_reader(&mut reader, mode)
        }
    }
}

fn read_dwg_with_reader<R: Read + std::io::Seek>(
    reader: &mut DwgReader<R>,
    mode: OpenMode,
) -> Result<LoadedDocument, CadxError> {
    match mode {
        OpenMode::Recover => {
            let outcome = reader
                .recover()
                .map_err(|e| CadxError::ParseError(e.to_string()))?;
            if !outcome.stats.record_stream_read && outcome.stats.decoded_source_records == 0 {
                let detail = outcome
                    .stats
                    .diagnostics
                    .first()
                    .map(|d| d.message.clone())
                    .unwrap_or_else(|| "DWG recovery yielded no usable records".to_string());
                return Err(CadxError::ParseError(detail));
            }
            let diagnostics = summarize_read_stats(&outcome.stats, outcome.repair.actions.len());
            Ok(LoadedDocument {
                document: outcome.document,
                format: CadFormat::Dwg,
                diagnostics,
            })
        }
        OpenMode::Strict | OpenMode::Failsafe => {
            let outcome = reader
                .read_with_stats()
                .map_err(|e| CadxError::ParseError(e.to_string()))?;
            if !outcome.stats.record_stream_read
                || (!outcome.stats.stream_completed && outcome.stats.decoded_source_records == 0)
            {
                let detail = outcome
                    .stats
                    .diagnostics
                    .first()
                    .map(|d| d.message.clone())
                    .unwrap_or_else(|| "DWG stream did not yield any usable records".to_string());
                return Err(CadxError::ParseError(detail));
            }
            let diagnostics = summarize_read_stats(&outcome.stats, 0);
            Ok(LoadedDocument {
                document: outcome.document,
                format: CadFormat::Dwg,
                diagnostics,
            })
        }
    }
}

fn open_dxf(path: &Path, format: CadFormat, mode: OpenMode) -> Result<LoadedDocument, CadxError> {
    let config = DxfReaderConfiguration {
        failsafe: !matches!(mode, OpenMode::Strict),
        ..Default::default()
    };
    let reader = DxfReader::from_file(path)
        .map_err(|e| CadxError::ParseError(e.to_string()))?
        .with_configuration(config);

    match mode {
        OpenMode::Recover => {
            let outcome = reader
                .recover()
                .map_err(|e| CadxError::ParseError(e.to_string()))?;
            if outcome.stats.source_records == 0 && outcome.document.entity_count() == 0 {
                return Err(CadxError::ParseError(
                    "DXF input contains no valid DXF records".to_string(),
                ));
            }
            let diagnostics = summarize_read_stats(&outcome.stats, outcome.repair.actions.len());
            Ok(LoadedDocument {
                document: outcome.document,
                format,
                diagnostics,
            })
        }
        OpenMode::Strict | OpenMode::Failsafe => {
            let outcome = reader
                .read_with_stats()
                .map_err(|e| CadxError::ParseError(e.to_string()))?;
            if outcome.stats.source_records == 0 && outcome.document.entity_count() == 0 {
                return Err(CadxError::ParseError(
                    "DXF input contains no valid DXF records".to_string(),
                ));
            }
            let diagnostics = summarize_read_stats(&outcome.stats, 0);
            Ok(LoadedDocument {
                document: outcome.document,
                format,
                diagnostics,
            })
        }
    }
}

fn summarize_read_stats(
    stats: &acadrust::io::read::ReadStats,
    repair_actions: usize,
) -> ReadDiagnostics {
    let sample_diagnostics = stats
        .diagnostics
        .iter()
        .take(5)
        .map(|d| DiagnosticDigest {
            code: d.code.clone(),
            stage: d.stage.to_string(),
            message: d.message.clone(),
            record_type: d.record_type.clone(),
        })
        .collect();

    ReadDiagnostics {
        skipped_records: stats.skipped_source_records,
        recovered_errors: stats.recovered_errors,
        total_diagnostics: stats.diagnostics.len(),
        sample_diagnostics,
        repair_actions,
    }
}

/// Guard against overwriting an existing output or the input file itself unless explicitly permitted.
pub fn ensure_safe_output_path(
    input: Option<&Path>,
    output: &Path,
    overwrite: bool,
) -> Result<(), CadxError> {
    if !overwrite && output.exists() {
        return Err(CadxError::OutputExists(output.display().to_string()));
    }
    if let Some(inp) = input {
        if !overwrite && paths_match(inp, output) {
            return Err(CadxError::OutputExists(format!(
                "{} (matches input path)",
                output.display()
            )));
        }
    }
    Ok(())
}

fn paths_match(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn sibling_temp_path(target: &Path, tag: &str) -> PathBuf {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("output");
    let temp_name = format!(".{file_name}.cadx.{tag}.{pid}.{nanos}");
    match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.join(temp_name),
        _ => PathBuf::from(temp_name),
    }
}

/// Atomically swap a newly written temp file into `output`, preserving existing content on error.
pub fn atomic_commit_temp(temp: &Path, output: &Path, overwrite: bool) -> Result<(), CadxError> {
    if !output.exists() {
        if let Err(e) = fs::rename(temp, output) {
            let _ = fs::remove_file(temp);
            return Err(CadxError::WriteError(format!(
                "failed to move temp file to {}: {e}",
                output.display()
            )));
        }
        return Ok(());
    }

    if !overwrite {
        let _ = fs::remove_file(temp);
        return Err(CadxError::OutputExists(output.display().to_string()));
    }

    let backup = sibling_temp_path(output, "bak");
    if let Err(e) = fs::rename(output, &backup) {
        let _ = fs::remove_file(temp);
        return Err(CadxError::WriteError(format!(
            "failed to prepare atomic replace for {}: {e}",
            output.display()
        )));
    }

    match fs::rename(temp, output) {
        Ok(()) => {
            let _ = fs::remove_file(&backup);
            Ok(())
        }
        Err(e) => {
            let _ = fs::rename(&backup, output);
            let _ = fs::remove_file(temp);
            Err(CadxError::WriteError(format!(
                "failed to replace {}: {e}",
                output.display()
            )))
        }
    }
}

/// Atomically write raw bytes (e.g., SVG preview) to `output`.
pub fn atomic_write_bytes(output: &Path, bytes: &[u8], overwrite: bool) -> Result<u64, CadxError> {
    ensure_safe_output_path(None, output, overwrite)?;
    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent)?;
        }
    }
    let temp = sibling_temp_path(output, "tmp");
    fs::write(&temp, bytes)?;
    atomic_commit_temp(&temp, output, overwrite)?;
    Ok(bytes.len() as u64)
}

/// Save a `CadDocument` safely and atomically to `.dwg` or `.dxf`.
pub fn save_document(
    doc: &mut CadDocument,
    output: &Path,
    opts: &SaveOptions,
) -> Result<SaveOutcome, CadxError> {
    ensure_safe_output_path(None, output, opts.overwrite)?;
    let target_format = format_from_output_path(output, opts.binary_dxf)?;

    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent)?;
        }
    }

    if let Some(ver) = opts.version {
        doc.version = ver;
    } else if doc.version == DxfVersion::Unknown {
        doc.version = DxfVersion::AC1032;
    }

    // Ensure programmatically added layers and block records have real handles before writing DWG/DXF.
    doc.assign_table_entry_handles();

    let temp = sibling_temp_path(output, "tmp");
    let write_res = match target_format {
        CadFormat::Dwg => DwgWriter::write_to_file(&temp, doc)
            .map_err(|e| CadxError::WriteError(e.to_string())),
        CadFormat::Dxf | CadFormat::DxfBinary => {
            let mut writer = if opts.binary_dxf {
                DxfWriter::new_binary(doc)
            } else {
                DxfWriter::new(doc)
            };
            writer = writer.with_version(doc.version);
            writer
                .write_to_file(&temp)
                .map_err(|e| CadxError::WriteError(e.to_string()))
        }
    };

    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp);
        return Err(err);
    }

    atomic_commit_temp(&temp, output, opts.overwrite)?;
    cache::invalidate(output);

    let bytes_written = fs::metadata(output).map(|m| m.len()).unwrap_or(0);
    Ok(SaveOutcome {
        path: output.to_path_buf(),
        format: target_format,
        version: doc.version,
        bytes_written,
    })
}
