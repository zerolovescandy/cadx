use std::collections::HashSet;
use std::f64::consts::PI;

use acadrust::entities::{
    Arc, AttachmentPoint, AttributeEntity, BoundaryEdge, BoundaryPath, Circle, Dimension,
    DimensionAligned, DimensionLinear, Ellipse, EntityCommon, Hatch, HatchPattern, Insert, Line,
    LwPolyline, LwVertex, MText, MirrorPlane, PolylineEdge, Spline, Text, Viewport,
};
use acadrust::objects::ObjectType;
use acadrust::tables::{BlockRecord, Layer, LineType, LineTypeElement};
use acadrust::types::{Color, Handle, LineWeight, Transparency, Vector2, Vector3};
use acadrust::{CadDocument, EntityType};
use serde::{Deserialize, Serialize};

use crate::cad::geometry::{
    entity_bounds, format_handle, is_system_block, matches_filter, Bounds3D, EntityFilter,
};
use crate::cad::io::{collect_space_entities, SpaceSelector};
use crate::cad::parcel::{
    analyze_parcel, collect_exclusion_rings, ensure_ccw, measure_ring_with_exclusions,
    ring_perimeter,
};
use crate::cad::plot::PaperSize;
use crate::cad::units::{convert_area, convert_length, parse_unit, unit_from_code};
use crate::error::CadxError;
use crate::output::round4;

/// Accepts `[x, y]` or `[x, y, z]` JSON arrays.
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(untagged)]
pub enum PointInput {
    P2([f64; 2]),
    P3([f64; 3]),
}

impl PointInput {
    pub fn into_vec3(self) -> Result<Vector3, CadxError> {
        let (x, y, z) = match self {
            Self::P2([x, y]) => (x, y, 0.0),
            Self::P3([x, y, z]) => (x, y, z),
        };
        if !x.is_finite() || !y.is_finite() || !z.is_finite() {
            return Err(CadxError::InvalidOperation(
                "coordinates must be finite numbers".to_string(),
            ));
        }
        Ok(Vector3::new(x, y, z))
    }

    pub fn into_vec2(self) -> Result<Vector2, CadxError> {
        let v = self.into_vec3()?;
        Ok(Vector2::new(v.x, v.y))
    }
}

/// Accepts `[x, y]` or `[x, y, bulge]` for polyline/hatch vertices.
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(untagged)]
pub enum PolyPointInput {
    P2([f64; 2]),
    P3Bulge([f64; 3]),
}

impl PolyPointInput {
    pub fn into_xy_bulge(self) -> Result<(f64, f64, f64), CadxError> {
        let (x, y, bulge) = match self {
            Self::P2([x, y]) => (x, y, 0.0),
            Self::P3Bulge([x, y, b]) => (x, y, b),
        };
        if !x.is_finite() || !y.is_finite() || !bulge.is_finite() {
            return Err(CadxError::InvalidOperation(
                "vertex coordinates and bulge must be finite numbers".to_string(),
            ));
        }
        Ok((x, y, bulge))
    }

    pub fn into_vertex(self) -> Result<LwVertex, CadxError> {
        let (x, y, bulge) = self.into_xy_bulge()?;
        let mut v = LwVertex::new(Vector2::new(x, y));
        v.bulge = bulge;
        Ok(v)
    }
}

/// Accepts uniform scale `f64` or `[sx, sy]` / `[sx, sy, sz]`.
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(untagged)]
pub enum ScaleInput {
    Uniform(f64),
    XY([f64; 2]),
    XYZ([f64; 3]),
}

impl ScaleInput {
    pub fn into_vec3(self) -> Result<Vector3, CadxError> {
        let (x, y, z) = match self {
            Self::Uniform(s) => (s, s, s),
            Self::XY([x, y]) => (x, y, 1.0),
            Self::XYZ([x, y, z]) => (x, y, z),
        };
        if !x.is_finite() || !y.is_finite() || !z.is_finite() || x == 0.0 || y == 0.0 || z == 0.0
        {
            return Err(CadxError::InvalidOperation(
                "scale factors must be finite and non-zero".to_string(),
            ));
        }
        Ok(Vector3::new(x, y, z))
    }
}

/// Accepts `"red"`, `"bylayer"`, ACI index `1..=255`, or `"#RRGGBB"`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum ColorInput {
    Index(u8),
    Name(String),
}

impl ColorInput {
    pub fn to_color(&self) -> Result<Color, CadxError> {
        match self {
            Self::Index(0) => Ok(Color::ByBlock),
            Self::Index(n) => Ok(Color::Index(*n)),
            Self::Name(raw) => parse_color_name(raw),
        }
    }
}

pub fn parse_color_name(raw: &str) -> Result<Color, CadxError> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed.strip_prefix('#') {
        if hex.len() == 6 {
            let r = u8::from_str_radix(&hex[0..2], 16)
                .map_err(|_| CadxError::InvalidOperation(format!("invalid hex color '{raw}'")))?;
            let g = u8::from_str_radix(&hex[2..4], 16)
                .map_err(|_| CadxError::InvalidOperation(format!("invalid hex color '{raw}'")))?;
            let b = u8::from_str_radix(&hex[4..6], 16)
                .map_err(|_| CadxError::InvalidOperation(format!("invalid hex color '{raw}'")))?;
            return Ok(Color::Rgb { r, g, b });
        }
    }
    if let Ok(idx) = trimmed.parse::<u8>() {
        return Ok(if idx == 0 {
            Color::ByBlock
        } else {
            Color::Index(idx)
        });
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "bylayer" | "by_layer" => Ok(Color::ByLayer),
        "byblock" | "by_block" => Ok(Color::ByBlock),
        "none" => Ok(Color::None),
        "red" => Ok(Color::RED),
        "yellow" => Ok(Color::YELLOW),
        "green" => Ok(Color::GREEN),
        "cyan" => Ok(Color::CYAN),
        "blue" => Ok(Color::BLUE),
        "magenta" => Ok(Color::MAGENTA),
        "white" => Ok(Color::WHITE),
        _ => Err(CadxError::InvalidOperation(format!(
            "unsupported color '{raw}' (use bylayer, byblock, red/yellow/green/cyan/blue/magenta/white, ACI 1-255, or #RRGGBB)"
        ))),
    }
}

/// Accepts lineweight in mm (`0.35`, `0.50`) or `"bylayer"` / `"byblock"` / `"default"`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum LineWeightInput {
    Mm(f64),
    Name(String),
}

impl LineWeightInput {
    pub fn to_line_weight(&self) -> Result<LineWeight, CadxError> {
        match self {
            Self::Mm(mm) => {
                if !mm.is_finite() || *mm < 0.0 || *mm > 2.11 {
                    return Err(CadxError::InvalidOperation(format!(
                        "line_weight in mm must be within 0.0..=2.11 (got {mm})"
                    )));
                }
                Ok(LineWeight::Value((mm * 100.0).round() as i16))
            }
            Self::Name(raw) => {
                let s = raw.trim().to_ascii_lowercase();
                if let Ok(mm) = s.trim_end_matches("mm").trim().parse::<f64>() {
                    return Self::Mm(mm).to_line_weight();
                }
                match s.as_str() {
                    "bylayer" | "by_layer" => Ok(LineWeight::ByLayer),
                    "byblock" | "by_block" => Ok(LineWeight::ByBlock),
                    "default" => Ok(LineWeight::Default),
                    _ => Err(CadxError::InvalidOperation(format!(
                        "unsupported line_weight '{raw}' (use mm 0.0..=2.11, bylayer, byblock, or default)"
                    ))),
                }
            }
        }
    }
}

pub fn parse_transparency(val: f64) -> Result<Transparency, CadxError> {
    if !val.is_finite() || val < 0.0 {
        return Err(CadxError::InvalidOperation(format!(
            "transparency must be finite and >= 0.0 (got {val})"
        )));
    }
    let frac = if val > 1.0 && val <= 100.0 {
        val / 100.0
    } else {
        val
    };
    if frac > 0.95 {
        return Err(CadxError::InvalidOperation(format!(
            "transparency must be <= 0.95 (or 95%), got {val}"
        )));
    }
    Ok(Transparency::from_percent(frac))
}

pub fn parse_attachment_point(raw: &str) -> Result<AttachmentPoint, CadxError> {
    let norm: String = raw
        .chars()
        .filter(|c| !matches!(c, '_' | '-' | ' '))
        .map(|c| c.to_ascii_lowercase())
        .collect();
    match norm.as_str() {
        "topleft" | "tl" => Ok(AttachmentPoint::TopLeft),
        "topcenter" | "tc" => Ok(AttachmentPoint::TopCenter),
        "topright" | "tr" => Ok(AttachmentPoint::TopRight),
        "middleleft" | "ml" => Ok(AttachmentPoint::MiddleLeft),
        "middlecenter" | "mc" | "center" => Ok(AttachmentPoint::MiddleCenter),
        "middleright" | "mr" => Ok(AttachmentPoint::MiddleRight),
        "bottomleft" | "bl" => Ok(AttachmentPoint::BottomLeft),
        "bottomcenter" | "bc" => Ok(AttachmentPoint::BottomCenter),
        "bottomright" | "br" => Ok(AttachmentPoint::BottomRight),
        _ => Err(CadxError::InvalidOperation(format!(
            "unsupported attachment point '{raw}' (use top_left, middle_center, bottom_right, etc.)"
        ))),
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RotateSpec {
    pub angle: f64,
    #[serde(default)]
    pub origin: Option<PointInput>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ScaleSpec {
    pub factor: ScaleInput,
    #[serde(default)]
    pub origin: Option<PointInput>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MirrorAxis {
    X,
    Y,
    Z,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DimKind {
    #[default]
    Aligned,
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ArraySpec {
    Rectangular {
        rows: usize,
        cols: usize,
        row_spacing: f64,
        col_spacing: f64,
    },
    Polar {
        count: usize,
        center: PointInput,
        #[serde(default = "default_360")]
        total_angle_deg: f64,
        #[serde(default = "default_true")]
        rotate_items: bool,
    },
}

fn default_360() -> f64 {
    360.0
}

fn default_true() -> bool {
    true
}

fn default_one() -> f64 {
    1.0
}

fn default_spline_degree() -> i32 {
    3
}

fn default_ellipse_end() -> f64 {
    360.0
}

fn default_dim_offset() -> f64 {
    250.0
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum CadOp {
    CreateLayer {
        name: String,
        #[serde(default)]
        color: Option<ColorInput>,
        #[serde(default)]
        line_weight: Option<LineWeightInput>,
        #[serde(default)]
        line_type: Option<String>,
        #[serde(default)]
        transparency: Option<f64>,
        #[serde(default)]
        frozen: bool,
        #[serde(default)]
        locked: bool,
        #[serde(default)]
        off: bool,
    },
    EditLayer {
        name: String,
        #[serde(default)]
        color: Option<ColorInput>,
        #[serde(default)]
        line_weight: Option<LineWeightInput>,
        #[serde(default)]
        line_type: Option<String>,
        #[serde(default)]
        transparency: Option<f64>,
        #[serde(default)]
        frozen: Option<bool>,
        #[serde(default)]
        locked: Option<bool>,
        #[serde(default)]
        off: Option<bool>,
    },
    RenameLayer {
        from: String,
        to: String,
    },
    RenameBlock {
        from: String,
        to: String,
    },
    AddLayout {
        name: String,
    },
    CreateBlock {
        name: String,
        #[serde(default)]
        base_point: Option<PointInput>,
        entities: Vec<CadOp>,
    },
    AddLine {
        #[serde(default)]
        layer: Option<String>,
        #[serde(default)]
        color: Option<ColorInput>,
        #[serde(default)]
        line_weight: Option<LineWeightInput>,
        #[serde(default)]
        line_type: Option<String>,
        #[serde(default)]
        transparency: Option<f64>,
        #[serde(default)]
        space: Option<SpaceSelector>,
        start: PointInput,
        end: PointInput,
    },
    AddPolyline {
        #[serde(default)]
        layer: Option<String>,
        #[serde(default)]
        color: Option<ColorInput>,
        #[serde(default)]
        line_weight: Option<LineWeightInput>,
        #[serde(default)]
        line_type: Option<String>,
        #[serde(default)]
        transparency: Option<f64>,
        #[serde(default)]
        space: Option<SpaceSelector>,
        points: Vec<PolyPointInput>,
        #[serde(default)]
        closed: bool,
    },
    AddRect {
        #[serde(default)]
        layer: Option<String>,
        #[serde(default)]
        color: Option<ColorInput>,
        #[serde(default)]
        line_weight: Option<LineWeightInput>,
        #[serde(default)]
        line_type: Option<String>,
        #[serde(default)]
        transparency: Option<f64>,
        #[serde(default)]
        space: Option<SpaceSelector>,
        origin: PointInput,
        width: f64,
        height: f64,
        #[serde(default)]
        rotation_deg: f64,
    },
    AddCircle {
        #[serde(default)]
        layer: Option<String>,
        #[serde(default)]
        color: Option<ColorInput>,
        #[serde(default)]
        line_weight: Option<LineWeightInput>,
        #[serde(default)]
        line_type: Option<String>,
        #[serde(default)]
        transparency: Option<f64>,
        #[serde(default)]
        space: Option<SpaceSelector>,
        center: PointInput,
        radius: f64,
    },
    AddArc {
        #[serde(default)]
        layer: Option<String>,
        #[serde(default)]
        color: Option<ColorInput>,
        #[serde(default)]
        line_weight: Option<LineWeightInput>,
        #[serde(default)]
        line_type: Option<String>,
        #[serde(default)]
        transparency: Option<f64>,
        #[serde(default)]
        space: Option<SpaceSelector>,
        center: PointInput,
        radius: f64,
        start_deg: f64,
        end_deg: f64,
    },
    AddText {
        #[serde(default)]
        layer: Option<String>,
        #[serde(default)]
        color: Option<ColorInput>,
        #[serde(default)]
        space: Option<SpaceSelector>,
        position: PointInput,
        value: String,
        height: f64,
        #[serde(default)]
        rotation_deg: f64,
    },
    AddMtext {
        #[serde(default)]
        layer: Option<String>,
        #[serde(default)]
        color: Option<ColorInput>,
        #[serde(default)]
        space: Option<SpaceSelector>,
        position: PointInput,
        value: String,
        height: f64,
        #[serde(default)]
        width: Option<f64>,
        #[serde(default)]
        rotation_deg: f64,
        #[serde(default)]
        attachment: Option<String>,
        #[serde(default)]
        background_mask: bool,
        #[serde(default)]
        background_color: Option<ColorInput>,
        #[serde(default)]
        background_scale: Option<f64>,
        #[serde(default)]
        text_frame: bool,
    },
    /// Measure an existing closed CAD polygon (or explicit points minus exclusions) and emit a verified MTEXT area label.
    AddAreaLabel {
        #[serde(default)]
        target_handle: Option<String>,
        #[serde(default)]
        target_layer: Option<String>,
        #[serde(default)]
        points: Option<Vec<PolyPointInput>>,
        #[serde(default)]
        exclude_layers: Vec<String>,
        #[serde(default)]
        exclude_handles: Vec<String>,
        #[serde(default)]
        prefix: Option<String>,
        #[serde(default)]
        unit: Option<String>,
        #[serde(default)]
        decimals: Option<usize>,
        #[serde(default)]
        include_perimeter: bool,
        #[serde(default)]
        position: Option<PointInput>,
        #[serde(default)]
        layer: Option<String>,
        #[serde(default)]
        color: Option<ColorInput>,
        #[serde(default)]
        space: Option<SpaceSelector>,
        height: f64,
        #[serde(default)]
        rotation_deg: f64,
        #[serde(default)]
        attachment: Option<String>,
        #[serde(default = "default_true")]
        background_mask: bool,
        #[serde(default)]
        text_frame: bool,
    },
    AddHatch {
        #[serde(default)]
        layer: Option<String>,
        #[serde(default)]
        color: Option<ColorInput>,
        #[serde(default)]
        transparency: Option<f64>,
        #[serde(default)]
        space: Option<SpaceSelector>,
        points: Vec<PolyPointInput>,
        #[serde(default)]
        holes: Vec<Vec<PolyPointInput>>,
        #[serde(default)]
        pattern: Option<String>,
        #[serde(default = "default_one")]
        scale: f64,
        #[serde(default)]
        angle_deg: f64,
    },
    AddSpline {
        #[serde(default)]
        layer: Option<String>,
        #[serde(default)]
        color: Option<ColorInput>,
        #[serde(default)]
        line_weight: Option<LineWeightInput>,
        #[serde(default)]
        line_type: Option<String>,
        #[serde(default)]
        transparency: Option<f64>,
        #[serde(default)]
        space: Option<SpaceSelector>,
        control_points: Vec<PointInput>,
        #[serde(default = "default_spline_degree")]
        degree: i32,
        #[serde(default)]
        closed: bool,
    },
    AddEllipse {
        #[serde(default)]
        layer: Option<String>,
        #[serde(default)]
        color: Option<ColorInput>,
        #[serde(default)]
        line_weight: Option<LineWeightInput>,
        #[serde(default)]
        line_type: Option<String>,
        #[serde(default)]
        transparency: Option<f64>,
        #[serde(default)]
        space: Option<SpaceSelector>,
        center: PointInput,
        major_axis: PointInput,
        minor_ratio: f64,
        #[serde(default)]
        start_deg: f64,
        #[serde(default = "default_ellipse_end")]
        end_deg: f64,
    },
    AddDimension {
        #[serde(default)]
        layer: Option<String>,
        #[serde(default)]
        color: Option<ColorInput>,
        #[serde(default)]
        space: Option<SpaceSelector>,
        start: PointInput,
        end: PointInput,
        #[serde(default = "default_dim_offset")]
        offset: f64,
        #[serde(default)]
        kind: DimKind,
        #[serde(default)]
        text_override: Option<String>,
    },
    InsertBlock {
        #[serde(default)]
        layer: Option<String>,
        #[serde(default)]
        color: Option<ColorInput>,
        #[serde(default)]
        space: Option<SpaceSelector>,
        block: String,
        position: PointInput,
        #[serde(default)]
        scale: Option<ScaleInput>,
        #[serde(default)]
        rotation_deg: f64,
    },
    Transform {
        target: EntityFilter,
        #[serde(default)]
        space: Option<SpaceSelector>,
        #[serde(default)]
        translate: Option<PointInput>,
        #[serde(default)]
        rotate_deg: Option<RotateSpec>,
        #[serde(default)]
        scale: Option<ScaleSpec>,
        #[serde(default)]
        mirror: Option<MirrorAxis>,
    },
    Copy {
        target: EntityFilter,
        #[serde(default)]
        space: Option<SpaceSelector>,
        #[serde(default)]
        translate: Option<PointInput>,
        #[serde(default)]
        rotate_deg: Option<RotateSpec>,
        #[serde(default)]
        scale: Option<ScaleSpec>,
        #[serde(default)]
        mirror: Option<MirrorAxis>,
        #[serde(default)]
        layer: Option<String>,
    },
    Array {
        target: EntityFilter,
        #[serde(default)]
        space: Option<SpaceSelector>,
        kind: ArraySpec,
    },
    Explode {
        target: EntityFilter,
        #[serde(default)]
        space: Option<SpaceSelector>,
        #[serde(default)]
        keep_original: bool,
    },
    EditText {
        target: EntityFilter,
        #[serde(default)]
        space: Option<SpaceSelector>,
        #[serde(default)]
        value: Option<String>,
        #[serde(default)]
        find: Option<String>,
        #[serde(default)]
        replace: Option<String>,
    },
    SetAttrib {
        target: EntityFilter,
        #[serde(default)]
        space: Option<SpaceSelector>,
        tag: String,
        value: String,
        #[serde(default = "default_true")]
        create_if_missing: bool,
    },
    SetLayer {
        target: EntityFilter,
        #[serde(default)]
        space: Option<SpaceSelector>,
        layer: String,
        #[serde(default = "default_true")]
        create_if_missing: bool,
    },
    Delete {
        target: EntityFilter,
        #[serde(default)]
        space: Option<SpaceSelector>,
    },
    Purge {
        #[serde(default = "default_true")]
        layers: bool,
        #[serde(default = "default_true")]
        blocks: bool,
    },
    SetUnits {
        units: String,
    },
    /// Configure a Paper Space layout with ABNT margins (default A0 1189x841mm, 25/10/10/10mm), border frame, carimbo, and 1:N scaled Viewport.
    ConfigureLayout {
        #[serde(default)]
        layout_name: Option<String>,
        #[serde(default)]
        paper: Option<String>,
        #[serde(default)]
        orientation: Option<String>,
        #[serde(default)]
        margin_left_mm: Option<f64>,
        #[serde(default)]
        margin_top_mm: Option<f64>,
        #[serde(default)]
        margin_right_mm: Option<f64>,
        #[serde(default)]
        margin_bottom_mm: Option<f64>,
        #[serde(default)]
        scale: Option<String>,
        #[serde(default)]
        project: Option<String>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        author: Option<String>,
        #[serde(default)]
        sheet: Option<String>,
        #[serde(default)]
        date: Option<String>,
        #[serde(default = "default_true")]
        draw_frame: bool,
        #[serde(default = "default_true")]
        draw_title_block: bool,
        #[serde(default = "default_true")]
        create_viewport: bool,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct MeasuredAreaLabel {
    pub handle: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_handle: Option<String>,
    pub layer: String,
    pub gross_area: f64,
    pub excluded_area: f64,
    pub net_area: f64,
    pub perimeter: f64,
    pub unit: &'static str,
    pub text: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ApplyOpsSummary {
    pub ops_applied: usize,
    pub layers_created: usize,
    pub blocks_created: usize,
    pub entities_added: usize,
    pub entities_modified: usize,
    pub entities_deleted: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub entities_exploded: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub layers_purged: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub blocks_purged: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub entities_on_layer_0: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub measured_labels: Vec<MeasuredAreaLabel>,
    pub created_handles: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

fn is_zero(v: &usize) -> bool {
    *v == 0
}

fn ensure_layer_exists(
    doc: &mut CadDocument,
    name: &str,
    summary: &mut ApplyOpsSummary,
) -> Result<(), CadxError> {
    if name.trim().is_empty() {
        return Err(CadxError::InvalidOperation(
            "layer name cannot be empty".to_string(),
        ));
    }
    if !doc.layers.contains(name) {
        let mut layer = Layer::new(name);
        layer.handle = doc.allocate_handle();
        doc.layers
            .add(layer)
            .map_err(|e| CadxError::InvalidOperation(e.to_string()))?;
        summary.layers_created += 1;
    }
    Ok(())
}

fn ensure_linetype_exists(doc: &mut CadDocument, name: &str) -> Result<String, CadxError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("BYLAYER") {
        return Ok("ByLayer".to_string());
    }
    if trimmed.eq_ignore_ascii_case("BYBLOCK") {
        return Ok("ByBlock".to_string());
    }
    if !doc.line_types.contains(trimmed) {
        let mut lt = LineType::new(trimmed);
        lt.handle = doc.allocate_handle();
        match trimmed.to_ascii_uppercase().as_str() {
            "DASHED" => {
                lt.description = "Dashed __ __ __".to_string();
                lt.elements = vec![LineTypeElement::dash(12.7), LineTypeElement::space(6.35)];
                lt.pattern_length = 19.05;
            }
            "HIDDEN" => {
                lt.description = "Hidden _ _ _".to_string();
                lt.elements = vec![LineTypeElement::dash(6.35), LineTypeElement::space(3.175)];
                lt.pattern_length = 9.525;
            }
            "CENTER" => {
                lt.description = "Center ____ _ ____".to_string();
                lt.elements = vec![
                    LineTypeElement::dash(31.75),
                    LineTypeElement::space(6.35),
                    LineTypeElement::dash(6.35),
                    LineTypeElement::space(6.35),
                ];
                lt.pattern_length = 50.8;
            }
            "DOTTED" | "DOT" => {
                lt.description = "Dotted . . .".to_string();
                lt.elements = vec![LineTypeElement::dot(), LineTypeElement::space(6.35)];
                lt.pattern_length = 6.35;
            }
            _ => {}
        }
        doc.line_types
            .add(lt)
            .map_err(|e| CadxError::InvalidOperation(e.to_string()))?;
    }
    Ok(trimmed.to_string())
}

struct StyleRef<'a> {
    layer: Option<&'a str>,
    color: Option<&'a ColorInput>,
    line_weight: Option<&'a LineWeightInput>,
    line_type: Option<&'a str>,
    transparency: Option<f64>,
}

fn build_common(
    doc: &mut CadDocument,
    style: StyleRef<'_>,
    summary: &mut ApplyOpsSummary,
) -> Result<EntityCommon, CadxError> {
    let mut common = EntityCommon::new();
    if let Some(layer_name) = style.layer {
        ensure_layer_exists(doc, layer_name, summary)?;
        common.layer = layer_name.to_string();
    }
    if let Some(c) = style.color {
        common.color = c.to_color()?;
    }
    if let Some(lw) = style.line_weight {
        common.line_weight = lw.to_line_weight()?;
    }
    if let Some(lt) = style.line_type {
        common.linetype = ensure_linetype_exists(doc, lt)?;
    }
    if let Some(tr) = style.transparency {
        common.transparency = parse_transparency(tr)?;
    }
    Ok(common)
}

fn add_entity_in_space(
    doc: &mut CadDocument,
    ent: EntityType,
    space: Option<&SpaceSelector>,
) -> Result<Handle, CadxError> {
    match space {
        None | Some(SpaceSelector::Model) => doc
            .add_entity(ent)
            .map_err(|e| CadxError::InvalidOperation(e.to_string())),
        Some(SpaceSelector::Paper) => doc
            .add_paper_space_entity(ent)
            .map_err(|e| CadxError::InvalidOperation(e.to_string())),
        Some(SpaceSelector::Layout(name)) => doc
            .add_entity_to_layout(ent, name)
            .map_err(|e| CadxError::InvalidOperation(e.to_string())),
        Some(SpaceSelector::All) => Err(CadxError::InvalidOperation(
            "cannot add a new entity to space='all'; specify model, paper, or layout:<name>"
                .to_string(),
        )),
    }
}

fn build_geometry_entity(
    doc: &mut CadDocument,
    op: &CadOp,
    summary: &mut ApplyOpsSummary,
) -> Result<EntityType, CadxError> {
    match op {
        CadOp::AddLine {
            layer,
            color,
            line_weight,
            line_type,
            transparency,
            start,
            end,
            ..
        } => {
            let s = start.into_vec3()?;
            let e = end.into_vec3()?;
            let mut line = Line::from_points(s, e);
            line.common = build_common(
                doc,
                StyleRef {
                    layer: layer.as_deref(),
                    color: color.as_ref(),
                    line_weight: line_weight.as_ref(),
                    line_type: line_type.as_deref(),
                    transparency: *transparency,
                },
                summary,
            )?;
            Ok(EntityType::Line(line))
        }
        CadOp::AddPolyline {
            layer,
            color,
            line_weight,
            line_type,
            transparency,
            points,
            closed,
            ..
        } => {
            if points.len() < 2 {
                return Err(CadxError::InvalidOperation(
                    "add_polyline requires at least 2 points".to_string(),
                ));
            }
            let mut poly = LwPolyline::new();
            for p in points {
                poly.add_vertex(p.into_vertex()?);
            }
            if *closed {
                poly.close();
            }
            poly.common = build_common(
                doc,
                StyleRef {
                    layer: layer.as_deref(),
                    color: color.as_ref(),
                    line_weight: line_weight.as_ref(),
                    line_type: line_type.as_deref(),
                    transparency: *transparency,
                },
                summary,
            )?;
            Ok(EntityType::LwPolyline(poly))
        }
        CadOp::AddRect {
            layer,
            color,
            line_weight,
            line_type,
            transparency,
            origin,
            width,
            height,
            rotation_deg,
            ..
        } => {
            if !width.is_finite() || !height.is_finite() || *width <= 0.0 || *height <= 0.0 {
                return Err(CadxError::InvalidOperation(
                    "add_rect width and height must be positive finite numbers".to_string(),
                ));
            }
            let o = origin.into_vec2()?;
            let rot = rotation_deg.to_radians();
            let (sin_r, cos_r) = rot.sin_cos();
            let corners = [
                (0.0, 0.0),
                (*width, 0.0),
                (*width, *height),
                (0.0, *height),
            ];
            let mut poly = LwPolyline::new();
            for (dx, dy) in corners {
                let x = o.x + dx * cos_r - dy * sin_r;
                let y = o.y + dx * sin_r + dy * cos_r;
                poly.add_point(Vector2::new(x, y));
            }
            poly.close();
            poly.common = build_common(
                doc,
                StyleRef {
                    layer: layer.as_deref(),
                    color: color.as_ref(),
                    line_weight: line_weight.as_ref(),
                    line_type: line_type.as_deref(),
                    transparency: *transparency,
                },
                summary,
            )?;
            Ok(EntityType::LwPolyline(poly))
        }
        CadOp::AddCircle {
            layer,
            color,
            line_weight,
            line_type,
            transparency,
            center,
            radius,
            ..
        } => {
            if !radius.is_finite() || *radius <= 0.0 {
                return Err(CadxError::InvalidOperation(
                    "add_circle radius must be positive".to_string(),
                ));
            }
            let c = center.into_vec3()?;
            let mut circle = Circle::from_center_radius(c, *radius);
            circle.common = build_common(
                doc,
                StyleRef {
                    layer: layer.as_deref(),
                    color: color.as_ref(),
                    line_weight: line_weight.as_ref(),
                    line_type: line_type.as_deref(),
                    transparency: *transparency,
                },
                summary,
            )?;
            Ok(EntityType::Circle(circle))
        }
        CadOp::AddArc {
            layer,
            color,
            line_weight,
            line_type,
            transparency,
            center,
            radius,
            start_deg,
            end_deg,
            ..
        } => {
            if !radius.is_finite() || *radius <= 0.0 {
                return Err(CadxError::InvalidOperation(
                    "add_arc radius must be positive".to_string(),
                ));
            }
            if !start_deg.is_finite() || !end_deg.is_finite() {
                return Err(CadxError::InvalidOperation(
                    "add_arc angles must be finite numbers".to_string(),
                ));
            }
            let c = center.into_vec3()?;
            let mut arc = Arc::from_center_radius_angles(
                c,
                *radius,
                start_deg.to_radians(),
                end_deg.to_radians(),
            );
            arc.common = build_common(
                doc,
                StyleRef {
                    layer: layer.as_deref(),
                    color: color.as_ref(),
                    line_weight: line_weight.as_ref(),
                    line_type: line_type.as_deref(),
                    transparency: *transparency,
                },
                summary,
            )?;
            Ok(EntityType::Arc(arc))
        }
        CadOp::AddText {
            layer,
            color,
            position,
            value,
            height,
            rotation_deg,
            ..
        } => {
            if !height.is_finite() || *height <= 0.0 {
                return Err(CadxError::InvalidOperation(
                    "add_text height must be positive".to_string(),
                ));
            }
            let mut txt = Text::new();
            txt.common = build_common(
                doc,
                StyleRef {
                    layer: layer.as_deref(),
                    color: color.as_ref(),
                    line_weight: None,
                    line_type: None,
                    transparency: None,
                },
                summary,
            )?;
            txt.value = value.clone();
            txt.insertion_point = position.into_vec3()?;
            txt.height = *height;
            txt.rotation = rotation_deg.to_radians();
            Ok(EntityType::Text(txt))
        }
        CadOp::AddMtext {
            layer,
            color,
            position,
            value,
            height,
            width,
            rotation_deg,
            attachment,
            background_mask,
            background_color,
            background_scale,
            text_frame,
            ..
        } => {
            if !height.is_finite() || *height <= 0.0 {
                return Err(CadxError::InvalidOperation(
                    "add_mtext height must be positive".to_string(),
                ));
            }
            let mut mtxt = MText::new();
            mtxt.common = build_common(
                doc,
                StyleRef {
                    layer: layer.as_deref(),
                    color: color.as_ref(),
                    line_weight: None,
                    line_type: None,
                    transparency: None,
                },
                summary,
            )?;
            mtxt.value = value.clone();
            mtxt.insertion_point = position.into_vec3()?;
            mtxt.height = *height;
            mtxt.rotation = rotation_deg.to_radians();
            if let Some(w) = width {
                if !w.is_finite() || *w < 0.0 {
                    return Err(CadxError::InvalidOperation(
                        "add_mtext width must be non-negative".to_string(),
                    ));
                }
                mtxt.rectangle_width = *w;
            }
            if let Some(att) = attachment {
                mtxt.attachment_point = parse_attachment_point(att)?;
            }
            if *background_mask || *text_frame || background_color.is_some() {
                let mut flags = if *background_mask || background_color.is_some() {
                    0x01
                } else {
                    0
                };
                if background_color.is_none() && *background_mask {
                    flags |= 0x02;
                }
                if *text_frame {
                    flags |= 0x10;
                }
                mtxt.background_fill_flags = flags;
                if let Some(sc) = background_scale {
                    if sc.is_finite() && *sc >= 1.0 {
                        mtxt.background_scale = *sc;
                    }
                }
                if let Some(ref bgc) = background_color {
                    mtxt.background_color = bgc.to_color()?;
                }
            }
            Ok(EntityType::MText(Box::new(mtxt)))
        }
        CadOp::AddHatch {
            layer,
            color,
            transparency,
            points,
            holes,
            pattern,
            scale,
            angle_deg,
            ..
        } => {
            if points.len() < 3 {
                return Err(CadxError::InvalidOperation(
                    "add_hatch requires at least 3 boundary points".to_string(),
                ));
            }
            if !scale.is_finite() || *scale <= 0.0 || !angle_deg.is_finite() {
                return Err(CadxError::InvalidOperation(
                    "add_hatch scale must be positive and angle_deg finite".to_string(),
                ));
            }
            let mut poly_edge = PolylineEdge::new(Vec::new(), true);
            for pt in points {
                let (x, y, bulge) = pt.into_xy_bulge()?;
                poly_edge.add_vertex(Vector2::new(x, y), bulge);
            }
            let mut boundary = BoundaryPath::external();
            boundary.add_edge(BoundaryEdge::Polyline(poly_edge));

            let pat_name = pattern.as_deref().unwrap_or("SOLID").trim();
            let mut hatch = if pat_name.eq_ignore_ascii_case("SOLID") || pat_name.is_empty() {
                Hatch::solid()
            } else {
                Hatch::with_pattern(HatchPattern::new(pat_name))
                    .with_pattern_scale(*scale)
                    .with_pattern_angle(angle_deg.to_radians())
            };
            hatch.add_path(boundary);
            for hole in holes {
                if hole.len() < 3 {
                    return Err(CadxError::InvalidOperation(
                        "each hatch hole requires at least 3 points".to_string(),
                    ));
                }
                let mut hole_edge = PolylineEdge::new(Vec::new(), true);
                for pt in hole {
                    let (x, y, bulge) = pt.into_xy_bulge()?;
                    hole_edge.add_vertex(Vector2::new(x, y), bulge);
                }
                let mut hole_path = BoundaryPath::new();
                hole_path.add_edge(BoundaryEdge::Polyline(hole_edge));
                hatch.add_path(hole_path);
            }
            hatch.common = build_common(
                doc,
                StyleRef {
                    layer: layer.as_deref(),
                    color: color.as_ref(),
                    line_weight: None,
                    line_type: None,
                    transparency: *transparency,
                },
                summary,
            )?;
            Ok(EntityType::Hatch(Box::new(hatch)))
        }
        CadOp::AddSpline {
            layer,
            color,
            line_weight,
            line_type,
            transparency,
            control_points,
            degree,
            closed,
            ..
        } => {
            if control_points.len() < 2 {
                return Err(CadxError::InvalidOperation(
                    "add_spline requires at least 2 control_points".to_string(),
                ));
            }
            let pts: Vec<Vector3> = control_points
                .iter()
                .map(|p| p.into_vec3())
                .collect::<Result<_, _>>()?;
            let eff_deg = (*degree).clamp(1, (pts.len() as i32) - 1);
            let mut spline = Spline::from_control_points(eff_deg, pts);
            spline.flags.closed = *closed;
            spline.common = build_common(
                doc,
                StyleRef {
                    layer: layer.as_deref(),
                    color: color.as_ref(),
                    line_weight: line_weight.as_ref(),
                    line_type: line_type.as_deref(),
                    transparency: *transparency,
                },
                summary,
            )?;
            Ok(EntityType::Spline(spline))
        }
        CadOp::AddEllipse {
            layer,
            color,
            line_weight,
            line_type,
            transparency,
            center,
            major_axis,
            minor_ratio,
            start_deg,
            end_deg,
            ..
        } => {
            if !minor_ratio.is_finite() || *minor_ratio <= 0.0 || *minor_ratio > 1.0 {
                return Err(CadxError::InvalidOperation(
                    "add_ellipse minor_ratio must be in (0, 1]".to_string(),
                ));
            }
            let ctr = center.into_vec3()?;
            let maj = major_axis.into_vec3()?;
            if maj.length() <= 1e-12 {
                return Err(CadxError::InvalidOperation(
                    "add_ellipse major_axis length must be positive".to_string(),
                ));
            }
            let mut ell = Ellipse::from_center_axes(ctr, maj, *minor_ratio);
            ell.start_parameter = start_deg.to_radians();
            ell.end_parameter = end_deg.to_radians();
            ell.common = build_common(
                doc,
                StyleRef {
                    layer: layer.as_deref(),
                    color: color.as_ref(),
                    line_weight: line_weight.as_ref(),
                    line_type: line_type.as_deref(),
                    transparency: *transparency,
                },
                summary,
            )?;
            Ok(EntityType::Ellipse(ell))
        }
        CadOp::AddDimension {
            layer,
            color,
            start,
            end,
            offset,
            kind,
            text_override,
            ..
        } => {
            let p1 = start.into_vec3()?;
            let p2 = end.into_vec3()?;
            let common = build_common(
                doc,
                StyleRef {
                    layer: layer.as_deref(),
                    color: color.as_ref(),
                    line_weight: None,
                    line_type: None,
                    transparency: None,
                },
                summary,
            )?;
            let mut dim = match kind {
                DimKind::Aligned => {
                    let mut d = DimensionAligned::new(p1, p2);
                    d.set_offset(*offset);
                    d.base.common = common;
                    d.base.definition_point = d.definition_point;
                    let dir = p2 - p1;
                    let perp = if dir.length() > 1e-12 {
                        Vector3::new(-dir.y, dir.x, 0.0).normalize()
                    } else {
                        Vector3::new(0.0, 1.0, 0.0)
                    };
                    d.base.text_middle_point = Vector3::new(
                        0.5 * (p1.x + p2.x) + perp.x * offset,
                        0.5 * (p1.y + p2.y) + perp.y * offset,
                        0.0,
                    );
                    if let Some(ref txt) = text_override {
                        d.base.text = txt.clone();
                        d.base.user_text = Some(txt.clone());
                    }
                    Dimension::Aligned(d)
                }
                DimKind::Horizontal => {
                    let mut d = DimensionLinear::horizontal(p1, p2);
                    let y_dim = if *offset < 0.0 {
                        p1.y.min(p2.y) + *offset
                    } else {
                        p1.y.max(p2.y) + *offset
                    };
                    d.definition_point = Vector3::new(p2.x, y_dim, 0.0);
                    d.base.common = common;
                    d.base.definition_point = d.definition_point;
                    d.base.text_middle_point = Vector3::new(0.5 * (p1.x + p2.x), y_dim, 0.0);
                    if let Some(ref txt) = text_override {
                        d.base.text = txt.clone();
                        d.base.user_text = Some(txt.clone());
                    }
                    Dimension::Linear(d)
                }
                DimKind::Vertical => {
                    let mut d = DimensionLinear::vertical(p1, p2);
                    // Negative offset places vertical dimension left (-X); positive goes right (+X).
                    let x_dim = if *offset < 0.0 {
                        p1.x.min(p2.x) + *offset
                    } else {
                        p1.x.max(p2.x) + *offset
                    };
                    d.definition_point = Vector3::new(x_dim, p2.y, 0.0);
                    d.base.common = common;
                    d.base.definition_point = d.definition_point;
                    d.base.text_middle_point = Vector3::new(x_dim, 0.5 * (p1.y + p2.y), 0.0);
                    if let Some(ref txt) = text_override {
                        d.base.text = txt.clone();
                        d.base.user_text = Some(txt.clone());
                    }
                    Dimension::Linear(d)
                }
            };
            let _ = &mut dim;
            Ok(EntityType::Dimension(Box::new(dim)))
        }
        CadOp::InsertBlock {
            layer,
            color,
            block,
            position,
            scale,
            rotation_deg,
            ..
        } => {
            if !doc.block_records.contains(block) {
                return Err(CadxError::BlockNotFound(block.clone()));
            }
            let pos = position.into_vec3()?;
            let mut ins = Insert::new(block, pos);
            ins.common = build_common(
                doc,
                StyleRef {
                    layer: layer.as_deref(),
                    color: color.as_ref(),
                    line_weight: None,
                    line_type: None,
                    transparency: None,
                },
                summary,
            )?;
            if let Some(s) = scale {
                let sv = s.into_vec3()?;
                ins.set_x_scale(sv.x);
                ins.set_y_scale(sv.y);
                ins.set_z_scale(sv.z);
            }
            ins.rotation = rotation_deg.to_radians();
            Ok(EntityType::Insert(ins))
        }
        _ => Err(CadxError::InvalidOperation(
            "operation cannot be nested inside create_block".to_string(),
        )),
    }
}

fn op_space(op: &CadOp) -> Option<&SpaceSelector> {
    match op {
        CadOp::AddLine { space, .. }
        | CadOp::AddPolyline { space, .. }
        | CadOp::AddRect { space, .. }
        | CadOp::AddCircle { space, .. }
        | CadOp::AddArc { space, .. }
        | CadOp::AddText { space, .. }
        | CadOp::AddMtext { space, .. }
        | CadOp::AddAreaLabel { space, .. }
        | CadOp::AddHatch { space, .. }
        | CadOp::AddSpline { space, .. }
        | CadOp::AddEllipse { space, .. }
        | CadOp::AddDimension { space, .. }
        | CadOp::InsertBlock { space, .. } => space.as_ref(),
        _ => None,
    }
}

fn op_layer(op: &CadOp) -> Option<&str> {
    match op {
        CadOp::AddLine { layer, .. }
        | CadOp::AddPolyline { layer, .. }
        | CadOp::AddRect { layer, .. }
        | CadOp::AddCircle { layer, .. }
        | CadOp::AddArc { layer, .. }
        | CadOp::AddText { layer, .. }
        | CadOp::AddMtext { layer, .. }
        | CadOp::AddAreaLabel { layer, .. }
        | CadOp::AddHatch { layer, .. }
        | CadOp::AddSpline { layer, .. }
        | CadOp::AddEllipse { layer, .. }
        | CadOp::AddDimension { layer, .. }
        | CadOp::InsertBlock { layer, .. } => layer.as_deref(),
        _ => None,
    }
}

fn collect_matching_handles_in_space(
    doc: &CadDocument,
    filter: &EntityFilter,
    space: Option<&SpaceSelector>,
) -> Result<Vec<Handle>, CadxError> {
    filter.validate()?;
    let sel = space.cloned().unwrap_or(SpaceSelector::Model);
    let entities = collect_space_entities(doc, &sel)?;
    Ok(entities
        .into_iter()
        .filter(|e| matches_filter(doc, e, filter))
        .map(|e| e.common().handle)
        .collect())
}

fn apply_entity_transform(
    ent: &mut EntityType,
    offset: Option<Vector3>,
    rot_params: Option<(f64, Vector3)>,
    scale_params: Option<(Vector3, Vector3)>,
    mirror: Option<MirrorAxis>,
) {
    if let Some((sv, origin)) = scale_params {
        ent.apply_scaling_with_origin(sv, origin);
    }
    if let Some((rad, origin)) = rot_params {
        ent.rotate(origin, rad);
    }
    if let Some(axis) = mirror {
        let plane = match axis {
            MirrorAxis::X => MirrorPlane::YZ {
                point: Vector3::zero(),
            },
            MirrorAxis::Y => MirrorPlane::ZX {
                point: Vector3::zero(),
            },
            MirrorAxis::Z => MirrorPlane::XY {
                point: Vector3::zero(),
            },
        };
        ent.mirror3d(plane);
    }
    if let Some(delta) = offset {
        ent.translate(delta);
    }
}

struct TransformParams {
    offset: Option<Vector3>,
    rotation: Option<(f64, Vector3)>,
    scale: Option<(Vector3, Vector3)>,
}

fn parse_transform_params(
    translate: Option<PointInput>,
    rotate_deg: Option<&RotateSpec>,
    scale: Option<&ScaleSpec>,
) -> Result<TransformParams, CadxError> {
    let offset = translate.map(|p| p.into_vec3()).transpose()?;
    let rotation = match rotate_deg {
        Some(r) => {
            if !r.angle.is_finite() {
                return Err(CadxError::InvalidOperation(
                    "rotation angle must be finite".to_string(),
                ));
            }
            let origin = r
                .origin
                .map(|p| p.into_vec3())
                .transpose()?
                .unwrap_or_else(Vector3::zero);
            Some((r.angle * PI / 180.0, origin))
        }
        None => None,
    };
    let scale = match scale {
        Some(s) => {
            let factor = s.factor.into_vec3()?;
            let origin = s
                .origin
                .map(|p| p.into_vec3())
                .transpose()?
                .unwrap_or_else(Vector3::zero);
            Some((factor, origin))
        }
        None => None,
    };
    Ok(TransformParams {
        offset,
        rotation,
        scale,
    })
}

/// Apply a deterministic sequence of CAD operations to a `CadDocument` in memory.
pub fn apply_ops(doc: &mut CadDocument, ops: &[CadOp]) -> Result<ApplyOpsSummary, CadxError> {
    apply_ops_with_options(doc, ops, false)
}

/// Apply CAD operations with optional strict semantic-layer enforcement (`require_layers`).
pub fn apply_ops_with_options(
    doc: &mut CadDocument,
    ops: &[CadOp],
    require_layers: bool,
) -> Result<ApplyOpsSummary, CadxError> {
    let mut summary = ApplyOpsSummary::default();
    let mut added_lines: Vec<([f64; 2], f64)> = Vec::new();
    let mut added_text_pts: Vec<[f64; 2]> = Vec::new();

    for op in ops {
        match op {
            CadOp::CreateLayer {
                name,
                color,
                line_weight,
                line_type,
                transparency,
                frozen,
                locked,
                off,
            } => {
                if name.trim().is_empty() {
                    return Err(CadxError::InvalidOperation(
                        "layer name cannot be empty".to_string(),
                    ));
                }
                let lt_resolved = line_type
                    .as_deref()
                    .map(|lt| ensure_linetype_exists(doc, lt))
                    .transpose()?;
                let lw_val = line_weight
                    .as_ref()
                    .map(|w| w.to_line_weight())
                    .transpose()?;
                let tr_val = transparency.map(parse_transparency).transpose()?;
                let c_val = color.as_ref().map(|c| c.to_color()).transpose()?;

                if let Some(existing) = doc.layers.get_mut(name) {
                    if let Some(c) = c_val {
                        existing.color = c;
                    }
                    if let Some(lw) = lw_val {
                        existing.line_weight = lw;
                    }
                    if let Some(lt) = lt_resolved {
                        existing.line_type = lt;
                    }
                    if let Some(tr) = tr_val {
                        existing.transparency = tr;
                    }
                    existing.flags.frozen = *frozen;
                    existing.flags.locked = *locked;
                    existing.flags.off = *off;
                } else {
                    let mut layer = Layer::new(name);
                    if let Some(c) = c_val {
                        layer.color = c;
                    }
                    if let Some(lw) = lw_val {
                        layer.line_weight = lw;
                    }
                    if let Some(lt) = lt_resolved {
                        layer.line_type = lt;
                    }
                    if let Some(tr) = tr_val {
                        layer.transparency = tr;
                    }
                    layer.flags.frozen = *frozen;
                    layer.flags.locked = *locked;
                    layer.flags.off = *off;
                    layer.handle = doc.allocate_handle();
                    doc.layers
                        .add(layer)
                        .map_err(|e| CadxError::InvalidOperation(e.to_string()))?;
                    summary.layers_created += 1;
                }
            }
            CadOp::EditLayer {
                name,
                color,
                line_weight,
                line_type,
                transparency,
                frozen,
                locked,
                off,
            } => {
                let c_val = color.as_ref().map(|c| c.to_color()).transpose()?;
                let lw_val = line_weight
                    .as_ref()
                    .map(|w| w.to_line_weight())
                    .transpose()?;
                let lt_resolved = line_type
                    .as_deref()
                    .map(|lt| ensure_linetype_exists(doc, lt))
                    .transpose()?;
                let tr_val = transparency.map(parse_transparency).transpose()?;

                let layer = doc
                    .layers
                    .get_mut(name)
                    .ok_or_else(|| CadxError::LayerNotFound(name.clone()))?;
                if let Some(c) = c_val {
                    layer.color = c;
                }
                if let Some(lw) = lw_val {
                    layer.line_weight = lw;
                }
                if let Some(lt) = lt_resolved {
                    layer.line_type = lt;
                }
                if let Some(tr) = tr_val {
                    layer.transparency = tr;
                }
                if let Some(f) = frozen {
                    layer.flags.frozen = *f;
                }
                if let Some(l) = locked {
                    layer.flags.locked = *l;
                }
                if let Some(o) = off {
                    layer.flags.off = *o;
                }
            }
            CadOp::RenameLayer { from, to } => {
                if to.trim().is_empty() {
                    return Err(CadxError::InvalidOperation(
                        "target layer name cannot be empty".to_string(),
                    ));
                }
                if !doc.layers.contains(from) {
                    return Err(CadxError::LayerNotFound(from.clone()));
                }
                doc.layers
                    .rename(from, to)
                    .map_err(|e| CadxError::InvalidOperation(e.to_string()))?;
                for ent in doc.entities_mut() {
                    if ent.common().layer.eq_ignore_ascii_case(from) {
                        ent.common_mut().layer = to.clone();
                        summary.entities_modified += 1;
                    }
                }
            }
            CadOp::RenameBlock { from, to } => {
                let trimmed = to.trim();
                if trimmed.is_empty() || trimmed.starts_with('*') {
                    return Err(CadxError::InvalidOperation(format!(
                        "invalid target block name '{to}'"
                    )));
                }
                if !doc.block_records.contains(from) {
                    return Err(CadxError::BlockNotFound(from.clone()));
                }
                doc.block_records
                    .rename(from, trimmed)
                    .map_err(|e| CadxError::InvalidOperation(e.to_string()))?;
                for ent in doc.entities_mut() {
                    if let EntityType::Insert(ins) = ent {
                        if ins.block_name.eq_ignore_ascii_case(from) {
                            ins.block_name = trimmed.to_string();
                            summary.entities_modified += 1;
                        }
                    }
                }
            }
            CadOp::AddLayout { name } => {
                if name.trim().is_empty() {
                    return Err(CadxError::InvalidOperation(
                        "layout name cannot be empty".to_string(),
                    ));
                }
                doc.add_layout(name)
                    .map_err(|e| CadxError::InvalidOperation(e.to_string()))?;
            }
            CadOp::CreateBlock {
                name,
                base_point,
                entities,
            } => {
                let trimmed = name.trim();
                if trimmed.is_empty() || trimmed.starts_with('*') {
                    return Err(CadxError::InvalidOperation(format!(
                        "invalid block name '{name}'"
                    )));
                }
                if doc.block_records.contains(trimmed) {
                    return Err(CadxError::InvalidOperation(format!(
                        "block '{trimmed}' already exists"
                    )));
                }
                let mut br = BlockRecord::new(trimmed);
                let br_handle = doc.allocate_handle();
                br.handle = br_handle;
                br.block_entity_handle = doc.allocate_handle();
                br.block_end_handle = doc.allocate_handle();
                if let Some(bp) = base_point {
                    br.base_point = bp.into_vec3()?;
                }
                doc.block_records
                    .add(br)
                    .map_err(|e| CadxError::InvalidOperation(e.to_string()))?;
                summary.blocks_created += 1;

                for child_op in entities {
                    let mut ent = build_geometry_entity(doc, child_op, &mut summary)?;
                    ent.common_mut().owner_handle = br_handle;
                    let h = doc
                        .add_entity(ent)
                        .map_err(|e| CadxError::InvalidOperation(e.to_string()))?;
                    summary.entities_added += 1;
                    summary.created_handles.push(format_handle(h));
                }
            }
            CadOp::AddLine { .. }
            | CadOp::AddPolyline { .. }
            | CadOp::AddRect { .. }
            | CadOp::AddCircle { .. }
            | CadOp::AddArc { .. }
            | CadOp::AddText { .. }
            | CadOp::AddMtext { .. }
            | CadOp::AddHatch { .. }
            | CadOp::AddSpline { .. }
            | CadOp::AddEllipse { .. }
            | CadOp::AddDimension { .. }
            | CadOp::InsertBlock { .. } => {
                let is_layer_zero = match op_layer(op).map(str::trim) {
                    None | Some("") => true,
                    Some(l) if l.eq_ignore_ascii_case("0") => true,
                    _ => false,
                };
                if is_layer_zero {
                    if require_layers {
                        return Err(CadxError::InvalidOperation(
                            "require_layers=true: every entity must specify a semantic layer (e.g., PISO, PAREDES, VEGETACAO, COTAS, TEXTO, PERIMETRO), not layer '0'".to_string(),
                        ));
                    }
                    summary.entities_on_layer_0 += 1;
                }
                match op {
                    CadOp::AddLine { start, end, .. } => {
                        if let (Ok(s), Ok(e)) = (start.into_vec3(), end.into_vec3()) {
                            let len = ((e.x - s.x).powi(2) + (e.y - s.y).powi(2)).sqrt();
                            if len > 1e-6 {
                                added_lines.push(([0.5 * (s.x + e.x), 0.5 * (s.y + e.y)], len));
                            }
                        }
                    }
                    CadOp::AddText { position, .. } | CadOp::AddMtext { position, .. } => {
                        if let Ok(p) = position.into_vec3() {
                            added_text_pts.push([p.x, p.y]);
                        }
                    }
                    _ => {}
                }
                let space = op_space(op);
                let ent = build_geometry_entity(doc, op, &mut summary)?;
                let h = add_entity_in_space(doc, ent, space)?;
                summary.entities_added += 1;
                summary.created_handles.push(format_handle(h));
            }
            CadOp::AddAreaLabel {
                target_handle,
                target_layer,
                points,
                exclude_layers,
                exclude_handles,
                prefix,
                unit,
                decimals,
                include_perimeter,
                position,
                layer,
                color,
                space,
                height,
                rotation_deg,
                attachment,
                background_mask,
                text_frame,
            } => {
                if !height.is_finite() || *height <= 0.0 {
                    return Err(CadxError::InvalidOperation(
                        "add_area_label height must be finite and positive".to_string(),
                    ));
                }
                if !rotation_deg.is_finite() {
                    return Err(CadxError::InvalidOperation(
                        "add_area_label rotation_deg must be finite".to_string(),
                    ));
                }

                let target_space = space.clone().unwrap_or(SpaceSelector::Model);
                let (source_handle, perimeter_raw, gross_raw, excluded_raw, net_raw, default_pt) =
                    if let Some(ref poly_pts) = points {
                        if poly_pts.len() < 3 {
                            return Err(CadxError::InvalidOperation(
                                "add_area_label points requires at least 3 vertices".to_string(),
                            ));
                        }
                        let mut ring_2d = Vec::with_capacity(poly_pts.len());
                        for p in poly_pts {
                            let (x, y, _) = p.into_xy_bulge()?;
                            ring_2d.push([x, y]);
                        }
                        let ccw = ensure_ccw(&ring_2d);
                        let perim = ring_perimeter(&ccw);
                        let exclude_rings = if exclude_layers.is_empty() && exclude_handles.is_empty() {
                            Vec::new()
                        } else {
                            collect_exclusion_rings(
                                doc,
                                &target_space,
                                exclude_layers,
                                exclude_handles,
                                "",
                            )?
                        };
                        let (g, _shapes, n, ex, lbl_pt) =
                            measure_ring_with_exclusions(&ccw, &exclude_rings, perim);
                        (None, perim, g, ex, n, lbl_pt)
                    } else {
                        let analysis = analyze_parcel(
                            doc,
                            &target_space,
                            target_handle.as_deref(),
                            target_layer.as_deref(),
                            exclude_layers,
                            exclude_handles,
                        )?;
                        (
                            Some(analysis.boundary_handle),
                            analysis.perimeter,
                            analysis.gross_area,
                            analysis.excluded_area,
                            analysis.net_area,
                            analysis.label_point,
                        )
                    };

                let doc_unit = unit_from_code(doc.header.insertion_units);
                let (out_unit_sym, gross_conv, ex_conv, net_conv, perim_conv) =
                    if let Some(ref u_str) = unit {
                        let target_u = parse_unit(u_str).ok_or_else(|| {
                            CadxError::InvalidOperation(format!("unknown target unit '{u_str}'"))
                        })?;
                        let ga = convert_area(gross_raw, doc_unit.code, target_u.code)
                            .unwrap_or(gross_raw);
                        let ea = convert_area(excluded_raw, doc_unit.code, target_u.code)
                            .unwrap_or(excluded_raw);
                        let na =
                            convert_area(net_raw, doc_unit.code, target_u.code).unwrap_or(net_raw);
                        let pr = convert_length(perimeter_raw, doc_unit.code, target_u.code)
                            .unwrap_or(perimeter_raw);
                        (target_u.symbol, ga, ea, na, pr)
                    } else {
                        (
                            doc_unit.symbol,
                            gross_raw,
                            excluded_raw,
                            net_raw,
                            perimeter_raw,
                        )
                    };

                let dec = decimals.unwrap_or(2).min(6);
                let area_unit_str = if out_unit_str_is_unitless(out_unit_sym) {
                    "u^2".to_string()
                } else {
                    format!("{out_unit_sym}²")
                };
                let mut text_parts = Vec::new();
                if let Some(ref pfx) = prefix {
                    let t = pfx.trim().replace('\n', r"\P");
                    if !t.is_empty() {
                        text_parts.push(t);
                    }
                }
                text_parts.push(format!("{net_conv:.dec$} {area_unit_str}"));
                if *include_perimeter {
                    text_parts.push(format!("Perímetro: {perim_conv:.dec$} {out_unit_sym}"));
                }
                let formatted_text = text_parts.join(r"\P");

                let lbl_layer = match layer.as_deref().map(str::trim) {
                    Some(l) if !l.is_empty() && !l.eq_ignore_ascii_case("0") => l.to_string(),
                    Some(_) if require_layers => {
                        return Err(CadxError::InvalidOperation(
                            "require_layers=true: add_area_label cannot target layer '0'".to_string(),
                        ));
                    }
                    _ => "TEXTO_AREAS".to_string(),
                };

                let pos_vec = match position {
                    Some(p) => p.into_vec3()?,
                    None => Vector3::new(default_pt[0], default_pt[1], 0.0),
                };

                let mut mtxt = MText::new();
                mtxt.common = build_common(
                    doc,
                    StyleRef {
                        layer: Some(lbl_layer.as_str()),
                        color: color.as_ref(),
                        line_weight: None,
                        line_type: None,
                        transparency: None,
                    },
                    &mut summary,
                )?;
                mtxt.insertion_point = pos_vec;
                mtxt.value = formatted_text.clone();
                mtxt.height = *height;
                mtxt.rectangle_width = 0.0;
                mtxt.rotation = rotation_deg.to_radians();
                mtxt.attachment_point = parse_attachment_point(
                    attachment.as_deref().unwrap_or("middle_center"),
                )?;
                if *background_mask || *text_frame {
                    let mut flags = if *background_mask { 0x01 | 0x02 } else { 0 };
                    if *text_frame {
                        flags |= 0x10;
                    }
                    mtxt.background_fill_flags = flags;
                    mtxt.background_scale = 1.35;
                }

                let h = add_entity_in_space(doc, EntityType::MText(Box::new(mtxt)), space.as_ref())?;
                let h_str = format_handle(h);
                added_text_pts.push([pos_vec.x, pos_vec.y]);
                summary.entities_added += 1;
                summary.created_handles.push(h_str.clone());
                summary.measured_labels.push(MeasuredAreaLabel {
                    handle: h_str,
                    source_handle,
                    layer: lbl_layer,
                    gross_area: round4(gross_conv),
                    excluded_area: round4(ex_conv),
                    net_area: round4(net_conv),
                    perimeter: round4(perim_conv),
                    unit: out_unit_sym,
                    text: formatted_text,
                });
            }
            CadOp::Transform {
                target,
                space,
                translate,
                rotate_deg,
                scale,
                mirror,
            } => {
                let handles = collect_matching_handles_in_space(doc, target, space.as_ref())?;
                if handles.is_empty() {
                    summary
                        .warnings
                        .push("transform matched 0 entities".to_string());
                }
                let params =
                    parse_transform_params(*translate, rotate_deg.as_ref(), scale.as_ref())?;

                for h in handles {
                    if let Some(ent) = doc.get_entity_mut(h) {
                        apply_entity_transform(
                            ent,
                            params.offset,
                            params.rotation,
                            params.scale,
                            *mirror,
                        );
                        summary.entities_modified += 1;
                    }
                }
            }
            CadOp::Copy {
                target,
                space,
                translate,
                rotate_deg,
                scale,
                mirror,
                layer,
            } => {
                let handles = collect_matching_handles_in_space(doc, target, space.as_ref())?;
                if handles.is_empty() {
                    summary.warnings.push("copy matched 0 entities".to_string());
                }
                if let Some(ref l) = layer {
                    ensure_layer_exists(doc, l, &mut summary)?;
                }
                let params =
                    parse_transform_params(*translate, rotate_deg.as_ref(), scale.as_ref())?;

                for h in handles {
                    if let Some(orig) = doc.get_entity(h).cloned() {
                        let mut cloned = orig;
                        cloned.common_mut().handle = Handle::NULL;
                        if let Some(ref l) = layer {
                            cloned.common_mut().layer = l.clone();
                        }
                        apply_entity_transform(
                            &mut cloned,
                            params.offset,
                            params.rotation,
                            params.scale,
                            *mirror,
                        );
                        let new_h = doc
                            .add_entity(cloned)
                            .map_err(|e| CadxError::InvalidOperation(e.to_string()))?;
                        summary.entities_added += 1;
                        summary.created_handles.push(format_handle(new_h));
                    }
                }
            }
            CadOp::Array {
                target,
                space,
                kind,
            } => {
                let handles = collect_matching_handles_in_space(doc, target, space.as_ref())?;
                if handles.is_empty() {
                    summary
                        .warnings
                        .push("array matched 0 entities".to_string());
                }
                let sources: Vec<EntityType> = handles
                    .iter()
                    .filter_map(|h| doc.get_entity(*h).cloned())
                    .collect();

                match kind {
                    ArraySpec::Rectangular {
                        rows,
                        cols,
                        row_spacing,
                        col_spacing,
                    } => {
                        if *rows == 0 || *cols == 0 || rows.saturating_mul(*cols) > 2000 {
                            return Err(CadxError::InvalidOperation(
                                "rectangular array rows and cols must be >= 1 and total <= 2000"
                                    .to_string(),
                            ));
                        }
                        for r in 0..*rows {
                            for c in 0..*cols {
                                if r == 0 && c == 0 {
                                    continue;
                                }
                                let delta = Vector3::new(
                                    (c as f64) * col_spacing,
                                    (r as f64) * row_spacing,
                                    0.0,
                                );
                                for src in &sources {
                                    let mut copy = src.clone();
                                    copy.common_mut().handle = Handle::NULL;
                                    copy.translate(delta);
                                    let new_h = doc
                                        .add_entity(copy)
                                        .map_err(|e| CadxError::InvalidOperation(e.to_string()))?;
                                    summary.entities_added += 1;
                                    summary.created_handles.push(format_handle(new_h));
                                }
                            }
                        }
                    }
                    ArraySpec::Polar {
                        count,
                        center,
                        total_angle_deg,
                        rotate_items,
                    } => {
                        if *count < 2 || *count > 720 {
                            return Err(CadxError::InvalidOperation(
                                "polar array count must be between 2 and 720".to_string(),
                            ));
                        }
                        let ctr = center.into_vec3()?;
                        let step_deg = if (total_angle_deg.abs() - 360.0).abs() < 1e-6 {
                            total_angle_deg / (*count as f64)
                        } else {
                            total_angle_deg / ((*count - 1) as f64)
                        };
                        for idx in 1..*count {
                            let rad = ((idx as f64) * step_deg).to_radians();
                            for src in &sources {
                                let mut copy = src.clone();
                                copy.common_mut().handle = Handle::NULL;
                                if *rotate_items {
                                    copy.rotate(ctr, rad);
                                } else {
                                    // Translate center of entity around `ctr` without rotating entity itself.
                                    if let Some(b) = entity_bounds(doc, &copy) {
                                        let cx = 0.5 * (b.min[0] + b.max[0]);
                                        let cy = 0.5 * (b.min[1] + b.max[1]);
                                        let dx = cx - ctr.x;
                                        let dy = cy - ctr.y;
                                        let (s, c) = rad.sin_cos();
                                        let nx = ctr.x + dx * c - dy * s;
                                        let ny = ctr.y + dx * s + dy * c;
                                        copy.translate(Vector3::new(nx - cx, ny - cy, 0.0));
                                    } else {
                                        copy.rotate(ctr, rad);
                                    }
                                }
                                let new_h = doc
                                    .add_entity(copy)
                                    .map_err(|e| CadxError::InvalidOperation(e.to_string()))?;
                                summary.entities_added += 1;
                                summary.created_handles.push(format_handle(new_h));
                            }
                        }
                    }
                }
            }
            CadOp::Explode {
                target,
                space,
                keep_original,
            } => {
                let handles = collect_matching_handles_in_space(doc, target, space.as_ref())?;
                if handles.is_empty() {
                    summary
                        .warnings
                        .push("explode matched 0 entities".to_string());
                }
                for h in handles {
                    let Some(orig) = doc.get_entity(h).cloned() else {
                        continue;
                    };
                    let exploded = doc.explode_entity(&orig);
                    if exploded.is_empty() {
                        continue;
                    }
                    summary.entities_exploded += 1;
                    for piece in exploded {
                        let new_h = doc
                            .add_entity(piece)
                            .map_err(|e| CadxError::InvalidOperation(e.to_string()))?;
                        summary.entities_added += 1;
                        summary.created_handles.push(format_handle(new_h));
                    }
                    if !keep_original && doc.remove_entity(h).is_some() {
                        summary.entities_deleted += 1;
                    }
                }
            }
            CadOp::EditText {
                target,
                space,
                value,
                find,
                replace,
            } => {
                if value.is_none() && (find.is_none() || replace.is_none()) {
                    return Err(CadxError::InvalidOperation(
                        "edit_text requires either 'value' or both 'find' and 'replace'"
                            .to_string(),
                    ));
                }
                let handles = collect_matching_handles_in_space(doc, target, space.as_ref())?;
                if handles.is_empty() {
                    summary
                        .warnings
                        .push("edit_text matched 0 entities".to_string());
                }
                let update_str = |curr: &mut String| -> bool {
                    if let Some(ref v) = value {
                        *curr = v.clone();
                        true
                    } else if let (Some(ref f), Some(ref r)) = (find, replace) {
                        if curr.contains(f.as_str()) {
                            *curr = curr.replace(f.as_str(), r.as_str());
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                };

                for h in handles {
                    if let Some(ent) = doc.get_entity_mut(h) {
                        let changed = match ent {
                            EntityType::Text(t) => update_str(&mut t.value),
                            EntityType::MText(m) => update_str(&mut m.value),
                            EntityType::AttributeEntity(a) => update_str(&mut a.value),
                            EntityType::AttributeDefinition(a) => update_str(&mut a.default_value),
                            EntityType::Dimension(d) => {
                                let base = d.base_mut();
                                let mut c = update_str(&mut base.text);
                                if let Some(ref mut ut) = base.user_text {
                                    c |= update_str(ut);
                                } else if value.is_some() {
                                    base.user_text = value.clone();
                                    c = true;
                                }
                                c
                            }
                            _ => false,
                        };
                        if changed {
                            summary.entities_modified += 1;
                        }
                    }
                }
            }
            CadOp::SetAttrib {
                target,
                space,
                tag,
                value,
                create_if_missing,
            } => {
                let handles = collect_matching_handles_in_space(doc, target, space.as_ref())?;
                if handles.is_empty() {
                    summary
                        .warnings
                        .push("set_attrib matched 0 INSERT entities".to_string());
                }
                for h in handles {
                    if let Some(EntityType::Insert(ins)) = doc.get_entity_mut(h) {
                        if let Some(existing) = ins
                            .attributes
                            .iter_mut()
                            .find(|a| a.tag.eq_ignore_ascii_case(tag))
                        {
                            existing.value = value.clone();
                            summary.entities_modified += 1;
                        } else if *create_if_missing {
                            let mut attr = AttributeEntity::new(tag.clone(), value.clone());
                            attr.insertion_point = ins.insert_point;
                            attr.alignment_point = ins.insert_point;
                            attr.common.layer = ins.common.layer.clone();
                            ins.attributes.push(attr);
                            summary.entities_modified += 1;
                        }
                    }
                }
            }
            CadOp::SetLayer {
                target,
                space,
                layer,
                create_if_missing,
            } => {
                if *create_if_missing {
                    ensure_layer_exists(doc, layer, &mut summary)?;
                } else if !doc.layers.contains(layer) {
                    return Err(CadxError::LayerNotFound(layer.clone()));
                }
                let handles = collect_matching_handles_in_space(doc, target, space.as_ref())?;
                if handles.is_empty() {
                    summary
                        .warnings
                        .push("set_layer matched 0 entities".to_string());
                }
                for h in handles {
                    if let Some(ent) = doc.get_entity_mut(h) {
                        ent.common_mut().layer = layer.clone();
                        summary.entities_modified += 1;
                    }
                }
            }
            CadOp::Delete { target, space } => {
                let handles = collect_matching_handles_in_space(doc, target, space.as_ref())?;
                if handles.is_empty() {
                    summary
                        .warnings
                        .push("delete matched 0 entities".to_string());
                }
                for h in handles {
                    if doc.remove_entity(h).is_some() {
                        summary.entities_deleted += 1;
                    }
                }
            }
            CadOp::Purge { layers, blocks } => {
                if *blocks {
                    let used_blocks: HashSet<String> = doc
                        .entities()
                        .filter_map(|e| match e {
                            EntityType::Insert(ins) => Some(ins.block_name.to_ascii_lowercase()),
                            _ => None,
                        })
                        .collect();

                    let unused_blocks: Vec<String> = doc
                        .block_records
                        .iter()
                        .filter(|br| {
                            !is_system_block(br)
                                && !used_blocks.contains(&br.name.to_ascii_lowercase())
                        })
                        .map(|br| br.name.clone())
                        .collect();

                    for bname in unused_blocks {
                        let child_handles: Vec<Handle> = doc
                            .entities_in_block(&bname)
                            .map(|e| e.common().handle)
                            .collect();
                        for ch in child_handles {
                            if doc.remove_entity(ch).is_some() {
                                summary.entities_deleted += 1;
                            }
                        }
                        if doc.block_records.remove(&bname).is_some() {
                            summary.blocks_purged += 1;
                        }
                    }
                }

                if *layers {
                    let used_layers: HashSet<String> = doc
                        .entities()
                        .map(|e| e.common().layer.to_ascii_lowercase())
                        .collect();

                    let unused_layers: Vec<String> = doc
                        .layers
                        .iter()
                        .filter(|l| {
                            let lc = l.name.to_ascii_lowercase();
                            lc != "0" && lc != "defpoints" && !used_layers.contains(&lc)
                        })
                        .map(|l| l.name.clone())
                        .collect();

                    for lname in unused_layers {
                        if doc.layers.remove(&lname).is_some() {
                            summary.layers_purged += 1;
                        }
                    }
                }
            }
            CadOp::SetUnits { units } => {
                let info = parse_unit(units).ok_or_else(|| {
                    CadxError::InvalidOperation(format!("unknown unit '{units}'"))
                })?;
                doc.header.insertion_units = info.code;
                doc.header.measurement = if info.system == "imperial" { 0 } else { 1 };
            }
            CadOp::ConfigureLayout {
                layout_name,
                paper,
                orientation,
                margin_left_mm,
                margin_top_mm,
                margin_right_mm,
                margin_bottom_mm,
                scale,
                project,
                title,
                author,
                sheet,
                date,
                draw_frame,
                draw_title_block,
                create_viewport,
            } => {
                let lname = layout_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Layout1")
                    .to_string();
                if lname.eq_ignore_ascii_case("Model") {
                    return Err(CadxError::InvalidOperation(
                        "configure_layout must target a Paper Space layout (e.g. 'Layout1'), not 'Model'"
                            .to_string(),
                    ));
                }

                let layout_exists = doc.objects.values().any(|obj| {
                    matches!(obj, ObjectType::Layout(l) if l.name.eq_ignore_ascii_case(&lname))
                });
                if !layout_exists {
                    doc.add_layout(&lname)
                        .map_err(|e| CadxError::InvalidOperation(e.to_string()))?;
                }

                let paper_spec = PaperSize::parse(paper.as_deref().unwrap_or("A0"))?;
                let (base_a, base_b) = paper_spec.base_dimensions_mm();
                let landscape = !orientation
                    .as_deref()
                    .map(|s| s.trim().eq_ignore_ascii_case("portrait"))
                    .unwrap_or(false);
                let (w_mm, h_mm) = if landscape {
                    (base_a.max(base_b), base_a.min(base_b))
                } else {
                    (base_a.min(base_b), base_a.max(base_b))
                };

                let left = margin_left_mm.unwrap_or(25.0).max(0.0);
                let top = margin_top_mm.unwrap_or(10.0).max(0.0);
                let right = margin_right_mm.unwrap_or(10.0).max(0.0);
                let bottom = margin_bottom_mm.unwrap_or(10.0).max(0.0);
                if left + right >= w_mm - 20.0 || top + bottom >= h_mm - 20.0 {
                    return Err(CadxError::InvalidOperation(format!(
                        "layout margins ({top}/{right}/{bottom}/{left} mm) exceed sheet size ({w_mm}x{h_mm} mm)"
                    )));
                }

                for obj in doc.objects.values_mut() {
                    if let ObjectType::Layout(l) = obj {
                        if l.name.eq_ignore_ascii_case(&lname) {
                            l.raw_plot_settings_codes = None;
                            l.plot_paper_units = 1;
                            l.paper_width = w_mm;
                            l.paper_height = h_mm;
                            l.paper_size = format!(
                                "ISO_{}_({:.2}_x_{:.2}_MM)",
                                paper_spec.label(),
                                w_mm,
                                h_mm
                            );
                            l.plot_margin_left = left;
                            l.plot_margin_top = top;
                            l.plot_margin_right = right;
                            l.plot_margin_bottom = bottom;
                            l.plot_rotation = 0;
                        }
                    }
                }

                let layout_space = SpaceSelector::Layout(lname.clone());
                for layer_n in [
                    "PRANCHA-MARGEM",
                    "PRANCHA-CARIMBO",
                    "PRANCHA-TEXTO",
                    "PRANCHA-VIEWPORT",
                ] {
                    ensure_layer_exists(doc, layer_n, &mut summary)?;
                }

                // Move any auto-created Paper Space root viewport (id == 1) off layer "0"
                // and fit its bounds to the configured sheet so it never pollutes Paper Space extents.
                let existing_layout_handles = collect_matching_handles_in_space(
                    doc,
                    &EntityFilter::default(),
                    Some(&layout_space),
                )?;
                for vh in existing_layout_handles {
                    if let Some(EntityType::Viewport(v)) = doc.get_entity_mut(vh) {
                        let mut changed = false;
                        if v.common.layer.is_empty() || v.common.layer.eq_ignore_ascii_case("0") {
                            v.common.layer = "PRANCHA-VIEWPORT".to_string();
                            changed = true;
                        }
                        if v.id == 1 {
                            v.center = Vector3::new(0.5 * w_mm, 0.5 * h_mm, 0.0);
                            v.width = w_mm;
                            v.height = h_mm;
                            v.view_height = h_mm;
                            changed = true;
                        }
                        if changed {
                            summary.entities_modified += 1;
                        }
                    }
                }

                if *draw_frame {
                    let mut outer = LwPolyline::new();
                    outer.common = build_common(
                        doc,
                        StyleRef {
                            layer: Some("PRANCHA-MARGEM"),
                            color: Some(&ColorInput::Index(8)),
                            line_weight: Some(&LineWeightInput::Mm(0.18)),
                            line_type: None,
                            transparency: None,
                        },
                        &mut summary,
                    )?;
                    outer.is_closed = true;
                    outer.vertices = vec![
                        LwVertex::new(Vector2::new(0.0, 0.0)),
                        LwVertex::new(Vector2::new(w_mm, 0.0)),
                        LwVertex::new(Vector2::new(w_mm, h_mm)),
                        LwVertex::new(Vector2::new(0.0, h_mm)),
                    ];
                    let h_out = add_entity_in_space(
                        doc,
                        EntityType::LwPolyline(outer),
                        Some(&layout_space),
                    )?;
                    summary.entities_added += 1;
                    summary.created_handles.push(format_handle(h_out));

                    let mut inner = LwPolyline::new();
                    inner.common = build_common(
                        doc,
                        StyleRef {
                            layer: Some("PRANCHA-MARGEM"),
                            color: Some(&ColorInput::Name("white".to_string())),
                            line_weight: Some(&LineWeightInput::Mm(0.50)),
                            line_type: None,
                            transparency: None,
                        },
                        &mut summary,
                    )?;
                    inner.is_closed = true;
                    inner.vertices = vec![
                        LwVertex::new(Vector2::new(left, bottom)),
                        LwVertex::new(Vector2::new(w_mm - right, bottom)),
                        LwVertex::new(Vector2::new(w_mm - right, h_mm - top)),
                        LwVertex::new(Vector2::new(left, h_mm - top)),
                    ];
                    let h_in = add_entity_in_space(
                        doc,
                        EntityType::LwPolyline(inner),
                        Some(&layout_space),
                    )?;
                    summary.entities_added += 1;
                    summary.created_handles.push(format_handle(h_in));
                }

                let mut model_bounds: Option<Bounds3D> = None;
                for ent in doc.model_space_entities() {
                    if let Some(b) = entity_bounds(doc, ent) {
                        match &mut model_bounds {
                            Some(acc) => acc.merge(&b),
                            None => model_bounds = Some(b),
                        }
                    }
                }
                let unit_info = unit_from_code(doc.header.insertion_units);
                let doc_unit_to_mm = unit_info.to_meters.map(|m| m * 1000.0).unwrap_or(1.0);

                let carimbo_w = 185.0_f64.min((w_mm - left - right - 10.0).max(60.0));
                let carimbo_h = 64.0_f64;
                let vp_x0 = left + 5.0;
                let vp_x1 = w_mm - right - 5.0;
                let vp_y0 = if *draw_title_block {
                    bottom + carimbo_h + 5.0
                } else {
                    bottom + 5.0
                };
                let vp_y1 = h_mm - top - 5.0;
                let vp_w_mm = (vp_x1 - vp_x0).max(20.0);
                let vp_h_mm = (vp_y1 - vp_y0).max(20.0);

                let chosen_denom = parse_scale_denom(scale.as_deref())?.unwrap_or_else(|| {
                    if let Some(ref mb) = model_bounds {
                        let mw_mm = ((mb.max[0] - mb.min[0]).abs().max(1e-3)) * doc_unit_to_mm;
                        let mh_mm = ((mb.max[1] - mb.min[1]).abs().max(1e-3)) * doc_unit_to_mm;
                        let needed = (mw_mm / vp_w_mm).max(mh_mm / vp_h_mm) * 1.08;
                        [
                            1.0, 2.0, 5.0, 10.0, 20.0, 25.0, 50.0, 75.0, 100.0, 125.0, 200.0,
                            250.0, 500.0, 750.0, 1000.0, 2000.0, 5000.0,
                        ]
                        .into_iter()
                        .find(|&d| d >= needed)
                        .unwrap_or(needed.ceil())
                    } else {
                        50.0
                    }
                });
                let scale_label = format!("1:{}", chosen_denom.round() as i64);

                if *draw_title_block {
                    let cx0 = w_mm - right - carimbo_w;
                    let cy0 = bottom;
                    let mut box_poly = LwPolyline::new();
                    box_poly.common = build_common(
                        doc,
                        StyleRef {
                            layer: Some("PRANCHA-CARIMBO"),
                            color: Some(&ColorInput::Name("white".to_string())),
                            line_weight: Some(&LineWeightInput::Mm(0.35)),
                            line_type: None,
                            transparency: None,
                        },
                        &mut summary,
                    )?;
                    box_poly.is_closed = true;
                    box_poly.vertices = vec![
                        LwVertex::new(Vector2::new(cx0, cy0)),
                        LwVertex::new(Vector2::new(cx0 + carimbo_w, cy0)),
                        LwVertex::new(Vector2::new(cx0 + carimbo_w, cy0 + carimbo_h)),
                        LwVertex::new(Vector2::new(cx0, cy0 + carimbo_h)),
                    ];
                    let h_box = add_entity_in_space(
                        doc,
                        EntityType::LwPolyline(box_poly),
                        Some(&layout_space),
                    )?;
                    summary.entities_added += 1;
                    summary.created_handles.push(format_handle(h_box));

                    for dy in [16.0, 32.0, 48.0] {
                        let mut ln = Line::new();
                        ln.common = build_common(
                            doc,
                            StyleRef {
                                layer: Some("PRANCHA-CARIMBO"),
                                color: Some(&ColorInput::Index(8)),
                                line_weight: Some(&LineWeightInput::Mm(0.20)),
                                line_type: None,
                                transparency: None,
                            },
                            &mut summary,
                        )?;
                        ln.start = Vector3::new(cx0, cy0 + dy, 0.0);
                        ln.end = Vector3::new(cx0 + carimbo_w, cy0 + dy, 0.0);
                        let hl = add_entity_in_space(
                            doc,
                            EntityType::Line(ln),
                            Some(&layout_space),
                        )?;
                        summary.entities_added += 1;
                        summary.created_handles.push(format_handle(hl));
                    }

                    let proj_str = project.as_deref().unwrap_or("PROJETO DE ENGENHARIA");
                    let title_str = title.as_deref().unwrap_or("PLANTA TECNICA 1:1");
                    let auth_str = author.as_deref().unwrap_or("RESP. TECNICO");
                    let sheet_str = sheet.as_deref().unwrap_or("01/01");
                    let date_str = date.as_deref().unwrap_or("ABNT NBR");
                    let max_text_w = (carimbo_w - 8.0).max(20.0);

                    let rows = [
                        (cy0 + 56.0, 3.6_f64, format!("PROJETO: {proj_str}")),
                        (cy0 + 40.0, 3.0_f64, format!("PRANCHA: {title_str}")),
                        (
                            cy0 + 24.0,
                            2.6_f64,
                            format!(
                                "ESCALA: {scale_label}  |  FOLHA: {} ({})  |  {sheet_str}",
                                paper_spec.label(),
                                unit_info.symbol
                            ),
                        ),
                        (
                            cy0 + 8.0,
                            2.4_f64,
                            format!("RESP.: {auth_str}  |  {date_str}"),
                        ),
                    ];
                    for (ry, base_h, rtxt) in rows {
                        let chars = rtxt.chars().count().max(1) as f64;
                        let h_fit = base_h.min(max_text_w / (chars * 0.62)).max(1.8);
                        let mut mt = MText::new();
                        mt.common = build_common(
                            doc,
                            StyleRef {
                                layer: Some("PRANCHA-TEXTO"),
                                color: Some(&ColorInput::Name("white".to_string())),
                                line_weight: None,
                                line_type: None,
                                transparency: None,
                            },
                            &mut summary,
                        )?;
                        mt.insertion_point = Vector3::new(cx0 + 4.0, ry, 0.0);
                        mt.value = rtxt;
                        mt.height = h_fit;
                        mt.rectangle_width = max_text_w;
                        mt.attachment_point = AttachmentPoint::MiddleLeft;
                        let hm = add_entity_in_space(
                            doc,
                            EntityType::MText(Box::new(mt)),
                            Some(&layout_space),
                        )?;
                        summary.entities_added += 1;
                        summary.created_handles.push(format_handle(hm));
                    }
                }

                if *create_viewport {
                    let (m_cx, m_cy) = match model_bounds {
                        Some(ref mb) => (0.5 * (mb.min[0] + mb.max[0]), 0.5 * (mb.min[1] + mb.max[1])),
                        None => (0.0, 0.0),
                    };
                    let mut vport = Viewport::new();
                    vport.common = build_common(
                        doc,
                        StyleRef {
                            layer: Some("PRANCHA-VIEWPORT"),
                            color: Some(&ColorInput::Index(8)),
                            line_weight: Some(&LineWeightInput::Mm(0.13)),
                            line_type: None,
                            transparency: None,
                        },
                        &mut summary,
                    )?;
                    vport.id = 2;
                    vport.center = Vector3::new(0.5 * (vp_x0 + vp_x1), 0.5 * (vp_y0 + vp_y1), 0.0);
                    vport.width = vp_w_mm;
                    vport.height = vp_h_mm;
                    vport.view_target = Vector3::new(m_cx, m_cy, 0.0);
                    vport.view_center = Vector3::ZERO;
                    vport.view_height = (vp_h_mm * chosen_denom) / doc_unit_to_mm;
                    vport.custom_scale = doc_unit_to_mm / chosen_denom;

                    let hv = add_entity_in_space(
                        doc,
                        EntityType::Viewport(Box::new(vport)),
                        Some(&layout_space),
                    )?;
                    summary.entities_added += 1;
                    summary.created_handles.push(format_handle(hv));
                }
            }
        }
        summary.ops_applied += 1;
    }

    // Recompute model-space extents header variables conservatively when entities exist.
    let mut overall: Option<Bounds3D> = None;
    for ent in doc.model_space_entities() {
        if let Some(b) = entity_bounds(doc, ent) {
            match &mut overall {
                Some(acc) => acc.merge(&b),
                None => overall = Some(b),
            }
        }
    }
    if let Some(b) = overall {
        doc.header.model_space_extents_min = Vector3::new(b.min[0], b.min[1], b.min[2]);
        doc.header.model_space_extents_max = Vector3::new(b.max[0], b.max[1], b.max[2]);
    }

    if summary.entities_on_layer_0 > 0 {
        summary.warnings.push(format!(
            "{} entity(ies) placed on layer '0'. Always organize CAD geometry into semantic layers (e.g., PISO, VEGETACAO, PAREDES, COTAS, TEXTO).",
            summary.entities_on_layer_0
        ));
    }

    if added_lines.len() >= 12 {
        let diag = overall
            .as_ref()
            .map(|b| {
                ((b.max[0] - b.min[0]).powi(2) + (b.max[1] - b.min[1]).powi(2))
                    .sqrt()
                    .max(1.0)
            })
            .unwrap_or(100.0);
        let short_threshold = (diag * 0.025).max(2.5);
        let tiny_pts: Vec<[f64; 2]> = added_lines
            .iter()
            .filter(|(_, len)| *len <= short_threshold)
            .map(|(pt, _)| *pt)
            .collect();
        if tiny_pts.len() >= 12 {
            let mut min_x = f64::INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            for pt in &tiny_pts {
                min_x = min_x.min(pt[0]);
                min_y = min_y.min(pt[1]);
                max_x = max_x.max(pt[0]);
                max_y = max_y.max(pt[1]);
            }
            let pad = (short_threshold * 5.0).max(5.0);
            let has_text_near = added_text_pts.iter().any(|pt| {
                pt[0] >= min_x - pad
                    && pt[0] <= max_x + pad
                    && pt[1] >= min_y - pad
                    && pt[1] <= max_y + pad
            });
            if !has_text_near {
                summary.warnings.push(format!(
                    "Detected {} tiny line segments without real TEXT/MTEXT nearby. Never draw text using lines — use add_text, add_mtext, or add_area_label instead.",
                    tiny_pts.len()
                ));
            }
        }
    }

    Ok(summary)
}

fn out_unit_str_is_unitless(sym: &str) -> bool {
    matches!(sym, "unitless" | "?")
}

fn parse_scale_denom(raw: Option<&str>) -> Result<Option<f64>, CadxError> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if s.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    let denom_str = if let Some((_, rhs)) = s.split_once(':') {
        rhs.trim()
    } else if let Some((_, rhs)) = s.split_once('/') {
        rhs.trim()
    } else {
        s
    };
    let d: f64 = denom_str.parse().map_err(|_| {
        CadxError::InvalidOperation(format!(
            "invalid viewport scale '{s}' (expected '1:50', '1:100', '50', or 'auto')"
        ))
    })?;
    if !d.is_finite() || d <= 0.0 {
        return Err(CadxError::InvalidOperation(format!(
            "viewport scale denominator must be > 0 (got '{s}')"
        )));
    }
    Ok(Some(d))
}
