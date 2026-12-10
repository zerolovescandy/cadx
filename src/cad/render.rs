use std::collections::HashSet;
use std::f64::consts::PI;
use std::fmt::Write as _;
use std::sync::OnceLock;

use acadrust::entities::{BoundaryEdge, Dimension, Hatch};
use acadrust::types::{Color, Vector3};
use acadrust::{CadDocument, EntityType};

use crate::cad::geometry::{
    arc_sweep_radians, block_unit_scale, effective_entity_layer, effective_line_weight_mm,
    effective_linetype, effective_opacity, entity_bounds, insert_instance_offsets,
    is_entity_visible, matches_filter, sample_bulge_segment, sample_spline_points, Bounds3D,
    EntityFilter, RegionFilter,
};
use crate::cad::io::{collect_space_entities, SpaceSelector};
use crate::cad::text::strip_mtext_formatting;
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
    fn new(bounds: &Bounds3D, width: u32, height: u32) -> Self {
        let w = (width.max(120)) as f64;
        let h = (height.max(120)) as f64;
        let span_x = (bounds.max[0] - bounds.min[0]).abs().max(1e-3);
        let span_y = (bounds.max[1] - bounds.min[1]).abs().max(1e-3);
        let usable_w = w * 0.88;
        let usable_h = h * 0.86;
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

fn resolve_entity_hex_color(
    doc: &CadDocument,
    entity: &EntityType,
    parent_layer: Option<&str>,
    parent_color: Option<&str>,
    light_bg: bool,
) -> String {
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
        if !opts.include_hidden && !is_entity_visible(doc, ent, None) {
            continue;
        }
        if !matches_filter(doc, ent, &opts.filter) {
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

    let vp = Viewport::new(&bounds, width, height);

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

    let mut rendered = 0usize;
    let mut visited = HashSet::new();
    for ent in &selected {
        rendered += render_entity(
            doc,
            ent,
            &Mat2D::identity(),
            &vp,
            None,
            None,
            light_bg,
            opts.show_labels,
            opts.include_hidden,
            0,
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
    light_bg: bool,
    show_labels: bool,
    include_hidden: bool,
    depth: usize,
    visited: &mut HashSet<String>,
    svg: &mut String,
) -> usize {
    if !include_hidden && !is_entity_visible(doc, entity, parent_layer) {
        return 0;
    }
    let stroke = resolve_entity_hex_color(doc, entity, parent_layer, parent_color, light_bg);
    let sw = (effective_line_weight_mm(doc, entity, parent_layer) * 4.5).clamp(0.8, 4.5);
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
            write_filled_polygon_svg(svg, &pts, &stroke, 0.35);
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
            let fill_op = (0.35 * opacity).clamp(0.08, 0.85);
            render_hatch_svg(hatch, xform, vp, &stroke, fill_op, svg);
            1
        }
        EntityType::Text(t) if show_labels => {
            let p = vp.map(xform.apply(t.insertion_point.x, t.insertion_point.y));
            let font_px = (t.height * vp.scale).clamp(9.0, 28.0);
            let rot = -t.rotation.to_degrees();
            writeln!(
                svg,
                r#"    <text x="{:.2}" y="{:.2}" fill="{stroke}" font-family="sans-serif" font-size="{font_px:.1}" transform="rotate({rot:.2} {:.2} {:.2})">{}</text>"#,
                p[0],
                p[1],
                p[0],
                p[1],
                escape_xml(&t.value)
            )
            .ok();
            1
        }
        EntityType::MText(m) if show_labels => {
            let p = vp.map(xform.apply(m.insertion_point.x, m.insertion_point.y));
            let font_px = (m.height * vp.scale).clamp(9.0, 28.0);
            let clean = strip_mtext_formatting(&m.value);
            let first_line = clean.lines().next().unwrap_or("");
            if m.background_fill_flags != 0 && !first_line.is_empty() {
                let bg = if light_bg { "#ffffff" } else { "#11161d" };
                let est_w = (first_line.chars().count() as f64) * font_px * 0.62 + 8.0;
                let est_h = font_px * 1.35;
                writeln!(
                    svg,
                    r#"    <rect x="{:.2}" y="{:.2}" width="{est_w:.2}" height="{est_h:.2}" fill="{bg}" fill-opacity="0.92" rx="2"/>"#,
                    p[0] - 4.0,
                    p[1] - font_px * 1.05
                )
                .ok();
            }
            writeln!(
                svg,
                r#"    <text x="{:.2}" y="{:.2}" fill="{stroke}" font-family="sans-serif" font-size="{font_px:.1}">{}</text>"#,
                p[0],
                p[1],
                escape_xml(first_line)
            )
            .ok();
            1
        }
        EntityType::Dimension(dim) => {
            render_dimension_svg(dim, xform, vp, &stroke, show_labels, svg);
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
                        light_bg,
                        show_labels,
                        include_hidden,
                        depth + 1,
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
        EntityType::Viewport(v) => {
            if v.id == 1
                || v.width <= 0.0
                || v.height <= 0.0
                || v.view_height <= 0.0
                || depth >= MAX_RENDER_BLOCK_DEPTH
            {
                return 0;
            }
            let p_bl = vp.map(xform.apply(v.center.x - 0.5 * v.width, v.center.y - 0.5 * v.height));
            let p_tr = vp.map(xform.apply(v.center.x + 0.5 * v.width, v.center.y + 0.5 * v.height));
            let rx = p_bl[0].min(p_tr[0]);
            let ry = p_bl[1].min(p_tr[1]);
            let rw = (p_tr[0] - p_bl[0]).abs().max(1.0);
            let rh = (p_tr[1] - p_bl[1]).abs().max(1.0);
            writeln!(
                svg,
                r#"    <rect x="{rx:.2}" y="{ry:.2}" width="{rw:.2}" height="{rh:.2}" fill="none" stroke="{stroke}" {style_attr}/>"#
            )
            .ok();

            let s = v.height / v.view_height;
            let mcx = v.view_target.x + v.view_center.x;
            let mcy = v.view_target.y + v.view_center.y;
            let local = Mat2D {
                a: s,
                b: 0.0,
                c: 0.0,
                d: s,
                tx: v.center.x - mcx * s,
                ty: v.center.y - mcy * s,
            };
            let combined = xform.then(&local);
            let mut count = 0usize;
            for model_ent in doc.model_space_entities() {
                count += render_entity(
                    doc,
                    model_ent,
                    &combined,
                    vp,
                    None,
                    None,
                    light_bg,
                    show_labels,
                    include_hidden,
                    depth + 1,
                    visited,
                    svg,
                );
            }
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
    for path in &hatch.paths {
        for edge in &path.edges {
            match edge {
                BoundaryEdge::Polyline(pe) => {
                    let pts: Vec<([f64; 2], f64)> = pe
                        .vertices
                        .iter()
                        .map(|v| ([v.x, v.y], v.z))
                        .collect();
                    write_bulge_poly_svg(svg, &pts, pe.is_closed, xform, vp, color, r#"stroke-width="1""#, Some(opacity));
                }
                BoundaryEdge::Line(le) => {
                    let p1 = vp.map(xform.apply(le.start.x, le.start.y));
                    let p2 = vp.map(xform.apply(le.end.x, le.end.y));
                    writeln!(
                        svg,
                        r#"    <line x1="{:.2}" y1="{:.2}" x2="{:.2}" y2="{:.2}" stroke="{color}" stroke-width="1" stroke-opacity="0.7"/>"#,
                        p1[0], p1[1], p2[0], p2[1]
                    )
                    .ok();
                }
                BoundaryEdge::CircularArc(ae) => {
                    let sweep = arc_sweep_radians(ae.start_angle, ae.end_angle);
                    let steps = 20usize;
                    let mut pts = Vec::with_capacity(steps + 1);
                    for i in 0..=steps {
                        let a = ae.start_angle + sweep * (i as f64) / (steps as f64);
                        let wx = ae.center.x + ae.radius * a.cos();
                        let wy = ae.center.y + ae.radius * a.sin();
                        pts.push(vp.map(xform.apply(wx, wy)));
                    }
                    write_polyline_svg(svg, &pts, false, color, r#"stroke-width="1""#);
                }
                _ => {}
            }
        }
    }
}

fn render_dimension_svg(
    dim: &Dimension,
    xform: &Mat2D,
    vp: &Viewport,
    stroke: &str,
    show_labels: bool,
    svg: &mut String,
) {
    let base = dim.base();
    let (p1, p2) = match dim {
        Dimension::Aligned(d) => (d.first_point, d.second_point),
        Dimension::Linear(d) => (d.first_point, d.second_point),
        _ => (base.definition_point, base.text_middle_point),
    };
    let s1 = vp.map(xform.apply(p1.x, p1.y));
    let s2 = vp.map(xform.apply(p2.x, p2.y));
    let mid = vp.map(xform.apply(base.text_middle_point.x, base.text_middle_point.y));
    writeln!(
        svg,
        r#"    <line x1="{:.2}" y1="{:.2}" x2="{:.2}" y2="{:.2}" stroke="{stroke}" stroke-width="1" stroke-dasharray="4,2"/>"#,
        s1[0], s1[1], s2[0], s2[1]
    )
    .ok();
    if show_labels {
        let lbl = base
            .user_text
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(strip_mtext_formatting)
            .unwrap_or_else(|| format!("{}", round4(base.actual_measurement)));
        writeln!(
            svg,
            r#"    <text x="{:.2}" y="{:.2}" fill="{stroke}" font-family="monospace" font-size="11" text-anchor="middle">{}</text>"#,
            mid[0],
            mid[1],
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
