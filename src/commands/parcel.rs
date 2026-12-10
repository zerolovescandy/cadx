use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::cad::cache::open_cached;
use crate::cad::io::{OpenMode, SpaceSelector};
use crate::cad::parcel::{analyze_parcel, ParcelEdge};
use crate::cad::units::unit_from_code;
use crate::error::CadxError;
use crate::output::round4;

#[derive(Debug, Clone, Deserialize)]
pub struct ParcelRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub space: SpaceSelector,
    #[serde(default)]
    pub boundary_handle: Option<String>,
    #[serde(default)]
    pub boundary_layer: Option<String>,
    #[serde(default)]
    pub exclude_layers: Vec<String>,
    #[serde(default)]
    pub exclude_handles: Vec<String>,
    #[serde(default)]
    pub strict: bool,
}

#[derive(Debug, Serialize)]
pub struct ParcelResponse {
    pub ok: bool,
    pub file: String,
    pub space: String,
    pub units: &'static str,
    pub boundary_handle: String,
    pub boundary_layer: String,
    pub perimeter: f64,
    pub gross_area: f64,
    pub excluded_area: f64,
    pub net_area: f64,
    pub label_point: [f64; 2],
    pub vertices: Vec<[f64; 2]>,
    pub edges: Vec<ParcelEdge>,
}

pub fn run(req: &ParcelRequest) -> Result<ParcelResponse, CadxError> {
    let mode = if req.strict {
        OpenMode::Strict
    } else {
        OpenMode::Failsafe
    };
    let (loaded, _cache_hit) = open_cached(&req.path, mode)?;
    let doc = &loaded.document;
    let analysis = analyze_parcel(
        doc,
        &req.space,
        req.boundary_handle.as_deref(),
        req.boundary_layer.as_deref(),
        &req.exclude_layers,
        &req.exclude_handles,
    )?;

    let units = unit_from_code(doc.header.insertion_units).symbol;
    Ok(ParcelResponse {
        ok: true,
        file: req.path.display().to_string(),
        space: req.space.label(),
        units,
        boundary_handle: analysis.boundary_handle,
        boundary_layer: analysis.boundary_layer,
        perimeter: round4(analysis.perimeter),
        gross_area: round4(analysis.gross_area),
        excluded_area: round4(analysis.excluded_area),
        net_area: round4(analysis.net_area),
        label_point: [round4(analysis.label_point[0]), round4(analysis.label_point[1])],
        vertices: analysis
            .vertices
            .into_iter()
            .map(|p| [round4(p[0]), round4(p[1])])
            .collect(),
        edges: analysis.edges,
    })
}
