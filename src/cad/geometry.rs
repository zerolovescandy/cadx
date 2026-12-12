use std::collections::HashSet;
use std::f64::consts::PI;

use acadrust::entities::{BoundaryEdge, Insert, Spline, Viewport, Wipeout, WipeoutClipType};
use acadrust::tables::BlockRecord;
use acadrust::types::{BoundingBox3D, Color, Handle, LineWeight, Transparency, Vector3};
use acadrust::{CadDocument, EntityType};
use serde::{Deserialize, Serialize};

use crate::cad::io::{collect_space_entities, SpaceSelector};
use crate::cad::text::{expand_cad_control_codes, strip_mtext_formatting};
use crate::cad::units::convert_length;
use crate::error::CadxError;
use crate::output::{round4, round_pt2, round_pt3};

const MAX_BLOCK_DEPTH: usize = 8;
const MAX_MINSERT_INSTANCES: usize = 10_000;

/// Axis-aligned 3D bounding box.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bounds3D {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl Bounds3D {
    pub fn from_point(pt: [f64; 3]) -> Self {
        Self { min: pt, max: pt }
    }

    pub fn from_acadrust(bb: &BoundingBox3D) -> Option<Self> {
        let min = [bb.min.x, bb.min.y, bb.min.z];
        let max = [bb.max.x, bb.max.y, bb.max.z];
        if min.iter().chain(max.iter()).all(|v| v.is_finite())
            && min[0] <= max[0]
            && min[1] <= max[1]
            && min[2] <= max[2]
        {
            Some(Self { min, max })
        } else {
            None
        }
    }

    pub fn expand_point(&mut self, pt: [f64; 3]) {
        if !pt.iter().all(|v| v.is_finite()) {
            return;
        }
        for i in 0..3 {
            self.min[i] = self.min[i].min(pt[i]);
            self.max[i] = self.max[i].max(pt[i]);
        }
    }

    pub fn merge(&mut self, other: &Self) {
        self.expand_point(other.min);
        self.expand_point(other.max);
    }

    pub fn size(&self) -> [f64; 3] {
        [
            self.max[0] - self.min[0],
            self.max[1] - self.min[1],
            self.max[2] - self.min[2],
        ]
    }

    pub fn center_2d(&self) -> [f64; 2] {
        [
            0.5 * (self.min[0] + self.max[0]),
            0.5 * (self.min[1] + self.max[1]),
        ]
    }

    pub fn rounded(&self) -> Self {
        Self {
            min: round_pt3(self.min),
            max: round_pt3(self.max),
        }
    }

    pub fn intersects_2d(&self, min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> bool {
        self.max[0] >= min_x
            && self.min[0] <= max_x
            && self.max[1] >= min_y
            && self.min[1] <= max_y
    }

    pub fn inside_2d(&self, min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> bool {
        self.min[0] >= min_x
            && self.max[0] <= max_x
            && self.min[1] >= min_y
            && self.max[1] <= max_y
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegionMode {
    #[default]
    Intersects,
    Inside,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegionFilter {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
    #[serde(default)]
    pub mode: RegionMode,
}

impl RegionFilter {
    pub fn validate(&self) -> Result<(), CadxError> {
        if ![self.min_x, self.min_y, self.max_x, self.max_y]
            .iter()
            .all(|v| v.is_finite())
        {
            return Err(CadxError::InvalidFilter(
                "region coordinates must be finite numbers".to_string(),
            ));
        }
        if self.min_x > self.max_x || self.min_y > self.max_y {
            return Err(CadxError::InvalidFilter(
                "region min coordinates must be <= max coordinates".to_string(),
            ));
        }
        Ok(())
    }

    pub fn matches(&self, bounds: &Bounds3D) -> bool {
        match self.mode {
            RegionMode::Intersects => {
                bounds.intersects_2d(self.min_x, self.min_y, self.max_x, self.max_y)
            }
            RegionMode::Inside => {
                bounds.inside_2d(self.min_x, self.min_y, self.max_x, self.max_y)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NearFilter {
    pub x: f64,
    pub y: f64,
    pub radius: f64,
}

impl NearFilter {
    pub fn validate(&self) -> Result<(), CadxError> {
        if !self.x.is_finite() || !self.y.is_finite() || !self.radius.is_finite() || self.radius < 0.0
        {
            return Err(CadxError::InvalidFilter(
                "near filter coordinates must be finite and radius >= 0".to_string(),
            ));
        }
        Ok(())
    }
}

/// Filter used by `query`, `transform`, `copy`, `array`, `set_layer`, `delete`, and `render`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EntityFilter {
    #[serde(default)]
    pub layers: Vec<String>,
    #[serde(default)]
    pub types: Vec<String>,
    #[serde(default)]
    pub blocks: Vec<String>,
    #[serde(default)]
    pub handles: Vec<String>,
    #[serde(default)]
    pub colors: Vec<String>,
    #[serde(default)]
    pub visible_only: bool,
    #[serde(default)]
    pub text_contains: Option<String>,
    #[serde(default)]
    pub region: Option<RegionFilter>,
    #[serde(default)]
    pub inside_polygon: Option<Vec<[f64; 2]>>,
    #[serde(default)]
    pub inside_handle: Option<String>,
    #[serde(default)]
    pub near: Option<NearFilter>,
}

impl EntityFilter {
    pub fn validate(&self) -> Result<(), CadxError> {
        if let Some(ref region) = self.region {
            region.validate()?;
        }
        for h in &self.handles {
            parse_handle(h)?;
        }
        if let Some(ref ih) = self.inside_handle {
            parse_handle(ih)?;
        }
        if let Some(ref poly) = self.inside_polygon {
            if poly.len() < 3 || poly.iter().any(|p| !p[0].is_finite() || !p[1].is_finite()) {
                return Err(CadxError::InvalidFilter(
                    "inside_polygon requires at least 3 finite [x, y] points".to_string(),
                ));
            }
        }
        if let Some(ref near) = self.near {
            near.validate()?;
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
            && self.types.is_empty()
            && self.blocks.is_empty()
            && self.handles.is_empty()
            && self.colors.is_empty()
            && !self.visible_only
            && self.text_contains.is_none()
            && self.region.is_none()
            && self.inside_polygon.is_none()
            && self.inside_handle.is_none()
            && self.near.is_none()
    }
}

pub fn parse_handle(raw: &str) -> Result<Handle, CadxError> {
    let trimmed = raw.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    let val = u64::from_str_radix(hex, 16).map_err(|_| {
        CadxError::InvalidFilter(format!("invalid entity handle '{raw}' (expected hex)"))
    })?;
    Ok(Handle::new(val))
}

pub fn format_handle(handle: Handle) -> String {
    format!("{:X}", handle.value())
}

/// Case-insensitive wildcard matcher supporting `*` and `?`.
pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    let t: Vec<char> = text.to_ascii_lowercase().chars().collect();
    let mut dp = vec![vec![false; t.len() + 1]; p.len() + 1];
    dp[0][0] = true;
    for i in 1..=p.len() {
        if p[i - 1] == '*' {
            dp[i][0] = dp[i - 1][0];
        }
    }
    for i in 1..=p.len() {
        for j in 1..=t.len() {
            dp[i][j] = match p[i - 1] {
                '*' => dp[i - 1][j] || dp[i][j - 1],
                '?' => dp[i - 1][j - 1],
                c => dp[i - 1][j - 1] && c == t[j - 1],
            };
        }
    }
    dp[p.len()][t.len()]
}

pub fn entity_type_name(entity: &EntityType) -> &'static str {
    entity.as_entity().entity_type()
}

/// Resolve an entity's effective layer, applying AutoCAD's rule where block geometry on layer `"0"`
/// inherits the parent `INSERT` layer.
pub fn effective_entity_layer<'a>(
    entity: &'a EntityType,
    inherited_layer: Option<&'a str>,
) -> &'a str {
    let own = entity.common().layer.as_str();
    if own == "0" {
        if let Some(parent) = inherited_layer {
            return parent;
        }
    }
    own
}

/// Determine whether an entity is visible (`!common.invisible` and its effective layer is not off/frozen).
pub fn is_entity_visible(
    doc: &CadDocument,
    entity: &EntityType,
    inherited_layer: Option<&str>,
) -> bool {
    if entity.common().invisible {
        return false;
    }
    let layer_name = effective_entity_layer(entity, inherited_layer);
    if let Some(layer) = doc.layers.get(layer_name) {
        layer.is_visible()
    } else {
        true
    }
}

/// Return `true` if a layer name is conventionally non-plottable (helper / area-calculation / DEFPOINTS).
pub fn is_non_plottable_layer_name(name: &str) -> bool {
    let u = name.trim().to_ascii_uppercase();
    if u.is_empty() {
        return false;
    }
    const EXACT: &[&str] = &[
        "DEFPOINTS",
        "NOPLOT",
        "NO-PLOT",
        "NO_PLOT",
        "NAO-PLOTAR",
        "NAO_PLOTAR",
        "NPLOT",
        "ARQ-AREA",
        "ARQ_AREA",
        "ARQ-AREAS",
        "ARQ_AREAS",
        "CALC-AREA",
        "CALC_AREA",
        "CALCULO-AREA",
        "CALCULO_AREA",
        "AUX-AREA",
        "AUX_AREA",
        "AREA-CALC",
        "AREA_CALC",
        "AREA-AUX",
        "AREA_AUX",
        "AREAS-CALC",
        "POLIGONO-AREA",
        "POLIGONOS-AREA",
    ];
    if EXACT.contains(&u.as_str()) {
        return true;
    }
    const PREFIXES: &[&str] = &[
        "NOPLOT",
        "NO-PLOT",
        "NO_PLOT",
        "NAO-PLOT",
        "NAO_PLOT",
        "CALC-AREA",
        "CALC_AREA",
        "AUX-AREA",
        "AUX_AREA",
        "ARQ-AREA",
        "ARQ_AREA",
    ];
    PREFIXES.iter().any(|p| u.starts_with(p))
}

/// Determine whether an entity should be rendered in PDF plots and previews.
/// Returns `false` for invisible/off/frozen entities, layers with `is_plottable == false`,
/// and helper/area-calculation layer names (`DEFPOINTS`, `NOPLOT`, `ARQ-AREA`, etc.).
pub fn is_entity_plottable(
    doc: &CadDocument,
    entity: &EntityType,
    inherited_layer: Option<&str>,
) -> bool {
    if !is_entity_visible(doc, entity, inherited_layer) {
        return false;
    }
    let layer_name = effective_entity_layer(entity, inherited_layer);
    if is_non_plottable_layer_name(layer_name) {
        return false;
    }
    if let Some(layer) = doc.layers.get(layer_name) {
        if !layer.is_plottable {
            return false;
        }
    }
    true
}

/// Return `true` if a layer holds architectural furniture or sanitary fixtures.
pub fn is_furniture_or_fixture_layer(layer: &str) -> bool {
    let u = layer.trim().to_ascii_uppercase();
    [
        "MOBILIARIO",
        "MOBILIA",
        "LOUCA",
        "FURNITURE",
        "FIXTURE",
        "EQUIPAMENTO",
        "SANITARIO",
        "ARMARIO",
        "MARCENARIA",
    ]
    .iter()
    .any(|kw| u.contains(kw))
}

/// Collect clustered 2D bounding boxes of visible furniture/fixture entities in the given space.
/// Nearby/overlapping sub-entities (e.g. lines/arcs forming one sofa or bed) are merged into
/// a single solid footprint AABB per piece of furniture.
pub fn collect_furniture_footprints(doc: &CadDocument, space: &SpaceSelector) -> Vec<Bounds3D> {
    let Ok(entities) = collect_space_entities(doc, space) else {
        return Vec::new();
    };
    let mut boxes: Vec<Bounds3D> = Vec::new();
    for ent in entities {
        if !is_entity_visible(doc, ent, None) {
            continue;
        }
        if matches!(ent, EntityType::Text(_) | EntityType::MText(_)) {
            continue;
        }
        let layer = effective_entity_layer(ent, None);
        if !is_furniture_or_fixture_layer(layer) {
            continue;
        }
        if let Some(b) = entity_bounds(doc, ent) {
            if b.min[0].is_finite()
                && b.max[0].is_finite()
                && b.min[1].is_finite()
                && b.max[1].is_finite()
            {
                boxes.push(b);
            }
        }
    }

    // Iteratively merge touching or overlapping 2D AABBs within a small tolerance (0.05 units).
    let tol = 0.05;
    loop {
        let mut merged = false;
        let mut i = 0;
        while i < boxes.len() {
            let mut j = i + 1;
            while j < boxes.len() {
                let a = boxes[i];
                let b = boxes[j];
                let overlap_x = a.min[0] <= b.max[0] + tol && b.min[0] <= a.max[0] + tol;
                let overlap_y = a.min[1] <= b.max[1] + tol && b.min[1] <= a.max[1] + tol;
                if overlap_x && overlap_y {
                    boxes[i] = Bounds3D {
                        min: [
                            a.min[0].min(b.min[0]),
                            a.min[1].min(b.min[1]),
                            a.min[2].min(b.min[2]),
                        ],
                        max: [
                            a.max[0].max(b.max[0]),
                            a.max[1].max(b.max[1]),
                            a.max[2].max(b.max[2]),
                        ],
                    };
                    boxes.swap_remove(j);
                    merged = true;
                } else {
                    j += 1;
                }
            }
            i += 1;
        }
        if !merged {
            break;
        }
    }
    boxes
}

/// Compute AutoCAD automatic unit conversion factor when a `BlockRecord` specifies `units != 0`
/// differing from the host drawing's `$INSUNITS`.
pub fn block_unit_scale(doc: &CadDocument, block_name: &str) -> f64 {
    let dst = doc.header.insertion_units;
    if dst == 0 {
        return 1.0;
    }
    let Some(br) = doc.block_records.get(block_name) else {
        return 1.0;
    };
    if br.units == 0 || br.units == dst {
        return 1.0;
    }
    convert_length(1.0, br.units, dst).unwrap_or(1.0)
}

/// Resolve an entity's effective color (following `ByLayer` to the resolved layer).
pub fn resolve_effective_color(
    doc: &CadDocument,
    entity: &EntityType,
    inherited_layer: Option<&str>,
) -> Color {
    match entity.common().color {
        Color::ByLayer => {
            let lname = effective_entity_layer(entity, inherited_layer);
            doc.layers
                .get(lname)
                .map(|l| l.color)
                .unwrap_or(Color::ByLayer)
        }
        other => other,
    }
}

/// Resolve effective line weight in millimeters (falling back to layer lineweight, default 0.25mm).
pub fn effective_line_weight_mm(
    doc: &CadDocument,
    entity: &EntityType,
    inherited_layer: Option<&str>,
) -> f64 {
    let lw = match entity.common().line_weight {
        LineWeight::ByLayer => {
            let lname = effective_entity_layer(entity, inherited_layer);
            doc.layers
                .get(lname)
                .map(|l| l.line_weight)
                .unwrap_or(LineWeight::Default)
        }
        other => other,
    };
    match lw {
        LineWeight::Value(v) if v >= 0 => (v as f64) / 100.0,
        _ => 0.25,
    }
}

/// Resolve effective linetype name (`"CONTINUOUS"`, `"DASHED"`, `"CENTER"`, etc.).
pub fn effective_linetype<'a>(
    doc: &'a CadDocument,
    entity: &'a EntityType,
    inherited_layer: Option<&'a str>,
) -> &'a str {
    let raw = entity.common().linetype.trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("BYLAYER") {
        let lname = effective_entity_layer(entity, inherited_layer);
        if let Some(layer) = doc.layers.get(lname) {
            let lt = layer.line_type.trim();
            if !lt.is_empty() {
                return lt;
            }
        }
        "CONTINUOUS"
    } else {
        raw
    }
}

/// Resolve effective opacity in `[0.05, 1.0]` from `Transparency` (`0` = opaque, `255` = transparent).
pub fn effective_opacity(
    doc: &CadDocument,
    entity: &EntityType,
    inherited_layer: Option<&str>,
) -> f64 {
    let t = match entity.common().transparency {
        Transparency::ByLayer => {
            let lname = effective_entity_layer(entity, inherited_layer);
            doc.layers
                .get(lname)
                .map(|l| l.transparency)
                .unwrap_or(Transparency::OPAQUE)
        }
        other => other,
    };
    match t.explicit_alpha() {
        Some(alpha) => (1.0 - (alpha as f64) / 255.0).clamp(0.05, 1.0),
        None => 1.0,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct EdgeDigest {
    pub index: usize,
    pub start: [f64; 2],
    pub end: [f64; 2],
    pub length: f64,
    pub azimuth_deg: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "shape", rename_all = "snake_case")]
pub enum EntityGeometryDigest {
    Point {
        point: [f64; 3],
    },
    Line {
        start: [f64; 3],
        end: [f64; 3],
        azimuth_deg: f64,
    },
    Circle {
        center: [f64; 3],
        radius: f64,
    },
    Arc {
        center: [f64; 3],
        radius: f64,
        start_deg: f64,
        end_deg: f64,
    },
    Polyline {
        closed: bool,
        vertices: Vec<[f64; 3]>,
        edges: Vec<EdgeDigest>,
    },
    Spline {
        closed: bool,
        degree: i32,
        control_points: Vec<[f64; 3]>,
    },
    Hatch {
        loops: Vec<Vec<[f64; 2]>>,
    },
    Solid {
        corners: Vec<[f64; 3]>,
    },
}

/// Compute clockwise azimuth in degrees from North (`0 = +Y`, `90 = +X`, `180 = -Y`, `270 = -X`).
pub fn azimuth_deg_2d(p1: [f64; 2], p2: [f64; 2]) -> f64 {
    let dx = p2[0] - p1[0];
    let dy = p2[1] - p1[1];
    let deg = dx.atan2(dy).to_degrees();
    if deg < 0.0 {
        deg + 360.0
    } else {
        deg
    }
}

fn build_edge_digests(verts: &[[f64; 2]], closed: bool) -> Vec<EdgeDigest> {
    let n = verts.len();
    if n < 2 {
        return Vec::new();
    }
    let count = if closed { n } else { n - 1 };
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let a = verts[i];
        let b = verts[(i + 1) % n];
        let len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
        out.push(EdgeDigest {
            index: i,
            start: round_pt2(a),
            end: round_pt2(b),
            length: round4(len),
            azimuth_deg: round4(azimuth_deg_2d(a, b)),
        });
    }
    out
}

/// Extract exact geometric coordinates/vertices/edges for `query --include-geometry`.
pub fn extract_entity_geometry(entity: &EntityType) -> Option<EntityGeometryDigest> {
    match entity {
        EntityType::Point(p) => Some(EntityGeometryDigest::Point {
            point: round_pt3([p.location.x, p.location.y, p.location.z]),
        }),
        EntityType::Line(l) => Some(EntityGeometryDigest::Line {
            start: round_pt3([l.start.x, l.start.y, l.start.z]),
            end: round_pt3([l.end.x, l.end.y, l.end.z]),
            azimuth_deg: round4(azimuth_deg_2d([l.start.x, l.start.y], [l.end.x, l.end.y])),
        }),
        EntityType::Circle(c) => Some(EntityGeometryDigest::Circle {
            center: round_pt3([c.center.x, c.center.y, c.center.z]),
            radius: round4(c.radius),
        }),
        EntityType::Arc(a) => Some(EntityGeometryDigest::Arc {
            center: round_pt3([a.center.x, a.center.y, a.center.z]),
            radius: round4(a.radius),
            start_deg: round4(a.start_angle.to_degrees()),
            end_deg: round4(a.end_angle.to_degrees()),
        }),
        EntityType::LwPolyline(poly) => {
            let verts_xy: Vec<[f64; 2]> = poly
                .vertices
                .iter()
                .map(|v| [v.location.x, v.location.y])
                .collect();
            let vertices = poly
                .vertices
                .iter()
                .map(|v| round_pt3([v.location.x, v.location.y, v.bulge]))
                .collect();
            let edges = build_edge_digests(&verts_xy, poly.is_closed);
            Some(EntityGeometryDigest::Polyline {
                closed: poly.is_closed,
                vertices,
                edges,
            })
        }
        EntityType::Polyline2D(poly) => {
            let closed = poly.flags.is_closed();
            let verts_xy: Vec<[f64; 2]> = poly
                .vertices
                .iter()
                .map(|v| [v.location.x, v.location.y])
                .collect();
            let vertices = poly
                .vertices
                .iter()
                .map(|v| round_pt3([v.location.x, v.location.y, v.bulge]))
                .collect();
            let edges = build_edge_digests(&verts_xy, closed);
            Some(EntityGeometryDigest::Polyline {
                closed,
                vertices,
                edges,
            })
        }
        EntityType::Polyline(poly) => {
            let closed = poly.flags.is_closed();
            let verts_xy: Vec<[f64; 2]> = poly
                .vertices
                .iter()
                .map(|v| [v.location.x, v.location.y])
                .collect();
            let vertices = poly
                .vertices
                .iter()
                .map(|v| round_pt3([v.location.x, v.location.y, v.location.z]))
                .collect();
            let edges = build_edge_digests(&verts_xy, closed);
            Some(EntityGeometryDigest::Polyline {
                closed,
                vertices,
                edges,
            })
        }
        EntityType::Polyline3D(poly) => {
            let closed = poly.flags.closed;
            let verts_xy: Vec<[f64; 2]> = poly
                .vertices
                .iter()
                .map(|v| [v.position.x, v.position.y])
                .collect();
            let vertices = poly
                .vertices
                .iter()
                .map(|v| round_pt3([v.position.x, v.position.y, v.position.z]))
                .collect();
            let edges = build_edge_digests(&verts_xy, closed);
            Some(EntityGeometryDigest::Polyline {
                closed,
                vertices,
                edges,
            })
        }
        EntityType::Spline(s) => Some(EntityGeometryDigest::Spline {
            closed: s.flags.closed,
            degree: s.degree,
            control_points: s
                .control_points
                .iter()
                .map(|p| round_pt3([p.x, p.y, p.z]))
                .collect(),
        }),
        EntityType::Hatch(h) => {
            let mut loops = Vec::new();
            for path in &h.paths {
                let mut loop_pts = Vec::new();
                for edge in &path.edges {
                    match edge {
                        BoundaryEdge::Polyline(pe) => {
                            loop_pts.extend(pe.vertices.iter().map(|v| round_pt2([v.x, v.y])));
                        }
                        BoundaryEdge::Line(le) => {
                            loop_pts.push(round_pt2([le.start.x, le.start.y]));
                        }
                        _ => {}
                    }
                }
                if !loop_pts.is_empty() {
                    loops.push(loop_pts);
                }
            }
            Some(EntityGeometryDigest::Hatch { loops })
        }
        EntityType::Solid(s) => Some(EntityGeometryDigest::Solid {
            corners: vec![
                round_pt3([s.first_corner.x, s.first_corner.y, s.first_corner.z]),
                round_pt3([s.second_corner.x, s.second_corner.y, s.second_corner.z]),
                round_pt3([s.fourth_corner.x, s.fourth_corner.y, s.fourth_corner.z]),
                round_pt3([s.third_corner.x, s.third_corner.y, s.third_corner.z]),
            ],
        }),
        _ => None,
    }
}

/// Resolve dynamic block anonymous representations (e.g. `*U42`) to their effective block name.
pub fn effective_block_name(doc: &CadDocument, raw_name: &str) -> String {
    if let Some(br) = doc.block_records.get(raw_name) {
        if let Some(def_handle) = doc.dynamic_block_definition(br.handle) {
            if def_handle != br.handle {
                if let Some(def_br) = doc.block_records.iter().find(|r| r.handle == def_handle) {
                    return def_br.name.clone();
                }
            }
        }
    }
    raw_name.to_string()
}

/// Extract cleaned `(tag, value)` attribute pairs attached to an `INSERT` entity.
pub fn insert_attributes(ins: &Insert) -> Vec<(String, String)> {
    ins.attributes
        .iter()
        .map(|a| (a.tag.clone(), strip_mtext_formatting(&a.value)))
        .collect()
}

/// Compute all rotated world-space translation offsets for `INSERT` / `MINSERT` array instances.
pub fn insert_instance_offsets(ins: &Insert) -> Vec<Vector3> {
    let cols = (ins.column_count.max(1) as usize).min(MAX_MINSERT_INSTANCES);
    let rows = (ins.row_count.max(1) as usize).min(MAX_MINSERT_INSTANCES);
    let total = cols.saturating_mul(rows).min(MAX_MINSERT_INSTANCES);
    let (sin_r, cos_r) = ins.rotation.sin_cos();

    let mut offsets = Vec::with_capacity(total);
    'outer: for r in 0..rows {
        for c in 0..cols {
            if offsets.len() >= total {
                break 'outer;
            }
            let lx = (c as f64) * ins.column_spacing;
            let ly = (r as f64) * ins.row_spacing;
            let wx = lx * cos_r - ly * sin_r;
            let wy = lx * sin_r + ly * cos_r;
            offsets.push(Vector3::new(
                ins.insert_point.x + wx,
                ins.insert_point.y + wy,
                ins.insert_point.z,
            ));
        }
    }
    if offsets.is_empty() {
        offsets.push(ins.insert_point);
    }
    offsets
}

/// Extract clean human-readable text for text-bearing entities (stripping MTEXT codes).
pub fn entity_plain_text(entity: &EntityType) -> Option<String> {
    match entity {
        EntityType::Text(t) => Some(expand_cad_control_codes(&t.value)),
        EntityType::MText(m) => Some(strip_mtext_formatting(&m.value)),
        EntityType::AttributeDefinition(a) => Some(expand_cad_control_codes(&a.default_value)),
        EntityType::AttributeEntity(a) => Some(strip_mtext_formatting(&a.value)),
        EntityType::Dimension(dim) => {
            let base = dim.base();
            let raw = base
                .user_text
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(base.text.as_str());
            if raw.trim().is_empty() {
                None
            } else {
                Some(strip_mtext_formatting(raw))
            }
        }
        _ => None,
    }
}

pub fn entity_raw_text(entity: &EntityType) -> Option<&str> {
    match entity {
        EntityType::Text(t) => Some(t.value.as_str()),
        EntityType::MText(m) => Some(m.value.as_str()),
        EntityType::AttributeDefinition(a) => Some(a.default_value.as_str()),
        EntityType::AttributeEntity(a) => Some(a.value.as_str()),
        _ => None,
    }
}

pub fn entity_block_name(entity: &EntityType) -> Option<&str> {
    match entity {
        EntityType::Insert(ins) => Some(ins.block_name.as_str()),
        _ => None,
    }
}

/// Return the measured value of a `DIMENSION` entity (kept separate from geometric length totals).
pub fn entity_measurement(entity: &EntityType) -> Option<f64> {
    match entity {
        EntityType::Dimension(dim) => {
            let m = dim.base().actual_measurement;
            if m.is_finite() && m > 0.0 {
                Some(m)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Ray-casting 2D point-in-polygon check (supports concave polygons).
pub fn point_in_polygon_2d(pt: [f64; 2], poly: &[[f64; 2]]) -> bool {
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let (px, py) = (pt[0], pt[1]);
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = (poly[i][0], poly[i][1]);
        let (xj, yj) = (poly[j][0], poly[j][1]);
        let intersects = ((yi > py) != (yj > py))
            && (px < (xj - xi) * (py - yi) / ((yj - yi) + 1e-30) + xi);
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Minimum 2D Euclidean distance from `(x, y)` to an axis-aligned bounding box (0.0 if inside).
pub fn distance_point_to_bounds_2d(x: f64, y: f64, b: &Bounds3D) -> f64 {
    let dx = if x < b.min[0] {
        b.min[0] - x
    } else if x > b.max[0] {
        x - b.max[0]
    } else {
        0.0
    };
    let dy = if y < b.min[1] {
        b.min[1] - y
    } else if y > b.max[1] {
        y - b.max[1]
    } else {
        0.0
    };
    (dx * dx + dy * dy).sqrt()
}

/// Extract a 2D boundary polygon from a closed `LwPolyline`, `Polyline2D`, `Circle`, or `Hatch`.
pub fn extract_polygon_from_entity(entity: &EntityType) -> Option<Vec<[f64; 2]>> {
    match entity {
        EntityType::LwPolyline(poly) if poly.is_closed && poly.vertices.len() >= 2 => {
            let n = poly.vertices.len();
            let mut pts = Vec::new();
            for i in 0..n {
                let v1 = &poly.vertices[i];
                let v2 = &poly.vertices[(i + 1) % n];
                let seg = sample_bulge_segment(
                    [v1.location.x, v1.location.y],
                    [v2.location.x, v2.location.y],
                    v1.bulge,
                    8,
                );
                pts.extend(seg.into_iter().take(if v1.bulge.abs() > 1e-12 { 8 } else { 1 }));
            }
            if pts.len() >= 3 {
                Some(pts)
            } else {
                None
            }
        }
        EntityType::Polyline2D(poly) if poly.flags.is_closed() && poly.vertices.len() >= 2 => {
            let n = poly.vertices.len();
            let mut pts = Vec::new();
            for i in 0..n {
                let v1 = &poly.vertices[i];
                let v2 = &poly.vertices[(i + 1) % n];
                let seg = sample_bulge_segment(
                    [v1.location.x, v1.location.y],
                    [v2.location.x, v2.location.y],
                    v1.bulge,
                    8,
                );
                pts.extend(seg.into_iter().take(if v1.bulge.abs() > 1e-12 { 8 } else { 1 }));
            }
            if pts.len() >= 3 {
                Some(pts)
            } else {
                None
            }
        }
        EntityType::Circle(c) => {
            let steps = 32usize;
            let pts = (0..steps)
                .map(|i| {
                    let a = 2.0 * PI * (i as f64) / (steps as f64);
                    [c.center.x + c.radius * a.cos(), c.center.y + c.radius * a.sin()]
                })
                .collect();
            Some(pts)
        }
        EntityType::Hatch(h) => {
            for path in &h.paths {
                for edge in &path.edges {
                    if let BoundaryEdge::Polyline(pe) = edge {
                        if pe.vertices.len() >= 3 {
                            return Some(pe.vertices.iter().map(|v| [v.x, v.y]).collect());
                        }
                    }
                }
            }
            None
        }
        _ => None,
    }
}

/// Normalize arc sweep angle (in radians) to `(0, 2*PI]`.
pub fn arc_sweep_radians(start_angle: f64, end_angle: f64) -> f64 {
    let mut sweep = (end_angle - start_angle) % (2.0 * PI);
    if sweep < 0.0 {
        sweep += 2.0 * PI;
    }
    if sweep == 0.0 {
        2.0 * PI
    } else {
        sweep
    }
}

fn segment_length_with_bulge(p1: [f64; 2], p2: [f64; 2], bulge: f64) -> f64 {
    let dx = p2[0] - p1[0];
    let dy = p2[1] - p1[1];
    let chord = (dx * dx + dy * dy).sqrt();
    if chord <= 1e-12 {
        return 0.0;
    }
    if bulge.abs() <= 1e-12 {
        return chord;
    }
    let theta = 4.0 * bulge.abs().atan();
    let half_sin = (theta / 2.0).sin();
    if half_sin <= 1e-12 {
        chord
    } else {
        let radius = chord / (2.0 * half_sin);
        radius * theta
    }
}

fn segment_signed_bulge_area(p1: [f64; 2], p2: [f64; 2], bulge: f64) -> f64 {
    if bulge.abs() <= 1e-12 {
        return 0.0;
    }
    let dx = p2[0] - p1[0];
    let dy = p2[1] - p1[1];
    let chord = (dx * dx + dy * dy).sqrt();
    if chord <= 1e-12 {
        return 0.0;
    }
    let theta = 4.0 * bulge.abs().atan();
    let half_sin = (theta / 2.0).sin();
    if half_sin <= 1e-12 {
        return 0.0;
    }
    let radius = chord / (2.0 * half_sin);
    let area = 0.5 * radius * radius * (theta - theta.sin());
    if bulge >= 0.0 {
        area
    } else {
        -area
    }
}

/// Return `true` if a Paper Space `VIEWPORT` is active and drawable (not root id=1, not off, positive size).
pub fn viewport_is_active(v: &Viewport) -> bool {
    v.id != 1
        && !v.status.is_off
        && !v.off_screen
        && v.width > 0.0
        && v.height > 0.0
        && v.view_height > 0.0
}

/// Collect the lowercase names of layers frozen specifically inside `v`.
pub fn viewport_frozen_layer_names(doc: &CadDocument, v: &Viewport) -> HashSet<String> {
    let mut out = HashSet::new();
    if v.frozen_layers.is_empty() {
        return out;
    }
    let handle_set: HashSet<Handle> = v.frozen_layers.iter().copied().collect();
    for layer in doc.layers.iter() {
        if handle_set.contains(&layer.handle) {
            out.insert(layer.name.to_ascii_lowercase());
        }
    }
    out
}

/// Check whether `entity` (or its inherited block layer) is frozen in the active viewport.
pub fn is_layer_frozen_in_viewport(
    entity: &EntityType,
    parent_layer: Option<&str>,
    vp_frozen: Option<&HashSet<String>>,
) -> bool {
    let Some(frozen) = vp_frozen else {
        return false;
    };
    if frozen.is_empty() {
        return false;
    }
    let eff = effective_entity_layer(entity, parent_layer).to_ascii_lowercase();
    frozen.contains(&eff)
}

/// Extract a non-rectangular clip polygon in Paper Space from `v.clip_boundary_handle` if enabled.
pub fn extract_viewport_clip_polygon(doc: &CadDocument, v: &Viewport) -> Option<Vec<[f64; 2]>> {
    if !v.status.non_rectangular_clipping || v.clip_boundary_handle.is_null() {
        return None;
    }
    let clip_ent = doc.get_entity(v.clip_boundary_handle)?;
    if let Some(ring) = extract_polygon_from_entity(clip_ent) {
        return Some(ring);
    }
    match clip_ent {
        EntityType::LwPolyline(poly) if poly.vertices.len() >= 3 => {
            let n = poly.vertices.len();
            let mut pts = Vec::new();
            for i in 0..n {
                let v1 = &poly.vertices[i];
                let v2 = &poly.vertices[(i + 1) % n];
                let seg = sample_bulge_segment(
                    [v1.location.x, v1.location.y],
                    [v2.location.x, v2.location.y],
                    v1.bulge,
                    8,
                );
                pts.extend(seg.into_iter().take(if v1.bulge.abs() > 1e-12 { 8 } else { 1 }));
            }
            if pts.len() >= 3 {
                Some(pts)
            } else {
                None
            }
        }
        EntityType::Polyline2D(poly) if poly.vertices.len() >= 3 => {
            let n = poly.vertices.len();
            let mut pts = Vec::new();
            for i in 0..n {
                let v1 = &poly.vertices[i];
                let v2 = &poly.vertices[(i + 1) % n];
                let seg = sample_bulge_segment(
                    [v1.location.x, v1.location.y],
                    [v2.location.x, v2.location.y],
                    v1.bulge,
                    8,
                );
                pts.extend(seg.into_iter().take(if v1.bulge.abs() > 1e-12 { 8 } else { 1 }));
            }
            if pts.len() >= 3 {
                Some(pts)
            } else {
                None
            }
        }
        EntityType::Circle(c) if c.radius > 1e-9 => Some(
            (0..64)
                .map(|i| {
                    let a = 2.0 * PI * (i as f64) / 64.0;
                    [c.center.x + c.radius * a.cos(), c.center.y + c.radius * a.sin()]
                })
                .collect(),
        ),
        EntityType::Ellipse(e) => {
            let maj = [e.major_axis.x, e.major_axis.y];
            let maj_len = (maj[0] * maj[0] + maj[1] * maj[1]).sqrt();
            if maj_len <= 1e-9 {
                return None;
            }
            let min_len = maj_len * e.minor_axis_ratio.abs();
            let ux = maj[0] / maj_len;
            let uy = maj[1] / maj_len;
            let vx = -uy;
            let vy = ux;
            Some(
                (0..64)
                    .map(|i| {
                        let a = 2.0 * PI * (i as f64) / 64.0;
                        let ca = maj_len * a.cos();
                        let sa = min_len * a.sin();
                        [e.center.x + ca * ux + sa * vx, e.center.y + ca * uy + sa * vy]
                    })
                    .collect(),
            )
        }
        EntityType::Spline(s) => {
            let pts: Vec<[f64; 2]> = sample_spline_points(s, 12)
                .into_iter()
                .map(|p| [p.x, p.y])
                .collect();
            if pts.len() >= 3 {
                Some(pts)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Compute `[a, b, c, d, tx, ty]` 2D affine mapping Model Space -> Paper Space for `v` (including `twist_angle`).
pub fn viewport_model_to_paper_transform(v: &Viewport) -> [f64; 6] {
    let s = v.height / v.view_height;
    let (sin_t, cos_t) = v.twist_angle.sin_cos();
    let a = s * cos_t;
    let b = s * sin_t;
    let c = -s * sin_t;
    let d = s * cos_t;
    let vt_x = v.view_target.x;
    let vt_y = v.view_target.y;
    let vc_x = v.view_center.x;
    let vc_y = v.view_center.y;
    let tx = v.center.x - s * (cos_t * vt_x - sin_t * vt_y + vc_x);
    let ty = v.center.y - s * (sin_t * vt_x + cos_t * vt_y + vc_y);
    [a, b, c, d, tx, ty]
}

/// Extract the 2D masking polygon in world coordinates for an AutoCAD `WIPEOUT` entity.
pub fn wipeout_world_polygon_2d(w: &Wipeout) -> Vec<[f64; 2]> {
    let map_img_pt = |px: f64, py: f64| -> [f64; 2] {
        let p = w.insertion_point
            + w.u_vector * (px + w.size.x * 0.5)
            + w.v_vector * (w.size.y * 0.5 - py);
        [p.x, p.y]
    };

    if w.clip_type == WipeoutClipType::Rectangular && w.clip_boundary_vertices.len() == 2 {
        let c0 = w.clip_boundary_vertices[0];
        let c1 = w.clip_boundary_vertices[1];
        return vec![
            map_img_pt(c0.x, c0.y),
            map_img_pt(c1.x, c0.y),
            map_img_pt(c1.x, c1.y),
            map_img_pt(c0.x, c1.y),
        ];
    }

    if w.clip_boundary_vertices.len() >= 3 {
        return w
            .world_boundary_vertices()
            .into_iter()
            .map(|p| [p.x, p.y])
            .collect();
    }

    vec![
        map_img_pt(-0.5 * w.size.x, -0.5 * w.size.y),
        map_img_pt(0.5 * w.size.x, -0.5 * w.size.y),
        map_img_pt(0.5 * w.size.x, 0.5 * w.size.y),
        map_img_pt(-0.5 * w.size.x, 0.5 * w.size.y),
    ]
}

/// Sample points along a bulge arc segment in 2D (including start and end).
pub fn sample_bulge_segment(p1: [f64; 2], p2: [f64; 2], bulge: f64, steps: usize) -> Vec<[f64; 2]> {
    if bulge.abs() <= 1e-12 || steps <= 1 {
        return vec![p1, p2];
    }
    let dx = p2[0] - p1[0];
    let dy = p2[1] - p1[1];
    let chord = (dx * dx + dy * dy).sqrt();
    if chord <= 1e-12 {
        return vec![p1, p2];
    }
    let theta = 4.0 * bulge.atan();
    let half_tan = (theta / 2.0).tan();
    if half_tan.abs() <= 1e-12 {
        return vec![p1, p2];
    }
    let mx = 0.5 * (p1[0] + p2[0]);
    let my = 0.5 * (p1[1] + p2[1]);
    let nx = -dy / 2.0;
    let ny = dx / 2.0;
    let factor = 1.0 / half_tan;
    let cx = mx + nx * factor;
    let cy = my + ny * factor;

    let start_angle = (p1[1] - cy).atan2(p1[0] - cx);
    let radius = ((p1[0] - cx).powi(2) + (p1[1] - cy).powi(2)).sqrt();

    let mut pts = Vec::with_capacity(steps + 1);
    for s in 0..=steps {
        let t = (s as f64) / (steps as f64);
        let a = start_angle + theta * t;
        pts.push([cx + radius * a.cos(), cy + radius * a.sin()]);
    }
    pts
}

/// Evaluate a B-spline / NURBS curve into a polyline using De Boor's algorithm.
pub fn sample_spline_points(spline: &Spline, samples_per_span: usize) -> Vec<Vector3> {
    let n = spline.control_points.len();
    let p = spline.degree.max(0) as usize;
    if n == 0 {
        return spline.fit_points.clone();
    }
    if p == 0 || spline.knots.len() != n + p + 1 || n <= p {
        return if !spline.fit_points.is_empty() {
            spline.fit_points.clone()
        } else {
            spline.control_points.clone()
        };
    }

    let knots = &spline.knots;
    let t_min = knots[p];
    let t_max = knots[n];
    if !t_min.is_finite() || !t_max.is_finite() || t_max <= t_min {
        return if !spline.fit_points.is_empty() {
            spline.fit_points.clone()
        } else {
            spline.control_points.clone()
        };
    }

    let use_weights = spline.weights.len() == n && spline.weights.iter().all(|w| *w > 0.0);
    let total_steps = ((n.saturating_sub(p)).max(1) * samples_per_span.max(4)).min(512);
    let mut pts = Vec::with_capacity(total_steps + 1);

    for step in 0..=total_steps {
        let u = if step == total_steps {
            t_max - 1e-11 * (t_max - t_min)
        } else {
            t_min + (t_max - t_min) * (step as f64) / (total_steps as f64)
        };
        if let Some(pt) = eval_de_boor(spline, u, p, use_weights) {
            pts.push(pt);
        }
    }

    if spline.flags.closed && pts.len() >= 2 {
        if let Some(&first) = pts.first() {
            pts.push(first);
        }
    }
    pts
}

fn eval_de_boor(spline: &Spline, u: f64, p: usize, rational: bool) -> Option<Vector3> {
    let n = spline.control_points.len();
    let knots = &spline.knots;

    let mut k = p;
    while k + 1 < n && knots[k + 1] <= u {
        k += 1;
    }

    let mut d = Vec::with_capacity(p + 1);
    for j in 0..=p {
        let idx = k.saturating_sub(p) + j;
        let cp = spline.control_points.get(idx)?;
        let w = if rational {
            *spline.weights.get(idx).unwrap_or(&1.0)
        } else {
            1.0
        };
        d.push([cp.x * w, cp.y * w, cp.z * w, w]);
    }

    for r in 1..=p {
        for j in (r..=p).rev() {
            let idx = k.saturating_sub(p) + j;
            let left = knots[idx];
            let right = knots[idx + p + 1 - r];
            let denom = right - left;
            let alpha = if denom.abs() <= 1e-12 {
                0.0
            } else {
                (u - left) / denom
            };
            for c in 0..4 {
                d[j][c] = (1.0 - alpha) * d[j - 1][c] + alpha * d[j][c];
            }
        }
    }

    let w = d[p][3];
    if w.abs() <= 1e-12 {
        None
    } else {
        Some(Vector3::new(d[p][0] / w, d[p][1] / w, d[p][2] / w))
    }
}

fn ellipse_ramanujan_perimeter(a: f64, b: f64) -> f64 {
    if a <= 0.0 || b <= 0.0 {
        return 0.0;
    }
    let h = ((a - b) / (a + b)).powi(2);
    PI * (a + b) * (1.0 + (3.0 * h) / (10.0 + (4.0 - 3.0 * h).sqrt()))
}

fn triangle_area_3d(a: Vector3, b: Vector3, c: Vector3) -> f64 {
    let ab = Vector3::new(b.x - a.x, b.y - a.y, b.z - a.z);
    let ac = Vector3::new(c.x - a.x, c.y - a.y, c.z - a.z);
    let cx = ab.y * ac.z - ab.z * ac.y;
    let cy = ab.z * ac.x - ab.x * ac.z;
    let cz = ab.x * ac.y - ab.y * ac.x;
    0.5 * (cx * cx + cy * cy + cz * cz).sqrt()
}

/// Compute geometric length for linear/curve entities (returns `None` for non-linear entities).
pub fn entity_length(entity: &EntityType) -> Option<f64> {
    match entity {
        EntityType::Line(line) => Some(line.length()),
        EntityType::Circle(c) => Some(c.circumference()),
        EntityType::Arc(a) => Some(a.radius.abs() * arc_sweep_radians(a.start_angle, a.end_angle)),
        EntityType::Ellipse(e) => {
            let a = e.major_axis_length();
            let b = e.minor_axis_length();
            let full = ellipse_ramanujan_perimeter(a, b);
            if full == 0.0 {
                return Some(0.0);
            }
            if e.is_full() {
                Some(full)
            } else {
                let sweep = arc_sweep_radians(e.start_parameter, e.end_parameter);
                Some(full * (sweep / (2.0 * PI)))
            }
        }
        EntityType::LwPolyline(poly) => {
            let n = poly.vertices.len();
            if n < 2 {
                return Some(0.0);
            }
            let mut total = 0.0;
            let count = if poly.is_closed { n } else { n - 1 };
            for i in 0..count {
                let v1 = &poly.vertices[i];
                let v2 = &poly.vertices[(i + 1) % n];
                total += segment_length_with_bulge(
                    [v1.location.x, v1.location.y],
                    [v2.location.x, v2.location.y],
                    v1.bulge,
                );
            }
            Some(total)
        }
        EntityType::Polyline2D(poly) => {
            let n = poly.vertices.len();
            if n < 2 {
                return Some(0.0);
            }
            let mut total = 0.0;
            let closed = poly.flags.is_closed();
            let count = if closed { n } else { n - 1 };
            for i in 0..count {
                let v1 = &poly.vertices[i];
                let v2 = &poly.vertices[(i + 1) % n];
                total += segment_length_with_bulge(
                    [v1.location.x, v1.location.y],
                    [v2.location.x, v2.location.y],
                    v1.bulge,
                );
            }
            Some(total)
        }
        EntityType::Polyline(poly) => {
            let n = poly.vertices.len();
            if n < 2 {
                return Some(0.0);
            }
            let mut total = 0.0;
            let count = if poly.flags.is_closed() { n } else { n - 1 };
            for i in 0..count {
                let p1 = poly.vertices[i].location;
                let p2 = poly.vertices[(i + 1) % n].location;
                total += p1.distance(&p2);
            }
            Some(total)
        }
        EntityType::Polyline3D(poly) => Some(poly.length()),
        EntityType::Spline(spline) => {
            let pts = sample_spline_points(spline, 12);
            if pts.len() < 2 {
                return Some(0.0);
            }
            let total = pts.windows(2).map(|w| w[0].distance(&w[1])).sum();
            Some(total)
        }
        EntityType::Leader(l) => Some(l.length()),
        EntityType::MLine(m) => Some(m.length()),
        _ => None,
    }
}

/// Compute enclosed area for closed 2D planar entities, hatches, solids, and 3D faces.
pub fn entity_area(entity: &EntityType) -> Option<f64> {
    match entity {
        EntityType::Circle(c) => Some(PI * c.radius * c.radius),
        EntityType::Ellipse(e) if e.is_full() => {
            Some(PI * e.major_axis_length() * e.minor_axis_length())
        }
        EntityType::LwPolyline(poly) => {
            let has_bulge = poly.vertices.iter().any(|v| v.bulge.abs() > 1e-12);
            if !poly.is_closed
                || poly.vertices.len() < 2
                || (poly.vertices.len() < 3 && !has_bulge)
            {
                return None;
            }
            let n = poly.vertices.len();
            let mut double_shoelace = 0.0;
            let mut bulge_area = 0.0;
            for i in 0..n {
                let v1 = &poly.vertices[i];
                let v2 = &poly.vertices[(i + 1) % n];
                double_shoelace +=
                    v1.location.x * v2.location.y - v2.location.x * v1.location.y;
                bulge_area += segment_signed_bulge_area(
                    [v1.location.x, v1.location.y],
                    [v2.location.x, v2.location.y],
                    v1.bulge,
                );
            }
            Some((0.5 * double_shoelace + bulge_area).abs())
        }
        EntityType::Polyline2D(poly) => {
            let has_bulge = poly.vertices.iter().any(|v| v.bulge.abs() > 1e-12);
            if !poly.flags.is_closed()
                || poly.vertices.len() < 2
                || (poly.vertices.len() < 3 && !has_bulge)
            {
                return None;
            }
            let n = poly.vertices.len();
            let mut double_shoelace = 0.0;
            let mut bulge_area = 0.0;
            for i in 0..n {
                let v1 = &poly.vertices[i];
                let v2 = &poly.vertices[(i + 1) % n];
                double_shoelace +=
                    v1.location.x * v2.location.y - v2.location.x * v1.location.y;
                bulge_area += segment_signed_bulge_area(
                    [v1.location.x, v1.location.y],
                    [v2.location.x, v2.location.y],
                    v1.bulge,
                );
            }
            Some((0.5 * double_shoelace + bulge_area).abs())
        }
        EntityType::Hatch(h) => h.area(),
        EntityType::Face3D(f) => Some(f.area()),
        EntityType::Wipeout(w) => Some(w.area()),
        EntityType::Solid(s) => {
            let a1 = triangle_area_3d(s.first_corner, s.second_corner, s.third_corner);
            let a2 = triangle_area_3d(s.second_corner, s.fourth_corner, s.third_corner);
            Some(a1 + a2)
        }
        _ => None,
    }
}

fn transform_block_point(
    pt: [f64; 3],
    base_point: Vector3,
    insert_point: Vector3,
    scale: [f64; 3],
    rotation_rad: f64,
) -> [f64; 3] {
    let lx = (pt[0] - base_point.x) * scale[0];
    let ly = (pt[1] - base_point.y) * scale[1];
    let lz = (pt[2] - base_point.z) * scale[2];
    let (sin_r, cos_r) = rotation_rad.sin_cos();
    [
        insert_point.x + lx * cos_r - ly * sin_r,
        insert_point.y + lx * sin_r + ly * cos_r,
        insert_point.z + lz,
    ]
}

fn transform_bounds_for_insert_at(
    bounds: Bounds3D,
    base_point: Vector3,
    insert_point: Vector3,
    scale: [f64; 3],
    rotation: f64,
) -> Bounds3D {
    let mut out: Option<Bounds3D> = None;
    for &x in &[bounds.min[0], bounds.max[0]] {
        for &y in &[bounds.min[1], bounds.max[1]] {
            for &z in &[bounds.min[2], bounds.max[2]] {
                let tp = transform_block_point([x, y, z], base_point, insert_point, scale, rotation);
                match &mut out {
                    Some(b) => b.expand_point(tp),
                    None => out = Some(Bounds3D::from_point(tp)),
                }
            }
        }
    }
    out.unwrap_or_else(|| Bounds3D::from_point([insert_point.x, insert_point.y, insert_point.z]))
}

/// Resolve the world-space bounding box of any entity, recursively expanding `INSERT` / `MINSERT`
/// block geometry (including `BlockRecord.units` auto-scaling).
pub fn entity_bounds(doc: &CadDocument, entity: &EntityType) -> Option<Bounds3D> {
    let mut visited = HashSet::new();
    entity_bounds_inner(doc, entity, 0, &mut visited)
}

fn entity_bounds_inner(
    doc: &CadDocument,
    entity: &EntityType,
    depth: usize,
    visited: &mut HashSet<String>,
) -> Option<Bounds3D> {
    match entity {
        EntityType::Insert(ins) => {
            let offsets = insert_instance_offsets(ins);
            if depth >= MAX_BLOCK_DEPTH {
                let mut b = Bounds3D::from_point([offsets[0].x, offsets[0].y, offsets[0].z]);
                for off in offsets.iter().skip(1) {
                    b.expand_point([off.x, off.y, off.z]);
                }
                return Some(b);
            }
            let key = ins.block_name.to_ascii_lowercase();
            if !visited.insert(key.clone()) {
                return Some(Bounds3D::from_point([
                    ins.insert_point.x,
                    ins.insert_point.y,
                    ins.insert_point.z,
                ]));
            }

            let base_point = doc
                .block_records
                .get(&ins.block_name)
                .map(|br| br.base_point)
                .unwrap_or_default();
            let unit_scale = block_unit_scale(doc, &ins.block_name);

            let mut local_block_bounds: Option<Bounds3D> = None;
            for child in doc.entities_in_block(&ins.block_name) {
                if let Some(cb) = entity_bounds_inner(doc, child, depth + 1, visited) {
                    match &mut local_block_bounds {
                        Some(acc) => acc.merge(&cb),
                        None => local_block_bounds = Some(cb),
                    }
                }
            }
            visited.remove(&key);

            let scale = [
                ins.x_scale() * unit_scale,
                ins.y_scale() * unit_scale,
                ins.z_scale() * unit_scale,
            ];
            let mut overall: Option<Bounds3D> = None;
            for off in offsets {
                let inst_bounds = match local_block_bounds {
                    Some(lb) => {
                        transform_bounds_for_insert_at(lb, base_point, off, scale, ins.rotation)
                    }
                    None => Bounds3D::from_point([off.x, off.y, off.z]),
                };
                match &mut overall {
                    Some(acc) => acc.merge(&inst_bounds),
                    None => overall = Some(inst_bounds),
                }
            }
            for attr in &ins.attributes {
                let ab = attr.insertion_point;
                if ab.x.is_finite() && ab.y.is_finite() && ab.z.is_finite() {
                    match &mut overall {
                        Some(acc) => acc.expand_point([ab.x, ab.y, ab.z]),
                        None => overall = Some(Bounds3D::from_point([ab.x, ab.y, ab.z])),
                    }
                }
            }
            overall
        }
        EntityType::Wipeout(w) => {
            let pts = wipeout_world_polygon_2d(w);
            let mut it = pts.into_iter();
            let first = it.next()?;
            let mut b = Bounds3D::from_point([first[0], first[1], w.insertion_point.z]);
            for p in it {
                b.expand_point([p[0], p[1], w.insertion_point.z]);
            }
            Some(b)
        }
        _ => {
            let bb = entity.as_entity().bounding_box();
            Bounds3D::from_acadrust(&bb)
        }
    }
}

fn scaled_segment_length_2d(p1: [f64; 2], p2: [f64; 2], bulge: f64, sx: f64, sy: f64) -> f64 {
    if (sx - sy).abs() <= 1e-6 || bulge.abs() <= 1e-12 {
        if bulge.abs() <= 1e-12 {
            let dx = (p2[0] - p1[0]) * sx;
            let dy = (p2[1] - p1[1]) * sy;
            return (dx * dx + dy * dy).sqrt();
        }
        return segment_length_with_bulge(p1, p2, bulge) * sx;
    }
    let pts = sample_bulge_segment(p1, p2, bulge, 16);
    pts.windows(2)
        .map(|w| {
            let dx = (w[1][0] - w[0][0]) * sx;
            let dy = (w[1][1] - w[0][1]) * sy;
            (dx * dx + dy * dy).sqrt()
        })
        .sum()
}

fn scaled_entity_length(entity: &EntityType, sx: f64, sy: f64, sz: f64) -> Option<f64> {
    if (sx - sy).abs() <= 1e-6 && (sx - sz).abs() <= 1e-6 {
        return entity_length(entity).map(|l| l * sx);
    }
    match entity {
        EntityType::Line(line) => {
            let dx = (line.end.x - line.start.x) * sx;
            let dy = (line.end.y - line.start.y) * sy;
            let dz = (line.end.z - line.start.z) * sz;
            Some((dx * dx + dy * dy + dz * dz).sqrt())
        }
        EntityType::Circle(c) => Some(ellipse_ramanujan_perimeter(c.radius * sx, c.radius * sy)),
        EntityType::Arc(a) => {
            let sweep = arc_sweep_radians(a.start_angle, a.end_angle);
            let steps = 24usize;
            let mut total = 0.0;
            for i in 0..steps {
                let t0 = a.start_angle + sweep * (i as f64) / (steps as f64);
                let t1 = a.start_angle + sweep * ((i + 1) as f64) / (steps as f64);
                let dx = (t1.cos() - t0.cos()) * a.radius * sx;
                let dy = (t1.sin() - t0.sin()) * a.radius * sy;
                total += (dx * dx + dy * dy).sqrt();
            }
            Some(total)
        }
        EntityType::LwPolyline(poly) => {
            let n = poly.vertices.len();
            if n < 2 {
                return Some(0.0);
            }
            let count = if poly.is_closed { n } else { n - 1 };
            let mut total = 0.0;
            for i in 0..count {
                let v1 = &poly.vertices[i];
                let v2 = &poly.vertices[(i + 1) % n];
                total += scaled_segment_length_2d(
                    [v1.location.x, v1.location.y],
                    [v2.location.x, v2.location.y],
                    v1.bulge,
                    sx,
                    sy,
                );
            }
            Some(total)
        }
        EntityType::Polyline2D(poly) => {
            let n = poly.vertices.len();
            if n < 2 {
                return Some(0.0);
            }
            let count = if poly.flags.is_closed() { n } else { n - 1 };
            let mut total = 0.0;
            for i in 0..count {
                let v1 = &poly.vertices[i];
                let v2 = &poly.vertices[(i + 1) % n];
                total += scaled_segment_length_2d(
                    [v1.location.x, v1.location.y],
                    [v2.location.x, v2.location.y],
                    v1.bulge,
                    sx,
                    sy,
                );
            }
            Some(total)
        }
        EntityType::Polyline(poly) => {
            let n = poly.vertices.len();
            if n < 2 {
                return Some(0.0);
            }
            let count = if poly.flags.is_closed() { n } else { n - 1 };
            let mut total = 0.0;
            for i in 0..count {
                let p1 = poly.vertices[i].location;
                let p2 = poly.vertices[(i + 1) % n].location;
                let dx = (p2.x - p1.x) * sx;
                let dy = (p2.y - p1.y) * sy;
                let dz = (p2.z - p1.z) * sz;
                total += (dx * dx + dy * dy + dz * dz).sqrt();
            }
            Some(total)
        }
        EntityType::Polyline3D(poly) => {
            let n = poly.vertices.len();
            if n < 2 {
                return Some(0.0);
            }
            let count = if poly.flags.closed { n } else { n - 1 };
            let mut total = 0.0;
            for i in 0..count {
                let p1 = poly.vertices[i].position;
                let p2 = poly.vertices[(i + 1) % n].position;
                let dx = (p2.x - p1.x) * sx;
                let dy = (p2.y - p1.y) * sy;
                let dz = (p2.z - p1.z) * sz;
                total += (dx * dx + dy * dy + dz * dz).sqrt();
            }
            Some(total)
        }
        EntityType::Spline(spline) => {
            let pts = sample_spline_points(spline, 12);
            if pts.len() < 2 {
                return Some(0.0);
            }
            let total = pts
                .windows(2)
                .map(|w| {
                    let dx = (w[1].x - w[0].x) * sx;
                    let dy = (w[1].y - w[0].y) * sy;
                    let dz = (w[1].z - w[0].z) * sz;
                    (dx * dx + dy * dy + dz * dz).sqrt()
                })
                .sum();
            Some(total)
        }
        _ => entity_length(entity).map(|l| l * 0.5 * (sx + sy)),
    }
}

/// Recursively compute expanded `(length, area, expanded_entity_count)` for an `INSERT` / `MINSERT`.
pub fn expand_insert_metrics(doc: &CadDocument, insert: &Insert) -> (f64, f64, usize) {
    let mut visited = HashSet::new();
    expand_insert_metrics_inner(doc, insert, 1.0, 1.0, 1.0, 0, &mut visited)
}

fn expand_insert_metrics_inner(
    doc: &CadDocument,
    insert: &Insert,
    parent_sx: f64,
    parent_sy: f64,
    parent_sz: f64,
    depth: usize,
    visited: &mut HashSet<String>,
) -> (f64, f64, usize) {
    if depth >= MAX_BLOCK_DEPTH {
        return (0.0, 0.0, 0);
    }
    let key = insert.block_name.to_ascii_lowercase();
    if !visited.insert(key.clone()) {
        return (0.0, 0.0, 0);
    }

    let unit_scale = block_unit_scale(doc, &insert.block_name);
    let sx = parent_sx * insert.x_scale().abs() * unit_scale;
    let sy = parent_sy * insert.y_scale().abs() * unit_scale;
    let sz = parent_sz * insert.z_scale().abs() * unit_scale;
    let area_factor = sx * sy;
    let instance_count = insert_instance_offsets(insert).len();

    let mut total_len = 0.0;
    let mut total_area = 0.0;
    let mut count = 0usize;

    for child in doc.entities_in_block(&insert.block_name) {
        match child {
            EntityType::Insert(nested) => {
                let (nl, na, nc) =
                    expand_insert_metrics_inner(doc, nested, sx, sy, sz, depth + 1, visited);
                total_len += nl;
                total_area += na;
                count += nc;
            }
            _ => {
                count += 1;
                if let Some(l) = scaled_entity_length(child, sx, sy, sz) {
                    total_len += l;
                }
                if let Some(a) = entity_area(child) {
                    total_area += a * area_factor;
                }
            }
        }
    }

    visited.remove(&key);
    let mult = instance_count as f64;
    (
        total_len * mult,
        total_area * mult,
        count.saturating_mul(instance_count),
    )
}

fn color_matches_pattern(color: &Color, pattern: &str) -> bool {
    let p = pattern.trim().to_ascii_lowercase();
    match color {
        Color::ByLayer => p == "bylayer" || p == "by_layer",
        Color::ByBlock => p == "byblock" || p == "by_block",
        Color::None => p == "none",
        Color::Index(idx) => {
            let name = match idx {
                1 => "red",
                2 => "yellow",
                3 => "green",
                4 => "cyan",
                5 => "blue",
                6 => "magenta",
                7 => "white",
                _ => "",
            };
            p == idx.to_string() || (!name.is_empty() && p == name) || p == format!("aci({idx})")
        }
        Color::Rgb { r, g, b } => p == format!("#{r:02x}{g:02x}{b:02x}"),
    }
}

/// Check if an entity matches all criteria in `EntityFilter`.
pub fn matches_filter(doc: &CadDocument, entity: &EntityType, filter: &EntityFilter) -> bool {
    if filter.visible_only && !is_entity_visible(doc, entity, None) {
        return false;
    }

    if !filter.handles.is_empty() {
        let h = entity.common().handle;
        let matched = filter
            .handles
            .iter()
            .any(|raw| parse_handle(raw).map(|target| target == h).unwrap_or(false));
        if !matched {
            return false;
        }
    }

    if !filter.layers.is_empty() {
        let layer = entity.common().layer.as_str();
        if !filter.layers.iter().any(|pat| wildcard_match(pat, layer)) {
            return false;
        }
    }

    if !filter.types.is_empty() {
        let kind = entity_type_name(entity);
        let matched = filter.types.iter().any(|t| {
            wildcard_match(t, kind)
                || (t.eq_ignore_ascii_case("DIMENSION")
                    && matches!(entity, EntityType::Dimension(_)))
        });
        if !matched {
            return false;
        }
    }

    if !filter.colors.is_empty() {
        let own = entity.common().color;
        let resolved = resolve_effective_color(doc, entity, None);
        if !filter
            .colors
            .iter()
            .any(|pat| color_matches_pattern(&own, pat) || color_matches_pattern(&resolved, pat))
        {
            return false;
        }
    }

    if !filter.blocks.is_empty() {
        match entity {
            EntityType::Insert(ins) => {
                let raw = ins.block_name.as_str();
                let eff = effective_block_name(doc, raw);
                if !filter
                    .blocks
                    .iter()
                    .any(|pat| wildcard_match(pat, raw) || wildcard_match(pat, &eff))
                {
                    return false;
                }
            }
            _ => return false,
        }
    }

    if let Some(ref needle) = filter.text_contains {
        let needle_lc = needle.to_ascii_lowercase();
        let mut found = false;

        if let Some(plain) = entity_plain_text(entity) {
            if plain.to_ascii_lowercase().contains(&needle_lc) {
                found = true;
            }
        }
        if !found {
            if let Some(raw) = entity_raw_text(entity) {
                if raw.to_ascii_lowercase().contains(&needle_lc) {
                    found = true;
                }
            }
        }
        if !found {
            if let EntityType::Insert(ins) = entity {
                found = insert_attributes(ins).into_iter().any(|(tag, val)| {
                    tag.to_ascii_lowercase().contains(&needle_lc)
                        || val.to_ascii_lowercase().contains(&needle_lc)
                });
            }
        }
        if !found {
            return false;
        }
    }

    if filter.region.is_some()
        || filter.inside_polygon.is_some()
        || filter.inside_handle.is_some()
        || filter.near.is_some()
    {
        let Some(bounds) = entity_bounds(doc, entity) else {
            return false;
        };

        if let Some(ref region) = filter.region {
            if !region.matches(&bounds) {
                return false;
            }
        }

        if let Some(ref poly) = filter.inside_polygon {
            if !point_in_polygon_2d(bounds.center_2d(), poly) {
                return false;
            }
        }

        if let Some(ref raw_h) = filter.inside_handle {
            let Ok(target_h) = parse_handle(raw_h) else {
                return false;
            };
            if entity.common().handle == target_h {
                return false;
            }
            let Some(boundary_ent) = doc.get_entity(target_h) else {
                return false;
            };
            let Some(poly) = extract_polygon_from_entity(boundary_ent) else {
                return false;
            };
            if !point_in_polygon_2d(bounds.center_2d(), &poly) {
                return false;
            }
        }

        if let Some(ref near) = filter.near {
            if distance_point_to_bounds_2d(near.x, near.y, &bounds) > near.radius {
                return false;
            }
        }
    }

    true
}

/// Check whether a `BlockRecord` is an internal system space/layout block.
pub fn is_system_block(record: &BlockRecord) -> bool {
    let upper = record.name.to_ascii_uppercase();
    upper == "*MODEL_SPACE" || upper.starts_with("*PAPER_SPACE")
}

#[cfg(test)]
mod tests {
    use super::*;
    use acadrust::entities::{AttributeEntity, LwVertex, Solid};
    use acadrust::tables::Layer;
    use acadrust::{Circle, Line, LwPolyline, Vector2};

    #[test]
    fn metrics_for_line_circle_solid_spline_and_bulge_polyline() {
        let line = EntityType::Line(Line::from_coords(0.0, 0.0, 0.0, 3.0, 4.0, 0.0));
        assert!((entity_length(&line).unwrap() - 5.0).abs() < 1e-9);
        assert!(entity_area(&line).is_none());

        let circle = EntityType::Circle(Circle::from_coords(0.0, 0.0, 0.0, 10.0));
        assert!((entity_length(&circle).unwrap() - 20.0 * PI).abs() < 1e-9);
        assert!((entity_area(&circle).unwrap() - 100.0 * PI).abs() < 1e-9);

        let mut rect = LwPolyline::from_points(vec![
            Vector2::new(0.0, 0.0),
            Vector2::new(10.0, 0.0),
            Vector2::new(10.0, 5.0),
            Vector2::new(0.0, 5.0),
        ]);
        rect.close();
        let rect_ent = EntityType::LwPolyline(rect);
        assert!((entity_length(&rect_ent).unwrap() - 30.0).abs() < 1e-9);
        assert!((entity_area(&rect_ent).unwrap() - 50.0).abs() < 1e-9);

        let mut bulge_circle = LwPolyline::new();
        let mut v1 = LwVertex::new(Vector2::new(0.0, 0.0));
        v1.bulge = 1.0;
        bulge_circle.add_vertex(v1);
        let mut v2 = LwVertex::new(Vector2::new(10.0, 0.0));
        v2.bulge = 1.0;
        bulge_circle.add_vertex(v2);
        bulge_circle.close();
        let bc_ent = EntityType::LwPolyline(bulge_circle);
        assert!((entity_length(&bc_ent).unwrap() - 10.0 * PI).abs() < 1e-9);
        assert!((entity_area(&bc_ent).unwrap() - 25.0 * PI).abs() < 1e-9);

        let solid = EntityType::Solid(Solid::new(
            Vector3::new(0.0, 0.0, 0.0),
            Vector3::new(4.0, 0.0, 0.0),
            Vector3::new(0.0, 3.0, 0.0),
            Vector3::new(4.0, 3.0, 0.0),
        ));
        assert!((entity_area(&solid).unwrap() - 12.0).abs() < 1e-9);

        let spline = EntityType::Spline(Spline::from_control_points(
            1,
            vec![Vector3::new(0.0, 0.0, 0.0), Vector3::new(10.0, 0.0, 0.0)],
        ));
        assert!((entity_length(&spline).unwrap() - 10.0).abs() < 1e-6);
    }

    #[test]
    fn wildcard_region_anisotropic_minsert_and_attrib_matching() {
        assert!(wildcard_match("A-WALL-*", "a-wall-ext"));
        assert!(!wildcard_match("A-WALL-*", "A-DOOR-01"));

        let b = Bounds3D {
            min: [10.0, 10.0, 0.0],
            max: [20.0, 20.0, 0.0],
        };
        let r_inter = RegionFilter {
            min_x: 15.0,
            min_y: 15.0,
            max_x: 30.0,
            max_y: 30.0,
            mode: RegionMode::Intersects,
        };
        let r_inside = RegionFilter {
            min_x: 15.0,
            min_y: 15.0,
            max_x: 30.0,
            max_y: 30.0,
            mode: RegionMode::Inside,
        };
        assert!(r_inter.matches(&b));
        assert!(!r_inside.matches(&b));

        let line = EntityType::Line(Line::from_coords(0.0, 0.0, 0.0, 3.0, 0.0, 0.0));
        assert!((scaled_entity_length(&line, 2.0, 5.0, 1.0).unwrap() - 6.0).abs() < 1e-9);

        let mut doc = CadDocument::new();
        doc.header.insertion_units = 4; // mm
        let mut br = BlockRecord::new("TAG_BLK");
        let br_h = doc.allocate_handle();
        br.handle = br_h;
        br.block_entity_handle = doc.allocate_handle();
        br.block_end_handle = doc.allocate_handle();
        br.units = 5; // cm => 10x scale in mm drawing!
        doc.block_records.add(br).unwrap();

        let mut blk_line = EntityType::Line(Line::from_coords(0.0, 0.0, 0.0, 10.0, 0.0, 0.0));
        blk_line.common_mut().owner_handle = br_h;
        doc.add_entity(blk_line).unwrap();

        let mut ins = Insert::new("TAG_BLK", Vector3::new(0.0, 0.0, 0.0));
        ins.column_count = 2;
        ins.row_count = 3;
        ins.column_spacing = 100.0;
        ins.row_spacing = 50.0;
        let attr = AttributeEntity::new("PORTA".to_string(), "P-01".to_string());
        ins.attributes.push(attr);

        let ins_ent = EntityType::Insert(ins.clone());
        let (len, _, cnt) = expand_insert_metrics(&doc, &ins);
        assert_eq!(cnt, 6);
        assert!((len - 600.0).abs() < 1e-9);

        let bb = entity_bounds(&doc, &ins_ent).unwrap();
        assert!((bb.max[0] - 200.0).abs() < 1e-9);
        assert!((bb.max[1] - 100.0).abs() < 1e-9);

        let filter = EntityFilter {
            text_contains: Some("p-01".to_string()),
            ..Default::default()
        };
        assert!(matches_filter(&doc, &ins_ent, &filter));
    }

    #[test]
    fn polygon_near_and_visibility_checks() {
        let l_shape = vec![
            [0.0, 0.0],
            [10.0, 0.0],
            [10.0, 4.0],
            [4.0, 4.0],
            [4.0, 10.0],
            [0.0, 10.0],
        ];
        assert!(point_in_polygon_2d([2.0, 2.0], &l_shape));
        assert!(!point_in_polygon_2d([8.0, 8.0], &l_shape));

        let b = Bounds3D {
            min: [10.0, 0.0, 0.0],
            max: [20.0, 5.0, 0.0],
        };
        assert!((distance_point_to_bounds_2d(7.0, 4.0, &b) - 3.0).abs() < 1e-9);
        assert_eq!(distance_point_to_bounds_2d(15.0, 2.0, &b), 0.0);

        let mut doc = CadDocument::new();
        let mut hidden = Layer::new("AUX");
        hidden.handle = doc.allocate_handle();
        hidden.flags.off = true;
        doc.layers.add(hidden).unwrap();

        let mut line = EntityType::Line(Line::from_coords(0.0, 0.0, 0.0, 1.0, 0.0, 0.0));
        line.common_mut().layer = "0".to_string();
        assert!(is_entity_visible(&doc, &line, None));
        assert!(!is_entity_visible(&doc, &line, Some("AUX")));

        assert!(is_non_plottable_layer_name("DEFPOINTS"));
        assert!(is_non_plottable_layer_name("ARQ-AREA"));
        assert!(is_non_plottable_layer_name("CALC-AREA"));
        assert!(!is_non_plottable_layer_name("ARQ-PISO"));
        assert!(!is_non_plottable_layer_name("TEXTO_AREAS"));

        let mut arq_area = Layer::new("ARQ-AREA");
        arq_area.handle = doc.allocate_handle();
        doc.layers.add(arq_area).unwrap();
        let mut area_line = EntityType::Line(Line::from_coords(0.0, 0.0, 0.0, 2.0, 0.0, 0.0));
        area_line.common_mut().layer = "ARQ-AREA".to_string();
        assert!(is_entity_visible(&doc, &area_line, None));
        assert!(!is_entity_plottable(&doc, &area_line, None));

        let mut noplot = Layer::new("CUSTOM-HELPER");
        noplot.handle = doc.allocate_handle();
        noplot.is_plottable = false;
        doc.layers.add(noplot).unwrap();
        let mut np_line = EntityType::Line(Line::from_coords(0.0, 0.0, 0.0, 2.0, 0.0, 0.0));
        np_line.common_mut().layer = "CUSTOM-HELPER".to_string();
        assert!(is_entity_visible(&doc, &np_line, None));
        assert!(!is_entity_plottable(&doc, &np_line, None));
    }
}
