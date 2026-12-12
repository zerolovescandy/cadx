use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cad::cache::open_cached;
use crate::cad::geojson::{export_geojson, GeoJsonOptions};
use crate::cad::geometry::{EntityFilter, RegionFilter};
use crate::cad::io::{atomic_write_bytes, ensure_safe_output_path, OpenMode, SpaceSelector};
use crate::cad::units::unit_from_code;
use crate::commands::inspect::BoundsDigest;
use crate::error::CadxError;
use crate::output::serialize_json;

#[derive(Debug, Clone, Deserialize)]
pub struct GeoJsonRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub output: Option<PathBuf>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub inline: bool,
    #[serde(default)]
    pub space: SpaceSelector,
    #[serde(default)]
    pub filter: EntityFilter,
    #[serde(default)]
    pub region: Option<RegionFilter>,
    #[serde(default)]
    pub include_hidden: bool,
    #[serde(default = "default_true")]
    pub expand_blocks: bool,
    #[serde(default = "default_true")]
    pub include_text: bool,
    #[serde(default = "default_curve_segments")]
    pub curve_segments: usize,
    #[serde(default)]
    pub strict: bool,
}

fn default_true() -> bool {
    true
}

fn default_curve_segments() -> usize {
    32
}

#[derive(Debug, Serialize)]
pub struct GeoJsonResponse {
    pub ok: bool,
    pub file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    pub space: String,
    pub units: &'static str,
    pub feature_count: usize,
    pub geometry_counts: BTreeMap<String, usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<BoundsDigest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes_written: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub geojson: Option<Value>,
}

pub fn run(req: &GeoJsonRequest) -> Result<GeoJsonResponse, CadxError> {
    if let Some(ref out) = req.output {
        ensure_safe_output_path(Some(&req.path), out, req.overwrite)?;
    }

    let mode = if req.strict {
        OpenMode::Strict
    } else {
        OpenMode::Failsafe
    };
    let (loaded, _) = open_cached(&req.path, mode)?;
    let doc = &loaded.document;

    let exported = export_geojson(
        doc,
        &GeoJsonOptions {
            space: req.space.clone(),
            filter: req.filter.clone(),
            region: req.region.clone(),
            include_hidden: req.include_hidden,
            expand_blocks: req.expand_blocks,
            include_text: req.include_text,
            curve_segments: req.curve_segments,
        },
    )?;

    let bytes_written = if let Some(ref out) = req.output {
        let json_text = serialize_json(&exported.feature_collection, false)?;
        Some(atomic_write_bytes(out, json_text.as_bytes(), req.overwrite)?)
    } else {
        None
    };

    let include_inline = req.inline || req.output.is_none();

    Ok(GeoJsonResponse {
        ok: true,
        file: req.path.display().to_string(),
        output: req.output.as_ref().map(|p| p.display().to_string()),
        space: req.space.label(),
        units: unit_from_code(doc.header.insertion_units).symbol,
        feature_count: exported.feature_count,
        geometry_counts: exported.geometry_counts,
        bounds: exported.bounds.as_ref().map(BoundsDigest::from_bounds),
        bytes_written,
        geojson: if include_inline {
            Some(exported.feature_collection)
        } else {
            None
        },
    })
}
