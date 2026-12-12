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

use crate::cad::arch::{self, OpeningInput, RevisionEntry, WallSegmentInput};
use crate::cad::furniture;
use crate::cad::geometry::{
    collect_furniture_footprints, entity_bounds, format_handle, is_non_plottable_layer_name,
    is_system_block, matches_filter, Bounds3D, EntityFilter,
};
use crate::cad::io::{collect_space_entities, SpaceSelector};
use crate::cad::locale::CadLocale;
use crate::cad::parcel::{
    analyze_parcel, collect_exclusion_rings, ensure_ccw, measure_ring_with_exclusions,
    ring_perimeter,
};
use crate::cad::plot::PaperSize;
use crate::cad::text::strip_mtext_formatting;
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

fn default_wall_thickness() -> f64 {
    0.15
}

fn default_wall_layer() -> String {
    "ARQ-PAREDE".to_string()
}

fn default_wall_hatch_layer() -> String {
    "ARQ-ALVENARIA-HACH".to_string()
}

fn default_esquadria_layer() -> String {
    "ARQ-ESQUADRIA".to_string()
}

fn default_soleira_layer() -> String {
    "ARQ-SOLEIRA".to_string()
}

fn default_ansi31() -> String {
    "ANSI31".to_string()
}

fn default_wall_hatch_scale() -> f64 {
    0.40
}

fn default_45() -> f64 {
    45.0
}

fn default_90() -> f64 {
    90.0
}

fn default_swing() -> i8 {
    1
}

fn default_hinge() -> i8 {
    -1
}

fn default_paisagismo_layer() -> String {
    "ARQ-PAISAGISMO".to_string()
}

fn default_shrub_style() -> String {
    "architectural".to_string()
}

fn default_level_radius() -> f64 {
    0.14
}

fn default_scale_bar_len() -> f64 {
    5.0
}

fn default_scale_bar_divs() -> usize {
    5
}

fn default_scale_bar_h() -> f64 {
    0.16
}

fn default_meter() -> String {
    "m".to_string()
}

fn default_texto_layer() -> String {
    "ARQ-TEXTO".to_string()
}

fn default_simbolo_layer() -> String {
    "ARQ-SIMBOLO".to_string()
}

fn default_tabela_layer() -> String {
    "ARQ-TABELA".to_string()
}

fn default_view_num() -> String {
    "01".to_string()
}

fn default_view_height() -> f64 {
    0.28
}

fn default_north_radius() -> f64 {
    0.45
}

fn default_north_style() -> String {
    "architectural".to_string()
}

fn default_entry_size() -> f64 {
    0.50
}

fn default_area_table_title() -> String {
    "QUADRO DE AREAS".to_string()
}

fn default_table_width() -> f64 {
    5.20
}

fn default_row_height() -> f64 {
    0.55
}

fn default_wall_style() -> String {
    "ansi31".to_string()
}

fn default_door_type() -> String {
    "hinged".to_string()
}

fn default_sheet_template() -> String {
    "executive".to_string()
}

fn default_pilar_layer() -> String {
    "ARQ-PILAR".to_string()
}

fn default_estrutura_hach_layer() -> String {
    "ARQ-ESTRUTURA-HACH".to_string()
}

fn default_corte_layer() -> String {
    "ARQ-CORTE".to_string()
}

fn default_projecao_layer() -> String {
    "ARQ-PROJECAO".to_string()
}

fn default_escada_layer() -> String {
    "ARQ-ESCADA".to_string()
}

fn default_one_i8() -> i8 {
    1
}

fn default_one_f64() -> f64 {
    1.0
}

fn default_col_dim() -> f64 {
    0.20
}

fn default_col_shape() -> String {
    "rect".to_string()
}

fn default_section_lbl() -> String {
    "A".to_string()
}

fn default_proj_text_h() -> f64 {
    0.11
}

fn default_stair_width() -> f64 {
    1.10
}

fn default_tread_depth() -> f64 {
    0.28
}

fn default_stair_steps() -> usize {
    12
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
        #[serde(default)]
        plottable: Option<bool>,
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
        #[serde(default)]
        plottable: Option<bool>,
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
        #[serde(default)]
        locale: Option<String>,
        #[serde(default = "default_true")]
        avoid_furniture: bool,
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
        #[serde(default)]
        client: Option<String>,
        #[serde(default)]
        address: Option<String>,
        #[serde(default)]
        registration: Option<String>,
        #[serde(default)]
        discipline: Option<String>,
        #[serde(default)]
        phase: Option<String>,
        #[serde(default)]
        revision: Option<String>,
        #[serde(default)]
        office: Option<String>,
        #[serde(default)]
        area_table_layers: Vec<String>,
        #[serde(default)]
        area_table_title: Option<String>,
        #[serde(default = "default_sheet_template")]
        sheet_template: String,
        #[serde(default)]
        locale: Option<String>,
        #[serde(default)]
        include_legend_box: bool,
        #[serde(default)]
        notes: Vec<String>,
        #[serde(default)]
        revisions: Vec<RevisionEntry>,
        #[serde(default = "default_true")]
        draw_frame: bool,
        #[serde(default = "default_true")]
        draw_title_block: bool,
        #[serde(default = "default_true")]
        create_viewport: bool,
    },
    /// Set active regional locale (pt-BR, en-CA, fr-CA, en-US, en-GB, es) for subsequent ops.
    SetLocale {
        locale: String,
    },
    /// Build a clean L/T unioned masonry wall network with real thickness, ANSI31/SOLID hatch, and integrated door/window openings.
    AddWalls {
        segments: Vec<WallSegmentInput>,
        #[serde(default)]
        openings: Vec<OpeningInput>,
        #[serde(default = "default_wall_thickness")]
        thickness: f64,
        #[serde(default = "default_wall_layer")]
        wall_layer: String,
        #[serde(default = "default_wall_hatch_layer")]
        hatch_layer: String,
        #[serde(default = "default_esquadria_layer")]
        esquadria_layer: String,
        #[serde(default = "default_soleira_layer")]
        soleira_layer: String,
        #[serde(default = "default_wall_style")]
        wall_style: String,
        #[serde(default = "default_ansi31")]
        hatch_pattern: String,
        #[serde(default = "default_wall_hatch_scale")]
        hatch_scale: f64,
        #[serde(default = "default_45")]
        hatch_angle_deg: f64,
        #[serde(default)]
        locale: Option<String>,
        #[serde(default)]
        space: Option<SpaceSelector>,
    },
    /// Draw a detailed architectural door (jambs, hinged/sliding/double leaf, threshold, size label).
    AddDoor {
        center: PointInput,
        width: f64,
        #[serde(default = "default_wall_thickness")]
        thickness: f64,
        #[serde(default)]
        angle_deg: f64,
        #[serde(default = "default_swing")]
        swing_side: i8,
        #[serde(default = "default_hinge")]
        hinge_side: i8,
        #[serde(default = "default_true")]
        draw_threshold: bool,
        #[serde(default = "default_door_type")]
        door_type: String,
        #[serde(default)]
        tag: Option<String>,
        #[serde(default)]
        opening_height: Option<f64>,
        #[serde(default = "default_true")]
        show_label: bool,
        #[serde(default)]
        locale: Option<String>,
        #[serde(default = "default_esquadria_layer")]
        layer: String,
        #[serde(default = "default_soleira_layer")]
        soleira_layer: String,
        #[serde(default)]
        space: Option<SpaceSelector>,
    },
    /// Draw a detailed architectural window (jambs, sill lines, glass/sash lines, size label).
    AddWindow {
        center: PointInput,
        width: f64,
        #[serde(default = "default_wall_thickness")]
        thickness: f64,
        #[serde(default)]
        angle_deg: f64,
        #[serde(default = "default_swing")]
        swing_side: i8,
        #[serde(default)]
        tag: Option<String>,
        #[serde(default)]
        opening_height: Option<f64>,
        #[serde(default)]
        sill_height: Option<f64>,
        #[serde(default = "default_true")]
        show_label: bool,
        #[serde(default)]
        locale: Option<String>,
        #[serde(default = "default_esquadria_layer")]
        layer: String,
        #[serde(default = "default_soleira_layer")]
        soleira_layer: String,
        #[serde(default)]
        space: Option<SpaceSelector>,
    },
    /// Draw an architectural landscape tree, bush, or palm symbol.
    AddShrub {
        center: PointInput,
        radius: f64,
        #[serde(default = "default_shrub_style")]
        style: String,
        #[serde(default = "default_paisagismo_layer")]
        layer: String,
        #[serde(default)]
        space: Option<SpaceSelector>,
    },
    /// Draw an NBR 6492 floor-level elevation symbol (+0.15, +/-0.00).
    AddLevelMark {
        position: PointInput,
        elevation: String,
        #[serde(default = "default_level_radius")]
        radius: f64,
        #[serde(default)]
        locale: Option<String>,
        #[serde(default = "default_simbolo_layer")]
        layer: String,
        #[serde(default)]
        space: Option<SpaceSelector>,
    },
    /// Draw an ABNT graphical scale bar.
    AddScaleBar {
        position: PointInput,
        #[serde(default = "default_scale_bar_len")]
        total_length: f64,
        #[serde(default = "default_scale_bar_divs")]
        divisions: usize,
        #[serde(default = "default_scale_bar_h")]
        bar_height: f64,
        #[serde(default = "default_meter")]
        unit_label: String,
        #[serde(default = "default_simbolo_layer")]
        layer: String,
        #[serde(default)]
        space: Option<SpaceSelector>,
    },
    /// Draw a standard NBR 6492 view title block (circle number or editorial bar, bold title, scale).
    AddViewTitle {
        position: PointInput,
        title: String,
        scale_label: String,
        #[serde(default = "default_view_num")]
        number: String,
        #[serde(default)]
        subtitle: Option<String>,
        #[serde(default = "default_true")]
        show_circle: bool,
        #[serde(default = "default_texto_layer")]
        layer: String,
        #[serde(default = "default_view_height")]
        height: f64,
        #[serde(default)]
        space: Option<SpaceSelector>,
    },
    /// Draw a minimalist or classical architectural North arrow symbol.
    AddNorthArrow {
        position: PointInput,
        #[serde(default = "default_north_radius")]
        radius: f64,
        #[serde(default)]
        rotation_deg: f64,
        #[serde(default = "default_north_style")]
        style: String,
        #[serde(default = "default_simbolo_layer")]
        layer: String,
        #[serde(default)]
        space: Option<SpaceSelector>,
    },
    /// Draw an architectural main-entry arrow with optional label.
    AddEntryArrow {
        position: PointInput,
        #[serde(default = "default_90")]
        angle_deg: f64,
        #[serde(default = "default_entry_size")]
        size: f64,
        #[serde(default)]
        label: Option<String>,
        #[serde(default = "default_simbolo_layer")]
        layer: String,
        #[serde(default)]
        space: Option<SpaceSelector>,
    },
    /// Generate an auto-measured Quadro de Areas / Area Schedule table from closed CAD room/area polylines.
    AddAreaTable {
        position: PointInput,
        #[serde(default)]
        layers: Vec<String>,
        #[serde(default = "default_area_table_title")]
        title: String,
        #[serde(default)]
        locale: Option<String>,
        #[serde(default = "default_tabela_layer")]
        layer: String,
        #[serde(default = "default_texto_layer")]
        text_layer: String,
        #[serde(default = "default_table_width")]
        width: f64,
        #[serde(default = "default_row_height")]
        row_height: f64,
        #[serde(default)]
        space: Option<SpaceSelector>,
    },
    /// Place a parametric architectural furniture block or sanitary fixture in plan.
    AddFurniture {
        item: String,
        position: PointInput,
        #[serde(default)]
        angle_deg: f64,
        #[serde(default)]
        facing: Option<String>,
        #[serde(default)]
        against_wall: Option<String>,
        #[serde(default)]
        anchor: Option<String>,
        #[serde(default)]
        width: Option<f64>,
        #[serde(default)]
        depth: Option<f64>,
        #[serde(default)]
        flip_x: bool,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        layer: Option<String>,
        #[serde(default)]
        space: Option<SpaceSelector>,
    },
    /// Place a reinforced concrete structural column/pillar with dark graphite solid hatch.
    AddColumn {
        center: PointInput,
        #[serde(default = "default_col_dim")]
        width: f64,
        #[serde(default = "default_col_dim")]
        depth: f64,
        #[serde(default)]
        angle_deg: f64,
        #[serde(default = "default_col_shape")]
        shape: String,
        #[serde(default = "default_pilar_layer")]
        layer: String,
        #[serde(default = "default_estrutura_hach_layer")]
        hatch_layer: String,
        #[serde(default)]
        space: Option<SpaceSelector>,
    },
    /// Draw an architectural section cut line (AA / BB) with directional arrows and callout circles.
    AddSectionLine {
        start: PointInput,
        end: PointInput,
        #[serde(default = "default_section_lbl")]
        label: String,
        #[serde(default = "default_one_i8")]
        arrow_side: i8,
        #[serde(default = "default_one_f64")]
        marker_scale: f64,
        #[serde(default = "default_corte_layer")]
        layer: String,
        #[serde(default)]
        space: Option<SpaceSelector>,
    },
    /// Draw a dashed architectural overhead projection (eaves, pergola, beam, canopy) with optional centered tag.
    AddProjection {
        points: Vec<PointInput>,
        #[serde(default = "default_true")]
        closed: bool,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        label_position: Option<PointInput>,
        #[serde(default = "default_proj_text_h")]
        text_height: f64,
        #[serde(default = "default_projecao_layer")]
        layer: String,
        #[serde(default)]
        space: Option<SpaceSelector>,
    },
    /// Draw an architectural staircase in plan with treads, zigzag break line, walking line, and direction label.
    AddStair {
        start: PointInput,
        #[serde(default = "default_stair_width")]
        width: f64,
        #[serde(default = "default_tread_depth")]
        tread_depth: f64,
        #[serde(default = "default_stair_steps")]
        num_steps: usize,
        #[serde(default)]
        angle_deg: f64,
        #[serde(default)]
        break_step: Option<usize>,
        #[serde(default)]
        up_label: Option<String>,
        #[serde(default = "default_escada_layer")]
        layer: String,
        #[serde(default)]
        space: Option<SpaceSelector>,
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

pub(crate) fn ensure_layer_exists(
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

pub(crate) fn ensure_linetype_exists(doc: &mut CadDocument, name: &str) -> Result<String, CadxError> {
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

pub(crate) struct StyleRef<'a> {
    pub layer: Option<&'a str>,
    pub color: Option<&'a ColorInput>,
    pub line_weight: Option<&'a LineWeightInput>,
    pub line_type: Option<&'a str>,
    pub transparency: Option<f64>,
}

pub(crate) fn build_common(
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

pub(crate) fn add_entity_in_space(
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
        | CadOp::InsertBlock { space, .. }
        | CadOp::AddFurniture { space, .. }
        | CadOp::AddColumn { space, .. }
        | CadOp::AddSectionLine { space, .. }
        | CadOp::AddProjection { space, .. }
        | CadOp::AddStair { space, .. } => space.as_ref(),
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
    let mut active_locale = CadLocale::Neutral;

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
                plottable,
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
                    if let Some(p) = plottable {
                        existing.is_plottable = *p;
                    }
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
                    layer.is_plottable = plottable.unwrap_or(!is_non_plottable_layer_name(name));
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
                plottable,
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
                if let Some(p) = plottable {
                    layer.is_plottable = *p;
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
                locale,
                avoid_furniture,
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
                let (
                    source_handle,
                    perimeter_raw,
                    gross_raw,
                    excluded_raw,
                    net_raw,
                    default_pt,
                    room_ccw,
                    base_exclude_rings,
                ) =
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
                        (None, perim, g, ex, n, lbl_pt, ccw, exclude_rings)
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
                            analysis.ccw_outer,
                            analysis.exclude_rings,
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
                let eff_locale = locale
                    .as_deref()
                    .map(|s| CadLocale::parse(Some(s)))
                    .unwrap_or(active_locale);
                let area_unit_str = if out_unit_str_is_unitless(out_unit_sym) {
                    "u^2".to_string()
                } else {
                    format!("{out_unit_sym}²")
                };
                let net_str = eff_locale.format_float(net_conv, dec);
                let mut text_parts = Vec::new();
                let has_prefix = prefix
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|s| !s.is_empty());
                if let Some(ref pfx) = prefix {
                    let t = pfx.trim().replace('\n', r"\P");
                    if !t.is_empty() {
                        text_parts.push(format!("{{\\b1;{t}}}"));
                    }
                }
                let area_line = format!("{}{net_str} {area_unit_str}", eff_locale.area_prefix());
                if has_prefix {
                    text_parts.push(format!("{{\\H0.82x;{area_line}}}"));
                } else {
                    text_parts.push(area_line);
                }
                if *include_perimeter {
                    let p_str = eff_locale.format_float(perim_conv, dec);
                    let perim_line = format!(
                        "{} {p_str} {out_unit_sym}",
                        eff_locale.strings().perimeter_prefix
                    );
                    if has_prefix {
                        text_parts.push(format!("{{\\H0.78x;{perim_line}}}"));
                    } else {
                        text_parts.push(perim_line);
                    }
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
                    None => {
                        let mut chosen = default_pt;
                        if *avoid_furniture && room_ccw.len() >= 3 {
                            let furn = collect_furniture_footprints(doc, &target_space);
                            let (mut r_min_x, mut r_min_y, mut r_max_x, mut r_max_y) =
                                (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
                            for p in &room_ccw {
                                r_min_x = r_min_x.min(p[0]);
                                r_min_y = r_min_y.min(p[1]);
                                r_max_x = r_max_x.max(p[0]);
                                r_max_y = r_max_y.max(p[1]);
                            }
                            let relevant: Vec<Bounds3D> = furn
                                .into_iter()
                                .filter(|fb| {
                                    fb.min[0] <= r_max_x
                                        && fb.max[0] >= r_min_x
                                        && fb.min[1] <= r_max_y
                                        && fb.max[1] >= r_min_y
                                })
                                .collect();
                            if !relevant.is_empty() {
                                let lines_vec: Vec<String> = formatted_text
                                    .split("\\P")
                                    .map(|seg| strip_mtext_formatting(seg))
                                    .collect();
                                let max_chars = lines_vec
                                    .iter()
                                    .map(|s| s.chars().count())
                                    .max()
                                    .unwrap_or(6)
                                    .max(4) as f64;
                                let num_lines = lines_vec.len().max(1) as f64;
                                let est_w = max_chars * (*height) * 0.60;
                                let est_h = num_lines * (*height) * 1.30;

                                let build_ex = |pad_x: f64, pad_y: f64| {
                                    let mut ex = base_exclude_rings.clone();
                                    for fb in &relevant {
                                        let x0 = fb.min[0] - pad_x;
                                        let y0 = fb.min[1] - pad_y;
                                        let x1 = fb.max[0] + pad_x;
                                        let y1 = fb.max[1] + pad_y;
                                        ex.push(vec![
                                            [x0, y0],
                                            [x1, y0],
                                            [x1, y1],
                                            [x0, y1],
                                        ]);
                                    }
                                    ex
                                };

                                // Tier 1: pad by half the estimated label size + small margin
                                let ex1 = build_ex(est_w * 0.5 + 0.08, est_h * 0.5 + 0.08);
                                let (_, _, net1, _, pt1) =
                                    measure_ring_with_exclusions(&room_ccw, &ex1, perimeter_raw);
                                if net1 > 0.01 {
                                    chosen = pt1;
                                } else {
                                    // Tier 2: minimal padding fallback
                                    let ex2 = build_ex(0.10, 0.10);
                                    let (_, _, net2, _, pt2) =
                                        measure_ring_with_exclusions(&room_ccw, &ex2, perimeter_raw);
                                    if net2 > 0.01 {
                                        chosen = pt2;
                                    }
                                }
                            }
                        }
                        Vector3::new(chosen[0], chosen[1], 0.0)
                    }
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
            CadOp::SetLocale { locale } => {
                active_locale = CadLocale::parse(Some(locale));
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
                client,
                address,
                registration,
                discipline,
                phase,
                revision,
                office,
                area_table_layers,
                area_table_title,
                sheet_template,
                locale,
                include_legend_box,
                notes,
                revisions,
                draw_frame,
                draw_title_block,
                create_viewport,
            } => {
                let eff_locale = locale
                    .as_deref()
                    .map(|s| CadLocale::parse(Some(s)))
                    .unwrap_or(active_locale);
                let ls = eff_locale.strings();
                let tmpl_key = sheet_template.trim().to_ascii_lowercase();
                let has_right_stack = !area_table_layers.is_empty()
                    || *include_legend_box
                    || !notes.is_empty()
                    || !revisions.is_empty();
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

                let landscape = !orientation
                    .as_deref()
                    .map(|s| s.trim().eq_ignore_ascii_case("portrait"))
                    .unwrap_or(false);
                let left = margin_left_mm.unwrap_or(25.0).max(0.0);
                let top = margin_top_mm.unwrap_or(10.0).max(0.0);
                let right = margin_right_mm.unwrap_or(10.0).max(0.0);
                let bottom = margin_bottom_mm.unwrap_or(10.0).max(0.0);

                let explicit_scale = parse_scale_denom(scale.as_deref())?;
                let paper_raw = paper.as_deref().unwrap_or("A0").trim();
                let paper_spec = if paper_raw.eq_ignore_ascii_case("auto") {
                    let denom = explicit_scale.unwrap_or(50.0);
                    let (mw_mm, mh_mm) = model_bounds
                        .as_ref()
                        .map(|mb| {
                            (
                                ((mb.max[0] - mb.min[0]).abs().max(1e-3)) * doc_unit_to_mm / denom,
                                ((mb.max[1] - mb.min[1]).abs().max(1e-3)) * doc_unit_to_mm / denom,
                            )
                        })
                        .unwrap_or((300.0, 200.0));
                    [PaperSize::A3, PaperSize::A2, PaperSize::A1, PaperSize::A0]
                        .into_iter()
                        .find(|p| {
                            let (ba, bb) = p.base_dimensions_mm();
                            let (cw, ch) = if landscape {
                                (ba.max(bb), ba.min(bb))
                            } else {
                                (ba.min(bb), ba.max(bb))
                            };
                            let right_reserve = if has_right_stack {
                                if matches!(p, PaperSize::A3 | PaperSize::A2) {
                                    175.0
                                } else {
                                    185.0
                                }
                            } else {
                                0.0
                            };
                            let ch_carimbo = match tmpl_key.as_str() {
                                "minimal" => 30.0,
                                "compact" => 48.0,
                                _ => {
                                    if matches!(p, PaperSize::A3 | PaperSize::A2) {
                                        68.0
                                    } else {
                                        78.0
                                    }
                                }
                            };
                            let aw = cw - left - right - right_reserve - 10.0;
                            let ah = if has_right_stack {
                                ch - top - bottom - 10.0
                            } else {
                                ch - top - bottom - ch_carimbo - 10.0
                            };
                            aw >= mw_mm * 1.15 && ah >= mh_mm * 1.15
                        })
                        .unwrap_or(PaperSize::A0)
                } else {
                    PaperSize::parse(paper_raw)?
                };
                let (base_a, base_b) = paper_spec.base_dimensions_mm();
                let (w_mm, h_mm) = if landscape {
                    (base_a.max(base_b), base_a.min(base_b))
                } else {
                    (base_a.min(base_b), base_a.max(base_b))
                };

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
                    "PRANCHA-CARIMBO-LBL",
                    "PRANCHA-TITULO",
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
                            line_weight: Some(&LineWeightInput::Mm(0.13)),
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
                            line_weight: Some(&LineWeightInput::Mm(0.60)),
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

                    // Inward ABNT folding ticks strictly inside the drawing border (keeps exact margins).
                    let mut fold_k = 1usize;
                    loop {
                        let fx = w_mm - right - 185.0 * (fold_k as f64);
                        if fx <= left + 20.0 {
                            break;
                        }
                        for (fy0, fy1) in [
                            (bottom, bottom + 4.0),
                            (h_mm - top - 4.0, h_mm - top),
                        ] {
                            let mut tick = Line::new();
                            tick.common = build_common(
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
                            tick.start = Vector3::new(fx, fy0, 0.0);
                            tick.end = Vector3::new(fx, fy1, 0.0);
                            let ht = add_entity_in_space(
                                doc,
                                EntityType::Line(tick),
                                Some(&layout_space),
                            )?;
                            summary.entities_added += 1;
                            summary.created_handles.push(format_handle(ht));
                        }
                        fold_k += 1;
                    }
                }

                let is_compact_sheet = matches!(paper_spec, PaperSize::A3 | PaperSize::A2);
                let carimbo_w = if is_compact_sheet { 175.0_f64 } else { 185.0_f64 }
                    .min((w_mm - left - right - 10.0).max(80.0));
                let carimbo_h = match tmpl_key.as_str() {
                    "minimal" => 30.0_f64,
                    "compact" => 48.0_f64,
                    _ => {
                        if is_compact_sheet {
                            68.0_f64
                        } else {
                            78.0_f64
                        }
                    }
                };
                let vp_x0_full = left + 5.0;
                let vp_x1_full = w_mm - right - 5.0;
                let vp_y0_full = if *draw_title_block {
                    bottom + carimbo_h + 5.0
                } else {
                    bottom + 5.0
                };
                let vp_y1_full = h_mm - top - 5.0;
                let vp_w_full = (vp_x1_full - vp_x0_full).max(20.0);
                let vp_h_full = (vp_y1_full - vp_y0_full).max(20.0);

                let chosen_denom = explicit_scale.unwrap_or_else(|| {
                    if let Some(ref mb) = model_bounds {
                        let mw_mm = ((mb.max[0] - mb.min[0]).abs().max(1e-3)) * doc_unit_to_mm;
                        let mh_mm = ((mb.max[1] - mb.min[1]).abs().max(1e-3)) * doc_unit_to_mm;
                        let needed = (mw_mm / vp_w_full).max(mh_mm / vp_h_full) * 1.08;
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
                let (vp_x0, vp_x1, vp_y0, vp_y1) = if *draw_title_block {
                    let lx0 = left + 6.0;
                    let lx1 = w_mm - right - carimbo_w - 6.0;
                    let ly0 = bottom + 6.0;
                    let ly1 = h_mm - top - 6.0;
                    let fits_left = match model_bounds {
                        Some(ref mb) => {
                            let mw_plot = ((mb.max[0] - mb.min[0]).abs().max(1e-3))
                                * doc_unit_to_mm
                                / chosen_denom;
                            let mh_plot = ((mb.max[1] - mb.min[1]).abs().max(1e-3))
                                * doc_unit_to_mm
                                / chosen_denom;
                            (lx1 - lx0) >= mw_plot * 1.06 && (ly1 - ly0) >= mh_plot * 1.06
                        }
                        None => !area_table_layers.is_empty() && (lx1 - lx0) >= 60.0,
                    };
                    if fits_left {
                        (lx0, lx1, ly0, ly1)
                    } else {
                        (vp_x0_full, vp_x1_full, vp_y0_full, vp_y1_full)
                    }
                } else {
                    (vp_x0_full, vp_x1_full, vp_y0_full, vp_y1_full)
                };
                let vp_w_mm = (vp_x1 - vp_x0).max(20.0);
                let vp_h_mm = (vp_y1 - vp_y0).max(20.0);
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
                            line_weight: Some(&LineWeightInput::Mm(0.50)),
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

                    let add_carimbo_line =
                        |doc: &mut CadDocument,
                         p0: [f64; 2],
                         p1: [f64; 2],
                         lw_mm: f64,
                         color_idx: Option<u8>,
                         summary: &mut ApplyOpsSummary|
                         -> Result<(), CadxError> {
                            let mut ln = Line::new();
                            let col = match color_idx {
                                Some(idx) => ColorInput::Index(idx),
                                None => ColorInput::Name("white".to_string()),
                            };
                            ln.common = build_common(
                                doc,
                                StyleRef {
                                    layer: Some("PRANCHA-CARIMBO"),
                                    color: Some(&col),
                                    line_weight: Some(&LineWeightInput::Mm(lw_mm)),
                                    line_type: None,
                                    transparency: None,
                                },
                                summary,
                            )?;
                            ln.start = Vector3::new(p0[0], p0[1], 0.0);
                            ln.end = Vector3::new(p1[0], p1[1], 0.0);
                            let hl = add_entity_in_space(
                                doc,
                                EntityType::Line(ln),
                                Some(&layout_space),
                            )?;
                            summary.entities_added += 1;
                            summary.created_handles.push(format_handle(hl));
                            Ok(())
                        };

                    let add_carimbo_text =
                        |doc: &mut CadDocument,
                         layer_name: &str,
                         pos: [f64; 2],
                         txt: String,
                         height_mm: f64,
                         max_w: f64,
                         att: AttachmentPoint,
                         summary: &mut ApplyOpsSummary|
                         -> Result<(), CadxError> {
                            let mut mt = MText::new();
                            mt.common = build_common(
                                doc,
                                StyleRef {
                                    layer: Some(layer_name),
                                    color: None,
                                    line_weight: None,
                                    line_type: None,
                                    transparency: None,
                                },
                                summary,
                            )?;
                            mt.insertion_point = Vector3::new(pos[0], pos[1], 0.0);
                            mt.value = txt;
                            mt.height = height_mm;
                            mt.rectangle_width = if matches!(
                                att,
                                AttachmentPoint::TopCenter
                                    | AttachmentPoint::MiddleCenter
                                    | AttachmentPoint::BottomCenter
                            ) {
                                0.0
                            } else {
                                max_w
                            };
                            mt.attachment_point = att;
                            let hm = add_entity_in_space(
                                doc,
                                EntityType::MText(Box::new(mt)),
                                Some(&layout_space),
                            )?;
                            summary.entities_added += 1;
                            summary.created_handles.push(format_handle(hm));
                            Ok(())
                        };

                    let add_carimbo_cell =
                        |doc: &mut CadDocument,
                         x0: f64,
                         y0: f64,
                         cw: f64,
                         ch: f64,
                         caption: &str,
                         value: &str,
                         bold_val: bool,
                         centered_val: bool,
                         base_val_h: f64,
                         summary: &mut ApplyOpsSummary|
                         -> Result<(), CadxError> {
                            let pad_x = 2.5_f64;
                            let max_cap_w = (cw - 2.0 * pad_x).max(8.0);
                            let cap_chars = caption.chars().count().max(1) as f64;
                            let cap_h = 1.50_f64.min(max_cap_w / (cap_chars * 0.60)).max(1.15);
                            add_carimbo_text(
                                doc,
                                "PRANCHA-CARIMBO-LBL",
                                [x0 + pad_x, y0 + ch - 1.4],
                                caption.to_string(),
                                cap_h,
                                max_cap_w,
                                AttachmentPoint::TopLeft,
                                summary,
                            )?;

                            let max_val_w = (cw - 2.0 * pad_x).max(10.0);
                            let val_chars = value.chars().count().max(1) as f64;
                            let val_h = base_val_h
                                .min(max_val_w / (val_chars * 0.64))
                                .min(ch * 0.42)
                                .max(1.60);
                            let val_layer = if bold_val {
                                "PRANCHA-TITULO"
                            } else {
                                "PRANCHA-TEXTO"
                            };
                            let (vx, att) = if centered_val {
                                (x0 + cw * 0.5, AttachmentPoint::MiddleCenter)
                            } else {
                                (x0 + pad_x, AttachmentPoint::MiddleLeft)
                            };
                            let vy = y0 + (ch - 2.8) * 0.44;
                            add_carimbo_text(
                                doc,
                                val_layer,
                                [vx, vy],
                                value.to_string(),
                                val_h,
                                max_val_w,
                                att,
                                summary,
                            )?;
                            Ok(())
                        };

                    let proj_str = project.as_deref().unwrap_or(ls.default_project);
                    let title_str = title.as_deref().unwrap_or(ls.default_title);
                    let auth_str = author.as_deref().unwrap_or(ls.default_author);
                    let sheet_str = sheet.as_deref().unwrap_or("01/01");
                    let fallback_date = match eff_locale {
                        CadLocale::EnCa | CadLocale::EnUs | CadLocale::EnGb | CadLocale::FrCa => "2026",
                        _ => "ABNT NBR",
                    };
                    let date_str = date.as_deref().unwrap_or(fallback_date);
                    let client_str = client.as_deref().unwrap_or(ls.default_client);
                    let addr_str = address.as_deref().unwrap_or(ls.default_address);
                    let disc_str = discipline.as_deref().unwrap_or("ARQ");
                    let phase_str = phase.as_deref().unwrap_or(ls.default_phase);
                    let rev_str = revision.as_deref().unwrap_or("R00");
                    let default_reg = format!(
                        "{} {} ({})",
                        ls.unit_prefix,
                        unit_info.name.to_ascii_uppercase(),
                        unit_info.symbol
                    );
                    let reg_str = registration.as_deref().unwrap_or(&default_reg);
                    let sheet_cap = format!("{} ({})", ls.sheet, paper_spec.label());

                    if tmpl_key == "minimal" {
                        // 2-row streamlined title block (30mm)
                        let r_top = carimbo_h * 0.56;
                        let y_mid = cy0 + carimbo_h - r_top;
                        add_carimbo_line(doc, [cx0, y_mid], [cx0 + carimbo_w, y_mid], 0.25, Some(8), &mut summary)?;
                        let vx_top = cx0 + carimbo_w * 0.55;
                        let vx_bot1 = cx0 + carimbo_w * 0.28;
                        let vx_bot2 = cx0 + carimbo_w * 0.56;
                        let vx_bot3 = cx0 + carimbo_w * 0.76;
                        add_carimbo_line(doc, [vx_top, y_mid], [vx_top, cy0 + carimbo_h], 0.18, Some(8), &mut summary)?;
                        for vx in [vx_bot1, vx_bot2, vx_bot3] {
                            add_carimbo_line(doc, [vx, cy0], [vx, y_mid], 0.18, Some(8), &mut summary)?;
                        }
                        add_carimbo_cell(doc, cx0, y_mid, vx_top - cx0, r_top, ls.project, proj_str, true, false, 3.0, &mut summary)?;
                        add_carimbo_cell(doc, vx_top, y_mid, cx0 + carimbo_w - vx_top, r_top, ls.drawing_title, title_str, true, false, 2.8, &mut summary)?;
                        add_carimbo_cell(doc, cx0, cy0, vx_bot1 - cx0, y_mid - cy0, ls.scale, &scale_label, true, true, 2.6, &mut summary)?;
                        add_carimbo_cell(doc, vx_bot1, cy0, vx_bot2 - vx_bot1, y_mid - cy0, ls.date, date_str, false, true, 2.2, &mut summary)?;
                        add_carimbo_cell(doc, vx_bot2, cy0, vx_bot3 - vx_bot2, y_mid - cy0, ls.revision, rev_str, false, true, 2.2, &mut summary)?;
                        add_carimbo_cell(doc, vx_bot3, cy0, cx0 + carimbo_w - vx_bot3, y_mid - cy0, &sheet_cap, sheet_str, true, true, 3.4, &mut summary)?;
                    } else if tmpl_key == "compact" {
                        // 3-row compact professional title block (48mm)
                        let r1_c = carimbo_h * 0.35;
                        let r2_c = carimbo_h * 0.33;
                        let r3_c = carimbo_h - r1_c - r2_c;
                        let y_1 = cy0 + carimbo_h - r1_c;
                        let y_2 = y_1 - r2_c;
                        add_carimbo_line(doc, [cx0, y_1], [cx0 + carimbo_w, y_1], 0.25, Some(8), &mut summary)?;
                        add_carimbo_line(doc, [cx0, y_2], [cx0 + carimbo_w, y_2], 0.20, Some(8), &mut summary)?;
                        let vx_disc = cx0 + carimbo_w * 0.22;
                        let vx_t2 = cx0 + carimbo_w * 0.65;
                        let vx_b1 = cx0 + carimbo_w * 0.38;
                        let vx_b2 = cx0 + carimbo_w * 0.56;
                        let vx_b3 = cx0 + carimbo_w * 0.72;
                        let vx_sh = cx0 + carimbo_w * 0.84;
                        add_carimbo_line(doc, [vx_disc, y_1], [vx_disc, cy0 + carimbo_h], 0.25, Some(8), &mut summary)?;
                        add_carimbo_line(doc, [vx_t2, y_2], [vx_t2, y_1], 0.18, Some(8), &mut summary)?;
                        for vx in [vx_b1, vx_b2, vx_b3, vx_sh] {
                            add_carimbo_line(doc, [vx, cy0], [vx, y_2], 0.18, Some(8), &mut summary)?;
                        }
                        if let Some(off_str) = office.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                            add_carimbo_cell(doc, cx0, y_1, vx_disc - cx0, r1_c, off_str, disc_str, true, true, 3.4, &mut summary)?;
                        } else {
                            add_carimbo_cell(doc, cx0, y_1, vx_disc - cx0, r1_c, ls.office_fallback, disc_str, true, true, 3.6, &mut summary)?;
                        }
                        add_carimbo_cell(doc, vx_disc, y_1, cx0 + carimbo_w - vx_disc, r1_c, ls.project, proj_str, true, false, 3.2, &mut summary)?;
                        add_carimbo_cell(doc, cx0, y_2, vx_t2 - cx0, r2_c, ls.drawing_title, title_str, true, false, 2.9, &mut summary)?;
                        add_carimbo_cell(doc, vx_t2, y_2, cx0 + carimbo_w - vx_t2, r2_c, ls.phase, phase_str, false, false, 2.2, &mut summary)?;
                        add_carimbo_cell(doc, cx0, cy0, vx_b1 - cx0, r3_c, ls.author, auth_str, false, false, 2.2, &mut summary)?;
                        add_carimbo_cell(doc, vx_b1, cy0, vx_b2 - vx_b1, r3_c, ls.scale, &scale_label, true, true, 2.8, &mut summary)?;
                        add_carimbo_cell(doc, vx_b2, cy0, vx_b3 - vx_b2, r3_c, ls.date, date_str, false, true, 2.1, &mut summary)?;
                        add_carimbo_cell(doc, vx_b3, cy0, vx_sh - vx_b3, r3_c, ls.revision, rev_str, false, true, 2.1, &mut summary)?;
                        add_carimbo_cell(doc, vx_sh, cy0, cx0 + carimbo_w - vx_sh, r3_c, &sheet_cap, sheet_str, true, true, 3.6, &mut summary)?;
                    } else {
                        // Executive template (Baggio+Schiavon architectural hierarchy + prominent bottom-right Sheet block)
                        let r1 = carimbo_h * 0.22;
                        let r2 = carimbo_h * 0.19;
                        let r3 = carimbo_h * 0.19;
                        let r4 = carimbo_h * 0.19;
                        let r5 = carimbo_h - (r1 + r2 + r3 + r4);

                        let y_r1 = cy0 + carimbo_h - r1;
                        let y_r2 = y_r1 - r2;
                        let y_r3 = y_r2 - r3;
                        let y_r4 = y_r3 - r4;

                        // Right prominent sheet block covers Rows 4 + 5 from vx_sheet..cx0+carimbo_w
                        let vx_sheet = cx0 + carimbo_w * 0.72;
                        for (ry, x_end, lw_mm) in [
                            (y_r1, cx0 + carimbo_w, 0.30),
                            (y_r2, cx0 + carimbo_w, 0.18),
                            (y_r3, cx0 + carimbo_w, 0.22),
                            (y_r4, vx_sheet, 0.18),
                        ] {
                            add_carimbo_line(
                                doc,
                                [cx0, ry],
                                [x_end, ry],
                                lw_mm,
                                Some(8),
                                &mut summary,
                            )?;
                        }

                        let vx_r1 = cx0 + carimbo_w * 0.24;
                        let vx_r2 = cx0 + carimbo_w * 0.56;
                        let vx_r3 = cx0 + carimbo_w * 0.68;
                        let vx_r4 = cx0 + carimbo_w * 0.45;
                        let vx_r5a = cx0 + carimbo_w * 0.24;
                        let vx_r5b = cx0 + carimbo_w * 0.48;

                        for (vx, y0_v, y1_v, lw_mm) in [
                            (vx_r1, y_r1, cy0 + carimbo_h, 0.35),
                            (vx_r2, y_r2, y_r1, 0.18),
                            (vx_r3, y_r3, y_r2, 0.18),
                            (vx_r4, y_r4, y_r3, 0.18),
                            (vx_r5a, cy0, y_r4, 0.18),
                            (vx_r5b, cy0, y_r4, 0.18),
                            (vx_sheet, cy0, y_r3, 0.35),
                        ] {
                            add_carimbo_line(
                                doc,
                                [vx, y0_v],
                                [vx, y1_v],
                                lw_mm,
                                Some(8),
                                &mut summary,
                            )?;
                        }

                        // Row 1 Left: Discipline / Office Badge
                        if let Some(off_str) = office.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                            add_carimbo_cell(
                                doc,
                                cx0,
                                y_r1,
                                vx_r1 - cx0,
                                r1,
                                off_str,
                                disc_str,
                                true,
                                true,
                                4.0,
                                &mut summary,
                            )?;
                        } else {
                            let badge_w = vx_r1 - cx0 - 4.0;
                            let badge_h = 4.6_f64
                                .min(badge_w / ((disc_str.chars().count().max(1) as f64) * 0.64))
                                .max(2.0);
                            add_carimbo_text(
                                doc,
                                "PRANCHA-TITULO",
                                [cx0 + (vx_r1 - cx0) * 0.5, y_r1 + r1 * 0.5],
                                disc_str.to_string(),
                                badge_h,
                                badge_w,
                                AttachmentPoint::MiddleCenter,
                                &mut summary,
                            )?;
                        }
                        // Row 1 Right: Project
                        add_carimbo_cell(
                            doc,
                            vx_r1,
                            y_r1,
                            cx0 + carimbo_w - vx_r1,
                            r1,
                            ls.project,
                            proj_str,
                            true,
                            false,
                            3.6,
                            &mut summary,
                        )?;
                        // Row 2: Client & Address
                        add_carimbo_cell(
                            doc,
                            cx0,
                            y_r2,
                            vx_r2 - cx0,
                            r2,
                            ls.client,
                            client_str,
                            false,
                            false,
                            2.6,
                            &mut summary,
                        )?;
                        add_carimbo_cell(
                            doc,
                            vx_r2,
                            y_r2,
                            cx0 + carimbo_w - vx_r2,
                            r2,
                            ls.address,
                            addr_str,
                            false,
                            false,
                            2.5,
                            &mut summary,
                        )?;
                        // Row 3: Drawing Content & Phase
                        add_carimbo_cell(
                            doc,
                            cx0,
                            y_r3,
                            vx_r3 - cx0,
                            r3,
                            ls.drawing_title,
                            title_str,
                            true,
                            false,
                            3.1,
                            &mut summary,
                        )?;
                        add_carimbo_cell(
                            doc,
                            vx_r3,
                            y_r3,
                            cx0 + carimbo_w - vx_r3,
                            r3,
                            ls.phase,
                            phase_str,
                            false,
                            false,
                            2.3,
                            &mut summary,
                        )?;
                        // Row 4 (left 72%): Technical Author & Registration / Units
                        add_carimbo_cell(
                            doc,
                            cx0,
                            y_r4,
                            vx_r4 - cx0,
                            r4,
                            ls.author,
                            auth_str,
                            false,
                            false,
                            2.5,
                            &mut summary,
                        )?;
                        add_carimbo_cell(
                            doc,
                            vx_r4,
                            y_r4,
                            vx_sheet - vx_r4,
                            r4,
                            ls.license_units,
                            reg_str,
                            false,
                            false,
                            2.2,
                            &mut summary,
                        )?;
                        // Row 5 (left 72%): Scale / Date / Revision
                        add_carimbo_cell(
                            doc,
                            cx0,
                            cy0,
                            vx_r5a - cx0,
                            r5,
                            ls.scale,
                            &scale_label,
                            true,
                            true,
                            3.1,
                            &mut summary,
                        )?;
                        add_carimbo_cell(
                            doc,
                            vx_r5a,
                            cy0,
                            vx_r5b - vx_r5a,
                            r5,
                            ls.date,
                            date_str,
                            false,
                            true,
                            2.3,
                            &mut summary,
                        )?;
                        add_carimbo_cell(
                            doc,
                            vx_r5b,
                            cy0,
                            vx_sheet - vx_r5b,
                            r5,
                            ls.revision,
                            rev_str,
                            false,
                            true,
                            2.3,
                            &mut summary,
                        )?;
                        // Giant Sheet Box spanning Rows 4+5 (right 28%)
                        add_carimbo_cell(
                            doc,
                            vx_sheet,
                            cy0,
                            cx0 + carimbo_w - vx_sheet,
                            r4 + r5,
                            &sheet_cap,
                            sheet_str,
                            true,
                            true,
                            6.4,
                            &mut summary,
                        )?;
                    }
                }

                // Continuous vertical right technical column (Notes -> Graphic Legend -> Area Table -> Revisions)
                if has_right_stack {
                    let col_x = w_mm - right - carimbo_w;
                    let col_gap = 4.0;
                    let mut cursor_y = h_mm - top;

                    // Subtle vertical technical column separator
                    let mut sep_ln = Line::new();
                    sep_ln.common = build_common(
                        doc,
                        StyleRef {
                            layer: Some("PRANCHA-MARGEM"),
                            color: Some(&ColorInput::Index(8)),
                            line_weight: Some(&LineWeightInput::Mm(0.20)),
                            line_type: None,
                            transparency: None,
                        },
                        &mut summary,
                    )?;
                    let sep_y0 = if *draw_title_block {
                        bottom + carimbo_h
                    } else {
                        bottom
                    };
                    sep_ln.start = Vector3::new(col_x - 3.0, sep_y0, 0.0);
                    sep_ln.end = Vector3::new(col_x - 3.0, h_mm - top, 0.0);
                    let hs = add_entity_in_space(doc, EntityType::Line(sep_ln), Some(&layout_space))?;
                    summary.entities_added += 1;
                    summary.created_handles.push(format_handle(hs));

                    if !notes.is_empty() {
                        let used = arch::emit_notes_box_entities(
                            doc,
                            [col_x, cursor_y],
                            carimbo_w,
                            notes,
                            eff_locale,
                            "PRANCHA-CARIMBO",
                            "PRANCHA-TEXTO",
                            Some(&layout_space),
                            &mut summary,
                        )?;
                        if used > 0.0 {
                            cursor_y -= used + col_gap;
                        }
                    }

                    if *include_legend_box {
                        let used = arch::emit_graphic_legend_box_entities(
                            doc,
                            [col_x, cursor_y],
                            carimbo_w,
                            eff_locale,
                            "PRANCHA-CARIMBO",
                            "PRANCHA-TEXTO",
                            Some(&layout_space),
                            &mut summary,
                        )?;
                        if used > 0.0 {
                            cursor_y -= used + col_gap;
                        }
                    }

                    if !area_table_layers.is_empty() {
                        let tbl_title = area_table_title
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(ls.area_schedule_title);
                        let tbl_row_h = if is_compact_sheet { 7.5 } else { 8.5 };
                        let _ = arch::emit_area_table_entities(
                            doc,
                            [col_x, cursor_y],
                            area_table_layers,
                            tbl_title,
                            eff_locale,
                            "PRANCHA-CARIMBO",
                            "PRANCHA-TEXTO",
                            carimbo_w,
                            tbl_row_h,
                            Some(&layout_space),
                            &mut summary,
                        )?;
                    }

                    if !revisions.is_empty() {
                        let carimbo_top = if *draw_title_block {
                            bottom + carimbo_h + col_gap
                        } else {
                            bottom
                        };
                        let _ = arch::emit_revisions_box_entities(
                            doc,
                            [col_x, carimbo_top],
                            carimbo_w,
                            revisions,
                            eff_locale,
                            "PRANCHA-CARIMBO",
                            "PRANCHA-TEXTO",
                            Some(&layout_space),
                            &mut summary,
                        )?;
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
            CadOp::AddWalls {
                segments,
                openings,
                thickness,
                wall_layer,
                hatch_layer,
                esquadria_layer,
                soleira_layer,
                wall_style,
                hatch_pattern,
                hatch_scale,
                hatch_angle_deg,
                locale,
                space,
            } => {
                if require_layers
                    && [
                        wall_layer.as_str(),
                        hatch_layer.as_str(),
                        esquadria_layer.as_str(),
                        soleira_layer.as_str(),
                    ]
                    .iter()
                    .any(|l| l.trim().is_empty() || l.trim().eq_ignore_ascii_case("0"))
                {
                    return Err(CadxError::InvalidOperation(
                        "require_layers=true: add_walls layers cannot be '0'".to_string(),
                    ));
                }
                let eff_locale = locale
                    .as_deref()
                    .map(|s| CadLocale::parse(Some(s)))
                    .unwrap_or(active_locale);
                arch::build_wall_network(
                    doc,
                    segments,
                    openings,
                    *thickness,
                    wall_layer,
                    hatch_layer,
                    esquadria_layer,
                    soleira_layer,
                    wall_style,
                    hatch_pattern,
                    *hatch_scale,
                    *hatch_angle_deg,
                    eff_locale,
                    space.as_ref(),
                    &mut summary,
                )?;
            }
            CadOp::AddDoor {
                center,
                width,
                thickness,
                angle_deg,
                swing_side,
                hinge_side,
                draw_threshold,
                door_type,
                tag,
                opening_height,
                show_label,
                locale,
                layer,
                soleira_layer,
                space,
            } => {
                if require_layers
                    && (layer.trim().is_empty()
                        || layer.trim().eq_ignore_ascii_case("0")
                        || soleira_layer.trim().is_empty()
                        || soleira_layer.trim().eq_ignore_ascii_case("0"))
                {
                    return Err(CadxError::InvalidOperation(
                        "require_layers=true: add_door layers cannot be '0'".to_string(),
                    ));
                }
                let eff_locale = locale
                    .as_deref()
                    .map(|s| CadLocale::parse(Some(s)))
                    .unwrap_or(active_locale);
                let c = center.into_vec2()?;
                arch::emit_door_entities(
                    doc,
                    [c.x, c.y],
                    *width,
                    *thickness,
                    *angle_deg,
                    *swing_side,
                    *hinge_side,
                    *draw_threshold,
                    door_type,
                    tag.as_deref(),
                    *opening_height,
                    *show_label,
                    eff_locale,
                    layer,
                    soleira_layer,
                    space.as_ref(),
                    &mut summary,
                )?;
            }
            CadOp::AddWindow {
                center,
                width,
                thickness,
                angle_deg,
                swing_side,
                tag,
                opening_height,
                sill_height,
                show_label,
                locale,
                layer,
                soleira_layer,
                space,
            } => {
                if require_layers
                    && (layer.trim().is_empty()
                        || layer.trim().eq_ignore_ascii_case("0")
                        || soleira_layer.trim().is_empty()
                        || soleira_layer.trim().eq_ignore_ascii_case("0"))
                {
                    return Err(CadxError::InvalidOperation(
                        "require_layers=true: add_window layers cannot be '0'".to_string(),
                    ));
                }
                let eff_locale = locale
                    .as_deref()
                    .map(|s| CadLocale::parse(Some(s)))
                    .unwrap_or(active_locale);
                let c = center.into_vec2()?;
                arch::emit_window_entities(
                    doc,
                    [c.x, c.y],
                    *width,
                    *thickness,
                    *angle_deg,
                    *swing_side,
                    tag.as_deref(),
                    *opening_height,
                    *sill_height,
                    *show_label,
                    eff_locale,
                    layer,
                    soleira_layer,
                    space.as_ref(),
                    &mut summary,
                )?;
            }
            CadOp::AddShrub {
                center,
                radius,
                style,
                layer,
                space,
            } => {
                if require_layers && (layer.trim().is_empty() || layer.trim().eq_ignore_ascii_case("0")) {
                    return Err(CadxError::InvalidOperation(
                        "require_layers=true: add_shrub layer cannot be '0'".to_string(),
                    ));
                }
                let c = center.into_vec2()?;
                arch::emit_shrub_entities(
                    doc,
                    [c.x, c.y],
                    *radius,
                    style,
                    layer,
                    space.as_ref(),
                    &mut summary,
                )?;
            }
            CadOp::AddLevelMark {
                position,
                elevation,
                radius,
                locale,
                layer,
                space,
            } => {
                if require_layers && (layer.trim().is_empty() || layer.trim().eq_ignore_ascii_case("0")) {
                    return Err(CadxError::InvalidOperation(
                        "require_layers=true: add_level_mark layer cannot be '0'".to_string(),
                    ));
                }
                let eff_locale = locale
                    .as_deref()
                    .map(|s| CadLocale::parse(Some(s)))
                    .unwrap_or(active_locale);
                let p = position.into_vec2()?;
                arch::emit_level_mark_entities(
                    doc,
                    [p.x, p.y],
                    elevation,
                    *radius,
                    eff_locale,
                    layer,
                    space.as_ref(),
                    &mut summary,
                )?;
            }
            CadOp::AddScaleBar {
                position,
                total_length,
                divisions,
                bar_height,
                unit_label,
                layer,
                space,
            } => {
                if require_layers && (layer.trim().is_empty() || layer.trim().eq_ignore_ascii_case("0")) {
                    return Err(CadxError::InvalidOperation(
                        "require_layers=true: add_scale_bar layer cannot be '0'".to_string(),
                    ));
                }
                let p = position.into_vec2()?;
                arch::emit_scale_bar_entities(
                    doc,
                    [p.x, p.y],
                    *total_length,
                    *divisions,
                    *bar_height,
                    unit_label,
                    layer,
                    space.as_ref(),
                    &mut summary,
                )?;
            }
            CadOp::AddViewTitle {
                position,
                title,
                scale_label,
                number,
                subtitle,
                show_circle,
                layer,
                height,
                space,
            } => {
                if require_layers && (layer.trim().is_empty() || layer.trim().eq_ignore_ascii_case("0")) {
                    return Err(CadxError::InvalidOperation(
                        "require_layers=true: add_view_title layer cannot be '0'".to_string(),
                    ));
                }
                let p = position.into_vec2()?;
                arch::emit_view_title_entities(
                    doc,
                    [p.x, p.y],
                    title,
                    scale_label,
                    number,
                    subtitle.as_deref(),
                    *show_circle,
                    layer,
                    *height,
                    space.as_ref(),
                    &mut summary,
                )?;
            }
            CadOp::AddNorthArrow {
                position,
                radius,
                rotation_deg,
                style,
                layer,
                space,
            } => {
                if require_layers && (layer.trim().is_empty() || layer.trim().eq_ignore_ascii_case("0")) {
                    return Err(CadxError::InvalidOperation(
                        "require_layers=true: add_north_arrow layer cannot be '0'".to_string(),
                    ));
                }
                let p = position.into_vec2()?;
                arch::emit_north_arrow_entities(
                    doc,
                    [p.x, p.y],
                    *radius,
                    *rotation_deg,
                    style,
                    layer,
                    space.as_ref(),
                    &mut summary,
                )?;
            }
            CadOp::AddEntryArrow {
                position,
                angle_deg,
                size,
                label,
                layer,
                space,
            } => {
                if require_layers && (layer.trim().is_empty() || layer.trim().eq_ignore_ascii_case("0")) {
                    return Err(CadxError::InvalidOperation(
                        "require_layers=true: add_entry_arrow layer cannot be '0'".to_string(),
                    ));
                }
                let p = position.into_vec2()?;
                arch::emit_entry_arrow_entities(
                    doc,
                    [p.x, p.y],
                    *angle_deg,
                    *size,
                    label.as_deref(),
                    layer,
                    space.as_ref(),
                    &mut summary,
                )?;
            }
            CadOp::AddAreaTable {
                position,
                layers,
                title,
                locale,
                layer,
                text_layer,
                width,
                row_height,
                space,
            } => {
                if require_layers
                    && (layer.trim().is_empty()
                        || layer.trim().eq_ignore_ascii_case("0")
                        || text_layer.trim().is_empty()
                        || text_layer.trim().eq_ignore_ascii_case("0"))
                {
                    return Err(CadxError::InvalidOperation(
                        "require_layers=true: add_area_table layers cannot be '0'".to_string(),
                    ));
                }
                let eff_locale = locale
                    .as_deref()
                    .map(|s| CadLocale::parse(Some(s)))
                    .unwrap_or(active_locale);
                let p = position.into_vec2()?;
                let _ = arch::emit_area_table_entities(
                    doc,
                    [p.x, p.y],
                    layers,
                    title,
                    eff_locale,
                    layer,
                    text_layer,
                    *width,
                    *row_height,
                    space.as_ref(),
                    &mut summary,
                )?;
            }
            CadOp::AddFurniture {
                item,
                position,
                angle_deg,
                facing,
                against_wall,
                anchor,
                width,
                depth,
                flip_x,
                label,
                layer,
                space,
            } => {
                if require_layers
                    && layer
                        .as_deref()
                        .is_some_and(|l| l.trim().is_empty() || l.trim().eq_ignore_ascii_case("0"))
                {
                    return Err(CadxError::InvalidOperation(
                        "require_layers=true: add_furniture layer cannot be '0'".to_string(),
                    ));
                }
                let p = position.into_vec2()?;
                furniture::emit_furniture_entities(
                    doc,
                    item,
                    [p.x, p.y],
                    *angle_deg,
                    facing.as_deref(),
                    against_wall.as_deref(),
                    anchor.as_deref(),
                    *width,
                    *depth,
                    *flip_x,
                    label.as_deref(),
                    layer.as_deref(),
                    space.as_ref(),
                    &mut summary,
                )?;
            }
            CadOp::AddColumn {
                center,
                width,
                depth,
                angle_deg,
                shape,
                layer,
                hatch_layer,
                space,
            } => {
                if require_layers
                    && (layer.trim().is_empty()
                        || layer.trim().eq_ignore_ascii_case("0")
                        || hatch_layer.trim().is_empty()
                        || hatch_layer.trim().eq_ignore_ascii_case("0"))
                {
                    return Err(CadxError::InvalidOperation(
                        "require_layers=true: add_column layers cannot be '0'".to_string(),
                    ));
                }
                let c = center.into_vec2()?;
                arch::emit_column_entities(
                    doc,
                    [c.x, c.y],
                    *width,
                    *depth,
                    *angle_deg,
                    shape,
                    layer,
                    hatch_layer,
                    space.as_ref(),
                    &mut summary,
                )?;
            }
            CadOp::AddSectionLine {
                start,
                end,
                label,
                arrow_side,
                marker_scale,
                layer,
                space,
            } => {
                if require_layers && (layer.trim().is_empty() || layer.trim().eq_ignore_ascii_case("0")) {
                    return Err(CadxError::InvalidOperation(
                        "require_layers=true: add_section_line layer cannot be '0'".to_string(),
                    ));
                }
                let s = start.into_vec2()?;
                let e = end.into_vec2()?;
                arch::emit_section_line_entities(
                    doc,
                    [s.x, s.y],
                    [e.x, e.y],
                    label,
                    *arrow_side,
                    *marker_scale,
                    layer,
                    space.as_ref(),
                    &mut summary,
                )?;
            }
            CadOp::AddProjection {
                points,
                closed,
                label,
                label_position,
                text_height,
                layer,
                space,
            } => {
                if require_layers && (layer.trim().is_empty() || layer.trim().eq_ignore_ascii_case("0")) {
                    return Err(CadxError::InvalidOperation(
                        "require_layers=true: add_projection layer cannot be '0'".to_string(),
                    ));
                }
                let mut pts2 = Vec::with_capacity(points.len());
                for pt in points {
                    let v = pt.into_vec2()?;
                    pts2.push([v.x, v.y]);
                }
                let lpos = match label_position {
                    Some(lp) => {
                        let v = lp.into_vec2()?;
                        Some([v.x, v.y])
                    }
                    None => None,
                };
                arch::emit_projection_entities(
                    doc,
                    &pts2,
                    *closed,
                    label.as_deref(),
                    lpos,
                    *text_height,
                    layer,
                    space.as_ref(),
                    &mut summary,
                )?;
            }
            CadOp::AddStair {
                start,
                width,
                tread_depth,
                num_steps,
                angle_deg,
                break_step,
                up_label,
                layer,
                space,
            } => {
                if require_layers && (layer.trim().is_empty() || layer.trim().eq_ignore_ascii_case("0")) {
                    return Err(CadxError::InvalidOperation(
                        "require_layers=true: add_stair layer cannot be '0'".to_string(),
                    ));
                }
                let s = start.into_vec2()?;
                let up = up_label
                    .as_deref()
                    .unwrap_or(active_locale.strings().up_label);
                arch::emit_stair_entities(
                    doc,
                    [s.x, s.y],
                    *width,
                    *tread_depth,
                    *num_steps,
                    *angle_deg,
                    *break_step,
                    up,
                    layer,
                    space.as_ref(),
                    &mut summary,
                )?;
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
