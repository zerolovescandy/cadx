use std::path::PathBuf;

use acadrust::CadDocument;
use serde::{Deserialize, Serialize};

use crate::cad::geometry::{entity_bounds, Bounds3D};
use crate::cad::io::{
    ensure_safe_output_path, open_document, parse_version, save_document, version_label,
    OpenMode, SaveOptions,
};
use crate::cad::ops::{apply_ops_with_options, ApplyOpsSummary, CadOp};
use crate::commands::inspect::BoundsDigest;
use crate::error::CadxError;

#[derive(Debug, Clone, Deserialize)]
pub struct EditRequest {
    pub input: PathBuf,
    #[serde(default)]
    pub output: Option<PathBuf>,
    #[serde(default)]
    pub ops: Vec<CadOp>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub require_layers: bool,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub binary_dxf: bool,
    #[serde(default)]
    pub strict: bool,
}

#[derive(Debug, Serialize)]
pub struct EditResponse {
    pub ok: bool,
    pub dry_run: bool,
    pub written: bool,
    pub input: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<&'static str>,
    pub version: String,
    pub bytes_written: u64,
    pub summary: ApplyOpsSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds_before: Option<BoundsDigest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<BoundsDigest>,
}

fn compute_model_bounds(doc: &CadDocument) -> Option<Bounds3D> {
    let mut overall: Option<Bounds3D> = None;
    for ent in doc.model_space_entities() {
        if let Some(b) = entity_bounds(doc, ent) {
            match &mut overall {
                Some(acc) => acc.merge(&b),
                None => overall = Some(b),
            }
        }
    }
    overall
}

pub fn run(req: &EditRequest) -> Result<EditResponse, CadxError> {
    if !req.input.exists() {
        return Err(CadxError::FileNotFound(req.input.display().to_string()));
    }
    if !req.dry_run {
        let out = req.output.as_deref().ok_or_else(|| {
            CadxError::InvalidOperation(
                "output path is required unless dry_run=true".to_string(),
            )
        })?;
        ensure_safe_output_path(Some(&req.input), out, req.overwrite)?;
    }

    let target_version = req.version.as_deref().map(parse_version).transpose()?;
    let mode = if req.strict {
        OpenMode::Strict
    } else {
        OpenMode::Failsafe
    };

    let mut loaded = open_document(&req.input, mode)?;
    let bounds_before = compute_model_bounds(&loaded.document);
    let summary = apply_ops_with_options(&mut loaded.document, &req.ops, req.require_layers)?;
    let bounds_after = compute_model_bounds(&loaded.document);

    if req.dry_run {
        let ver = target_version.unwrap_or(loaded.document.version);
        return Ok(EditResponse {
            ok: true,
            dry_run: true,
            written: false,
            input: req.input.display().to_string(),
            output: req.output.as_ref().map(|p| p.display().to_string()),
            format: None,
            version: version_label(ver),
            bytes_written: 0,
            summary,
            bounds_before: bounds_before.as_ref().map(BoundsDigest::from_bounds),
            bounds: bounds_after.as_ref().map(BoundsDigest::from_bounds),
        });
    }

    let out_path = req.output.as_deref().expect("checked non-none above");
    let save_opts = SaveOptions {
        overwrite: req.overwrite,
        version: target_version,
        binary_dxf: req.binary_dxf,
    };
    let saved = save_document(&mut loaded.document, out_path, &save_opts)?;

    Ok(EditResponse {
        ok: true,
        dry_run: false,
        written: true,
        input: req.input.display().to_string(),
        output: Some(saved.path.display().to_string()),
        format: Some(saved.format.as_str()),
        version: version_label(saved.version),
        bytes_written: saved.bytes_written,
        summary,
        bounds_before: bounds_before.as_ref().map(BoundsDigest::from_bounds),
        bounds: bounds_after.as_ref().map(BoundsDigest::from_bounds),
    })
}
