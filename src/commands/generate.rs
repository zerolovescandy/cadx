use std::path::PathBuf;

use acadrust::types::DxfVersion;
use acadrust::CadDocument;
use serde::{Deserialize, Serialize};

use crate::cad::geometry::{entity_bounds, Bounds3D};
use crate::cad::io::{
    ensure_safe_output_path, parse_version, save_document, version_label, SaveOptions,
};
use crate::cad::ops::{apply_ops_with_options, ApplyOpsSummary, CadOp};
use crate::cad::units::{measurement_label, parse_unit, unit_from_code};
use crate::commands::inspect::{BoundsDigest, UnitsSummary};
use crate::error::CadxError;

#[derive(Debug, Clone, Deserialize)]
pub struct GenerateRequest {
    pub output: PathBuf,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub units: Option<String>,
    #[serde(default)]
    pub binary_dxf: bool,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub require_layers: bool,
    #[serde(default)]
    pub ops: Vec<CadOp>,
}

#[derive(Debug, Serialize)]
pub struct GenerateResponse {
    pub ok: bool,
    pub output: String,
    pub format: &'static str,
    pub version: String,
    pub units: UnitsSummary,
    pub bytes_written: u64,
    pub summary: ApplyOpsSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<BoundsDigest>,
}

pub fn run(req: &GenerateRequest) -> Result<GenerateResponse, CadxError> {
    ensure_safe_output_path(None, &req.output, req.overwrite)?;

    let version = match req.version.as_deref() {
        Some(v) => parse_version(v)?,
        None => DxfVersion::AC1032,
    };

    let unit_info = match req.units.as_deref() {
        Some(raw) => parse_unit(raw)
            .ok_or_else(|| CadxError::InvalidOperation(format!("unknown unit '{raw}'")))?,
        None => unit_from_code(4), // default millimeters
    };

    let mut doc = CadDocument::with_version(version);
    doc.header.insertion_units = unit_info.code;
    doc.header.measurement = if unit_info.system == "imperial" { 0 } else { 1 };

    let summary = apply_ops_with_options(&mut doc, &req.ops, req.require_layers)?;

    let save_opts = SaveOptions {
        overwrite: req.overwrite,
        version: Some(version),
        binary_dxf: req.binary_dxf,
    };
    let saved = save_document(&mut doc, &req.output, &save_opts)?;

    let mut overall: Option<Bounds3D> = None;
    for ent in doc.model_space_entities() {
        if let Some(b) = entity_bounds(&doc, ent) {
            match &mut overall {
                Some(acc) => acc.merge(&b),
                None => overall = Some(b),
            }
        }
    }

    let final_unit = unit_from_code(doc.header.insertion_units);
    let _ = measurement_label(doc.header.measurement);

    Ok(GenerateResponse {
        ok: true,
        output: saved.path.display().to_string(),
        format: saved.format.as_str(),
        version: version_label(saved.version),
        units: UnitsSummary::from_doc(final_unit, doc.header.measurement),
        bytes_written: saved.bytes_written,
        summary,
        bounds: overall.as_ref().map(BoundsDigest::from_bounds),
    })
}
