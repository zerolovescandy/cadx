use std::collections::{BTreeMap, HashSet};
use std::f64::consts::PI;

use acadrust::entities::{AttachmentPoint, Dimension, Hatch};
use acadrust::objects::ObjectType;
use acadrust::types::{Color, Vector3};
use acadrust::{CadDocument, EntityType};
use pdf_writer::types::{LineCapStyle, LineJoinStyle};
use pdf_writer::{Content, Name, Pdf, Rect, Ref, Str};
use serde::{Deserialize, Serialize};

use crate::cad::ctb::{EndCapStyle, JoinStyle, PlotStyleTable};
use crate::cad::geometry::{
    arc_sweep_radians, block_unit_scale, effective_entity_layer, effective_line_weight_mm,
    effective_linetype, effective_opacity, entity_bounds, extract_viewport_clip_polygon,
    insert_instance_offsets, is_entity_plottable, is_layer_frozen_in_viewport, matches_filter,
    sample_bulge_segment, sample_spline_points, viewport_frozen_layer_names, viewport_is_active,
    viewport_model_to_paper_transform, wipeout_world_polygon_2d, Bounds3D, EntityFilter,
    RegionFilter,
};
use crate::cad::io::{collect_space_entities, SpaceSelector};
use crate::cad::locale::CadLocale;
use crate::cad::text::{expand_cad_control_codes, parse_mtext_styled_lines, strip_mtext_formatting};
use crate::cad::units::unit_from_code;
use crate::error::CadxError;
use crate::output::round4;

const MM_TO_PT: f64 = 72.0 / 25.4;
const MAX_PLOT_BLOCK_DEPTH: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaperSize {
    A4,
    A3,
    A2,
    A1,
    A0,
    Custom { width_mm: f64, height_mm: f64 },
}

impl PaperSize {
    pub fn parse(spec: &str) -> Result<Self, CadxError> {
        let trimmed = spec.trim();
        let upper = trimmed.to_ascii_uppercase();
        match upper.as_str() {
            "A4" => Ok(Self::A4),
            "A3" => Ok(Self::A3),
            "A2" => Ok(Self::A2),
            "A1" => Ok(Self::A1),
            "A0" => Ok(Self::A0),
            _ => {
                let cleaned = upper.trim_end_matches("MM").trim();
                let parts: Vec<&str> = cleaned
                    .split(['x', 'X', ','])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                if parts.len() == 2 {
                    let w: f64 = parts[0].parse().map_err(|_| {
                        CadxError::InvalidOperation(format!("invalid paper size: {spec}"))
                    })?;
                    let h: f64 = parts[1].parse().map_err(|_| {
                        CadxError::InvalidOperation(format!("invalid paper size: {spec}"))
                    })?;
                    if w <= 10.0 || h <= 10.0 || !w.is_finite() || !h.is_finite() {
                        return Err(CadxError::InvalidOperation(format!(
                            "paper dimensions must be > 10mm: {spec}"
                        )));
                    }
                    Ok(Self::Custom {
                        width_mm: w,
                        height_mm: h,
                    })
                } else {
                    Err(CadxError::InvalidOperation(format!(
                        "unsupported paper size '{spec}' (use A4, A3, A2, A1, A0, or WxH in mm)"
                    )))
                }
            }
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::A4 => "A4".to_string(),
            Self::A3 => "A3".to_string(),
            Self::A2 => "A2".to_string(),
            Self::A1 => "A1".to_string(),
            Self::A0 => "A0".to_string(),
            Self::Custom {
                width_mm,
                height_mm,
            } => format!("{}x{}mm", round4(*width_mm), round4(*height_mm)),
        }
    }

    /// Base (short, long) dimensions in mm.
    pub fn base_dimensions_mm(&self) -> (f64, f64) {
        match self {
            Self::A4 => (210.0, 297.0),
            Self::A3 => (297.0, 420.0),
            Self::A2 => (420.0, 594.0),
            Self::A1 => (594.0, 841.0),
            Self::A0 => (841.0, 1189.0),
            Self::Custom {
                width_mm,
                height_mm,
            } => (*width_mm, *height_mm),
        }
    }

    pub fn default_margin_mm(&self) -> f64 {
        match self {
            Self::A4 => 15.0,
            Self::A3 => 20.0,
            Self::A2 => 25.0,
            Self::A1 | Self::A0 => 40.0,
            Self::Custom {
                width_mm,
                height_mm,
            } => (width_mm.min(*height_mm) * 0.05).clamp(10.0, 40.0),
        }
    }

    /// ABNT normative technical sheet margins (25 mm binding left margin, 10 mm top/right/bottom).
    pub fn default_margins_abnt(&self) -> MarginsMm {
        let _ = self.base_dimensions_mm();
        MarginsMm {
            top: 10.0,
            right: 10.0,
            bottom: 10.0,
            left: 25.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    #[default]
    Auto,
    Portrait,
    Landscape,
}

impl Orientation {
    pub fn parse(s: &str) -> Result<Self, CadxError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "portrait" => Ok(Self::Portrait),
            "landscape" => Ok(Self::Landscape),
            other => Err(CadxError::InvalidOperation(format!(
                "invalid orientation '{other}' (expected auto, portrait, or landscape)"
            ))),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Portrait => "portrait",
            Self::Landscape => "landscape",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct MarginsMm {
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub left: f64,
}

impl MarginsMm {
    pub fn uniform(mm: f64) -> Self {
        Self {
            top: mm,
            right: mm,
            bottom: mm,
            left: mm,
        }
    }

    pub fn validate(&self, page_w_mm: f64, page_h_mm: f64) -> Result<(), CadxError> {
        let vals = [self.top, self.right, self.bottom, self.left];
        if vals.iter().any(|v| !v.is_finite() || *v < 0.0) {
            return Err(CadxError::InvalidOperation(
                "margins must be finite non-negative numbers in mm".to_string(),
            ));
        }
        if self.left + self.right >= page_w_mm - 5.0 {
            return Err(CadxError::InvalidOperation(format!(
                "horizontal margins ({:.1}mm + {:.1}mm) exceed page width ({:.1}mm)",
                self.left, self.right, page_w_mm
            )));
        }
        if self.top + self.bottom >= page_h_mm - 5.0 {
            return Err(CadxError::InvalidOperation(format!(
                "vertical margins ({:.1}mm + {:.1}mm) exceed page height ({:.1}mm)",
                self.top, self.bottom, page_h_mm
            )));
        }
        Ok(())
    }

    pub fn rounded(&self) -> Self {
        Self {
            top: round4(self.top),
            right: round4(self.right),
            bottom: round4(self.bottom),
            left: round4(self.left),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PaperSelection {
    #[default]
    Auto,
    Explicit(PaperSize),
}

impl PaperSelection {
    pub fn parse(spec: &str) -> Result<Self, CadxError> {
        if spec.trim().eq_ignore_ascii_case("auto") {
            Ok(Self::Auto)
        } else {
            Ok(Self::Explicit(PaperSize::parse(spec)?))
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DwgPlotStandard {
    pub paper: PaperSize,
    pub orientation: Orientation,
    pub margins: MarginsMm,
}

fn match_iso_paper(w_mm: f64, h_mm: f64) -> PaperSize {
    let a = w_mm.min(h_mm);
    let b = w_mm.max(h_mm);
    for (paper, sw, lw) in [
        (PaperSize::A4, 210.0, 297.0),
        (PaperSize::A3, 297.0, 420.0),
        (PaperSize::A2, 420.0, 594.0),
        (PaperSize::A1, 594.0, 841.0),
        (PaperSize::A0, 841.0, 1189.0),
    ] {
        if (a - sw).abs() <= 5.0 && (b - lw).abs() <= 5.0 {
            return paper;
        }
    }
    PaperSize::Custom {
        width_mm: round4(a),
        height_mm: round4(b),
    }
}

fn extract_layout_standard(layout: &acadrust::objects::Layout) -> Option<DwgPlotStandard> {
    let unit_to_mm = if layout.plot_paper_units == 0 {
        25.4
    } else {
        1.0
    };
    let mut w = layout.paper_width * unit_to_mm;
    let mut h = layout.paper_height * unit_to_mm;
    if !w.is_finite() || !h.is_finite() || w <= 10.0 || h <= 10.0 {
        return None;
    }
    if matches!(layout.plot_rotation, 1 | 3) {
        std::mem::swap(&mut w, &mut h);
    }
    let paper = match_iso_paper(w, h);
    let orientation = if w >= h {
        Orientation::Landscape
    } else {
        Orientation::Portrait
    };

    let raw_margins = MarginsMm {
        top: (layout.plot_margin_top * unit_to_mm).max(0.0),
        right: (layout.plot_margin_right * unit_to_mm).max(0.0),
        bottom: (layout.plot_margin_bottom * unit_to_mm).max(0.0),
        left: (layout.plot_margin_left * unit_to_mm).max(0.0),
    };
    let all_tiny = raw_margins.top < 1.0
        && raw_margins.right < 1.0
        && raw_margins.bottom < 1.0
        && raw_margins.left < 1.0;
    let candidate = if all_tiny {
        paper.default_margins_abnt()
    } else {
        MarginsMm {
            top: raw_margins.top.max(8.0),
            right: raw_margins.right.max(8.0),
            bottom: raw_margins.bottom.max(8.0),
            left: raw_margins.left.max(8.0),
        }
    };
    let margins = if candidate.validate(w.max(h), w.min(h)).is_ok()
        && candidate.validate(w, h).is_ok()
    {
        candidate
    } else {
        paper.default_margins_abnt()
    };
    Some(DwgPlotStandard {
        paper,
        orientation,
        margins,
    })
}

/// Detect existing plot settings (paper size, orientation, margins) stored in the DWG/DXF layouts.
pub fn detect_dwg_plot_standard(
    doc: &CadDocument,
    space: &SpaceSelector,
) -> Option<DwgPlotStandard> {
    let mut model_std: Option<DwgPlotStandard> = None;
    let mut first_sheet_std: Option<DwgPlotStandard> = None;

    for obj in doc.objects.values() {
        let ObjectType::Layout(layout) = obj else {
            continue;
        };
        if let SpaceSelector::Layout(target) = space {
            if layout.name.eq_ignore_ascii_case(target) {
                return extract_layout_standard(layout);
            }
            continue;
        }
        let Some(std_cfg) = extract_layout_standard(layout) else {
            continue;
        };
        if layout.name.eq_ignore_ascii_case("Model") {
            model_std = Some(std_cfg);
        } else if first_sheet_std.is_none() {
            first_sheet_std = Some(std_cfg);
        }
    }

    match space {
        SpaceSelector::Paper => first_sheet_std,
        SpaceSelector::Model | SpaceSelector::All => model_std.or(first_sheet_std),
        SpaceSelector::Layout(_) => None,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PlotLegendEntry {
    pub layer: String,
    pub label: String,
    pub color_hex: String,
    pub line_type: String,
    pub entities: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlotStyle {
    #[default]
    Color,
    Monochrome,
    Architectural,
}

impl PlotStyle {
    pub fn parse(raw: Option<&str>, monochrome: bool) -> Result<Self, CadxError> {
        if let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) {
            match s.to_ascii_lowercase().as_str() {
                "architectural" | "arch" | "arq" => Ok(Self::Architectural),
                "monochrome" | "mono" | "bw" | "pb" => Ok(Self::Monochrome),
                "color" | "colour" | "cad" => Ok(Self::Color),
                _ => Err(CadxError::InvalidOperation(format!(
                    "unsupported plot style '{s}' (use color, monochrome, or architectural)"
                ))),
            }
        } else if monochrome {
            Ok(Self::Monochrome)
        } else {
            Ok(Self::Color)
        }
    }
}

#[derive(Debug, Clone)]
pub struct PlotOptions {
    pub space: SpaceSelector,
    pub filter: EntityFilter,
    pub region: Option<RegionFilter>,
    pub paper: PaperSelection,
    pub orientation: Orientation,
    pub margins: Option<MarginsMm>,
    pub show_frame: bool,
    pub show_labels: bool,
    pub show_legend: bool,
    pub layer_descriptions: BTreeMap<String, String>,
    pub include_hidden: bool,
    pub monochrome: bool,
    pub style: PlotStyle,
    pub locale: Option<CadLocale>,
    pub title: Option<String>,
    pub plot_style_table: Option<PlotStyleTable>,
}

impl PlotOptions {
    pub fn effective_style(&self) -> PlotStyle {
        if self.style != PlotStyle::Color {
            self.style
        } else if self.monochrome {
            PlotStyle::Monochrome
        } else {
            PlotStyle::Color
        }
    }
}

impl Default for PlotOptions {
    fn default() -> Self {
        Self {
            space: SpaceSelector::Model,
            filter: EntityFilter::default(),
            region: None,
            paper: PaperSelection::Auto,
            orientation: Orientation::Auto,
            margins: None,
            show_frame: true,
            show_labels: true,
            show_legend: true,
            layer_descriptions: BTreeMap::new(),
            include_hidden: false,
            monochrome: false,
            style: PlotStyle::Color,
            locale: None,
            title: None,
            plot_style_table: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PlotPageDigest {
    pub layout: String,
    pub paper: String,
    pub paper_source: &'static str,
    pub orientation: String,
    pub page_size_mm: [f64; 2],
    pub requested_margins_mm: MarginsMm,
    pub actual_margins_mm: MarginsMm,
    pub margin_ok: bool,
    pub scale_mm_per_unit: f64,
    pub entities_rendered: usize,
}

#[derive(Debug, Clone)]
pub struct PlotResult {
    pub pdf_bytes: Vec<u8>,
    pub entities_rendered: usize,
    pub paper: String,
    pub paper_source: &'static str,
    pub orientation: String,
    pub page_size_mm: [f64; 2],
    pub requested_margins_mm: MarginsMm,
    pub actual_margins_mm: MarginsMm,
    pub margin_ok: bool,
    pub scale_mm_per_unit: f64,
    pub bounds: Option<Bounds3D>,
    pub legend: Vec<PlotLegendEntry>,
    pub pages_count: usize,
    pub pages: Vec<PlotPageDigest>,
}

#[derive(Clone, Copy)]
struct Mat2D {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    tx: f64,
    ty: f64,
}

impl Mat2D {
    fn identity() -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            tx: 0.0,
            ty: 0.0,
        }
    }

    fn apply(&self, x: f64, y: f64) -> [f64; 2] {
        [
            self.a * x + self.c * y + self.tx,
            self.b * x + self.d * y + self.ty,
        ]
    }

    fn scale_factor(&self) -> f64 {
        ((self.a.hypot(self.b) + self.c.hypot(self.d)) * 0.5).max(1e-9)
    }

    fn then(&self, inner: &Self) -> Self {
        Self {
            a: self.a * inner.a + self.c * inner.b,
            b: self.b * inner.a + self.d * inner.b,
            c: self.a * inner.c + self.c * inner.d,
            d: self.b * inner.c + self.d * inner.d,
            tx: self.a * inner.tx + self.c * inner.ty + self.tx,
            ty: self.b * inner.tx + self.d * inner.ty + self.ty,
        }
    }

    fn for_insert(
        base_point: Vector3,
        insert_point: Vector3,
        sx: f64,
        sy: f64,
        rotation: f64,
    ) -> Self {
        let (sin_r, cos_r) = rotation.sin_cos();
        let a = sx * cos_r;
        let b = sx * sin_r;
        let c = -sy * sin_r;
        let d = sy * cos_r;
        let tx = insert_point.x - (a * base_point.x + c * base_point.y);
        let ty = insert_point.y - (b * base_point.x + d * base_point.y);
        Self { a, b, c, d, tx, ty }
    }
}

struct PdfViewport {
    min_x: f64,
    min_y: f64,
    offset_x_mm: f64,
    offset_y_mm: f64,
    scale_mm_per_unit: f64,
    page_w_mm: f64,
    page_h_mm: f64,
    plotted_min_mm: [f64; 2],
    plotted_max_mm: [f64; 2],
    has_plotted: bool,
    tracking: bool,
    clip_mm: Option<[f64; 4]>,
}

impl PdfViewport {
    fn new(
        bounds: &Bounds3D,
        page_w_mm: f64,
        page_h_mm: f64,
        draw_left_mm: f64,
        draw_right_mm: f64,
        draw_bottom_mm: f64,
        draw_top_mm: f64,
    ) -> Self {
        let span_x = (bounds.max[0] - bounds.min[0]).abs().max(1e-6);
        let span_y = (bounds.max[1] - bounds.min[1]).abs().max(1e-6);
        let avail_w = (draw_right_mm - draw_left_mm).max(1.0);
        let avail_h = (draw_top_mm - draw_bottom_mm).max(1.0);
        let scale = (avail_w / span_x).min(avail_h / span_y);
        let draw_w = span_x * scale;
        let draw_h = span_y * scale;
        let offset_x_mm = draw_left_mm + (avail_w - draw_w) * 0.5;
        let offset_y_mm = draw_bottom_mm + (avail_h - draw_h) * 0.5;
        Self {
            min_x: bounds.min[0],
            min_y: bounds.min[1],
            offset_x_mm,
            offset_y_mm,
            scale_mm_per_unit: scale,
            page_w_mm,
            page_h_mm,
            plotted_min_mm: [f64::INFINITY, f64::INFINITY],
            plotted_max_mm: [f64::NEG_INFINITY, f64::NEG_INFINITY],
            has_plotted: false,
            tracking: true,
            clip_mm: None,
        }
    }

    fn paper_1_to_1(page_w_mm: f64, page_h_mm: f64) -> Self {
        Self {
            min_x: 0.0,
            min_y: 0.0,
            offset_x_mm: 0.0,
            offset_y_mm: 0.0,
            scale_mm_per_unit: 1.0,
            page_w_mm,
            page_h_mm,
            plotted_min_mm: [f64::INFINITY, f64::INFINITY],
            plotted_max_mm: [f64::NEG_INFINITY, f64::NEG_INFINITY],
            has_plotted: false,
            tracking: true,
            clip_mm: None,
        }
    }

    fn map_pt(&mut self, world: [f64; 2]) -> [f32; 2] {
        let xmm = self.offset_x_mm + (world[0] - self.min_x) * self.scale_mm_per_unit;
        let ymm = self.offset_y_mm + (world[1] - self.min_y) * self.scale_mm_per_unit;
        if self.tracking && xmm.is_finite() && ymm.is_finite() {
            let (tx, ty) = match self.clip_mm {
                Some([cmin_x, cmin_y, cmax_x, cmax_y]) => {
                    (xmm.clamp(cmin_x, cmax_x), ymm.clamp(cmin_y, cmax_y))
                }
                None => (xmm, ymm),
            };
            self.has_plotted = true;
            self.plotted_min_mm[0] = self.plotted_min_mm[0].min(tx);
            self.plotted_min_mm[1] = self.plotted_min_mm[1].min(ty);
            self.plotted_max_mm[0] = self.plotted_max_mm[0].max(tx);
            self.plotted_max_mm[1] = self.plotted_max_mm[1].max(ty);
        }
        [(xmm * MM_TO_PT) as f32, (ymm * MM_TO_PT) as f32]
    }

    fn map_untracked(&self, xmm: f64, ymm: f64) -> [f32; 2] {
        [(xmm * MM_TO_PT) as f32, (ymm * MM_TO_PT) as f32]
    }

    fn actual_margins_mm(&self, requested: &MarginsMm) -> MarginsMm {
        if !self.has_plotted {
            return requested.rounded();
        }
        MarginsMm {
            left: round4(self.plotted_min_mm[0]),
            right: round4(self.page_w_mm - self.plotted_max_mm[0]),
            bottom: round4(self.plotted_min_mm[1]),
            top: round4(self.page_h_mm - self.plotted_max_mm[1]),
        }
    }
}

struct AlphaRegistry {
    by_pct: BTreeMap<u8, (String, Ref)>,
    next_id: i32,
}

impl AlphaRegistry {
    fn new(start_ref_id: i32) -> Self {
        Self {
            by_pct: BTreeMap::new(),
            next_id: start_ref_id,
        }
    }

    fn name_for(&mut self, alpha: f64) -> Option<String> {
        let pct = (alpha.clamp(0.05, 1.0) * 100.0).round() as u8;
        if pct >= 99 {
            return None;
        }
        if let Some((name, _)) = self.by_pct.get(&pct) {
            return Some(name.clone());
        }
        let name = format!("GS{pct}");
        let r = Ref::new(self.next_id);
        self.next_id += 1;
        self.by_pct.insert(pct, (name.clone(), r));
        Some(name)
    }
}

struct BuiltPdfPage {
    page_w_pt: f32,
    page_h_pt: f32,
    content: Content,
    alpha_pcts: Vec<u8>,
    digest: PlotPageDigest,
    bounds: Option<Bounds3D>,
    legend: Vec<PlotLegendEntry>,
}

/// Plot filtered entities of a `CadDocument` directly to a vector PDF byte buffer.
pub fn plot_pdf(doc: &CadDocument, opts: &PlotOptions) -> Result<PlotResult, CadxError> {
    let page = build_plot_page(doc, opts, opts.space.label())?;
    let digest = page.digest.clone();
    let bounds = page.bounds;
    let legend = page.legend.clone();
    let pdf_bytes = assemble_pdf_pages(vec![page]);
    Ok(PlotResult {
        pdf_bytes,
        entities_rendered: digest.entities_rendered,
        paper: digest.paper,
        paper_source: digest.paper_source,
        orientation: digest.orientation,
        page_size_mm: digest.page_size_mm,
        requested_margins_mm: digest.requested_margins_mm,
        actual_margins_mm: digest.actual_margins_mm,
        margin_ok: digest.margin_ok,
        scale_mm_per_unit: digest.scale_mm_per_unit,
        bounds,
        legend,
        pages_count: 1,
        pages: Vec::new(),
    })
}

/// Plot all non-empty Paper Space layouts (ordered by `tab_order`, falling back to Model Space)
/// into a single multi-page vector PDF byte buffer.
pub fn plot_pdf_all_layouts(doc: &CadDocument, opts: &PlotOptions) -> Result<PlotResult, CadxError> {
    opts.filter.validate()?;
    if let Some(ref r) = opts.region {
        r.validate()?;
    }

    let mut sheet_layouts: Vec<(i16, String)> = Vec::new();
    for obj in doc.objects.values() {
        if let ObjectType::Layout(layout) = obj {
            if !layout.name.eq_ignore_ascii_case("Model") {
                sheet_layouts.push((layout.tab_order, layout.name.clone()));
            }
        }
    }
    sheet_layouts.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut target_layouts: Vec<String> = Vec::new();
    for (_, name) in sheet_layouts {
        let sel = SpaceSelector::Layout(name.clone());
        if let Ok(ents) = collect_space_entities(doc, &sel) {
            let has_drawable = ents.iter().any(|ent| {
                !matches!(ent, EntityType::Viewport(v) if v.id == 1)
                    && (opts.include_hidden || is_entity_plottable(doc, ent, None))
                    && matches_filter(doc, ent, &opts.filter)
            });
            if has_drawable {
                target_layouts.push(name);
            }
        }
    }

    let built_pages = if target_layouts.is_empty() {
        vec![build_plot_page(doc, opts, opts.space.label())?]
    } else {
        let mut pages = Vec::with_capacity(target_layouts.len());
        for layout_name in target_layouts {
            let mut page_opts = opts.clone();
            page_opts.space = SpaceSelector::Layout(layout_name.clone());
            pages.push(build_plot_page(doc, &page_opts, layout_name)?);
        }
        pages
    };

    let pages_count = built_pages.len();
    let digests: Vec<PlotPageDigest> = built_pages.iter().map(|p| p.digest.clone()).collect();
    let total_entities: usize = digests.iter().map(|d| d.entities_rendered).sum();
    let all_margins_ok = digests.iter().all(|d| d.margin_ok);
    let first = &built_pages[0];
    let first_digest = first.digest.clone();
    let first_bounds = first.bounds;
    let first_legend = first.legend.clone();

    let pdf_bytes = assemble_pdf_pages(built_pages);

    Ok(PlotResult {
        pdf_bytes,
        entities_rendered: total_entities,
        paper: first_digest.paper,
        paper_source: first_digest.paper_source,
        orientation: first_digest.orientation,
        page_size_mm: first_digest.page_size_mm,
        requested_margins_mm: first_digest.requested_margins_mm,
        actual_margins_mm: first_digest.actual_margins_mm,
        margin_ok: all_margins_ok,
        scale_mm_per_unit: first_digest.scale_mm_per_unit,
        bounds: first_bounds,
        legend: first_legend,
        pages_count,
        pages: digests,
    })
}

fn build_plot_page(
    doc: &CadDocument,
    opts: &PlotOptions,
    layout_label: String,
) -> Result<BuiltPdfPage, CadxError> {
    opts.filter.validate()?;
    if let Some(ref r) = opts.region {
        r.validate()?;
    }

    let space_entities = collect_space_entities(doc, &opts.space)?;
    let mut selected: Vec<&EntityType> = Vec::new();
    let mut view_bounds: Option<Bounds3D> = None;

    for ent in space_entities {
        if !opts.include_hidden && !is_entity_plottable(doc, ent, None) {
            continue;
        }
        if !matches_filter(doc, ent, &opts.filter) {
            continue;
        }
        // Root Paper Space viewport (id == 1) is never drawn and often carries arbitrary default extents.
        if matches!(ent, EntityType::Viewport(v) if v.id == 1) {
            continue;
        }
        let eb = entity_bounds(doc, ent);
        if let Some(ref reg) = opts.region {
            match eb {
                Some(b) if reg.matches(&b) => {}
                _ => continue,
            }
        }
        if let Some(b) = eb {
            match &mut view_bounds {
                Some(acc) => acc.merge(&b),
                None => view_bounds = Some(b),
            }
        }
        selected.push(ent);
    }

    if let Some(ref reg) = opts.region {
        if view_bounds.is_none() {
            view_bounds = Some(Bounds3D {
                min: [reg.min_x, reg.min_y, 0.0],
                max: [reg.max_x, reg.max_y, 0.0],
            });
        }
    }

    let (resolved_paper, paper_source, dwg_std) = match opts.paper {
        PaperSelection::Explicit(p) => (p, "explicit", None),
        PaperSelection::Auto => match detect_dwg_plot_standard(doc, &opts.space) {
            Some(std_cfg) => (std_cfg.paper, "dwg_layout", Some(std_cfg)),
            None => (PaperSize::A0, "default_a0", None),
        },
    };

    let (base_w, base_h) = resolved_paper.base_dimensions_mm();
    let requested_orientation = match opts.orientation {
        Orientation::Auto => dwg_std
            .map(|s| s.orientation)
            .unwrap_or(Orientation::Auto),
        other => other,
    };
    let resolved_orientation = match requested_orientation {
        Orientation::Portrait => Orientation::Portrait,
        Orientation::Landscape => Orientation::Landscape,
        Orientation::Auto => {
            if let Some(ref b) = view_bounds {
                let dx = (b.max[0] - b.min[0]).abs();
                let dy = (b.max[1] - b.min[1]).abs();
                if dx >= dy {
                    Orientation::Landscape
                } else {
                    Orientation::Portrait
                }
            } else {
                Orientation::Landscape
            }
        }
    };

    let (page_w_mm, page_h_mm) = match resolved_orientation {
        Orientation::Landscape => (base_w.max(base_h), base_w.min(base_h)),
        Orientation::Portrait | Orientation::Auto => (base_w.min(base_h), base_w.max(base_h)),
    };

    let margins = opts
        .margins
        .or_else(|| dwg_std.map(|s| s.margins))
        .unwrap_or_else(|| resolved_paper.default_margins_abnt());
    margins.validate(page_w_mm, page_h_mm)?;

    let eff_style = opts.effective_style();
    let decimal_sep = opts
        .locale
        .map(|l| l.decimal_sep())
        .unwrap_or_else(|| CadLocale::detect_decimal_sep_from_doc(doc));

    let legend_items = build_legend_entries(
        doc,
        &selected,
        &opts.layer_descriptions,
        eff_style,
        opts.plot_style_table.as_ref(),
    );
    let legend_public: Vec<PlotLegendEntry> =
        legend_items.iter().map(|i| i.entry.clone()).collect();

    let page_w_pt = (page_w_mm * MM_TO_PT) as f32;
    let page_h_pt = (page_h_mm * MM_TO_PT) as f32;

    let mut content = Content::new();
    let mut alphas = AlphaRegistry::new(7);

    // White page background rectangle so viewers render cleanly regardless of theme.
    content.save_state();
    content.set_fill_rgb(1.0, 1.0, 1.0);
    content.rect(0.0, 0.0, page_w_pt, page_h_pt);
    content.fill_nonzero();
    content.restore_state();

    let Some(bounds) = view_bounds else {
        // Empty plot: optional frame + note
        if opts.show_frame {
            draw_frame(
                &mut content,
                page_w_mm,
                page_h_mm,
                &margins,
                "empty drawing / zero matched entities",
            );
        }
        let alpha_pcts: Vec<u8> = alphas.by_pct.keys().copied().collect();
        return Ok(BuiltPdfPage {
            page_w_pt,
            page_h_pt,
            content,
            alpha_pcts,
            digest: PlotPageDigest {
                layout: layout_label,
                paper: resolved_paper.label(),
                paper_source,
                orientation: resolved_orientation.as_str().to_string(),
                page_size_mm: [round4(page_w_mm), round4(page_h_mm)],
                requested_margins_mm: margins.rounded(),
                actual_margins_mm: margins.rounded(),
                margin_ok: true,
                scale_mm_per_unit: 0.0,
                entities_rendered: 0,
            },
            bounds: None,
            legend: legend_public,
        });
    };

    let has_sheet_frame = selected
        .iter()
        .any(|e| effective_entity_layer(e, None).eq_ignore_ascii_case("PRANCHA-MARGEM"));
    let is_paper_sheet = matches!(opts.space, SpaceSelector::Paper | SpaceSelector::Layout(_))
        && has_sheet_frame
        && bounds.min[0] >= -2.0
        && bounds.min[1] >= -2.0
        && bounds.max[0] <= page_w_mm + 2.0
        && bounds.max[1] <= page_h_mm + 2.0
        && (bounds.max[0] - bounds.min[0]) >= page_w_mm * 0.50
        && (bounds.max[1] - bounds.min[1]) >= page_h_mm * 0.50;

    let frame_avail_w = (page_w_mm - margins.left - margins.right).max(1.0);
    let frame_avail_h = (page_h_mm - margins.top - margins.bottom).max(1.0);
    let legend_strip = if !is_paper_sheet
        && opts.show_legend
        && !legend_items.is_empty()
        && frame_avail_w >= 140.0
    {
        let lw = (frame_avail_w * 0.22).clamp(44.0, 95.0);
        let gap = 4.0;
        Some((page_w_mm - margins.right - lw, lw, gap))
    } else {
        None
    };

    let draw_left_mm = if is_paper_sheet { 0.0 } else { margins.left };
    let draw_bottom_mm = if is_paper_sheet { 0.0 } else { margins.bottom };
    let draw_top_mm = if is_paper_sheet {
        page_h_mm
    } else {
        page_h_mm - margins.top
    };
    let draw_right_mm = if is_paper_sheet {
        page_w_mm
    } else {
        match legend_strip {
            Some((lx, _, gap)) => lx - gap,
            None => page_w_mm - margins.right,
        }
    };

    let mut vp = if is_paper_sheet {
        PdfViewport::paper_1_to_1(page_w_mm, page_h_mm)
    } else {
        PdfViewport::new(
            &bounds,
            page_w_mm,
            page_h_mm,
            draw_left_mm,
            draw_right_mm,
            draw_bottom_mm,
            draw_top_mm,
        )
    };

    // Clip all CAD entities strictly inside the drawing box (or full page for 1:1 Paper Space sheets).
    let box_x0 = (draw_left_mm * MM_TO_PT) as f32;
    let box_y0 = (draw_bottom_mm * MM_TO_PT) as f32;
    let box_w = ((draw_right_mm - draw_left_mm) * MM_TO_PT) as f32;
    let box_h = ((draw_top_mm - draw_bottom_mm) * MM_TO_PT) as f32;

    content.save_state();
    content.rect(box_x0, box_y0, box_w, box_h);
    content.clip_nonzero();
    content.end_path();
    content.set_line_cap(LineCapStyle::RoundCap);
    content.set_line_join(LineJoinStyle::RoundJoin);

    let mut rendered = 0usize;
    let mut visited = HashSet::new();
    for ent in &selected {
        let untrack_cut_border = is_paper_sheet && is_paper_cut_border(doc, ent, page_w_mm, page_h_mm);
        if untrack_cut_border {
            vp.tracking = false;
        }
        rendered += plot_entity(
            doc,
            ent,
            &Mat2D::identity(),
            &mut vp,
            None,
            None,
            opts.show_labels,
            opts.include_hidden,
            eff_style,
            opts.plot_style_table.as_ref(),
            None,
            decimal_sep,
            0,
            &mut visited,
            &mut alphas,
            &mut content,
        );
        if untrack_cut_border {
            vp.tracking = true;
        }
    }
    content.restore_state();

    if let Some((lx_mm, lw_mm, _)) = legend_strip {
        draw_legend_panel(
            &mut content,
            lx_mm,
            margins.bottom,
            lw_mm,
            frame_avail_h,
            &legend_items,
        );
    }

    if opts.show_frame && !is_paper_sheet {
        let unit = unit_from_code(doc.header.insertion_units).symbol;
        let title_prefix = opts
            .title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .map(|t| format!("{t}  |  "))
            .unwrap_or_default();
        let footer = format!(
            "{title_prefix}{} {} ({})  |  margins {:.0}/{:.0}/{:.0}/{:.0} mm  |  scale {:.3} mm/{unit}",
            resolved_paper.label(),
            resolved_orientation.as_str(),
            paper_source,
            margins.top,
            margins.right,
            margins.bottom,
            margins.left,
            vp.scale_mm_per_unit
        );
        draw_frame(&mut content, page_w_mm, page_h_mm, &margins, &footer);
    }

    let actual_margins = vp.actual_margins_mm(&margins);
    let tol = 0.25;
    let margin_ok = actual_margins.top >= margins.top - tol
        && actual_margins.right >= margins.right - tol
        && actual_margins.bottom >= margins.bottom - tol
        && actual_margins.left >= margins.left - tol;

    let alpha_pcts: Vec<u8> = alphas.by_pct.keys().copied().collect();

    Ok(BuiltPdfPage {
        page_w_pt,
        page_h_pt,
        content,
        alpha_pcts,
        digest: PlotPageDigest {
            layout: layout_label,
            paper: resolved_paper.label(),
            paper_source,
            orientation: resolved_orientation.as_str().to_string(),
            page_size_mm: [round4(page_w_mm), round4(page_h_mm)],
            requested_margins_mm: margins.rounded(),
            actual_margins_mm: actual_margins,
            margin_ok,
            scale_mm_per_unit: round4(vp.scale_mm_per_unit),
            entities_rendered: rendered,
        },
        bounds: Some(bounds),
        legend: legend_public,
    })
}

fn is_paper_cut_border(
    doc: &CadDocument,
    entity: &EntityType,
    page_w_mm: f64,
    page_h_mm: f64,
) -> bool {
    let EntityType::LwPolyline(poly) = entity else {
        return false;
    };
    if !poly.is_closed || poly.vertices.len() < 4 {
        return false;
    }
    if !effective_entity_layer(entity, None).eq_ignore_ascii_case("PRANCHA-MARGEM") {
        return false;
    }
    let Some(b) = entity_bounds(doc, entity) else {
        return false;
    };
    (b.min[0]).abs() <= 1.0
        && (b.min[1]).abs() <= 1.0
        && (b.max[0] - page_w_mm).abs() <= 1.0
        && (b.max[1] - page_h_mm).abs() <= 1.0
}

struct LegendBuildItem {
    entry: PlotLegendEntry,
    rgb: [f32; 3],
    is_fill: bool,
}

fn build_legend_entries(
    doc: &CadDocument,
    selected: &[&EntityType],
    descriptions: &BTreeMap<String, String>,
    eff_style: PlotStyle,
    plot_style_table: Option<&PlotStyleTable>,
) -> Vec<LegendBuildItem> {
    struct Acc {
        rgb: [f32; 3],
        line_type: String,
        entities: usize,
        is_fill: bool,
    }
    let mut by_layer: BTreeMap<String, Acc> = BTreeMap::new();
    for ent in selected {
        let layer_name = ent.common().layer.clone();
        let rgb = if let Some(tbl) = plot_style_table {
            let base = resolve_entity_rgb(doc, ent, None, None);
            let base_u8 = [
                (base[0] * 255.0).round() as u8,
                (base[1] * 255.0).round() as u8,
                (base[2] * 255.0).round() as u8,
            ];
            let lw = effective_line_weight_mm(doc, ent, None).max(0.09);
            tbl.resolve_entity(doc, ent, None, base_u8, lw, [255, 255, 255])
                .rgb_f32
        } else {
            match eff_style {
                PlotStyle::Monochrome => [0.07, 0.08, 0.10],
                PlotStyle::Architectural => resolve_architectural_rgb(doc, ent, None),
                PlotStyle::Color => resolve_entity_rgb(doc, ent, None, None),
            }
        };
        let lt = effective_linetype(doc, ent, None).to_string();
        let is_fill = matches!(ent, EntityType::Hatch(_) | EntityType::Solid(_));
        let entry = by_layer.entry(layer_name).or_insert_with(|| Acc {
            rgb,
            line_type: lt,
            entities: 0,
            is_fill,
        });
        entry.entities += 1;
        entry.is_fill |= is_fill;
    }

    let mut items: Vec<LegendBuildItem> = by_layer
        .into_iter()
        .map(|(layer, acc)| {
            let color_hex = format!(
                "#{:02x}{:02x}{:02x}",
                (acc.rgb[0] * 255.0).round() as u8,
                (acc.rgb[1] * 255.0).round() as u8,
                (acc.rgb[2] * 255.0).round() as u8
            );
            let label = descriptions
                .get(&layer)
                .or_else(|| {
                    descriptions
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case(&layer))
                        .map(|(_, v)| v)
                })
                .cloned()
                .unwrap_or_else(|| layer.replace('_', " "));
            LegendBuildItem {
                entry: PlotLegendEntry {
                    layer,
                    label,
                    color_hex,
                    line_type: acc.line_type,
                    entities: acc.entities,
                },
                rgb: acc.rgb,
                is_fill: acc.is_fill,
            }
        })
        .collect();
    items.sort_by(|a, b| {
        b.entry
            .entities
            .cmp(&a.entry.entities)
            .then_with(|| a.entry.layer.cmp(&b.entry.layer))
    });
    items
}

fn draw_legend_panel(
    content: &mut Content,
    x_mm: f64,
    y_mm: f64,
    w_mm: f64,
    h_mm: f64,
    items: &[LegendBuildItem],
) {
    let x = (x_mm * MM_TO_PT) as f32;
    let y = (y_mm * MM_TO_PT) as f32;
    let w = (w_mm * MM_TO_PT) as f32;
    let h = (h_mm * MM_TO_PT) as f32;

    content.save_state();
    // Panel frame
    content.set_stroke_rgb(0.25, 0.29, 0.35);
    content.set_line_width(0.6);
    content.rect(x, y, w, h);
    content.stroke();

    // Header band
    let header_h = (8.5 * MM_TO_PT) as f32;
    content.set_fill_rgb(0.93, 0.95, 0.97);
    content.rect(x, y + h - header_h, w, header_h);
    content.fill_nonzero();

    content.set_fill_rgb(0.10, 0.13, 0.18);
    content.begin_text();
    content.set_font(Name(b"F1"), 8.5);
    content.set_text_matrix([1.0, 0.0, 0.0, 1.0, x + 6.0, y + h - header_h + 6.5]);
    content.show(Str(&to_winansi_bytes("LEGENDA / LAYERS")));
    content.end_text();

    let row_h = (6.5 * MM_TO_PT) as f32;
    let max_rows = (((h - header_h - 8.0) / row_h).floor() as usize).clamp(1, 32);
    let shown = items.len().min(max_rows);
    let max_label_chars = ((w_mm - 18.0) / 1.75).floor().max(12.0) as usize;

    for (i, item) in items.iter().take(shown).enumerate() {
        let row_y = y + h - header_h - ((i + 1) as f32) * row_h;
        let sw_x = x + 6.0;
        let sw_w = (7.0 * MM_TO_PT) as f32;
        let sw_cy = row_y + row_h * 0.45;

        if item.is_fill {
            content.set_fill_rgb(item.rgb[0], item.rgb[1], item.rgb[2]);
            content.set_stroke_rgb(item.rgb[0], item.rgb[1], item.rgb[2]);
            content.set_line_width(0.6);
            content.rect(sw_x, sw_cy - 3.5, sw_w, 7.0);
            content.fill_nonzero_and_stroke();
        } else {
            content.save_state();
            content.set_stroke_rgb(item.rgb[0], item.rgb[1], item.rgb[2]);
            content.set_line_width(1.6);
            if let Some(d) = linetype_dash_pt(&item.entry.line_type) {
                content.set_dash_pattern(d.iter().copied(), 0.0);
            }
            content.move_to(sw_x, sw_cy);
            content.line_to(sw_x + sw_w, sw_cy);
            content.stroke();
            content.restore_state();
        }

        let mut text = format!("{} ({})", item.entry.label, item.entry.entities);
        if text.chars().count() > max_label_chars {
            text = text
                .chars()
                .take(max_label_chars.saturating_sub(3))
                .collect::<String>()
                + "...";
        }
        content.set_fill_rgb(0.12, 0.14, 0.18);
        content.begin_text();
        content.set_font(Name(b"F1"), 7.2);
        content.set_text_matrix([1.0, 0.0, 0.0, 1.0, sw_x + sw_w + 5.0, row_y + 4.5]);
        content.show(Str(&to_winansi_bytes(&text)));
        content.end_text();
    }

    if items.len() > shown {
        let rem = items.len() - shown;
        let note_y = y + 6.0;
        content.set_fill_rgb(0.35, 0.40, 0.46);
        content.begin_text();
        content.set_font(Name(b"F1"), 6.8);
        content.set_text_matrix([1.0, 0.0, 0.0, 1.0, x + 6.0, note_y]);
        content.show(Str(&to_winansi_bytes(&format!("+{rem} camada(s)"))));
        content.end_text();
    }

    content.restore_state();
}

fn assemble_pdf_pages(pages: Vec<BuiltPdfPage>) -> Vec<u8> {
    let mut pdf = Pdf::new();
    let catalog_id = Ref::new(1);
    let pages_id = Ref::new(2);
    let font_id = Ref::new(3);
    let font_bold_id = Ref::new(4);

    let mut next_id = 5i32;
    let mut global_alphas: BTreeMap<u8, (String, Ref)> = BTreeMap::new();
    for page in &pages {
        for &pct in &page.alpha_pcts {
            global_alphas.entry(pct).or_insert_with(|| {
                let r = Ref::new(next_id);
                next_id += 1;
                (format!("GS{pct}"), r)
            });
        }
    }

    let mut page_refs: Vec<(Ref, Ref)> = Vec::with_capacity(pages.len());
    for _ in &pages {
        let page_id = Ref::new(next_id);
        let content_id = Ref::new(next_id + 1);
        next_id += 2;
        page_refs.push((page_id, content_id));
    }

    let kids: Vec<Ref> = page_refs.iter().map(|&(pid, _)| pid).collect();
    pdf.catalog(catalog_id).pages(pages_id);
    pdf.pages(pages_id).kids(kids).count(pages.len() as i32);

    pdf.type1_font(font_id)
        .base_font(Name(b"Helvetica"))
        .encoding_predefined(Name(b"WinAnsiEncoding"));
    pdf.type1_font(font_bold_id)
        .base_font(Name(b"Helvetica-Bold"))
        .encoding_predefined(Name(b"WinAnsiEncoding"));

    for (&pct, (_, gs_ref)) in &global_alphas {
        let a = (pct as f32) / 100.0;
        pdf.ext_graphics(*gs_ref)
            .non_stroking_alpha(a)
            .stroking_alpha(a);
    }

    for (built, &(page_id, content_id)) in pages.into_iter().zip(&page_refs) {
        {
            let mut page = pdf.page(page_id);
            page.media_box(Rect::new(0.0, 0.0, built.page_w_pt, built.page_h_pt));
            page.parent(pages_id);
            page.contents(content_id);
            let mut resources = page.resources();
            resources.fonts().pair(Name(b"F1"), font_id);
            resources.fonts().pair(Name(b"F2"), font_bold_id);
            if !built.alpha_pcts.is_empty() {
                let mut ext = resources.ext_g_states();
                for pct in &built.alpha_pcts {
                    if let Some((name, gs_ref)) = global_alphas.get(pct) {
                        ext.pair(Name(name.as_bytes()), *gs_ref);
                    }
                }
            }
        }
        let bytes = built.content.finish();
        pdf.stream(content_id, &bytes);
    }

    pdf.finish()
}

fn draw_frame(
    content: &mut Content,
    page_w_mm: f64,
    page_h_mm: f64,
    margins: &MarginsMm,
    footer_text: &str,
) {
    let x0 = (margins.left * MM_TO_PT) as f32;
    let y0 = (margins.bottom * MM_TO_PT) as f32;
    let w = ((page_w_mm - margins.left - margins.right) * MM_TO_PT) as f32;
    let h = ((page_h_mm - margins.top - margins.bottom) * MM_TO_PT) as f32;

    content.save_state();
    content.set_stroke_rgb(0.20, 0.23, 0.28);
    content.set_line_width(0.6);
    content.rect(x0, y0, w, h);
    content.stroke();

    // Small technical footer placed neatly below the margin box when bottom >= 6mm.
    if margins.bottom >= 6.0 && !footer_text.is_empty() {
        let winansi = to_winansi_bytes(footer_text);
        let fy = ((margins.bottom - 4.5).max(2.0) * MM_TO_PT) as f32;
        content.set_fill_rgb(0.28, 0.32, 0.38);
        content.begin_text();
        content.set_font(Name(b"F1"), 7.5);
        content.set_text_matrix([1.0, 0.0, 0.0, 1.0, x0, fy]);
        content.show(Str(&winansi));
        content.end_text();
    }
    content.restore_state();
}

#[allow(clippy::too_many_arguments)]
fn plot_entity(
    doc: &CadDocument,
    entity: &EntityType,
    xform: &Mat2D,
    vp: &mut PdfViewport,
    parent_layer: Option<&str>,
    parent_rgb: Option<[f32; 3]>,
    show_labels: bool,
    include_hidden: bool,
    eff_style: PlotStyle,
    plot_style_table: Option<&PlotStyleTable>,
    vp_frozen: Option<&HashSet<String>>,
    decimal_sep: char,
    depth: usize,
    visited: &mut HashSet<String>,
    alphas: &mut AlphaRegistry,
    content: &mut Content,
) -> usize {
    if !include_hidden
        && (!is_entity_plottable(doc, entity, parent_layer)
            || is_layer_frozen_in_viewport(entity, parent_layer, vp_frozen))
    {
        return 0;
    }

    let base_lw_mm = effective_line_weight_mm(doc, entity, parent_layer).max(0.09);
    let (rgb, lw_mm, cap_style, join_style) = if let Some(tbl) = plot_style_table {
        let base = resolve_entity_rgb(doc, entity, parent_layer, parent_rgb);
        let base_u8 = [
            (base[0] * 255.0).round() as u8,
            (base[1] * 255.0).round() as u8,
            (base[2] * 255.0).round() as u8,
        ];
        let pen = tbl.resolve_entity(doc, entity, parent_layer, base_u8, base_lw_mm, [255, 255, 255]);
        (pen.rgb_f32, pen.width_mm, pen.end_cap, pen.join_style)
    } else {
        let rgb = match eff_style {
            PlotStyle::Monochrome => resolve_monochrome_rgb(doc, entity, parent_layer),
            PlotStyle::Architectural => resolve_architectural_rgb(doc, entity, parent_layer),
            PlotStyle::Color => resolve_entity_rgb(doc, entity, parent_layer, parent_rgb),
        };
        (rgb, base_lw_mm, EndCapStyle::Round, JoinStyle::Round)
    };
    let lw_pt = ((lw_mm * MM_TO_PT) as f32).clamp(0.14, 3.6);
    let opacity = effective_opacity(doc, entity, parent_layer);
    let lt = effective_linetype(doc, entity, parent_layer);
    let dash_pt = linetype_dash_pt(lt);

    match entity {
        EntityType::Line(line) => {
            let p1 = vp.map_pt(xform.apply(line.start.x, line.start.y));
            let p2 = vp.map_pt(xform.apply(line.end.x, line.end.y));
            apply_stroke_style_pen(content, alphas, rgb, lw_pt, opacity, dash_pt, cap_style, join_style);
            content.move_to(p1[0], p1[1]);
            content.line_to(p2[0], p2[1]);
            content.stroke();
            content.restore_state();
            1
        }
        EntityType::Circle(circle) => {
            let steps = 48usize;
            let mut pts = Vec::with_capacity(steps);
            for i in 0..steps {
                let a = 2.0 * PI * (i as f64) / (steps as f64);
                let wx = circle.center.x + circle.radius * a.cos();
                let wy = circle.center.y + circle.radius * a.sin();
                pts.push(vp.map_pt(xform.apply(wx, wy)));
            }
            draw_polyline_pdf(content, alphas, &pts, true, rgb, lw_pt, opacity, dash_pt);
            1
        }
        EntityType::Arc(arc) => {
            let sweep = arc_sweep_radians(arc.start_angle, arc.end_angle);
            let steps = ((sweep / (2.0 * PI)) * 36.0).ceil().clamp(6.0, 48.0) as usize;
            let mut pts = Vec::with_capacity(steps + 1);
            for i in 0..=steps {
                let a = arc.start_angle + sweep * (i as f64) / (steps as f64);
                let wx = arc.center.x + arc.radius * a.cos();
                let wy = arc.center.y + arc.radius * a.sin();
                pts.push(vp.map_pt(xform.apply(wx, wy)));
            }
            draw_polyline_pdf(content, alphas, &pts, false, rgb, lw_pt, opacity, dash_pt);
            1
        }
        EntityType::Ellipse(ell) => {
            let sweep = if ell.is_full() {
                2.0 * PI
            } else {
                arc_sweep_radians(ell.start_parameter, ell.end_parameter)
            };
            let steps = 40usize;
            let a_vec = ell.major_axis;
            let b_len = ell.minor_axis_length();
            let major_len = ell.major_axis_length().max(1e-12);
            let ux = a_vec.x / major_len;
            let uy = a_vec.y / major_len;
            let bx = -uy * b_len;
            let by = ux * b_len;

            let mut pts = Vec::with_capacity(steps + 1);
            for i in 0..=steps {
                let t = ell.start_parameter + sweep * (i as f64) / (steps as f64);
                let wx = ell.center.x + a_vec.x * t.cos() + bx * t.sin();
                let wy = ell.center.y + a_vec.y * t.cos() + by * t.sin();
                pts.push(vp.map_pt(xform.apply(wx, wy)));
            }
            draw_polyline_pdf(
                content,
                alphas,
                &pts,
                ell.is_full(),
                rgb,
                lw_pt,
                opacity,
                dash_pt,
            );
            1
        }
        EntityType::LwPolyline(poly) => {
            let raw: Vec<([f64; 2], f64)> = poly
                .vertices
                .iter()
                .map(|v| ([v.location.x, v.location.y], v.bulge))
                .collect();
            let pts = sample_bulge_poly_pdf(&raw, poly.is_closed, xform, vp);
            draw_polyline_pdf(
                content,
                alphas,
                &pts,
                poly.is_closed,
                rgb,
                lw_pt,
                opacity,
                dash_pt,
            );
            1
        }
        EntityType::Polyline2D(poly) => {
            let raw: Vec<([f64; 2], f64)> = poly
                .vertices
                .iter()
                .map(|v| ([v.location.x, v.location.y], v.bulge))
                .collect();
            let pts = sample_bulge_poly_pdf(&raw, poly.flags.is_closed(), xform, vp);
            draw_polyline_pdf(
                content,
                alphas,
                &pts,
                poly.flags.is_closed(),
                rgb,
                lw_pt,
                opacity,
                dash_pt,
            );
            1
        }
        EntityType::Polyline(poly) => {
            let pts: Vec<[f32; 2]> = poly
                .vertices
                .iter()
                .map(|v| vp.map_pt(xform.apply(v.location.x, v.location.y)))
                .collect();
            draw_polyline_pdf(
                content,
                alphas,
                &pts,
                poly.flags.is_closed(),
                rgb,
                lw_pt,
                opacity,
                dash_pt,
            );
            1
        }
        EntityType::Polyline3D(poly) => {
            let pts: Vec<[f32; 2]> = poly
                .vertices
                .iter()
                .map(|v| vp.map_pt(xform.apply(v.position.x, v.position.y)))
                .collect();
            draw_polyline_pdf(
                content,
                alphas,
                &pts,
                poly.flags.closed,
                rgb,
                lw_pt,
                opacity,
                dash_pt,
            );
            1
        }
        EntityType::Spline(spline) => {
            let pts: Vec<[f32; 2]> = sample_spline_points(spline, 10)
                .into_iter()
                .map(|p| vp.map_pt(xform.apply(p.x, p.y)))
                .collect();
            draw_polyline_pdf(
                content,
                alphas,
                &pts,
                spline.flags.closed,
                rgb,
                lw_pt,
                opacity,
                dash_pt,
            );
            1
        }
        EntityType::Solid(s) => {
            let pts = [
                vp.map_pt(xform.apply(s.first_corner.x, s.first_corner.y)),
                vp.map_pt(xform.apply(s.second_corner.x, s.second_corner.y)),
                vp.map_pt(xform.apply(s.fourth_corner.x, s.fourth_corner.y)),
                vp.map_pt(xform.apply(s.third_corner.x, s.third_corner.y)),
            ];
            let eff_l = effective_entity_layer(entity, parent_layer).to_ascii_uppercase();
            let solid_op = if eff_l.contains("SIMBOLO")
                || eff_l.contains("NORTE")
                || eff_l.contains("ESCALA")
                || eff_l.contains("NIVEL")
            {
                0.88 * opacity
            } else {
                0.35 * opacity
            };
            draw_filled_polygon_pdf(content, alphas, &pts, rgb, solid_op);
            1
        }
        EntityType::Face3D(f) => {
            let pts = [
                vp.map_pt(xform.apply(f.first_corner.x, f.first_corner.y)),
                vp.map_pt(xform.apply(f.second_corner.x, f.second_corner.y)),
                vp.map_pt(xform.apply(f.third_corner.x, f.third_corner.y)),
                vp.map_pt(xform.apply(f.fourth_corner.x, f.fourth_corner.y)),
            ];
            draw_filled_polygon_pdf(content, alphas, &pts, rgb, 0.25 * opacity);
            1
        }
        EntityType::Hatch(hatch) => {
            let eff_l = effective_entity_layer(entity, parent_layer).to_ascii_uppercase();
            let is_solid = hatch.is_solid
                || hatch.pattern.name.trim().is_empty()
                || hatch.pattern.name.trim().eq_ignore_ascii_case("SOLID");
            let fill_op = if is_solid
                && (eff_l.contains("PILAR")
                    || eff_l.contains("ESTRUTURA")
                    || eff_l.contains("ALVENARIA")
                    || eff_l.contains("DRYWALL")
                    || eff_l.contains("PAREDE"))
            {
                (0.92 * opacity).clamp(0.20, 0.96)
            } else if eff_l.contains("ALVENARIA") || eff_l.contains("PAREDE") {
                (0.75 * opacity).clamp(0.15, 0.90)
            } else if !is_solid && (eff_l.contains("VEGETACAO") || eff_l.contains("GRAMA")) {
                (0.34 * opacity).clamp(0.12, 0.44)
            } else if !is_solid {
                (0.48 * opacity).clamp(0.12, 0.70)
            } else {
                (0.28 * opacity).clamp(0.08, 0.85)
            };
            plot_hatch_pdf(hatch, xform, vp, rgb, fill_op, alphas, content);
            1
        }
        EntityType::Text(t) if show_labels => {
            let p = vp.map_pt(xform.apply(t.insertion_point.x, t.insertion_point.y));
            let eff_scale = xform.scale_factor() * vp.scale_mm_per_unit;
            let font_pt = ((t.height * eff_scale * MM_TO_PT) as f32).clamp(4.0, 48.0);
            let rot = t.rotation;
            let eff_l = effective_entity_layer(entity, parent_layer).to_ascii_uppercase();
            let is_bold = eff_l.contains("TITULO") || eff_l.contains("DESTAQUE");
            let text_val = expand_cad_control_codes(&t.value);
            draw_text_pdf(
                content,
                &text_val,
                p,
                font_pt,
                rot,
                rgb,
                is_bold,
                false,
                [1.0, 1.0, 1.0],
                AttachmentPoint::BottomLeft,
            );
            1
        }
        EntityType::MText(m) if show_labels => {
            let p = vp.map_pt(xform.apply(m.insertion_point.x, m.insertion_point.y));
            let eff_scale = xform.scale_factor() * vp.scale_mm_per_unit;
            let eff_l = effective_entity_layer(entity, parent_layer).to_ascii_uppercase();
            let layer_bold = eff_l.contains("TITULO") || eff_l.contains("DESTAQUE");
            let styled_lines = parse_mtext_styled_lines(&m.value);
            if styled_lines.is_empty() {
                return 0;
            }
            let mut base_pt = ((m.height * eff_scale * MM_TO_PT) as f32).clamp(4.0, 48.0);
            let mut max_line_w = styled_lines
                .iter()
                .map(|sl| {
                    helvetica_text_width_pt(
                        &sl.text,
                        (base_pt * sl.height_scale as f32).clamp(3.2, 48.0),
                    )
                })
                .fold(0.0_f32, f32::max);
            if m.rectangle_width > 0.0 {
                let max_w_pt = (m.rectangle_width * eff_scale * MM_TO_PT) as f32;
                if max_line_w > max_w_pt && max_line_w > 1.0 {
                    base_pt = (base_pt * (max_w_pt / max_line_w)).max(3.5);
                    max_line_w = styled_lines
                        .iter()
                        .map(|sl| {
                            helvetica_text_width_pt(
                                &sl.text,
                                (base_pt * sl.height_scale as f32).clamp(3.2, 48.0),
                            )
                        })
                        .fold(0.0_f32, f32::max);
                }
            }
            let mask_rgb = match m.background_color {
                Color::Rgb { r, g, b } => [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0],
                _ => [1.0, 1.0, 1.0],
            };
            let has_mask = m.background_fill_flags != 0;
            let line_metrics: Vec<(f32, f32)> = styled_lines
                .iter()
                .map(|sl| {
                    let fpt = (base_pt * sl.height_scale as f32).clamp(3.2, 48.0);
                    (fpt, fpt * 0.72)
                })
                .collect();
            let first_cap = line_metrics.first().map(|m| m.1).unwrap_or(base_pt * 0.72);
            let inter_step_sum: f32 = line_metrics
                .iter()
                .take(line_metrics.len().saturating_sub(1))
                .map(|(fpt, _)| fpt * 1.25)
                .sum();
            let visual_h = first_cap + inter_step_sum;
            let pad_x = (base_pt * 0.30).clamp(2.0, 4.5);
            let pad_y = (base_pt * 0.25).clamp(1.5, 3.5);
            let rot = (m.rotation).clamp(-2.0 * PI, 2.0 * PI);

            let x_left_block = match m.attachment_point {
                AttachmentPoint::TopCenter
                | AttachmentPoint::MiddleCenter
                | AttachmentPoint::BottomCenter => p[0] - max_line_w * 0.5,
                AttachmentPoint::TopRight
                | AttachmentPoint::MiddleRight
                | AttachmentPoint::BottomRight => p[0] - max_line_w,
                _ => p[0],
            };
            let y_top_cap = match m.attachment_point {
                AttachmentPoint::TopLeft
                | AttachmentPoint::TopCenter
                | AttachmentPoint::TopRight => p[1],
                AttachmentPoint::MiddleLeft
                | AttachmentPoint::MiddleCenter
                | AttachmentPoint::MiddleRight => p[1] + 0.5 * visual_h,
                _ => p[1] + visual_h,
            };

            if has_mask {
                content.save_state();
                content.set_fill_rgb(mask_rgb[0], mask_rgb[1], mask_rgb[2]);
                content.rect(
                    x_left_block - pad_x,
                    y_top_cap - visual_h - pad_y,
                    max_line_w + 2.0 * pad_x,
                    visual_h + 2.0 * pad_y,
                );
                content.fill_nonzero();
                content.restore_state();
            }

            let mut cur_y_baseline = y_top_cap - first_cap;
            for (idx, sl) in styled_lines.iter().enumerate() {
                let (fpt, _) = line_metrics[idx];
                let line_w = helvetica_text_width_pt(&sl.text, fpt);
                let x_line = match m.attachment_point {
                    AttachmentPoint::TopCenter
                    | AttachmentPoint::MiddleCenter
                    | AttachmentPoint::BottomCenter => p[0] - line_w * 0.5,
                    AttachmentPoint::TopRight
                    | AttachmentPoint::MiddleRight
                    | AttachmentPoint::BottomRight => p[0] - line_w,
                    _ => p[0],
                };
                draw_text_pdf(
                    content,
                    &sl.text,
                    [x_line, cur_y_baseline],
                    fpt,
                    rot,
                    rgb,
                    layer_bold || sl.bold,
                    false,
                    mask_rgb,
                    AttachmentPoint::BottomLeft,
                );
                if idx + 1 < line_metrics.len() {
                    cur_y_baseline -= fpt * 1.25;
                }
            }
            1
        }
        EntityType::Dimension(dim) => {
            let unit_to_m = unit_from_code(doc.header.insertion_units)
                .to_meters
                .unwrap_or(1.0)
                .max(1e-6);
            plot_dimension_pdf(
                dim,
                xform,
                vp,
                unit_to_m,
                decimal_sep,
                rgb,
                show_labels,
                alphas,
                content,
            );
            1
        }
        EntityType::Point(pt) => {
            let p = vp.map_pt(xform.apply(pt.location.x, pt.location.y));
            content.save_state();
            content.set_fill_rgb(rgb[0], rgb[1], rgb[2]);
            content.rect(p[0] - 1.2, p[1] - 1.2, 2.4, 2.4);
            content.fill_nonzero();
            content.restore_state();
            1
        }
        EntityType::Insert(ins) => {
            if depth >= MAX_PLOT_BLOCK_DEPTH {
                return 0;
            }
            let key = ins.block_name.to_ascii_lowercase();
            if !visited.insert(key.clone()) {
                return 0;
            }
            let base_point = doc
                .block_records
                .get(&ins.block_name)
                .map(|br| br.base_point)
                .unwrap_or_default();
            let unit_scale = block_unit_scale(doc, &ins.block_name);
            let ins_layer = effective_entity_layer(entity, parent_layer);

            let mut count = 0usize;
            for off in insert_instance_offsets(ins) {
                let local = Mat2D::for_insert(
                    base_point,
                    off,
                    ins.x_scale() * unit_scale,
                    ins.y_scale() * unit_scale,
                    ins.rotation,
                );
                let combined = xform.then(&local);
                for child in doc.entities_in_block(&ins.block_name) {
                    count += plot_entity(
                        doc,
                        child,
                        &combined,
                        vp,
                        Some(ins_layer),
                        Some(rgb),
                        show_labels,
                        include_hidden,
                        eff_style,
                        plot_style_table,
                        vp_frozen,
                        decimal_sep,
                        depth + 1,
                        visited,
                        alphas,
                        content,
                    );
                }
            }
            visited.remove(&key);
            if show_labels {
                for attr in &ins.attributes {
                    if attr.value.trim().is_empty() {
                        continue;
                    }
                    let p = vp.map_pt(xform.apply(attr.insertion_point.x, attr.insertion_point.y));
                    let clean = strip_mtext_formatting(&attr.value);
                    draw_text_pdf(
                        content,
                        &clean,
                        p,
                        7.0,
                        0.0,
                        rgb,
                        false,
                        false,
                        [1.0, 1.0, 1.0],
                        AttachmentPoint::BottomLeft,
                    );
                }
            }
            count.max(1)
        }
        EntityType::Wipeout(w) => {
            let poly = wipeout_world_polygon_2d(w);
            if poly.len() < 3 {
                return 0;
            }
            let pts: Vec<[f32; 2]> = poly
                .iter()
                .map(|p| vp.map_pt(xform.apply(p[0], p[1])))
                .collect();
            content.save_state();
            content.set_fill_rgb(1.0, 1.0, 1.0);
            content.move_to(pts[0][0], pts[0][1]);
            for pt in &pts[1..] {
                content.line_to(pt[0], pt[1]);
            }
            content.close_path();
            content.fill_nonzero();
            content.restore_state();
            1
        }
        EntityType::Viewport(v) => {
            if !viewport_is_active(v) || depth >= MAX_PLOT_BLOCK_DEPTH {
                return 0;
            }
            let clip_poly = extract_viewport_clip_polygon(doc, v);
            let vp_layer = effective_entity_layer(entity, parent_layer).to_ascii_uppercase();
            let draw_border = !vp_layer.contains("VIEWPORT") && vp_layer != "DEFPOINTS";

            let [m_a, m_b, m_c, m_d, m_tx, m_ty] = viewport_model_to_paper_transform(v);
            let local = Mat2D {
                a: m_a,
                b: m_b,
                c: m_c,
                d: m_d,
                tx: m_tx,
                ty: m_ty,
            };
            let combined = xform.then(&local);

            let local_frozen = viewport_frozen_layer_names(doc, v);
            let merged_frozen: HashSet<String> = match vp_frozen {
                Some(outer) => outer.union(&local_frozen).cloned().collect(),
                None => local_frozen,
            };
            let next_frozen = if merged_frozen.is_empty() {
                None
            } else {
                Some(&merged_frozen)
            };

            let prev_clip = vp.clip_mm;
            if let Some(ref poly) = clip_poly {
                let pts: Vec<[f32; 2]> = poly
                    .iter()
                    .map(|p| vp.map_pt(xform.apply(p[0], p[1])))
                    .collect();
                if pts.len() >= 3 {
                    if draw_border {
                        draw_polyline_pdf(
                            content,
                            alphas,
                            &pts,
                            true,
                            rgb,
                            lw_pt.min(0.40),
                            opacity,
                            dash_pt,
                        );
                    }
                    content.save_state();
                    content.move_to(pts[0][0], pts[0][1]);
                    for pt in &pts[1..] {
                        content.line_to(pt[0], pt[1]);
                    }
                    content.close_path();
                    content.clip_nonzero();
                    content.end_path();

                    let mut min_x = f32::INFINITY;
                    let mut min_y = f32::INFINITY;
                    let mut max_x = f32::NEG_INFINITY;
                    let mut max_y = f32::NEG_INFINITY;
                    for pt in &pts {
                        min_x = min_x.min(pt[0]);
                        min_y = min_y.min(pt[1]);
                        max_x = max_x.max(pt[0]);
                        max_y = max_y.max(pt[1]);
                    }
                    vp.clip_mm = Some([
                        (min_x as f64) / MM_TO_PT,
                        (min_y as f64) / MM_TO_PT,
                        (max_x as f64) / MM_TO_PT,
                        (max_y as f64) / MM_TO_PT,
                    ]);
                } else {
                    content.save_state();
                }
            } else {
                let p_bl =
                    vp.map_pt(xform.apply(v.center.x - 0.5 * v.width, v.center.y - 0.5 * v.height));
                let p_tr =
                    vp.map_pt(xform.apply(v.center.x + 0.5 * v.width, v.center.y + 0.5 * v.height));
                let rx = p_bl[0].min(p_tr[0]);
                let ry = p_bl[1].min(p_tr[1]);
                let rw = (p_tr[0] - p_bl[0]).abs().max(1.0);
                let rh = (p_tr[1] - p_bl[1]).abs().max(1.0);

                if draw_border {
                    apply_stroke_style(content, alphas, rgb, lw_pt.min(0.40), opacity, dash_pt);
                    content.rect(rx, ry, rw, rh);
                    content.stroke();
                    content.restore_state();
                }

                content.save_state();
                content.rect(rx, ry, rw, rh);
                content.clip_nonzero();
                content.end_path();

                vp.clip_mm = Some([
                    (rx as f64) / MM_TO_PT,
                    (ry as f64) / MM_TO_PT,
                    ((rx + rw) as f64) / MM_TO_PT,
                    ((ry + rh) as f64) / MM_TO_PT,
                ]);
            }

            let mut count = 0usize;
            for model_ent in doc.model_space_entities() {
                count += plot_entity(
                    doc,
                    model_ent,
                    &combined,
                    vp,
                    None,
                    None,
                    show_labels,
                    include_hidden,
                    eff_style,
                    plot_style_table,
                    next_frozen,
                    decimal_sep,
                    depth + 1,
                    visited,
                    alphas,
                    content,
                );
            }
            vp.clip_mm = prev_clip;
            content.restore_state();
            count.max(1)
        }
        _ => {
            let _ = vp.map_untracked(0.0, 0.0);
            0
        }
    }
}

fn linetype_dash_pt(lt: &str) -> Option<&'static [f32]> {
    match lt.trim().to_ascii_uppercase().as_str() {
        "DASHED" => Some(&[6.0, 3.0]),
        "HIDDEN" => Some(&[3.0, 2.5]),
        "CENTER" => Some(&[10.0, 3.0, 2.5, 3.0]),
        "DOTTED" | "DOT" => Some(&[1.5, 3.0]),
        _ => None,
    }
}

fn apply_stroke_style(
    content: &mut Content,
    alphas: &mut AlphaRegistry,
    rgb: [f32; 3],
    lw_pt: f32,
    opacity: f64,
    dash: Option<&[f32]>,
) {
    apply_stroke_style_pen(
        content,
        alphas,
        rgb,
        lw_pt,
        opacity,
        dash,
        EndCapStyle::Round,
        JoinStyle::Round,
    );
}

#[allow(clippy::too_many_arguments)]
fn apply_stroke_style_pen(
    content: &mut Content,
    alphas: &mut AlphaRegistry,
    rgb: [f32; 3],
    lw_pt: f32,
    opacity: f64,
    dash: Option<&[f32]>,
    cap: EndCapStyle,
    join: JoinStyle,
) {
    content.save_state();
    content.set_stroke_rgb(rgb[0], rgb[1], rgb[2]);
    content.set_line_width(lw_pt);
    match cap {
        EndCapStyle::Butt => {
            content.set_line_cap(LineCapStyle::ButtCap);
        }
        EndCapStyle::Square => {
            content.set_line_cap(LineCapStyle::ProjectingSquareCap);
        }
        EndCapStyle::Round | EndCapStyle::Diamond | EndCapStyle::UseObject => {}
    }
    match join {
        JoinStyle::Miter => {
            content.set_line_join(LineJoinStyle::MiterJoin);
        }
        JoinStyle::Bevel => {
            content.set_line_join(LineJoinStyle::BevelJoin);
        }
        JoinStyle::Round | JoinStyle::Diamond | JoinStyle::UseObject => {}
    }
    if let Some(gs) = alphas.name_for(opacity) {
        content.set_parameters(Name(gs.as_bytes()));
    }
    if let Some(d) = dash {
        content.set_dash_pattern(d.iter().copied(), 0.0);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_polyline_pdf(
    content: &mut Content,
    alphas: &mut AlphaRegistry,
    pts: &[[f32; 2]],
    closed: bool,
    rgb: [f32; 3],
    lw_pt: f32,
    opacity: f64,
    dash: Option<&[f32]>,
) {
    if pts.len() < 2 {
        return;
    }
    apply_stroke_style(content, alphas, rgb, lw_pt, opacity, dash);
    content.move_to(pts[0][0], pts[0][1]);
    for pt in &pts[1..] {
        content.line_to(pt[0], pt[1]);
    }
    if closed {
        content.close_and_stroke();
    } else {
        content.stroke();
    }
    content.restore_state();
}

fn draw_filled_polygon_pdf(
    content: &mut Content,
    alphas: &mut AlphaRegistry,
    pts: &[[f32; 2]],
    rgb: [f32; 3],
    opacity: f64,
) {
    if pts.len() < 3 {
        return;
    }
    content.save_state();
    content.set_fill_rgb(rgb[0], rgb[1], rgb[2]);
    content.set_stroke_rgb(rgb[0], rgb[1], rgb[2]);
    content.set_line_width(0.5);
    if let Some(gs) = alphas.name_for(opacity) {
        content.set_parameters(Name(gs.as_bytes()));
    }
    content.move_to(pts[0][0], pts[0][1]);
    for pt in &pts[1..] {
        content.line_to(pt[0], pt[1]);
    }
    content.close_fill_nonzero_and_stroke();
    content.restore_state();
}

#[allow(clippy::too_many_arguments)]
fn draw_text_pdf(
    content: &mut Content,
    text: &str,
    pos: [f32; 2],
    font_pt: f32,
    rot_rad: f64,
    rgb: [f32; 3],
    bold: bool,
    _bg_mask: bool,
    _mask_rgb: [f32; 3],
    _attach: AttachmentPoint,
) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    let bytes = to_winansi_bytes(trimmed);
    let (sin_r, cos_r) = (rot_rad as f32).sin_cos();
    let font_name = if bold { Name(b"F2") } else { Name(b"F1") };
    content.save_state();
    content.set_fill_rgb(rgb[0], rgb[1], rgb[2]);
    content.begin_text();
    content.set_font(font_name, font_pt);
    content.set_text_matrix([cos_r, sin_r, -sin_r, cos_r, pos[0], pos[1]]);
    content.show(Str(&bytes));
    content.end_text();
    content.restore_state();
}

fn sample_bulge_poly_pdf(
    pts: &[([f64; 2], f64)],
    closed: bool,
    xform: &Mat2D,
    vp: &mut PdfViewport,
) -> Vec<[f32; 2]> {
    let n = pts.len();
    if n < 2 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(n + 8);
    out.push(vp.map_pt(xform.apply(pts[0].0[0], pts[0].0[1])));
    let count = if closed { n } else { n - 1 };
    for i in 0..count {
        let (p1, bulge) = pts[i];
        let (p2, _) = pts[(i + 1) % n];
        if bulge.abs() <= 1e-12 {
            if !closed || i + 1 < n {
                out.push(vp.map_pt(xform.apply(p2[0], p2[1])));
            }
        } else {
            let sampled = sample_bulge_segment(p1, p2, bulge, 12);
            let skip_last = closed && i + 1 == n;
            let len = sampled.len();
            for (idx, sp) in sampled.into_iter().enumerate().skip(1) {
                if skip_last && idx + 1 == len {
                    continue;
                }
                out.push(vp.map_pt(xform.apply(sp[0], sp[1])));
            }
        }
    }
    out
}

fn plot_hatch_pdf(
    hatch: &Hatch,
    xform: &Mat2D,
    vp: &mut PdfViewport,
    rgb: [f32; 3],
    opacity: f64,
    alphas: &mut AlphaRegistry,
    content: &mut Content,
) {
    let rings = crate::cad::arch::extract_hatch_rings(hatch);
    if rings.is_empty() {
        return;
    }
    let is_solid = hatch.is_solid
        || hatch.pattern.name.trim().is_empty()
        || hatch.pattern.name.trim().eq_ignore_ascii_case("SOLID");

    if is_solid {
        content.save_state();
        content.set_fill_rgb(rgb[0], rgb[1], rgb[2]);
        if let Some(gs) = alphas.name_for(opacity) {
            content.set_parameters(Name(gs.as_bytes()));
        }
        for ring in &rings {
            if ring.len() < 3 {
                continue;
            }
            let p0 = vp.map_pt(xform.apply(ring[0][0], ring[0][1]));
            content.move_to(p0[0], p0[1]);
            for pt in &ring[1..] {
                let p = vp.map_pt(xform.apply(pt[0], pt[1]));
                content.line_to(p[0], p[1]);
            }
            content.close_path();
        }
        content.fill_even_odd();
        content.restore_state();
        return;
    }

    let segs = crate::cad::arch::generate_hatch_segments(hatch, &rings);
    if segs.is_empty() {
        return;
    }
    let pat_u = hatch.pattern.name.trim().to_ascii_uppercase();
    let stroke_w = if matches!(pat_u.as_str(), "GRASS" | "AR-SAND" | "DOTS") {
        0.16
    } else {
        0.22
    };
    apply_stroke_style(content, alphas, rgb, stroke_w, opacity, None);
    for (a, b) in segs {
        let pa = vp.map_pt(xform.apply(a[0], a[1]));
        let pb = vp.map_pt(xform.apply(b[0], b[1]));
        content.move_to(pa[0], pa[1]);
        content.line_to(pb[0], pb[1]);
    }
    content.stroke();
    content.restore_state();
}

fn dim_endpoints_and_axis_pdf(dim: &Dimension) -> (Vector3, Vector3, Vector3, [f64; 2]) {
    let base = dim.base();
    match dim {
        Dimension::Aligned(d) => {
            let dx = d.second_point.x - d.first_point.x;
            let dy = d.second_point.y - d.first_point.y;
            let len = dx.hypot(dy);
            let ux = if len > 1e-12 { dx / len } else { 1.0 };
            let uy = if len > 1e-12 { dy / len } else { 0.0 };
            let def_pt =
                if d.definition_point != Vector3::ZERO || base.text_middle_point == Vector3::ZERO {
                    d.definition_point
                } else {
                    base.text_middle_point
                };
            (d.first_point, d.second_point, def_pt, [ux, uy])
        }
        Dimension::Linear(d) => {
            let ux = d.rotation.cos();
            let uy = d.rotation.sin();
            let def_pt =
                if d.definition_point != Vector3::ZERO || base.text_middle_point == Vector3::ZERO {
                    d.definition_point
                } else {
                    base.text_middle_point
                };
            (d.first_point, d.second_point, def_pt, [ux, uy])
        }
        _ => {
            let dx = base.text_middle_point.x - base.definition_point.x;
            let dy = base.text_middle_point.y - base.definition_point.y;
            let len = dx.hypot(dy);
            let ux = if len > 1e-12 { dx / len } else { 1.0 };
            let uy = if len > 1e-12 { dy / len } else { 0.0 };
            (
                base.definition_point,
                base.text_middle_point,
                base.definition_point,
                [ux, uy],
            )
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn plot_dimension_pdf(
    dim: &Dimension,
    xform: &Mat2D,
    vp: &mut PdfViewport,
    unit_to_m: f64,
    decimal_sep: char,
    rgb: [f32; 3],
    show_labels: bool,
    alphas: &mut AlphaRegistry,
    content: &mut Content,
) {
    let base = dim.base();
    let (p1, p2, def_pt, axis) = dim_endpoints_and_axis_pdf(dim);
    let n = [-axis[1], axis[0]];
    let d1 = (def_pt.x - p1.x) * n[0] + (def_pt.y - p1.y) * n[1];
    let d2 = (def_pt.x - p2.x) * n[0] + (def_pt.y - p2.y) * n[1];
    let q1 = [p1.x + d1 * n[0], p1.y + d1 * n[1]];
    let q2 = [p2.x + d2 * n[0], p2.y + d2 * n[1]];

    let s1 = vp.map_pt(xform.apply(p1.x, p1.y));
    let s2 = vp.map_pt(xform.apply(p2.x, p2.y));
    let e1 = vp.map_pt(xform.apply(q1[0], q1[1]));
    let e2 = vp.map_pt(xform.apply(q2[0], q2[1]));

    let dx = e2[0] - e1[0];
    let dy = e2[1] - e1[1];
    let seg_len = dx.hypot(dy);
    let eff_scale = xform.scale_factor() * vp.scale_mm_per_unit;
    let world_dim_text = 0.18 / unit_to_m;
    let world_tick = 0.16 / unit_to_m;
    let font_pt = ((world_dim_text * eff_scale * MM_TO_PT) as f32).clamp(7.5, 28.0);
    let tick_len = ((world_tick * eff_scale * MM_TO_PT) as f32)
        .clamp(6.0, 20.0)
        .min((seg_len * 0.28).max(5.0));

    // Short fixed-length extension lines (linhas de chamada curtas padrão escritório)
    let max_ext = (tick_len * 2.5).clamp(14.0, 32.0);
    for (a, b) in [(s1, e1), (s2, e2)] {
        let vx = b[0] - a[0];
        let vy = b[1] - a[1];
        let vlen = vx.hypot(vy);
        if vlen > 2.0 {
            let ux = vx / vlen;
            let uy = vy / vlen;
            let gap = (font_pt * 0.30).clamp(2.5, 8.0).min(vlen * 0.25);
            let start_dist = (vlen - max_ext).max(gap);
            let overshoot = (tick_len * 0.45).clamp(3.0, 9.0);
            draw_polyline_pdf(
                content,
                alphas,
                &[
                    [a[0] + ux * start_dist, a[1] + uy * start_dist],
                    [b[0] + ux * overshoot, b[1] + uy * overshoot],
                ],
                false,
                rgb,
                0.42,
                0.85,
                None,
            );
        }
    }

    // Solid continuous dimension line with architectural overshoot past extension lines
    if seg_len > 2.0 {
        let ux = dx / seg_len;
        let uy = dy / seg_len;
        let px_n = -uy;
        let py_n = ux;
        let ext = tick_len * 0.35;
        let p_start = [e1[0] - ux * ext, e1[1] - uy * ext];
        let p_end = [e2[0] + ux * ext, e2[1] + uy * ext];
        draw_polyline_pdf(content, alphas, &[p_start, p_end], false, rgb, 0.55, 1.0, None);

        // NBR 6492 45-degree architectural oblique ticks (traço oblíquo 45° espesso)
        let inv_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;
        let tx = (ux + px_n) * inv_sqrt2;
        let ty = (uy + py_n) * inv_sqrt2;
        let nx_t = -ty;
        let ny_t = tx;
        let half_l = tick_len * 0.5;
        let half_w = (tick_len * 0.11).clamp(0.65, 1.8);
        for pt in [e1, e2] {
            let pa = [pt[0] - tx * half_l, pt[1] - ty * half_l];
            let pb = [pt[0] + tx * half_l, pt[1] + ty * half_l];
            content.save_state();
            content.set_fill_rgb(rgb[0], rgb[1], rgb[2]);
            content.move_to(pa[0] - nx_t * half_w, pa[1] - ny_t * half_w);
            content.line_to(pb[0] - nx_t * half_w, pb[1] - ny_t * half_w);
            content.line_to(pb[0] + nx_t * half_w, pb[1] + ny_t * half_w);
            content.line_to(pa[0] + nx_t * half_w, pa[1] + ny_t * half_w);
            content.close_path();
            content.fill_nonzero();
            content.restore_state();
        }
    } else {
        draw_polyline_pdf(content, alphas, &[e1, e2], false, rgb, 0.55, 1.0, None);
    }

    if show_labels {
        let override_txt = base
            .text_override()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "<>");
        let lbl = override_txt
            .map(strip_mtext_formatting)
            .unwrap_or_else(|| {
                let s = format!("{:.2}", base.actual_measurement);
                if decimal_sep == ',' {
                    s.replace('.', ",")
                } else {
                    s
                }
            });
        let mut angle_rad = (dy as f64).atan2(dx as f64);
        if angle_rad > std::f64::consts::FRAC_PI_2 + 1e-3
            || angle_rad < -std::f64::consts::FRAC_PI_2 - 1e-3
        {
            angle_rad += PI;
        }
        let raw_w = helvetica_text_width_pt(&lbl, font_pt);
        let (lbl_font, off_mult) = if seg_len > 2.0 && raw_w + tick_len * 0.9 > seg_len {
            let avail = (seg_len - tick_len * 0.55).max(font_pt * 1.35);
            let shrunk = (font_pt * (avail / raw_w.max(1.0)).clamp(0.72, 0.92)).max(6.2);
            (shrunk, 0.88_f32)
        } else {
            (font_pt, 0.62_f32)
        };
        let (sin_r, cos_r) = (angle_rad as f32).sin_cos();
        // Normal toward reading-top in PDF (+Y up): (-sin_r, cos_r)
        let mid_x = 0.5 * (e1[0] + e2[0]) - sin_r * (lbl_font * off_mult);
        let mid_y = 0.5 * (e1[1] + e2[1]) + cos_r * (lbl_font * off_mult);
        let text_w = helvetica_text_width_pt(&lbl, lbl_font);
        let est_w = text_w + 3.5;
        let est_h = lbl_font * 1.15;
        content.save_state();
        content.set_fill_rgb(1.0, 1.0, 1.0);
        content.transform([cos_r, sin_r, -sin_r, cos_r, mid_x, mid_y]);
        content.rect(-est_w * 0.5, -lbl_font * 0.42, est_w, est_h);
        content.fill_nonzero();
        content.restore_state();

        let pos = [
            mid_x - text_w * 0.5 * cos_r + (lbl_font * 0.32) * sin_r,
            mid_y - text_w * 0.5 * sin_r - (lbl_font * 0.32) * cos_r,
        ];
        draw_text_pdf(
            content,
            &lbl,
            pos,
            lbl_font,
            angle_rad,
            rgb,
            false,
            false,
            [1.0, 1.0, 1.0],
            AttachmentPoint::BottomCenter,
        );
    }
}

/// Standard Adobe Helvetica AFM glyph widths (1/1000 em) for exact WinAnsi Type1 centering.
fn helvetica_char_width_em(ch: char) -> f32 {
    match ch {
        ' ' => 278.0,
        '!' => 278.0,
        '"' => 355.0,
        '#' => 556.0,
        '$' => 556.0,
        '%' => 889.0,
        '&' => 667.0,
        '\'' => 191.0,
        '(' | ')' => 333.0,
        '*' => 389.0,
        '+' => 584.0,
        ',' | '.' | ':' | ';' => 278.0,
        '-' => 333.0,
        '/' => 278.0,
        '0'..='9' => 556.0,
        '<' | '=' | '>' => 584.0,
        '?' => 556.0,
        '@' => 1015.0,
        'A' | 'Á' | 'À' | 'Â' | 'Ã' | 'Ä' => 667.0,
        'B' => 667.0,
        'C' | 'Ç' => 722.0,
        'D' => 722.0,
        'E' | 'É' | 'È' | 'Ê' | 'Ë' => 667.0,
        'F' => 611.0,
        'G' => 778.0,
        'H' => 722.0,
        'I' | 'Í' | 'Ì' | 'Î' | 'Ï' => 278.0,
        'J' => 500.0,
        'K' => 667.0,
        'L' => 556.0,
        'M' => 833.0,
        'N' | 'Ñ' => 722.0,
        'O' | 'Ó' | 'Ò' | 'Ô' | 'Õ' | 'Ö' => 778.0,
        'P' => 667.0,
        'Q' => 778.0,
        'R' => 722.0,
        'S' => 667.0,
        'T' => 611.0,
        'U' | 'Ú' | 'Ù' | 'Û' | 'Ü' => 722.0,
        'V' | 'X' | 'Y' => 667.0,
        'W' => 944.0,
        'Z' => 611.0,
        '[' | ']' => 278.0,
        '\\' => 278.0,
        '^' => 469.0,
        '_' => 556.0,
        '`' => 333.0,
        'a' | 'á' | 'à' | 'â' | 'ã' | 'ä' => 556.0,
        'b' | 'd' | 'g' | 'h' | 'n' | 'ñ' | 'p' | 'q' | 'u' | 'ú' | 'ù' | 'û' | 'ü' => 556.0,
        'c' | 'ç' | 'k' | 's' | 'x' | 'y' | 'z' => 500.0,
        'e' | 'é' | 'è' | 'ê' | 'ë' | 'o' | 'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 556.0,
        'f' => 278.0,
        'i' | 'í' | 'ì' | 'î' | 'ï' | 'j' | 'l' => 222.0,
        'm' => 833.0,
        'r' | 't' => 333.0,
        'v' => 500.0,
        'w' => 722.0,
        '{' | '}' => 334.0,
        '|' => 260.0,
        '~' => 584.0,
        '²' | '³' => 333.0,
        '°' => 400.0,
        '±' => 549.0,
        '–' => 556.0,
        '—' => 1000.0,
        _ => 556.0,
    }
}

fn helvetica_text_width_pt(text: &str, font_pt: f32) -> f32 {
    let em_sum: f32 = text.chars().map(helvetica_char_width_em).sum();
    (em_sum / 1000.0) * font_pt
}

fn resolve_monochrome_rgb(
    doc: &CadDocument,
    entity: &EntityType,
    parent_layer: Option<&str>,
) -> [f32; 3] {
    let eff_layer = effective_entity_layer(entity, parent_layer).to_ascii_uppercase();
    let lw_mm = effective_line_weight_mm(doc, entity, parent_layer);
    let is_solid_hatch = matches!(
        entity,
        EntityType::Hatch(h)
            if h.is_solid
                || h.pattern.name.trim().is_empty()
                || h.pattern.name.trim().eq_ignore_ascii_case("SOLID")
    );
    if eff_layer.contains("VIEWPORT") {
        [0.69, 0.71, 0.73]
    } else if (eff_layer.contains("PILAR") || eff_layer.contains("ESTRUTURA")) && is_solid_hatch {
        [0.23, 0.25, 0.28]
    } else if eff_layer.contains("DRYWALL") && eff_layer.contains("HACH") {
        [0.89, 0.90, 0.92]
    } else if eff_layer.contains("ALVENARIA") && eff_layer.contains("HACH") {
        if is_solid_hatch {
            [0.80, 0.82, 0.85]
        } else {
            [0.29, 0.31, 0.34]
        }
    } else if eff_layer.contains("HACH") {
        [0.71, 0.74, 0.77]
    } else if eff_layer.contains("MOBILIARIO") || eff_layer.contains("LOUCAS") {
        [0.32, 0.35, 0.40]
    } else if eff_layer.contains("COTA") || eff_layer.contains("DIM") || eff_layer.contains("SOLEIRA")
    {
        [0.18, 0.20, 0.22]
    } else if eff_layer.contains("CARIMBO-LBL") || eff_layer.ends_with("-LBL") {
        [0.38, 0.41, 0.45]
    } else if eff_layer.contains("ESQUADRIA") || eff_layer.contains("PROJECAO") {
        [0.12, 0.14, 0.16]
    } else if eff_layer.contains("MARGEM") && matches!(entity.common().color, Color::Index(8)) {
        [0.45, 0.47, 0.50]
    } else if eff_layer.contains("PAREDE")
        || eff_layer.contains("TITULO")
        || eff_layer.contains("CORTE")
        || eff_layer.contains("SECAO")
        || eff_layer.contains("PILAR")
        || lw_mm >= 0.45
    {
        [0.0, 0.0, 0.0]
    } else {
        [0.07, 0.07, 0.07]
    }
}

fn resolve_architectural_rgb(
    doc: &CadDocument,
    entity: &EntityType,
    parent_layer: Option<&str>,
) -> [f32; 3] {
    let eff_layer = effective_entity_layer(entity, parent_layer).to_ascii_uppercase();
    if eff_layer.contains("COTA") || eff_layer.contains("DIM") {
        [0.66, 0.20, 0.18]
    } else if (eff_layer.contains("VEGETACAO") && eff_layer.contains("HACH"))
        || eff_layer.contains("GRAMA")
    {
        [0.76, 0.80, 0.74]
    } else if eff_layer.contains("PAISAGISMO") || eff_layer.contains("VEGETACAO") {
        [0.38, 0.46, 0.39]
    } else if eff_layer.contains("CORTE") || eff_layer.contains("SECAO") {
        [0.0, 0.0, 0.0]
    } else {
        resolve_monochrome_rgb(doc, entity, parent_layer)
    }
}

fn resolve_entity_rgb(
    doc: &CadDocument,
    entity: &EntityType,
    parent_layer: Option<&str>,
    parent_rgb: Option<[f32; 3]>,
) -> [f32; 3] {
    match entity.common().color {
        Color::Rgb { r, g, b } => [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0],
        Color::Index(idx) => aci_to_pdf_rgb(idx),
        Color::ByBlock => parent_rgb.unwrap_or_else(|| aci_to_pdf_rgb(7)),
        Color::ByLayer | Color::None => {
            let eff_layer = effective_entity_layer(entity, parent_layer);
            if let Some(layer) = doc.layers.get(eff_layer) {
                match layer.color {
                    Color::Rgb { r, g, b } => {
                        [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0]
                    }
                    Color::Index(idx) => aci_to_pdf_rgb(idx),
                    _ => aci_to_pdf_rgb(7),
                }
            } else {
                aci_to_pdf_rgb(7)
            }
        }
    }
}

fn aci_to_pdf_rgb(idx: u8) -> [f32; 3] {
    match idx {
        1 => [0.85, 0.14, 0.14],
        2 => [0.72, 0.52, 0.04],
        3 => [0.11, 0.54, 0.23],
        4 => [0.00, 0.54, 0.54],
        5 => [0.18, 0.38, 0.85],
        6 => [0.68, 0.22, 0.78],
        // ACI 7 (AutoCAD white/black) prints as dark technical ink on white paper
        7 => [0.07, 0.09, 0.12],
        8 => [0.46, 0.50, 0.55],
        9 => [0.62, 0.66, 0.71],
        n => {
            let hue = ((n as f64) * 37.0) % 360.0;
            let (r, g, b) = hsl_to_rgb(hue, 0.68, 0.42);
            [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0]
        }
    }
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (u8, u8, u8) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r1, g1, b1) = match (h / 60.0).floor() as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (
        ((r1 + m) * 255.0).round() as u8,
        ((g1 + m) * 255.0).round() as u8,
        ((b1 + m) * 255.0).round() as u8,
    )
}

fn to_winansi_bytes(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for ch in s.chars() {
        let code = ch as u32;
        if (0x20..=0x7E).contains(&code) || (0xA0..=0xFF).contains(&code) {
            out.push(code as u8);
        } else {
            match ch {
                '€' => out.push(0x80),
                '–' => out.push(0x96),
                '—' => out.push(0x97),
                '‘' => out.push(0x91),
                '’' => out.push(0x92),
                '“' => out.push(0x93),
                '”' => out.push(0x94),
                '•' => out.push(0x95),
                '\n' | '\r' | '\t' => out.push(b' '),
                _ => out.push(b'?'),
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helvetica_afm_widths_reflect_real_glyph_metrics() {
        assert!(helvetica_text_width_pt("QUARTO", 10.0) > helvetica_text_width_pt("14.00 m²", 10.0));
        assert!(helvetica_text_width_pt("W", 10.0) > helvetica_text_width_pt("I", 10.0));
    }
}
