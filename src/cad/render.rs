use std::collections::HashSet;
use std::f64::consts::PI;
use std::fmt::Write as _;
use std::sync::OnceLock;

use acadrust::entities::{AttachmentPoint, Dimension, Hatch};
use acadrust::types::{Color, Vector3};
use acadrust::{CadDocument, EntityType};

use crate::cad::ctb::{parse_hex_rgb, PlotStyleTable};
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
use crate::cad::plot::PlotStyle;
use crate::cad::text::{expand_cad_control_codes, parse_mtext_styled_lines, strip_mtext_formatting};
use crate::cad::units::unit_from_code;
use crate::error::CadxError;
use crate::output::round4;

const MAX_RENDER_BLOCK_DEPTH: usize = 6;

#[derive(Debug, Clone)]
pub struct RenderOptions {
    pub space: SpaceSelector,
    pub filter: EntityFilter,
    pub region: Option<RegionFilter>,
    pub width: u32,
    pub height: u32,
    pub background: String,
    pub show_grid: bool,
    pub show_labels: bool,
    pub include_hidden: bool,
    pub monochrome: bool,
    pub style: PlotStyle,
    pub locale: Option<CadLocale>,
    pub plot_style_table: Option<PlotStyleTable>,
}

impl RenderOptions {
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

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            space: SpaceSelector::Model,
            filter: EntityFilter::default(),
            region: None,
            width: 1000,
            height: 700,
            background: "#11161d".to_string(),
            show_grid: true,
            show_labels: true,
            include_hidden: false,
            monochrome: false,
            style: PlotStyle::Color,
            locale: None,
            plot_style_table: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RenderResult {
    pub svg: String,
    pub entities_rendered: usize,
    pub bounds: Option<Bounds3D>,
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

struct Viewport {
    min_x: f64,
    max_y: f64,
    scale: f64,
    pad_x: f64,
    pad_y: f64,
    width: f64,
    height: f64,
}

impl Viewport {
    fn new(bounds: &Bounds3D, width: u32, height: u32, full_bleed: bool) -> Self {
        let w = (width.max(120)) as f64;
        let h = (height.max(120)) as f64;
        let span_x = (bounds.max[0] - bounds.min[0]).abs().max(1e-3);
        let span_y = (bounds.max[1] - bounds.min[1]).abs().max(1e-3);
        let (usable_w, usable_h) = if full_bleed {
            (w, h)
        } else {
            (w * 0.93, h * 0.92)
        };
        let scale = (usable_w / span_x).min(usable_h / span_y);
        let draw_w = span_x * scale;
        let draw_h = span_y * scale;
        Self {
            min_x: bounds.min[0],
            max_y: bounds.max[1],
            scale,
            pad_x: (w - draw_w) * 0.5,
            pad_y: (h - draw_h) * 0.5,
            width: w,
            height: h,
        }
    }

    fn map(&self, pt: [f64; 2]) -> [f64; 2] {
        [
            self.pad_x + (pt[0] - self.min_x) * self.scale,
            self.pad_y + (self.max_y - pt[1]) * self.scale,
        ]
    }
}

fn is_light_background(bg: &str) -> bool {
    let s = bg.trim();
    if let Some(hex) = s.strip_prefix('#') {
        if hex.len() == 6 {
            if let (Ok(r), Ok(g), Ok(b)) = (
                u8::from_str_radix(&hex[0..2], 16),
                u8::from_str_radix(&hex[2..4], 16),
                u8::from_str_radix(&hex[4..6], 16),
            ) {
                let lum = 0.2126 * (r as f64) + 0.7152 * (g as f64) + 0.0722 * (b as f64);
                return lum > 140.0;
            }
        }
    }
    matches!(s.to_ascii_lowercase().as_str(), "white" | "#fff")
}

fn aci_to_hex(idx: u8, light_bg: bool) -> String {
    match idx {
        1 => "#ff4d4d".to_string(),
        2 => if light_bg { "#b8860b" } else { "#ffd84d" }.to_string(),
        3 => if light_bg { "#1b8a3b" } else { "#4dff88" }.to_string(),
        4 => if light_bg { "#008b8b" } else { "#38e8ff" }.to_string(),
        5 => "#4d88ff".to_string(),
        6 => "#e066ff".to_string(),
        7 => if light_bg { "#11161d" } else { "#e6edf3" }.to_string(),
        8 => "#7d8590".to_string(),
        9 => "#adbac7".to_string(),
        n => {
            // Deterministic muted palette fallback for extended ACI indices 10..255
            let hue = ((n as f64) * 37.0) % 360.0;
            let (r, g, b) = hsl_to_rgb(hue, 0.68, if light_bg { 0.42 } else { 0.62 });
            format!("#{r:02x}{g:02x}{b:02x}")
        }
    }
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (u8, u8, u8) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r1, g1, b1) = match (h as i32) / 60 {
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

fn resolve_monochrome_hex(
    doc: &CadDocument,
    entity: &EntityType,
    parent_layer: Option<&str>,
    light_bg: bool,
) -> String {
    let eff_layer = effective_entity_layer(entity, parent_layer).to_ascii_uppercase();
    let lw_mm = effective_line_weight_mm(doc, entity, parent_layer);
    let is_solid_hatch = matches!(
        entity,
        EntityType::Hatch(h)
            if h.is_solid
                || h.pattern.name.trim().is_empty()
                || h.pattern.name.trim().eq_ignore_ascii_case("SOLID")
    );
    if !light_bg {
        return if eff_layer.contains("VIEWPORT") {
            "#6e7681".to_string()
        } else if eff_layer.contains("PAREDE")
            || eff_layer.contains("TITULO")
            || eff_layer.contains("PILAR")
            || lw_mm >= 0.30
        {
            "#ffffff".to_string()
        } else {
            "#d0d7de".to_string()
        };
    }
    if eff_layer.contains("VIEWPORT") {
        "#b0b5ba".to_string()
    } else if (eff_layer.contains("PILAR") || eff_layer.contains("ESTRUTURA")) && is_solid_hatch {
        "#3a3f47".to_string()
    } else if eff_layer.contains("DRYWALL") && eff_layer.contains("HACH") {
        "#e3e6ea".to_string()
    } else if eff_layer.contains("ALVENARIA") && eff_layer.contains("HACH") {
        if is_solid_hatch {
            "#cfd4da".to_string()
        } else {
            "#4a4f57".to_string()
        }
    } else if eff_layer.contains("HACH") {
        "#b5bcc4".to_string()
    } else if eff_layer.contains("MOBILIARIO") || eff_layer.contains("LOUCAS") {
        "#525a65".to_string()
    } else if eff_layer.contains("COTA") || eff_layer.contains("DIM") || eff_layer.contains("SOLEIRA")
    {
        "#2e3238".to_string()
    } else if eff_layer.contains("CARIMBO-LBL") || eff_layer.ends_with("-LBL") {
        "#616873".to_string()
    } else if eff_layer.contains("ESQUADRIA") || eff_layer.contains("PROJECAO") {
        "#1f2328".to_string()
    } else if eff_layer.contains("MARGEM") && matches!(entity.common().color, Color::Index(8)) {
        "#70757a".to_string()
    } else if eff_layer.contains("PAREDE")
        || eff_layer.contains("TITULO")
        || eff_layer.contains("CORTE")
        || eff_layer.contains("SECAO")
        || eff_layer.contains("PILAR")
        || lw_mm >= 0.45
    {
        "#000000".to_string()
    } else {
        "#111111".to_string()
    }
}

fn resolve_architectural_hex(
    doc: &CadDocument,
    entity: &EntityType,
    parent_layer: Option<&str>,
    light_bg: bool,
) -> String {
    let eff_layer = effective_entity_layer(entity, parent_layer).to_ascii_uppercase();
    if eff_layer.contains("COTA") || eff_layer.contains("DIM") {
        return if light_bg { "#a8322d" } else { "#f07167" }.to_string();
    }
    if (eff_layer.contains("VEGETACAO") && eff_layer.contains("HACH"))
        || eff_layer.contains("GRAMA")
    {
        return if light_bg { "#c2ccc0" } else { "#70826f" }.to_string();
    }
    if eff_layer.contains("PAISAGISMO") || eff_layer.contains("VEGETACAO") {
        return if light_bg { "#617563" } else { "#8ec07c" }.to_string();
    }
    if eff_layer.contains("CORTE") || eff_layer.contains("SECAO") {
        return if light_bg { "#000000" } else { "#ffffff" }.to_string();
    }
    resolve_monochrome_hex(doc, entity, parent_layer, light_bg)
}

fn resolve_entity_hex_color(
    doc: &CadDocument,
    entity: &EntityType,
    parent_layer: Option<&str>,
    parent_color: Option<&str>,
    light_bg: bool,
    eff_style: PlotStyle,
) -> String {
    match eff_style {
        PlotStyle::Monochrome => return resolve_monochrome_hex(doc, entity, parent_layer, light_bg),
        PlotStyle::Architectural => {
            return resolve_architectural_hex(doc, entity, parent_layer, light_bg);
        }
        PlotStyle::Color => {}
    }
    let c = entity.common().color;
    match c {
        Color::Rgb { r, g, b } => format!("#{r:02x}{g:02x}{b:02x}"),
        Color::Index(idx) => aci_to_hex(idx, light_bg),
        Color::ByBlock => parent_color
            .map(str::to_string)
            .unwrap_or_else(|| aci_to_hex(7, light_bg)),
        Color::ByLayer | Color::None => {
            let eff_layer = effective_entity_layer(entity, parent_layer);
            if let Some(layer) = doc.layers.get(eff_layer) {
                match layer.color {
                    Color::Rgb { r, g, b } => format!("#{r:02x}{g:02x}{b:02x}"),
                    Color::Index(idx) => aci_to_hex(idx, light_bg),
                    _ => aci_to_hex(7, light_bg),
                }
            } else {
                aci_to_hex(7, light_bg)
            }
        }
    }
}

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Render filtered entities of a `CadDocument` as a clean, standalone 2D SVG preview.
pub fn render_svg(doc: &CadDocument, opts: &RenderOptions) -> Result<RenderResult, CadxError> {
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

    let width = opts.width.max(120);
    let height = opts.height.max(120);
    let light_bg = is_light_background(&opts.background);
    let fg_muted = if light_bg { "#57606a" } else { "#7d8590" };
    let grid_stroke = if light_bg { "#d0d7de" } else { "#212936" };

    let mut svg = String::with_capacity(4096);
    writeln!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" width="{width}" height="{height}">"#,
    )
    .ok();
    writeln!(
        svg,
        r#"  <rect width="100%" height="100%" fill="{}"/>"#,
        escape_xml(&opts.background)
    )
    .ok();

    let Some(bounds) = view_bounds else {
        writeln!(
            svg,
            r#"  <text x="{}" y="{}" fill="{fg_muted}" font-family="monospace" font-size="14" text-anchor="middle">Empty selection (0 entities)</text>"#,
            width / 2,
            height / 2
        )
        .ok();
        writeln!(svg, "</svg>").ok();
        return Ok(RenderResult {
            svg,
            entities_rendered: 0,
            bounds: None,
        });
    };

    let full_bleed =
        matches!(opts.space, SpaceSelector::Paper | SpaceSelector::Layout(_)) && !opts.show_grid;
    let vp = Viewport::new(&bounds, width, height, full_bleed);

    if opts.show_grid {
        writeln!(svg, r#"  <g id="cadx-grid" stroke="{grid_stroke}" stroke-width="1">"#).ok();
        for step in 0..=4 {
            let t = (step as f64) / 4.0;
            let wx = bounds.min[0] + (bounds.max[0] - bounds.min[0]) * t;
            let wy = bounds.min[1] + (bounds.max[1] - bounds.min[1]) * t;
            let p_x = vp.map([wx, bounds.min[1]])[0];
            let p_y = vp.map([bounds.min[0], wy])[1];
            writeln!(
                svg,
                r#"    <line x1="{p_x:.2}" y1="0" x2="{p_x:.2}" y2="{:.2}" stroke-dasharray="3,4"/>"#,
                vp.height
            )
            .ok();
            writeln!(
                svg,
                r#"    <line x1="0" y1="{p_y:.2}" x2="{:.2}" y2="{p_y:.2}" stroke-dasharray="3,4"/>"#,
                vp.width
            )
            .ok();
        }
        let unit = unit_from_code(doc.header.insertion_units).symbol;
        let min_lbl = format!("min ({}, {})", round4(bounds.min[0]), round4(bounds.min[1]));
        let max_lbl = format!(
            "max ({}, {}) [{unit}]",
            round4(bounds.max[0]),
            round4(bounds.max[1])
        );
        writeln!(svg, "  </g>").ok();
        writeln!(
            svg,
            r#"  <g id="cadx-hud" fill="{fg_muted}" font-family="monospace" font-size="11">"#
        )
        .ok();
        writeln!(
            svg,
            r#"    <text x="12" y="{:.2}">{}</text>"#,
            vp.height - 10.0,
            escape_xml(&min_lbl)
        )
        .ok();
        writeln!(
            svg,
            r#"    <text x="{:.2}" y="18" text-anchor="end">{}</text>"#,
            vp.width - 12.0,
            escape_xml(&max_lbl)
        )
        .ok();
        writeln!(svg, "  </g>").ok();
    }

    writeln!(svg, r#"  <g id="cadx-geometry" stroke-linecap="round" stroke-linejoin="round">"#).ok();

    let eff_style = opts.effective_style();
    let bg_rgb = parse_hex_rgb(&opts.background);
    let decimal_sep = opts
        .locale
        .map(|l| l.decimal_sep())
        .unwrap_or_else(|| CadLocale::detect_decimal_sep_from_doc(doc));

    let mut rendered = 0usize;
    let mut visited = HashSet::new();
    let mut clip_seq = 0usize;
    for ent in &selected {
        rendered += render_entity(
            doc,
            ent,
            &Mat2D::identity(),
            &vp,
            None,
            None,
            &opts.background,
            bg_rgb,
            light_bg,
            eff_style,
            opts.plot_style_table.as_ref(),
            None,
            decimal_sep,
            opts.show_labels,
            opts.include_hidden,
            0,
            &mut clip_seq,
            &mut visited,
            &mut svg,
        );
    }

    writeln!(svg, "  </g>").ok();
    writeln!(svg, "</svg>").ok();

    Ok(RenderResult {
        svg,
        entities_rendered: rendered,
        bounds: Some(bounds),
    })
}

#[allow(clippy::too_many_arguments)]
fn render_entity(
    doc: &CadDocument,
    entity: &EntityType,
    xform: &Mat2D,
    vp: &Viewport,
    parent_layer: Option<&str>,
    parent_color: Option<&str>,
    bg_color: &str,
    bg_rgb: [u8; 3],
    light_bg: bool,
    eff_style: PlotStyle,
    plot_style_table: Option<&PlotStyleTable>,
    vp_frozen: Option<&HashSet<String>>,
    decimal_sep: char,
    show_labels: bool,
    include_hidden: bool,
    depth: usize,
    clip_seq: &mut usize,
    visited: &mut HashSet<String>,
    svg: &mut String,
) -> usize {
    if !include_hidden
        && (!is_entity_plottable(doc, entity, parent_layer)
            || is_layer_frozen_in_viewport(entity, parent_layer, vp_frozen))
    {
        return 0;
    }
    let base_lw_mm = effective_line_weight_mm(doc, entity, parent_layer).max(0.09);
    let (stroke, sw) = if let Some(tbl) = plot_style_table {
        let fallback = if light_bg { [17, 22, 29] } else { [230, 237, 243] };
        let pen = tbl.resolve_entity(doc, entity, parent_layer, fallback, base_lw_mm, bg_rgb);
        (pen.hex, (pen.width_mm * 4.5).clamp(0.45, 4.5))
    } else {
        (
            resolve_entity_hex_color(doc, entity, parent_layer, parent_color, light_bg, eff_style),
            (base_lw_mm * 4.5).clamp(0.45, 4.5),
        )
    };
    let opacity = effective_opacity(doc, entity, parent_layer);
    let dash = match effective_linetype(doc, entity, parent_layer)
        .to_ascii_uppercase()
        .as_str()
    {
        "DASHED" => Some("8,4"),
        "HIDDEN" => Some("4,3"),
        "CENTER" => Some("14,4,3,4"),
        "DOTTED" | "DOT" => Some("2,4"),
        _ => None,
    };
    let mut style_attr = format!(r#"stroke-width="{sw:.2}""#);
    if opacity < 0.99 {
        let _ = write!(style_attr, r#" stroke-opacity="{opacity:.2}""#);
    }
    if let Some(d) = dash {
        let _ = write!(style_attr, r#" stroke-dasharray="{d}""#);
    }

    match entity {
        EntityType::Line(line) => {
            let p1 = vp.map(xform.apply(line.start.x, line.start.y));
            let p2 = vp.map(xform.apply(line.end.x, line.end.y));
            writeln!(
                svg,
                r#"    <line x1="{:.2}" y1="{:.2}" x2="{:.2}" y2="{:.2}" stroke="{stroke}" {style_attr}/>"#,
                p1[0], p1[1], p2[0], p2[1]
            )
            .ok();
            1
        }
        EntityType::Circle(circle) => {
            let center = vp.map(xform.apply(circle.center.x, circle.center.y));
            let px = xform.apply(circle.center.x + circle.radius, circle.center.y);
            let py = xform.apply(circle.center.x, circle.center.y + circle.radius);
            let cw = xform.apply(circle.center.x, circle.center.y);
            let rx = ((px[0] - cw[0]).powi(2) + (px[1] - cw[1]).powi(2)).sqrt() * vp.scale;
            let ry = ((py[0] - cw[0]).powi(2) + (py[1] - cw[1]).powi(2)).sqrt() * vp.scale;
            if (rx - ry).abs() < 0.5 {
                writeln!(
                    svg,
                    r#"    <circle cx="{:.2}" cy="{:.2}" r="{:.2}" fill="none" stroke="{stroke}" {style_attr}/>"#,
                    center[0], center[1], rx.max(0.5)
                )
                .ok();
            } else {
                writeln!(
                    svg,
                    r#"    <ellipse cx="{:.2}" cy="{:.2}" rx="{:.2}" ry="{:.2}" fill="none" stroke="{stroke}" {style_attr}/>"#,
                    center[0], center[1], rx.max(0.5), ry.max(0.5)
                )
                .ok();
            }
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
                pts.push(vp.map(xform.apply(wx, wy)));
            }
            write_polyline_svg(svg, &pts, false, &stroke, &style_attr);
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
            // Perpendicular minor axis in XY plane
            let bx = -uy * b_len;
            let by = ux * b_len;

            let mut pts = Vec::with_capacity(steps + 1);
            for i in 0..=steps {
                let t = ell.start_parameter + sweep * (i as f64) / (steps as f64);
                let wx = ell.center.x + a_vec.x * t.cos() + bx * t.sin();
                let wy = ell.center.y + a_vec.y * t.cos() + by * t.sin();
                pts.push(vp.map(xform.apply(wx, wy)));
            }
            write_polyline_svg(svg, &pts, ell.is_full(), &stroke, &style_attr);
            1
        }
        EntityType::LwPolyline(poly) => {
            let pts_2d: Vec<([f64; 2], f64)> = poly
                .vertices
                .iter()
                .map(|v| ([v.location.x, v.location.y], v.bulge))
                .collect();
            write_bulge_poly_svg(
                svg,
                &pts_2d,
                poly.is_closed,
                xform,
                vp,
                &stroke,
                &style_attr,
                None,
            );
            1
        }
        EntityType::Polyline2D(poly) => {
            let pts_2d: Vec<([f64; 2], f64)> = poly
                .vertices
                .iter()
                .map(|v| ([v.location.x, v.location.y], v.bulge))
                .collect();
            write_bulge_poly_svg(
                svg,
                &pts_2d,
                poly.flags.is_closed(),
                xform,
                vp,
                &stroke,
                &style_attr,
                None,
            );
            1
        }
        EntityType::Polyline(poly) => {
            let pts: Vec<[f64; 2]> = poly
                .vertices
                .iter()
                .map(|v| vp.map(xform.apply(v.location.x, v.location.y)))
                .collect();
            write_polyline_svg(svg, &pts, poly.flags.is_closed(), &stroke, &style_attr);
            1
        }
        EntityType::Polyline3D(poly) => {
            let pts: Vec<[f64; 2]> = poly
                .vertices
                .iter()
                .map(|v| vp.map(xform.apply(v.position.x, v.position.y)))
                .collect();
            write_polyline_svg(svg, &pts, poly.flags.closed, &stroke, &style_attr);
            1
        }
        EntityType::Spline(spline) => {
            let pts: Vec<[f64; 2]> = sample_spline_points(spline, 10)
                .into_iter()
                .map(|p| vp.map(xform.apply(p.x, p.y)))
                .collect();
            write_polyline_svg(svg, &pts, spline.flags.closed, &stroke, &style_attr);
            1
        }
        EntityType::Solid(s) => {
            let pts = [
                vp.map(xform.apply(s.first_corner.x, s.first_corner.y)),
                vp.map(xform.apply(s.second_corner.x, s.second_corner.y)),
                vp.map(xform.apply(s.fourth_corner.x, s.fourth_corner.y)),
                vp.map(xform.apply(s.third_corner.x, s.third_corner.y)),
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
            write_filled_polygon_svg(svg, &pts, &stroke, solid_op);
            1
        }
        EntityType::Face3D(f) => {
            let pts = [
                vp.map(xform.apply(f.first_corner.x, f.first_corner.y)),
                vp.map(xform.apply(f.second_corner.x, f.second_corner.y)),
                vp.map(xform.apply(f.third_corner.x, f.third_corner.y)),
                vp.map(xform.apply(f.fourth_corner.x, f.fourth_corner.y)),
            ];
            write_filled_polygon_svg(svg, &pts, &stroke, 0.25);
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
                (0.42 * opacity).clamp(0.18, 0.50)
            } else if !is_solid {
                (0.55 * opacity).clamp(0.18, 0.78)
            } else {
                (0.28 * opacity).clamp(0.08, 0.85)
            };
            render_hatch_svg(hatch, xform, vp, &stroke, fill_op, svg);
            1
        }
        EntityType::Text(t) if show_labels => {
            let p = vp.map(xform.apply(t.insertion_point.x, t.insertion_point.y));
            let eff_scale = xform.scale_factor() * vp.scale;
            let font_px = (t.height * eff_scale).clamp(4.0, 48.0);
            let rot = -t.rotation.to_degrees();
            let text_val = expand_cad_control_codes(&t.value);
            writeln!(
                svg,
                r#"    <text x="{:.2}" y="{:.2}" fill="{stroke}" font-family="sans-serif" font-size="{font_px:.1}" transform="rotate({rot:.2} {:.2} {:.2})">{}</text>"#,
                p[0],
                p[1],
                p[0],
                p[1],
                escape_xml(&text_val)
            )
            .ok();
            1
        }
        EntityType::MText(m) if show_labels => {
            let p = vp.map(xform.apply(m.insertion_point.x, m.insertion_point.y));
            let eff_scale = xform.scale_factor() * vp.scale;
            let styled_lines = parse_mtext_styled_lines(&m.value);
            if styled_lines.is_empty() {
                return 0;
            }
            let mut base_px = (m.height * eff_scale).clamp(4.0, 48.0);
            let max_est_w = styled_lines
                .iter()
                .map(|sl| {
                    let fpx = (base_px * sl.height_scale).clamp(3.2, 48.0);
                    (sl.text.chars().count() as f64) * fpx * 0.58
                })
                .fold(0.0_f64, f64::max);
            if m.rectangle_width > 0.0 {
                let max_w_px = m.rectangle_width * eff_scale;
                if max_est_w > max_w_px && max_est_w > 1.0 {
                    base_px = (base_px * (max_w_px / max_est_w)).max(3.5);
                }
            }
            let line_metrics: Vec<(f64, f64)> = styled_lines
                .iter()
                .map(|sl| {
                    let fpx = (base_px * sl.height_scale).clamp(3.2, 48.0);
                    (fpx, fpx * 0.72)
                })
                .collect();
            let first_cap = line_metrics.first().map(|m| m.1).unwrap_or(base_px * 0.72);
            let inter_step_sum: f64 = line_metrics
                .iter()
                .take(line_metrics.len().saturating_sub(1))
                .map(|(fpx, _)| fpx * 1.25)
                .sum();
            let visual_h = first_cap + inter_step_sum;
            let pad_x = (base_px * 0.30).clamp(2.0, 5.0);
            let pad_y = (base_px * 0.25).clamp(1.5, 4.0);
            let block_w = styled_lines
                .iter()
                .zip(line_metrics.iter())
                .map(|(sl, (fpx, _))| (sl.text.chars().count() as f64) * fpx * 0.58)
                .fold(0.0_f64, f64::max);
            let (anchor, dx_block) = match m.attachment_point {
                AttachmentPoint::TopCenter
                | AttachmentPoint::MiddleCenter
                | AttachmentPoint::BottomCenter => ("middle", -block_w * 0.5),
                AttachmentPoint::TopRight
                | AttachmentPoint::MiddleRight
                | AttachmentPoint::BottomRight => ("end", -block_w),
                _ => ("start", 0.0),
            };
            let y_top_cap = match m.attachment_point {
                AttachmentPoint::TopLeft
                | AttachmentPoint::TopCenter
                | AttachmentPoint::TopRight => p[1],
                AttachmentPoint::MiddleLeft
                | AttachmentPoint::MiddleCenter
                | AttachmentPoint::MiddleRight => p[1] - 0.5 * visual_h,
                _ => p[1] - visual_h,
            };
            let eff_l = effective_entity_layer(entity, parent_layer).to_ascii_uppercase();
            let layer_bold = eff_l.contains("TITULO") || eff_l.contains("DESTAQUE");
            let rot_deg = -m.rotation.to_degrees();
            let xform_attr = if m.rotation.abs() > 1e-4 {
                format!(r#" transform="rotate({rot_deg:.2} {:.2} {:.2})""#, p[0], p[1])
            } else {
                String::new()
            };
            if m.background_fill_flags != 0 {
                let bg = match m.background_color {
                    Color::Rgb { r, g, b } => format!("#{r:02x}{g:02x}{b:02x}"),
                    _ => bg_color.to_string(),
                };
                writeln!(
                    svg,
                    r#"    <rect x="{:.2}" y="{:.2}" width="{:.2}" height="{:.2}" fill="{bg}" fill-opacity="0.94" rx="2"{xform_attr}/>"#,
                    p[0] + dx_block - pad_x,
                    y_top_cap - pad_y,
                    block_w + 2.0 * pad_x,
                    visual_h + 2.0 * pad_y
                )
                .ok();
            }
            let mut cur_y_baseline = y_top_cap + first_cap;
            for (idx, sl) in styled_lines.iter().enumerate() {
                let (fpx, _) = line_metrics[idx];
                let weight_attr = if layer_bold || sl.bold {
                    r#" font-weight="700""#
                } else {
                    ""
                };
                writeln!(
                    svg,
                    r#"    <text x="{:.2}" y="{cur_y_baseline:.2}" fill="{stroke}" font-family="sans-serif" font-size="{fpx:.1}"{weight_attr} text-anchor="{anchor}"{xform_attr}>{}</text>"#,
                    p[0],
                    escape_xml(&sl.text)
                )
                .ok();
                if idx + 1 < line_metrics.len() {
                    cur_y_baseline += fpx * 1.25;
                }
            }
            1
        }
        EntityType::Dimension(dim) => {
            let unit_to_m = unit_from_code(doc.header.insertion_units)
                .to_meters
                .unwrap_or(1.0)
                .max(1e-6);
            render_dimension_svg(
                dim,
                xform,
                vp,
                unit_to_m,
                decimal_sep,
                &stroke,
                bg_color,
                show_labels,
                svg,
            );
            1
        }
        EntityType::Point(pt) => {
            let p = vp.map(xform.apply(pt.location.x, pt.location.y));
            writeln!(
                svg,
                r#"    <circle cx="{:.2}" cy="{:.2}" r="2.2" fill="{stroke}"/>"#,
                p[0], p[1]
            )
            .ok();
            1
        }
        EntityType::Insert(ins) => {
            if depth >= MAX_RENDER_BLOCK_DEPTH {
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
                    count += render_entity(
                        doc,
                        child,
                        &combined,
                        vp,
                        Some(ins_layer),
                        Some(&stroke),
                        bg_color,
                        bg_rgb,
                        light_bg,
                        eff_style,
                        plot_style_table,
                        vp_frozen,
                        decimal_sep,
                        show_labels,
                        include_hidden,
                        depth + 1,
                        clip_seq,
                        visited,
                        svg,
                    );
                }
            }
            visited.remove(&key);
            if show_labels {
                for attr in &ins.attributes {
                    if attr.value.trim().is_empty() {
                        continue;
                    }
                    let p = vp.map(xform.apply(attr.insertion_point.x, attr.insertion_point.y));
                    let clean = strip_mtext_formatting(&attr.value);
                    writeln!(
                        svg,
                        r#"    <text x="{:.2}" y="{:.2}" fill="{stroke}" font-family="monospace" font-size="10">{}</text>"#,
                        p[0],
                        p[1],
                        escape_xml(&clean)
                    )
                    .ok();
                }
            }
            count.max(1)
        }
        EntityType::Wipeout(w) => {
            let poly = wipeout_world_polygon_2d(w);
            if poly.len() < 3 {
                return 0;
            }
            let pts_str = poly
                .iter()
                .map(|p| {
                    let sp = vp.map(xform.apply(p[0], p[1]));
                    format!("{:.2},{:.2}", sp[0], sp[1])
                })
                .collect::<Vec<_>>()
                .join(" ");
            writeln!(
                svg,
                r#"    <polygon points="{pts_str}" fill="{}" stroke="none"/>"#,
                escape_xml(bg_color)
            )
            .ok();
            1
        }
        EntityType::Viewport(v) => {
            if !viewport_is_active(v) || depth >= MAX_RENDER_BLOCK_DEPTH {
                return 0;
            }
            let clip_poly = extract_viewport_clip_polygon(doc, v);
            let vp_layer = effective_entity_layer(entity, parent_layer).to_ascii_uppercase();
            let draw_border = !vp_layer.contains("VIEWPORT") && vp_layer != "DEFPOINTS";

            *clip_seq += 1;
            let clip_id = *clip_seq;

            if let Some(ref poly) = clip_poly {
                let pts_str = poly
                    .iter()
                    .map(|p| {
                        let sp = vp.map(xform.apply(p[0], p[1]));
                        format!("{:.2},{:.2}", sp[0], sp[1])
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                if draw_border {
                    writeln!(
                        svg,
                        r#"    <polygon points="{pts_str}" fill="none" stroke="{stroke}" {style_attr}/>"#
                    )
                    .ok();
                }
                writeln!(
                    svg,
                    r#"    <clipPath id="vp-clip-{clip_id}"><polygon points="{pts_str}"/></clipPath>"#
                )
                .ok();
            } else {
                let p_bl = vp.map(xform.apply(v.center.x - 0.5 * v.width, v.center.y - 0.5 * v.height));
                let p_tr = vp.map(xform.apply(v.center.x + 0.5 * v.width, v.center.y + 0.5 * v.height));
                let rx = p_bl[0].min(p_tr[0]);
                let ry = p_bl[1].min(p_tr[1]);
                let rw = (p_tr[0] - p_bl[0]).abs().max(1.0);
                let rh = (p_tr[1] - p_bl[1]).abs().max(1.0);
                if draw_border {
                    writeln!(
                        svg,
                        r#"    <rect x="{rx:.2}" y="{ry:.2}" width="{rw:.2}" height="{rh:.2}" fill="none" stroke="{stroke}" {style_attr}/>"#
                    )
                    .ok();
                }
                writeln!(
                    svg,
                    r#"    <clipPath id="vp-clip-{clip_id}"><rect x="{rx:.2}" y="{ry:.2}" width="{rw:.2}" height="{rh:.2}"/></clipPath>"#
                )
                .ok();
            }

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

            writeln!(svg, r#"    <g clip-path="url(#vp-clip-{clip_id})">"#).ok();
            let mut count = 0usize;
            for model_ent in doc.model_space_entities() {
                count += render_entity(
                    doc,
                    model_ent,
                    &combined,
                    vp,
                    None,
                    None,
                    bg_color,
                    bg_rgb,
                    light_bg,
                    eff_style,
                    plot_style_table,
                    next_frozen,
                    decimal_sep,
                    show_labels,
                    include_hidden,
                    depth + 1,
                    clip_seq,
                    visited,
                    svg,
                );
            }
            writeln!(svg, "    </g>").ok();
            count.max(1)
        }
        _ => 0,
    }
}

fn write_polyline_svg(
    svg: &mut String,
    pts: &[[f64; 2]],
    closed: bool,
    stroke: &str,
    style_attr: &str,
) {
    if pts.len() < 2 {
        return;
    }
    let mut d = String::with_capacity(pts.len() * 16);
    for (idx, pt) in pts.iter().enumerate() {
        if idx == 0 {
            let _ = write!(d, "M{:.2},{:.2}", pt[0], pt[1]);
        } else {
            let _ = write!(d, " L{:.2},{:.2}", pt[0], pt[1]);
        }
    }
    if closed {
        d.push('Z');
    }
    writeln!(
        svg,
        r#"    <path d="{d}" fill="none" stroke="{stroke}" {style_attr}/>"#
    )
    .ok();
}

fn write_filled_polygon_svg(svg: &mut String, pts: &[[f64; 2]], color: &str, opacity: f64) {
    if pts.len() < 3 {
        return;
    }
    let mut coords = String::new();
    for (idx, pt) in pts.iter().enumerate() {
        if idx > 0 {
            coords.push(' ');
        }
        let _ = write!(coords, "{:.2},{:.2}", pt[0], pt[1]);
    }
    writeln!(
        svg,
        r#"    <polygon points="{coords}" fill="{color}" fill-opacity="{opacity:.2}" stroke="{color}" stroke-width="1"/>"#
    )
    .ok();
}

#[allow(clippy::too_many_arguments)]
fn write_bulge_poly_svg(
    svg: &mut String,
    pts: &[([f64; 2], f64)],
    closed: bool,
    xform: &Mat2D,
    vp: &Viewport,
    stroke: &str,
    style_attr: &str,
    fill_opacity: Option<f64>,
) {
    let n = pts.len();
    if n < 2 {
        return;
    }
    let mut d = String::with_capacity(n * 24);
    let first = vp.map(xform.apply(pts[0].0[0], pts[0].0[1]));
    let _ = write!(d, "M{:.2},{:.2}", first[0], first[1]);

    let count = if closed { n } else { n - 1 };
    for i in 0..count {
        let (p1, bulge) = pts[i];
        let (p2, _) = pts[(i + 1) % n];
        if bulge.abs() <= 1e-12 {
            let mp = vp.map(xform.apply(p2[0], p2[1]));
            let _ = write!(d, " L{:.2},{:.2}", mp[0], mp[1]);
        } else {
            for sp in sample_bulge_segment(p1, p2, bulge, 12).into_iter().skip(1) {
                let mp = vp.map(xform.apply(sp[0], sp[1]));
                let _ = write!(d, " L{:.2},{:.2}", mp[0], mp[1]);
            }
        }
    }
    if closed {
        d.push('Z');
    }

    if let Some(op) = fill_opacity {
        writeln!(
            svg,
            r#"    <path d="{d}" fill="{stroke}" fill-opacity="{op:.2}" stroke="{stroke}" stroke-width="1"/>"#
        )
        .ok();
    } else {
        writeln!(
            svg,
            r#"    <path d="{d}" fill="none" stroke="{stroke}" {style_attr}/>"#
        )
        .ok();
    }
}

fn render_hatch_svg(
    hatch: &Hatch,
    xform: &Mat2D,
    vp: &Viewport,
    color: &str,
    opacity: f64,
    svg: &mut String,
) {
    let rings = crate::cad::arch::extract_hatch_rings(hatch);
    if rings.is_empty() {
        return;
    }
    let is_solid = hatch.is_solid
        || hatch.pattern.name.trim().is_empty()
        || hatch.pattern.name.trim().eq_ignore_ascii_case("SOLID");

    if is_solid {
        let mut d = String::new();
        for ring in &rings {
            if ring.len() < 3 {
                continue;
            }
            let p0 = vp.map(xform.apply(ring[0][0], ring[0][1]));
            let _ = write!(d, "M{:.2},{:.2}", p0[0], p0[1]);
            for pt in &ring[1..] {
                let p = vp.map(xform.apply(pt[0], pt[1]));
                let _ = write!(d, " L{:.2},{:.2}", p[0], p[1]);
            }
            d.push('Z');
        }
        if !d.is_empty() {
            writeln!(
                svg,
                r#"    <path d="{d}" fill="{color}" fill-opacity="{opacity:.2}" fill-rule="evenodd" stroke="none"/>"#
            )
            .ok();
        }
        return;
    }

    let segs = crate::cad::arch::generate_hatch_segments(hatch, &rings);
    if segs.is_empty() {
        return;
    }
    let mut d = String::with_capacity(segs.len() * 24);
    for (a, b) in segs {
        let pa = vp.map(xform.apply(a[0], a[1]));
        let pb = vp.map(xform.apply(b[0], b[1]));
        let _ = write!(d, "M{:.2},{:.2} L{:.2},{:.2} ", pa[0], pa[1], pb[0], pb[1]);
    }
    let pat_u = hatch.pattern.name.trim().to_ascii_uppercase();
    let (stroke_w, min_op) = if matches!(pat_u.as_str(), "GRASS" | "AR-SAND" | "DOTS") {
        ("0.38", 0.38)
    } else {
        ("0.50", 0.55)
    };
    writeln!(
        svg,
        r#"    <path d="{d}" fill="none" stroke="{color}" stroke-width="{stroke_w}" stroke-opacity="{:.2}"/>"#,
        opacity.max(min_op)
    )
    .ok();
}

fn dimension_endpoints_and_axis(dim: &Dimension) -> (Vector3, Vector3, Vector3, [f64; 2]) {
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
fn render_dimension_svg(
    dim: &Dimension,
    xform: &Mat2D,
    vp: &Viewport,
    unit_to_m: f64,
    decimal_sep: char,
    stroke: &str,
    bg_color: &str,
    show_labels: bool,
    svg: &mut String,
) {
    let base = dim.base();
    let (p1, p2, def_pt, axis) = dimension_endpoints_and_axis(dim);
    let n = [-axis[1], axis[0]];
    let d1 = (def_pt.x - p1.x) * n[0] + (def_pt.y - p1.y) * n[1];
    let d2 = (def_pt.x - p2.x) * n[0] + (def_pt.y - p2.y) * n[1];
    let q1 = [p1.x + d1 * n[0], p1.y + d1 * n[1]];
    let q2 = [p2.x + d2 * n[0], p2.y + d2 * n[1]];

    let s1 = vp.map(xform.apply(p1.x, p1.y));
    let s2 = vp.map(xform.apply(p2.x, p2.y));
    let e1 = vp.map(xform.apply(q1[0], q1[1]));
    let e2 = vp.map(xform.apply(q2[0], q2[1]));

    let dx = e2[0] - e1[0];
    let dy = e2[1] - e1[1];
    let seg_len = dx.hypot(dy);
    let eff_scale = xform.scale_factor() * vp.scale;
    let world_dim_text = 0.18 / unit_to_m;
    let world_tick = 0.16 / unit_to_m;
    let font_px = (world_dim_text * eff_scale).clamp(10.0, 30.0);
    let tick_len = (world_tick * eff_scale)
        .clamp(8.0, 22.0)
        .min((seg_len * 0.28).max(6.0));

    // Short fixed-length extension lines (linhas de chamada curtas padrão escritório)
    let max_ext = (tick_len * 2.5).clamp(16.0, 38.0);
    for (a, b) in [(s1, e1), (s2, e2)] {
        let vx = b[0] - a[0];
        let vy = b[1] - a[1];
        let vlen = vx.hypot(vy);
        if vlen > 2.0 {
            let ux = vx / vlen;
            let uy = vy / vlen;
            let gap = (font_px * 0.30).clamp(2.5, 8.0).min(vlen * 0.25);
            let start_dist = (vlen - max_ext).max(gap);
            let overshoot = (tick_len * 0.45).clamp(3.0, 9.0);
            writeln!(
                svg,
                r#"    <line x1="{:.2}" y1="{:.2}" x2="{:.2}" y2="{:.2}" stroke="{stroke}" stroke-width="0.80" stroke-opacity="0.85"/>"#,
                a[0] + ux * start_dist,
                a[1] + uy * start_dist,
                b[0] + ux * overshoot,
                b[1] + uy * overshoot
            )
            .ok();
        }
    }

    if seg_len > 2.0 {
        let ux = dx / seg_len;
        let uy = dy / seg_len;
        let ext = tick_len * 0.35;
        writeln!(
            svg,
            r#"    <line x1="{:.2}" y1="{:.2}" x2="{:.2}" y2="{:.2}" stroke="{stroke}" stroke-width="1.05"/>"#,
            e1[0] - ux * ext,
            e1[1] - uy * ext,
            e2[0] + ux * ext,
            e2[1] + uy * ext
        )
        .ok();

        // NBR 6492 45-degree architectural oblique ticks
        let inv_sqrt2 = std::f64::consts::FRAC_1_SQRT_2;
        let tx = (ux + uy) * inv_sqrt2;
        let ty = (uy - ux) * inv_sqrt2;
        let nx_t = -ty;
        let ny_t = tx;
        let half_l = tick_len * 0.5;
        let half_w = (tick_len * 0.11).clamp(0.85, 2.2);
        for pt in [e1, e2] {
            let pa = [pt[0] - tx * half_l, pt[1] - ty * half_l];
            let pb = [pt[0] + tx * half_l, pt[1] + ty * half_l];
            writeln!(
                svg,
                r#"    <polygon points="{:.2},{:.2} {:.2},{:.2} {:.2},{:.2} {:.2},{:.2}" fill="{stroke}"/>"#,
                pa[0] - nx_t * half_w,
                pa[1] - ny_t * half_w,
                pb[0] - nx_t * half_w,
                pb[1] - ny_t * half_w,
                pb[0] + nx_t * half_w,
                pb[1] + ny_t * half_w,
                pa[0] + nx_t * half_w,
                pa[1] + ny_t * half_w
            )
            .ok();
        }
    } else {
        writeln!(
            svg,
            r#"    <line x1="{:.2}" y1="{:.2}" x2="{:.2}" y2="{:.2}" stroke="{stroke}" stroke-width="1.05"/>"#,
            e1[0], e1[1], e2[0], e2[1]
        )
        .ok();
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
        let mut angle_rad = dy.atan2(dx);
        if angle_rad > std::f64::consts::FRAC_PI_2 + 1e-3
            || angle_rad < -std::f64::consts::FRAC_PI_2 - 1e-3
        {
            angle_rad += PI;
        }
        let raw_w = (lbl.chars().count() as f64) * font_px * 0.56;
        let (lbl_font, off_mult) = if seg_len > 2.0 && raw_w + tick_len * 0.9 > seg_len {
            let avail = (seg_len - tick_len * 0.55).max(font_px * 1.35);
            let shrunk = (font_px * (avail / raw_w.max(1.0)).clamp(0.72, 0.92)).max(8.0);
            (shrunk, 0.90)
        } else {
            (font_px, 0.65)
        };
        let angle_deg = angle_rad.to_degrees();
        // Normal pointing toward reading-top (up for horizontal, left for vertical)
        let up_nx = angle_rad.sin();
        let up_ny = -angle_rad.cos();
        let mid_x = 0.5 * (e1[0] + e2[0]) + up_nx * (lbl_font * off_mult);
        let mid_y = 0.5 * (e1[1] + e2[1]) + up_ny * (lbl_font * off_mult);
        let est_w = (lbl.chars().count() as f64) * lbl_font * 0.60 + 4.0;
        let est_h = lbl_font * 1.15;
        let rot_attr = if angle_deg.abs() > 0.1 {
            format!(r#" transform="rotate({angle_deg:.2} {mid_x:.2} {mid_y:.2})""#)
        } else {
            String::new()
        };
        writeln!(
            svg,
            r#"    <rect x="{:.2}" y="{:.2}" width="{est_w:.2}" height="{est_h:.2}" fill="{bg_color}" fill-opacity="0.90" rx="1"{rot_attr}/>"#,
            mid_x - est_w * 0.5,
            mid_y - est_h * 0.62
        )
        .ok();
        writeln!(
            svg,
            r#"    <text x="{mid_x:.2}" y="{mid_y:.2}" fill="{stroke}" font-family="sans-serif" font-size="{lbl_font:.1}" text-anchor="middle" dominant-baseline="central"{rot_attr}>{}</text>"#,
            escape_xml(&lbl)
        )
        .ok();
    }
}

fn font_resolver() -> &'static resvg::usvg::FontdbResolver {
    static RESOLVER: OnceLock<resvg::usvg::FontdbResolver> = OnceLock::new();
    RESOLVER.get_or_init(|| {
        resvg::usvg::FontdbResolver::new(|| {
            let mut db = resvg::usvg::fontdb::Database::new();
            db.load_system_fonts();
            db.set_sans_serif_family("Arial");
            db.set_monospace_family("Courier New");
            db
        })
    })
}

/// Rasterize a rendered SVG string into an in-memory PNG byte buffer via `resvg` + `tiny-skia`.
pub fn render_png_from_svg(svg: &str) -> Result<Vec<u8>, CadxError> {
    let opt = resvg::usvg::Options::default();
    let resolvers = resvg::usvg::Resolvers {
        font: font_resolver(),
        ..resvg::usvg::Resolvers::default()
    };
    let tree = resvg::usvg::Tree::from_str(svg, &opt, &resolvers)
        .map_err(|e| CadxError::WriteError(format!("SVG parse failed during PNG export: {e}")))?;

    let size = tree.size().to_int_size();
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size.width(), size.height())
        .ok_or_else(|| CadxError::WriteError("failed to allocate PNG pixmap".to_string()))?;

    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );

    pixmap
        .encode_png()
        .map_err(|e| CadxError::WriteError(format!("PNG encoding failed: {e}")))
}
