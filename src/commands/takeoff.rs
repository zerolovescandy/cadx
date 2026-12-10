use std::fmt::Write as _;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::cad::geometry::EntityFilter;
use crate::cad::io::{atomic_write_bytes, ensure_safe_output_path, SpaceSelector};
use crate::commands::query::{self, QueryRequest, QueryResponse};
use crate::error::CadxError;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TakeoffFormat {
    #[default]
    Markdown,
    Csv,
    Json,
}

impl TakeoffFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Csv => "csv",
            Self::Json => "json",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct TakeoffRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub space: SpaceSelector,
    #[serde(default)]
    pub filter: EntityFilter,
    #[serde(default)]
    pub expand_blocks: bool,
    #[serde(default)]
    pub target_unit: Option<String>,
    #[serde(default)]
    pub format: TakeoffFormat,
    #[serde(default)]
    pub output: Option<PathBuf>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub strict: bool,
}

#[derive(Debug, Serialize)]
pub struct TakeoffResponse {
    pub ok: bool,
    pub file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    pub format: &'static str,
    pub unit: &'static str,
    pub matched_count: usize,
    pub total_length: f64,
    pub total_area: f64,
    pub layers_count: usize,
    pub blocks_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes_written: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<QueryResponse>,
}

fn escape_csv(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn format_markdown(q: &QueryResponse) -> String {
    let mut out = String::new();
    let unit = q.units.output_symbol;
    let _ = writeln!(out, "# CAD Takeoff — {} ({})", q.file, q.space);
    let _ = writeln!(
        out,
        "\n- **Matched entities:** {} (loose: {}, inserts: {})",
        q.matched_count, q.loose_count, q.insert_count
    );
    let _ = writeln!(out, "- **Total length ({unit}):** {}", q.total_length);
    let _ = writeln!(out, "- **Total area ({unit}²):** {}", q.total_area);

    if !q.by_layer.is_empty() {
        let _ = writeln!(out, "\n## By Layer\n");
        let _ = writeln!(out, "| Layer | Count | Length ({unit}) | Area ({unit}²) |");
        let _ = writeln!(out, "|---|---:|---:|---:|");
        for l in &q.by_layer {
            let _ = writeln!(out, "| {} | {} | {} | {} |", l.layer, l.count, l.length, l.area);
        }
    }

    if !q.by_block.is_empty() {
        let _ = writeln!(out, "\n## Blocks (INSERT)\n");
        let _ = writeln!(out, "| Block | Inserts |");
        let _ = writeln!(out, "|---|---:|");
        for b in &q.by_block {
            let _ = writeln!(out, "| {} | {} |", b.block, b.inserts);
        }
    }
    out
}

fn format_csv(q: &QueryResponse) -> String {
    let mut out = String::new();
    let unit = q.units.output_symbol;
    let _ = writeln!(out, "kind,name,count,length_{unit},area_{unit}2");
    for l in &q.by_layer {
        let _ = writeln!(
            out,
            "layer,{},{},{},{}",
            escape_csv(&l.layer),
            l.count,
            l.length,
            l.area
        );
    }
    for b in &q.by_block {
        let _ = writeln!(out, "block,{},{},0,0", escape_csv(&b.block), b.inserts);
    }
    let _ = writeln!(
        out,
        "total,ALL,{},{},{}",
        q.matched_count, q.total_length, q.total_area
    );
    out
}

pub fn run(req: &TakeoffRequest) -> Result<TakeoffResponse, CadxError> {
    if let Some(ref out) = req.output {
        ensure_safe_output_path(None, out, req.overwrite)?;
    }

    let q = query::run(&QueryRequest {
        path: req.path.clone(),
        space: req.space.clone(),
        filter: req.filter.clone(),
        expand_blocks: req.expand_blocks,
        target_unit: req.target_unit.clone(),
        include_geometry: false,
        limit: 1,
        strict: req.strict,
    })?;

    let unit = q.units.output_symbol;
    let matched_count = q.matched_count;
    let total_length = q.total_length;
    let total_area = q.total_area;
    let layers_count = q.by_layer.len();
    let blocks_count = q.by_block.len();

    let rendered = match req.format {
        TakeoffFormat::Markdown => Some(format_markdown(&q)),
        TakeoffFormat::Csv => Some(format_csv(&q)),
        TakeoffFormat::Json => None,
    };

    let bytes_written = if let Some(ref out) = req.output {
        let bytes = match req.format {
            TakeoffFormat::Markdown | TakeoffFormat::Csv => {
                rendered.as_deref().unwrap_or("").as_bytes().to_vec()
            }
            TakeoffFormat::Json => serde_json::to_vec_pretty(&q)
                .map_err(|e| CadxError::IoError(format!("JSON serialization failed: {e}")))?,
        };
        Some(atomic_write_bytes(out, &bytes, req.overwrite)?)
    } else {
        None
    };

    Ok(TakeoffResponse {
        ok: true,
        file: req.path.display().to_string(),
        output: req.output.as_ref().map(|p| p.display().to_string()),
        format: req.format.as_str(),
        unit,
        matched_count,
        total_length,
        total_area,
        layers_count,
        blocks_count,
        bytes_written,
        content: rendered,
        data: if req.format == TakeoffFormat::Json {
            Some(q)
        } else {
            None
        },
    })
}
