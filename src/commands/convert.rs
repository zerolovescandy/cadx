use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::cad::geojson::{export_geojson, GeoJsonOptions};
use crate::cad::io::{
    atomic_write_bytes, ensure_safe_output_path, open_document, parse_version, save_document,
    version_label, OpenMode, SaveOptions,
};
use crate::error::CadxError;
use crate::output::serialize_json;

#[derive(Debug, Clone, Deserialize)]
pub struct ConvertRequest {
    pub input: PathBuf,
    pub output: PathBuf,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub binary_dxf: bool,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub strict: bool,
    #[serde(default)]
    pub recover: bool,
}

#[derive(Debug, Serialize)]
pub struct ConvertResponse {
    pub ok: bool,
    pub input: String,
    pub output: String,
    pub source_format: &'static str,
    pub target_format: &'static str,
    pub source_version: String,
    pub target_version: String,
    pub entities: usize,
    pub bytes_written: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

pub fn run(req: &ConvertRequest) -> Result<ConvertResponse, CadxError> {
    if !req.input.exists() {
        return Err(CadxError::FileNotFound(req.input.display().to_string()));
    }
    ensure_safe_output_path(Some(&req.input), &req.output, req.overwrite)?;

    let target_version = req.version.as_deref().map(parse_version).transpose()?;
    let mode = if req.recover {
        OpenMode::Recover
    } else if req.strict {
        OpenMode::Strict
    } else {
        OpenMode::Failsafe
    };

    let mut loaded = open_document(&req.input, mode)?;
    let source_version = version_label(loaded.document.version);
    let entities = loaded.document.model_space_entities().count();

    let mut warnings = Vec::new();
    if loaded.diagnostics.total_diagnostics > 0 || loaded.diagnostics.skipped_records > 0 {
        warnings.push(format!(
            "Source read produced {} diagnostic(s) and skipped {} record(s).",
            loaded.diagnostics.total_diagnostics, loaded.diagnostics.skipped_records
        ));
    }

    let out_ext = req
        .output
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    if out_ext.as_deref() == Some("geojson") {
        let exported = export_geojson(&loaded.document, &GeoJsonOptions::default())?;
        let json_text = serialize_json(&exported.feature_collection, false)?;
        let bytes_written = atomic_write_bytes(&req.output, json_text.as_bytes(), req.overwrite)?;
        return Ok(ConvertResponse {
            ok: true,
            input: req.input.display().to_string(),
            output: req.output.display().to_string(),
            source_format: loaded.format.as_str(),
            target_format: "geojson",
            source_version,
            target_version: "RFC7946".to_string(),
            entities: exported.feature_count,
            bytes_written,
            warnings,
        });
    }

    let save_opts = SaveOptions {
        overwrite: req.overwrite,
        version: target_version,
        binary_dxf: req.binary_dxf,
    };
    let saved = save_document(&mut loaded.document, &req.output, &save_opts)?;

    Ok(ConvertResponse {
        ok: true,
        input: req.input.display().to_string(),
        output: saved.path.display().to_string(),
        source_format: loaded.format.as_str(),
        target_format: saved.format.as_str(),
        source_version,
        target_version: version_label(saved.version),
        entities,
        bytes_written: saved.bytes_written,
        warnings,
    })
}
