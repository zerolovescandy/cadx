use std::f64::consts::PI;

use acadrust::entities::{
    Arc, AttachmentPoint, BoundaryEdge, BoundaryPath, Circle, Hatch, HatchPattern, Line,
    LwPolyline, LwVertex, MText, PolylineEdge, Solid,
};
use acadrust::tables::Layer;
use acadrust::types::{Color, Vector2, Vector3};
use acadrust::{CadDocument, EntityType};
use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::float::overlay::FloatOverlay;
use serde::{Deserialize, Serialize};

use crate::cad::block_library::{emit_embedded_block, EmbeddedBlockId, EmbeddedEmitOptions};
use crate::cad::geometry::{
    arc_sweep_radians, entity_plain_text, extract_polygon_from_entity, format_handle,
    is_entity_plottable, point_in_polygon_2d, sample_bulge_segment,
};
use crate::cad::io::SpaceSelector;
use crate::cad::locale::CadLocale;
use crate::cad::ops::{
    add_entity_in_space, build_common, ApplyOpsSummary, ColorInput,
    LineWeightInput, PointInput, StyleRef,
};
use crate::cad::parcel::{
    boolean_difference_shapes, ensure_ccw, ring_area_signed, ring_perimeter, Ring2D,
};
use crate::cad::units::{convert_area, convert_length, unit_from_code};
use crate::error::CadxError;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WallSegmentInput {
    pub start: PointInput,
    pub end: PointInput,
    #[serde(default)]
    pub thickness: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OpeningKind {
    Door,
    Window,
    Opening,
}

fn default_swing_side() -> i8 {
    1
}
fn default_hinge_side() -> i8 {
    -1
}
fn default_true() -> bool {
    true
}
fn default_door_type() -> String {
    "hinged".to_string()
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OpeningInput {
    pub kind: OpeningKind,
    pub center: PointInput,
    pub width: f64,
    #[serde(default)]
    pub angle_deg: f64,
    #[serde(default)]
    pub thickness: Option<f64>,
    #[serde(default = "default_swing_side")]
    pub swing_side: i8,
    #[serde(default = "default_hinge_side")]
    pub hinge_side: i8,
    #[serde(default = "default_true")]
    pub draw_threshold: bool,
    #[serde(default = "default_door_type")]
    pub door_type: String,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub opening_height: Option<f64>,
    #[serde(default)]
    pub sill_height: Option<f64>,
    #[serde(default = "default_true")]
    pub show_label: bool,
}

/// Ensure a layer exists with default ACI color and NBR 6492 lineweight (preserving user overrides if already defined).
pub(crate) fn ensure_layer_styled(
    doc: &mut CadDocument,
    name: &str,
    color_idx: u8,
    line_weight_mm: f64,
    line_type: Option<&str>,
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
        layer.color = Color::Index(color_idx);
        layer.line_weight = LineWeightInput::Mm(line_weight_mm).to_line_weight()?;
        if let Some(lt) = line_type {
            layer.line_type = crate::cad::ops::ensure_linetype_exists(doc, lt)?;
        }
        doc.layers
            .add(layer)
            .map_err(|e| CadxError::InvalidOperation(e.to_string()))?;
        summary.layers_created += 1;
    }
    Ok(())
}

pub(crate) fn make_closed_polyline(
    doc: &mut CadDocument,
    pts: &[[f64; 2]],
    layer: &str,
    color: Option<&ColorInput>,
    line_weight: Option<&LineWeightInput>,
    summary: &mut ApplyOpsSummary,
) -> Result<EntityType, CadxError> {
    let mut poly = LwPolyline::new();
    poly.common = build_common(
        doc,
        StyleRef {
            layer: Some(layer),
            color,
            line_weight,
            line_type: None,
            transparency: None,
        },
        summary,
    )?;
    poly.is_closed = true;
    poly.vertices = pts
        .iter()
        .map(|p| LwVertex::new(Vector2::new(p[0], p[1])))
        .collect();
    Ok(EntityType::LwPolyline(poly))
}

pub(crate) fn make_closed_bulge_polyline(
    doc: &mut CadDocument,
    pts_bulge: &[([f64; 2], f64)],
    layer: &str,
    color: Option<&ColorInput>,
    line_weight: Option<&LineWeightInput>,
    summary: &mut ApplyOpsSummary,
) -> Result<EntityType, CadxError> {
    let mut poly = LwPolyline::new();
    poly.common = build_common(
        doc,
        StyleRef {
            layer: Some(layer),
            color,
            line_weight,
            line_type: None,
            transparency: None,
        },
        summary,
    )?;
    poly.is_closed = true;
    poly.vertices = pts_bulge
        .iter()
        .map(|(p, b)| {
            let mut v = LwVertex::new(Vector2::new(p[0], p[1]));
            v.bulge = *b;
            v
        })
        .collect();
    Ok(EntityType::LwPolyline(poly))
}

pub(crate) fn make_mtext_label(
    doc: &mut CadDocument,
    pos: [f64; 2],
    value: String,
    height: f64,
    rotation_rad: f64,
    attach: AttachmentPoint,
    background_mask: bool,
    layer: &str,
    summary: &mut ApplyOpsSummary,
) -> Result<EntityType, CadxError> {
    let mut mt = MText::new();
    mt.common = build_common(
        doc,
        StyleRef {
            layer: Some(layer),
            color: None,
            line_weight: None,
            line_type: None,
            transparency: None,
        },
        summary,
    )?;
    mt.insertion_point = Vector3::new(pos[0], pos[1], 0.0);
    mt.value = value;
    mt.height = height;
    mt.rotation = rotation_rad;
    mt.rectangle_width = 0.0;
    mt.attachment_point = attach;
    if background_mask {
        mt.background_fill_flags = 3;
        mt.background_scale = 1.15;
    }
    Ok(EntityType::MText(Box::new(mt)))
}

pub(crate) fn make_line(
    doc: &mut CadDocument,
    a: [f64; 2],
    b: [f64; 2],
    layer: &str,
    color: Option<&ColorInput>,
    line_weight: Option<&LineWeightInput>,
    line_type: Option<&str>,
    summary: &mut ApplyOpsSummary,
) -> Result<EntityType, CadxError> {
    let mut line = Line::from_points(Vector3::new(a[0], a[1], 0.0), Vector3::new(b[0], b[1], 0.0));
    line.common = build_common(
        doc,
        StyleRef {
            layer: Some(layer),
            color,
            line_weight,
            line_type,
            transparency: None,
        },
        summary,
    )?;
    Ok(EntityType::Line(line))
}

pub(crate) fn add_ent(
    doc: &mut CadDocument,
    ent: EntityType,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<String, CadxError> {
    let h = add_entity_in_space(doc, ent, space)?;
    let hs = format_handle(h);
    summary.entities_added += 1;
    summary.created_handles.push(hs.clone());
    Ok(hs)
}

fn rect_ring_oriented(cx: f64, cy: f64, ux: f64, uy: f64, half_l: f64, half_w: f64) -> Ring2D {
    let nx = -uy;
    let ny = ux;
    vec![
        [cx - ux * half_l - nx * half_w, cy - uy * half_l - ny * half_w],
        [cx + ux * half_l - nx * half_w, cy + uy * half_l - ny * half_w],
        [cx + ux * half_l + nx * half_w, cy + uy * half_l + ny * half_w],
        [cx - ux * half_l + nx * half_w, cy - uy * half_l + ny * half_w],
    ]
}

fn wall_segment_ring(a: [f64; 2], b: [f64; 2], thickness: f64) -> Result<Ring2D, CadxError> {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len = dx.hypot(dy);
    if len <= 1e-6 {
        return Err(CadxError::InvalidOperation(
            "wall segment length must be positive".to_string(),
        ));
    }
    let ux = dx / len;
    let uy = dy / len;
    let ht = thickness * 0.5;
    let cx = 0.5 * (a[0] + b[0]);
    let cy = 0.5 * (a[1] + b[1]);
    Ok(rect_ring_oriented(cx, cy, ux, uy, len * 0.5 + ht, ht))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_wall_network(
    doc: &mut CadDocument,
    segments: &[WallSegmentInput],
    openings: &[OpeningInput],
    default_thickness: f64,
    wall_layer: &str,
    hatch_layer: &str,
    esquadria_layer: &str,
    soleira_layer: &str,
    wall_style: &str,
    hatch_pattern: &str,
    hatch_scale: f64,
    hatch_angle_deg: f64,
    locale: CadLocale,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<(), CadxError> {
    if segments.is_empty() {
        return Err(CadxError::InvalidOperation(
            "add_walls requires at least 1 segment".to_string(),
        ));
    }
    if !default_thickness.is_finite() || default_thickness <= 0.0 {
        return Err(CadxError::InvalidOperation(
            "add_walls thickness must be finite and positive".to_string(),
        ));
    }
    if !hatch_scale.is_finite() || hatch_scale <= 0.0 || !hatch_angle_deg.is_finite() {
        return Err(CadxError::InvalidOperation(
            "add_walls hatch_scale must be positive and hatch_angle_deg finite".to_string(),
        ));
    }

    let style_key = wall_style.trim().to_ascii_lowercase();
    let wall_lw = if style_key == "drywall" { 0.30 } else { 0.50 };
    let hatch_aci = if style_key == "solid" { 253 } else { 8 };
    let (eff_pattern, eff_scale) = if style_key == "solid"
        && !hatch_pattern.trim().eq_ignore_ascii_case("NONE")
    {
        ("SOLID".to_string(), hatch_scale)
    } else if style_key == "drywall" && hatch_pattern.trim().eq_ignore_ascii_case("ANSI31") {
        ("ANSI31".to_string(), hatch_scale * 1.4)
    } else {
        (hatch_pattern.trim().to_string(), hatch_scale)
    };

    ensure_layer_styled(doc, wall_layer, 7, wall_lw, None, summary)?;
    ensure_layer_styled(doc, hatch_layer, hatch_aci, 0.09, None, summary)?;
    if !openings.is_empty() {
        ensure_layer_styled(doc, esquadria_layer, 7, 0.20, None, summary)?;
        ensure_layer_styled(doc, soleira_layer, 8, 0.13, None, summary)?;
    }

    let mut wall_rings: Vec<Ring2D> = Vec::with_capacity(segments.len());
    for seg in segments {
        let p1 = seg.start.into_vec2()?;
        let p2 = seg.end.into_vec2()?;
        let t = seg.thickness.unwrap_or(default_thickness);
        if !t.is_finite() || t <= 0.0 {
            return Err(CadxError::InvalidOperation(
                "wall segment thickness must be finite and positive".to_string(),
            ));
        }
        wall_rings.push(wall_segment_ring([p1.x, p1.y], [p2.x, p2.y], t)?);
    }

    let empty_clip: Vec<Ring2D> = Vec::new();
    let mut overlay = FloatOverlay::<[f64; 2], i64>::from_subj_and_clip(&wall_rings, &empty_clip);
    let unioned = overlay.overlay(OverlayRule::Union, FillRule::NonZero);

    let mut cutout_rings: Vec<Ring2D> = Vec::with_capacity(openings.len());
    for op in openings {
        if !op.width.is_finite() || op.width <= 0.0 || !op.angle_deg.is_finite() {
            return Err(CadxError::InvalidOperation(
                "opening width must be positive and angle_deg finite".to_string(),
            ));
        }
        let c = op.center.into_vec2()?;
        let t = op.thickness.unwrap_or(default_thickness);
        let rad = op.angle_deg.to_radians();
        let (sin_a, cos_a) = rad.sin_cos();
        cutout_rings.push(rect_ring_oriented(
            c.x,
            c.y,
            cos_a,
            sin_a,
            op.width * 0.5,
            t * 0.5 + 0.015,
        ));
    }

    let final_shapes = if cutout_rings.is_empty() {
        unioned
    } else {
        boolean_difference_shapes(&unioned, &cutout_rings)
    };

    let pat_trimmed = eff_pattern.as_str();
    for shape in &final_shapes {
        if shape.is_empty() || shape[0].len() < 3 {
            continue;
        }
        for ring in shape {
            if ring.len() < 3 || ring_area_signed(ring).abs() < 1e-7 {
                continue;
            }
            let poly = make_closed_polyline(doc, ring, wall_layer, None, None, summary)?;
            add_ent(doc, poly, space, summary)?;
        }

        if !pat_trimmed.eq_ignore_ascii_case("NONE") {
            let outer = ensure_ccw(&shape[0]);
            let mut poly_edge = PolylineEdge::new(Vec::new(), true);
            for pt in &outer {
                poly_edge.add_vertex(Vector2::new(pt[0], pt[1]), 0.0);
            }
            let mut boundary = BoundaryPath::external();
            boundary.add_edge(BoundaryEdge::Polyline(poly_edge));

            let mut hatch = if pat_trimmed.is_empty() || pat_trimmed.eq_ignore_ascii_case("SOLID") {
                Hatch::solid()
            } else {
                Hatch::with_pattern(HatchPattern::new(pat_trimmed))
                    .with_pattern_scale(eff_scale)
                    .with_pattern_angle(hatch_angle_deg.to_radians())
            };
            hatch.add_path(boundary);

            for hole in shape.iter().skip(1) {
                if hole.len() < 3 {
                    continue;
                }
                let mut hole_edge = PolylineEdge::new(Vec::new(), true);
                for pt in hole {
                    hole_edge.add_vertex(Vector2::new(pt[0], pt[1]), 0.0);
                }
                let mut hole_path = BoundaryPath::new();
                hole_path.add_edge(BoundaryEdge::Polyline(hole_edge));
                hatch.add_path(hole_path);
            }
            hatch.common = build_common(
                doc,
                StyleRef {
                    layer: Some(hatch_layer),
                    color: None,
                    line_weight: None,
                    line_type: None,
                    transparency: None,
                },
                summary,
            )?;
            add_ent(doc, EntityType::Hatch(Box::new(hatch)), space, summary)?;
        }
    }

    for op in openings {
        let c = op.center.into_vec2()?;
        let t = op.thickness.unwrap_or(default_thickness);
        match op.kind {
            OpeningKind::Door => {
                emit_door_entities(
                    doc,
                    [c.x, c.y],
                    op.width,
                    t,
                    op.angle_deg,
                    op.swing_side,
                    op.hinge_side,
                    op.draw_threshold,
                    &op.door_type,
                    op.tag.as_deref(),
                    op.opening_height,
                    op.show_label,
                    locale,
                    esquadria_layer,
                    soleira_layer,
                    space,
                    summary,
                )?;
            }
            OpeningKind::Window => {
                emit_window_entities(
                    doc,
                    [c.x, c.y],
                    op.width,
                    t,
                    op.angle_deg,
                    op.swing_side,
                    op.tag.as_deref(),
                    op.opening_height,
                    op.sill_height,
                    op.show_label,
                    locale,
                    esquadria_layer,
                    soleira_layer,
                    space,
                    summary,
                )?;
            }
            OpeningKind::Opening => {}
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_door_entities(
    doc: &mut CadDocument,
    center: [f64; 2],
    width: f64,
    thickness: f64,
    angle_deg: f64,
    swing_side: i8,
    hinge_side: i8,
    draw_threshold: bool,
    door_type: &str,
    tag: Option<&str>,
    opening_height: Option<f64>,
    show_label: bool,
    locale: CadLocale,
    layer: &str,
    soleira_layer: &str,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<(), CadxError> {
    if !width.is_finite() || width <= 0.0 || !thickness.is_finite() || thickness <= 0.0 {
        return Err(CadxError::InvalidOperation(
            "add_door width and thickness must be finite and positive".to_string(),
        ));
    }
    ensure_layer_styled(doc, layer, 7, 0.20, None, summary)?;
    ensure_layer_styled(doc, soleira_layer, 8, 0.13, None, summary)?;

    let rad = angle_deg.to_radians();
    let (sin_a, cos_a) = rad.sin_cos();
    let ux = cos_a;
    let uy = sin_a;
    let nx = -sin_a;
    let ny = cos_a;

    let hw = width * 0.5;
    let ht = thickness * 0.5;
    let jamb_w = 0.04_f64.min(width * 0.08);
    let to_world = |lx: f64, ly: f64| -> [f64; 2] {
        [center[0] + lx * ux + ly * nx, center[1] + lx * uy + ly * ny]
    };

    // Two jambs (batentes)
    for sign_x in [-1.0_f64, 1.0_f64] {
        let jx = sign_x * (hw - jamb_w * 0.5);
        let pts = [
            to_world(jx - jamb_w * 0.5, -ht),
            to_world(jx + jamb_w * 0.5, -ht),
            to_world(jx + jamb_w * 0.5, ht),
            to_world(jx - jamb_w * 0.5, ht),
        ];
        let poly = make_closed_polyline(doc, &pts, layer, None, None, summary)?;
        add_ent(doc, poly, space, summary)?;
    }

    let hx_sign = if hinge_side >= 0 { 1.0 } else { -1.0 };
    let sy_sign = if swing_side >= 0 { 1.0 } else { -1.0 };
    let clear_w = (width - 2.0 * jamb_w).max(0.10);
    let dt_key = door_type.trim().to_ascii_lowercase();

    let (lbl_lx, lbl_ly) = if matches!(dt_key.as_str(), "sliding" | "correr") {
        // Two overlapping sliding glass/wood sashes inside the wall opening
        let sash_len = (clear_w * 0.54).max(0.15);
        let sash_t = (thickness * 0.16).clamp(0.018, 0.028);
        let left_x0 = -(hw - jamb_w);
        let left_x1 = left_x0 + sash_len;
        let right_x1 = hw - jamb_w;
        let right_x0 = right_x1 - sash_len;

        let p1 = [
            to_world(left_x0, 0.002),
            to_world(left_x1, 0.002),
            to_world(left_x1, 0.002 + sash_t),
            to_world(left_x0, 0.002 + sash_t),
        ];
        let poly1 = make_closed_polyline(doc, &p1, layer, None, None, summary)?;
        add_ent(doc, poly1, space, summary)?;

        let p2 = [
            to_world(right_x0, -0.002 - sash_t),
            to_world(right_x1, -0.002 - sash_t),
            to_world(right_x1, -0.002),
            to_world(right_x0, -0.002),
        ];
        let poly2 = make_closed_polyline(doc, &p2, layer, None, None, summary)?;
        add_ent(doc, poly2, space, summary)?;

        // Subtle opposing directional slide arrows
        let arrow_y1 = 0.002 + sash_t * 0.5;
        let arrow_y2 = -0.002 - sash_t * 0.5;
        let a_span = (sash_len * 0.36).min(0.24);
        let cx1 = 0.5 * (left_x0 + left_x1);
        let cx2 = 0.5 * (right_x0 + right_x1);
        let al1 = make_line(
            doc,
            to_world(cx1 - a_span * 0.5, arrow_y1),
            to_world(cx1 + a_span * 0.5, arrow_y1),
            layer,
            None,
            Some(&LineWeightInput::Mm(0.09)),
            None,
            summary,
        )?;
        add_ent(doc, al1, space, summary)?;
        let al2 = make_line(
            doc,
            to_world(cx2 - a_span * 0.5, arrow_y2),
            to_world(cx2 + a_span * 0.5, arrow_y2),
            layer,
            None,
            Some(&LineWeightInput::Mm(0.09)),
            None,
            summary,
        )?;
        add_ent(doc, al2, space, summary)?;
        (0.0, sy_sign * (ht + 0.25))
    } else if matches!(dt_key.as_str(), "double" | "dupla" | "double_hinged") {
        let leaf_len = (clear_w * 0.5).max(0.10);
        let leaf_t = 0.035_f64.min(leaf_len * 0.18);
        for sx in [-1.0_f64, 1.0_f64] {
            let hinge_lx = sx * (hw - jamb_w);
            let hinge_ly = sy_sign * ht;
            let hinge_w = to_world(hinge_lx, hinge_ly);
            let leaf_x0 = hinge_lx;
            let leaf_x1 = hinge_lx - sx * leaf_t;
            let leaf_y0 = hinge_ly;
            let leaf_y1 = hinge_ly + sy_sign * leaf_len;
            let leaf_pts = [
                to_world(leaf_x0.min(leaf_x1), leaf_y0.min(leaf_y1)),
                to_world(leaf_x0.max(leaf_x1), leaf_y0.min(leaf_y1)),
                to_world(leaf_x0.max(leaf_x1), leaf_y0.max(leaf_y1)),
                to_world(leaf_x0.min(leaf_x1), leaf_y0.max(leaf_y1)),
            ];
            let leaf_poly = make_closed_polyline(doc, &leaf_pts, layer, None, None, summary)?;
            add_ent(doc, leaf_poly, space, summary)?;

            let v_closed = [-sx * ux, -sx * uy];
            let v_open = [sy_sign * nx, sy_sign * ny];
            let ang_closed = v_closed[1].atan2(v_closed[0]);
            let ang_open = v_open[1].atan2(v_open[0]);
            let cross = v_closed[0] * v_open[1] - v_closed[1] * v_open[0];
            let (start_ang, end_ang) = if cross >= 0.0 {
                (ang_closed, ang_open)
            } else {
                (ang_open, ang_closed)
            };
            let mut arc = Arc::from_center_radius_angles(
                Vector3::new(hinge_w[0], hinge_w[1], 0.0),
                leaf_len,
                start_ang,
                end_ang,
            );
            arc.common = build_common(
                doc,
                StyleRef {
                    layer: Some(layer),
                    color: None,
                    line_weight: Some(&LineWeightInput::Mm(0.09)),
                    line_type: None,
                    transparency: None,
                },
                summary,
            )?;
            add_ent(doc, EntityType::Arc(arc), space, summary)?;
        }
        (0.0, sy_sign * (ht + leaf_len * 0.44))
    } else {
        let hinge_lx = hx_sign * (hw - jamb_w);
        let hinge_ly = sy_sign * ht;
        let hinge_w = to_world(hinge_lx, hinge_ly);
        let leaf_len = clear_w;
        let leaf_t = 0.035_f64.min(leaf_len * 0.15);

        // Open door leaf rectangle extending from hinge along sy_sign * normal, inside clear span
        let leaf_x0 = hinge_lx;
        let leaf_x1 = hinge_lx - hx_sign * leaf_t;
        let leaf_y0 = hinge_ly;
        let leaf_y1 = hinge_ly + sy_sign * leaf_len;
        let leaf_pts = [
            to_world(leaf_x0.min(leaf_x1), leaf_y0.min(leaf_y1)),
            to_world(leaf_x0.max(leaf_x1), leaf_y0.min(leaf_y1)),
            to_world(leaf_x0.max(leaf_x1), leaf_y0.max(leaf_y1)),
            to_world(leaf_x0.min(leaf_x1), leaf_y0.max(leaf_y1)),
        ];
        let leaf_poly = make_closed_polyline(doc, &leaf_pts, layer, None, None, summary)?;
        add_ent(doc, leaf_poly, space, summary)?;

        // 90-degree swing arc guaranteed to sweep PI/2 CCW
        let v_closed = [-hx_sign * ux, -hx_sign * uy];
        let v_open = [sy_sign * nx, sy_sign * ny];
        let ang_closed = v_closed[1].atan2(v_closed[0]);
        let ang_open = v_open[1].atan2(v_open[0]);
        let cross = v_closed[0] * v_open[1] - v_closed[1] * v_open[0];
        let (start_ang, end_ang) = if cross >= 0.0 {
            (ang_closed, ang_open)
        } else {
            (ang_open, ang_closed)
        };
        let mut arc = Arc::from_center_radius_angles(
            Vector3::new(hinge_w[0], hinge_w[1], 0.0),
            leaf_len,
            start_ang,
            end_ang,
        );
        arc.common = build_common(
            doc,
            StyleRef {
                layer: Some(layer),
                color: None,
                line_weight: Some(&LineWeightInput::Mm(0.09)),
                line_type: None,
                transparency: None,
            },
            summary,
        )?;
        add_ent(doc, EntityType::Arc(arc), space, summary)?;

        (
            hx_sign * (hw - jamb_w) - hx_sign * (leaf_len * 0.36),
            sy_sign * (ht + leaf_len * 0.34),
        )
    };

    if draw_threshold {
        for ly in [-ht, ht] {
            let l = make_line(
                doc,
                to_world(-(hw - jamb_w), ly),
                to_world(hw - jamb_w, ly),
                soleira_layer,
                None,
                None,
                None,
                summary,
            )?;
            add_ent(doc, l, space, summary)?;
        }
    }

    if show_label {
        let h_m = opening_height
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(2.10);
        let dim = locale.format_opening_dim(doc, width, h_m, None);
        let label_txt = match tag.map(str::trim).filter(|s| !s.is_empty()) {
            Some(t) => format!("{{\\b1;{t}}}\\P{{\\H0.88x;{dim}}}"),
            None => dim,
        };
        let lbl_w = to_world(lbl_lx, lbl_ly);
        let lbl_h = (width * 0.11).clamp(0.085, 0.115);
        let lbl_ent = make_mtext_label(
            doc,
            lbl_w,
            label_txt,
            lbl_h,
            0.0,
            AttachmentPoint::MiddleCenter,
            false,
            layer,
            summary,
        )?;
        add_ent(doc, lbl_ent, space, summary)?;
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_window_entities(
    doc: &mut CadDocument,
    center: [f64; 2],
    width: f64,
    thickness: f64,
    angle_deg: f64,
    swing_side: i8,
    tag: Option<&str>,
    opening_height: Option<f64>,
    sill_height: Option<f64>,
    show_label: bool,
    locale: CadLocale,
    layer: &str,
    soleira_layer: &str,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<(), CadxError> {
    if !width.is_finite() || width <= 0.0 || !thickness.is_finite() || thickness <= 0.0 {
        return Err(CadxError::InvalidOperation(
            "add_window width and thickness must be finite and positive".to_string(),
        ));
    }
    ensure_layer_styled(doc, layer, 7, 0.20, None, summary)?;
    ensure_layer_styled(doc, soleira_layer, 8, 0.13, None, summary)?;

    let rad = angle_deg.to_radians();
    let (sin_a, cos_a) = rad.sin_cos();
    let ux = cos_a;
    let uy = sin_a;
    let nx = -sin_a;
    let ny = cos_a;

    let hw = width * 0.5;
    let ht = thickness * 0.5;
    let jamb_w = 0.04_f64.min(width * 0.08);
    let to_world = |lx: f64, ly: f64| -> [f64; 2] {
        [center[0] + lx * ux + ly * nx, center[1] + lx * uy + ly * ny]
    };

    // Two side frame jambs
    for sign_x in [-1.0_f64, 1.0_f64] {
        let jx = sign_x * (hw - jamb_w * 0.5);
        let pts = [
            to_world(jx - jamb_w * 0.5, -ht),
            to_world(jx + jamb_w * 0.5, -ht),
            to_world(jx + jamb_w * 0.5, ht),
            to_world(jx - jamb_w * 0.5, ht),
        ];
        let poly = make_closed_polyline(doc, &pts, layer, None, None, summary)?;
        add_ent(doc, poly, space, summary)?;
    }

    // Sill lines (peitoril) along outer and inner wall faces
    for ly in [-ht, ht] {
        let l = make_line(
            doc,
            to_world(-(hw - jamb_w), ly),
            to_world(hw - jamb_w, ly),
            soleira_layer,
            None,
            None,
            None,
            summary,
        )?;
        add_ent(doc, l, space, summary)?;
    }

    // Double glass/sash lines (caixilho/vidro)
    let glass_off = (thickness * 0.14).clamp(0.015, 0.03);
    for ly in [-glass_off, glass_off] {
        let l = make_line(
            doc,
            to_world(-(hw - jamb_w), ly),
            to_world(hw - jamb_w, ly),
            layer,
            None,
            None,
            None,
            summary,
        )?;
        add_ent(doc, l, space, summary)?;
    }

    // Center mullion for wide windows (>= 1.20 m)
    if width >= 1.20 {
        let mullion = make_line(
            doc,
            to_world(0.0, -glass_off),
            to_world(0.0, glass_off),
            layer,
            None,
            None,
            None,
            summary,
        )?;
        add_ent(doc, mullion, space, summary)?;
    }

    if show_label {
        let h_m = opening_height
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(1.20);
        let dim = locale.format_opening_dim(doc, width, h_m, sill_height);
        let label_txt = match tag.map(str::trim).filter(|s| !s.is_empty()) {
            Some(t) if width < 1.05 => format!("{{\\b1;{t}}}\\P{{\\H0.88x;{dim}}}"),
            Some(t) => format!("{{\\b1;{t}}} {dim}"),
            None => dim,
        };
        let sy = if swing_side < 0 { -1.0 } else { 1.0 };
        let lbl_w = to_world(0.0, sy * (ht + 0.26));
        let mut rot_deg = angle_deg.rem_euclid(180.0);
        if rot_deg > 90.0 {
            rot_deg -= 180.0;
        }
        let lbl_ent = make_mtext_label(
            doc,
            lbl_w,
            label_txt,
            0.115,
            rot_deg.to_radians(),
            AttachmentPoint::MiddleCenter,
            false,
            layer,
            summary,
        )?;
        add_ent(doc, lbl_ent, space, summary)?;
    }

    Ok(())
}

pub(crate) fn emit_shrub_entities(
    doc: &mut CadDocument,
    center: [f64; 2],
    radius: f64,
    style: &str,
    layer: &str,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<(), CadxError> {
    if !radius.is_finite() || radius <= 0.0 {
        return Err(CadxError::InvalidOperation(
            "add_shrub radius must be finite and positive".to_string(),
        ));
    }
    ensure_layer_styled(doc, layer, 3, 0.09, None, summary)?;

    let style_key = style.trim().to_ascii_lowercase();
    if !matches!(style_key.as_str(), "palm" | "palmeira") {
        let block_id = match style_key.as_str() {
            "bush" | "shrub" | "arbusto" => EmbeddedBlockId::ShrubDeciduous,
            "bush_dense" | "shrub_dense" | "folhagem" => EmbeddedBlockId::ShrubTextured,
            "deciduous" | "arvore" | "tree" => EmbeddedBlockId::TreeDeciduous,
            _ => EmbeddedBlockId::TreeCanopy,
        };
        emit_embedded_block(
            doc,
            block_id,
            EmbeddedEmitOptions {
                center,
                angle_deg: 0.0,
                target_width: Some(radius * 2.0),
                target_depth: Some(radius * 2.0),
                uniform_scale_override: None,
                flip_x: false,
                layer,
                line_weight_mm: 0.09,
                skip_hatches: true,
                skip_texts: true,
            },
            space,
            summary,
        )?;
        return Ok(());
    }

    let mut core = Circle::from_center_radius(
        Vector3::new(center[0], center[1], 0.0),
        (radius * 0.09).max(0.03),
    );
    core.common = build_common(
        doc,
        StyleRef {
            layer: Some(layer),
            color: None,
            line_weight: Some(&LineWeightInput::Mm(0.09)),
            line_type: None,
            transparency: None,
        },
        summary,
    )?;
    add_ent(doc, EntityType::Circle(core), space, summary)?;

    let fronds = 9usize;
    for i in 0..fronds {
        let a = 2.0 * PI * (i as f64) / (fronds as f64) + 0.12 * (i as f64 * 1.3).sin();
        let (sa, ca) = a.sin_cos();
        let nx = -sa;
        let ny = ca;
        let r_tip = radius * (0.92 + 0.08 * ((i % 2) as f64));
        let r_base = (radius * 0.09).max(0.03);
        let mid = r_tip * 0.48;
        let half_w = radius * 0.07;
        let p_base = [center[0] + r_base * ca, center[1] + r_base * sa];
        let p_tip = [center[0] + r_tip * ca, center[1] + r_tip * sa];
        let p_l = [
            center[0] + mid * ca + half_w * nx,
            center[1] + mid * sa + half_w * ny,
        ];
        let p_r = [
            center[0] + mid * ca - half_w * nx,
            center[1] + mid * sa - half_w * ny,
        ];
        let frond = make_closed_bulge_polyline(
            doc,
            &[(p_base, 0.16), (p_l, 0.12), (p_tip, 0.12), (p_r, 0.16)],
            layer,
            None,
            Some(&LineWeightInput::Mm(0.09)),
            summary,
        )?;
        add_ent(doc, frond, space, summary)?;

        let rib = make_line(
            doc,
            p_base,
            [center[0] + r_tip * 0.95 * ca, center[1] + r_tip * 0.95 * sa],
            layer,
            None,
            Some(&LineWeightInput::Mm(0.09)),
            None,
            summary,
        )?;
        add_ent(doc, rib, space, summary)?;
    }
    Ok(())
}

pub(crate) fn emit_level_mark_entities(
    doc: &mut CadDocument,
    position: [f64; 2],
    elevation: &str,
    radius: f64,
    locale: CadLocale,
    layer: &str,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<(), CadxError> {
    if !radius.is_finite() || radius <= 0.0 {
        return Err(CadxError::InvalidOperation(
            "add_level_mark radius must be finite and positive".to_string(),
        ));
    }
    ensure_layer_styled(doc, layer, 7, 0.15, None, summary)?;

    let mut circ = Circle::from_center_radius(Vector3::new(position[0], position[1], 0.0), radius);
    circ.common = build_common(
        doc,
        StyleRef {
            layer: Some(layer),
            color: None,
            line_weight: Some(&LineWeightInput::Mm(0.15)),
            line_type: None,
            transparency: None,
        },
        summary,
    )?;
    add_ent(doc, EntityType::Circle(circ), space, summary)?;

    let ext = radius * 1.35;
    for (a, b) in [
        (
            [position[0] - ext, position[1]],
            [position[0] + radius * 4.8, position[1]],
        ),
        ([position[0], position[1] - ext], [position[0], position[1] + ext]),
    ] {
        let ln = make_line(
            doc,
            a,
            b,
            layer,
            None,
            Some(&LineWeightInput::Mm(0.13)),
            None,
            summary,
        )?;
        add_ent(doc, ln, space, summary)?;
    }

    for start_deg in [0.0_f64, 180.0_f64] {
        let segs = 4usize;
        for i in 0..segs {
            let a0 = (start_deg + 90.0 * (i as f64) / (segs as f64)).to_radians();
            let a1 = (start_deg + 90.0 * ((i + 1) as f64) / (segs as f64)).to_radians();
            let mut wedge = Solid::triangle(
                Vector3::new(position[0], position[1], 0.0),
                Vector3::new(
                    position[0] + radius * a0.cos(),
                    position[1] + radius * a0.sin(),
                    0.0,
                ),
                Vector3::new(
                    position[0] + radius * a1.cos(),
                    position[1] + radius * a1.sin(),
                    0.0,
                ),
            );
            wedge.common = build_common(
                doc,
                StyleRef {
                    layer: Some(layer),
                    color: None,
                    line_weight: None,
                    line_type: None,
                    transparency: None,
                },
                summary,
            )?;
            add_ent(doc, EntityType::Solid(wedge), space, summary)?;
        }
    }

    let lbl_pos = [position[0] + radius * 1.55, position[1] + radius * 0.22];
    let lbl_ent = make_mtext_label(
        doc,
        lbl_pos,
        locale.format_level_str(elevation),
        radius * 1.05,
        0.0,
        AttachmentPoint::BottomLeft,
        true,
        layer,
        summary,
    )?;
    add_ent(doc, lbl_ent, space, summary)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_scale_bar_entities(
    doc: &mut CadDocument,
    position: [f64; 2],
    total_length: f64,
    divisions: usize,
    bar_height: f64,
    unit_label: &str,
    layer: &str,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<(), CadxError> {
    if !total_length.is_finite()
        || total_length <= 0.0
        || !bar_height.is_finite()
        || bar_height <= 0.0
    {
        return Err(CadxError::InvalidOperation(
            "add_scale_bar total_length and bar_height must be finite and positive".to_string(),
        ));
    }
    ensure_layer_styled(doc, layer, 7, 0.18, None, summary)?;

    let divs = divisions.clamp(2, 10);
    let step = total_length / (divs as f64);
    let x0 = position[0];
    let y0 = position[1];
    let half_h = bar_height * 0.5;

    let frame = make_closed_polyline(
        doc,
        &[
            [x0, y0],
            [x0 + total_length, y0],
            [x0 + total_length, y0 + bar_height],
            [x0, y0 + bar_height],
        ],
        layer,
        None,
        Some(&LineWeightInput::Mm(0.18)),
        summary,
    )?;
    add_ent(doc, frame, space, summary)?;

    let mid = make_line(
        doc,
        [x0, y0 + half_h],
        [x0 + total_length, y0 + half_h],
        layer,
        None,
        Some(&LineWeightInput::Mm(0.13)),
        None,
        summary,
    )?;
    add_ent(doc, mid, space, summary)?;

    for i in 0..divs {
        let bx0 = x0 + (i as f64) * step;
        let bx1 = bx0 + step;
        if i > 0 {
            let tick = make_line(
                doc,
                [bx0, y0],
                [bx0, y0 + bar_height],
                layer,
                None,
                Some(&LineWeightInput::Mm(0.13)),
                None,
                summary,
            )?;
            add_ent(doc, tick, space, summary)?;
        }
        let (sy0, sy1) = if i % 2 == 0 {
            (y0 + half_h, y0 + bar_height)
        } else {
            (y0, y0 + half_h)
        };
        // DXF SOLID stores corners as [BL, BR, TL, TR] so perimeter order [first, second, fourth, third] is an untwisted rectangle.
        let mut cell = Solid::new(
            Vector3::new(bx0, sy0, 0.0),
            Vector3::new(bx1, sy0, 0.0),
            Vector3::new(bx0, sy1, 0.0),
            Vector3::new(bx1, sy1, 0.0),
        );
        cell.common = build_common(
            doc,
            StyleRef {
                layer: Some(layer),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
            },
            summary,
        )?;
        add_ent(doc, EntityType::Solid(cell), space, summary)?;
    }

    let lbl_h = (bar_height * 0.95).clamp(0.10, 0.25);
    let unit_trimmed = unit_label.trim();
    for i in 0..=divs {
        let vx = (i as f64) * step;
        let val_str = if (vx - vx.round()).abs() < 1e-6 {
            format!("{}", vx.round() as i64)
        } else {
            format!("{vx:.1}")
        };
        let txt = if i == divs && !unit_trimmed.is_empty() {
            format!("{val_str}{unit_trimmed}")
        } else {
            val_str
        };
        let lbl = make_mtext_label(
            doc,
            [x0 + vx, y0 + bar_height + bar_height * 0.45],
            txt,
            lbl_h,
            0.0,
            AttachmentPoint::BottomCenter,
            false,
            layer,
            summary,
        )?;
        add_ent(doc, lbl, space, summary)?;
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_view_title_entities(
    doc: &mut CadDocument,
    position: [f64; 2],
    title: &str,
    scale_label: &str,
    number: &str,
    subtitle: Option<&str>,
    show_circle: bool,
    layer: &str,
    height: f64,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<(), CadxError> {
    if !height.is_finite() || height <= 0.0 {
        return Err(CadxError::InvalidOperation(
            "add_view_title height must be finite and positive".to_string(),
        ));
    }
    ensure_layer_styled(doc, layer, 7, 0.20, None, summary)?;

    let cy = position[1];
    let r = height * 1.15;
    let bar_x0 = if show_circle {
        let cx = position[0] + r;
        let mut circ = Circle::from_center_radius(Vector3::new(cx, cy, 0.0), r);
        circ.common = build_common(
            doc,
            StyleRef {
                layer: Some(layer),
                color: None,
                line_weight: Some(&LineWeightInput::Mm(0.30)),
                line_type: None,
                transparency: None,
            },
            summary,
        )?;
        add_ent(doc, EntityType::Circle(circ), space, summary)?;

        let mut num_mt = MText::new();
        num_mt.common = build_common(
            doc,
            StyleRef {
                layer: Some(layer),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
            },
            summary,
        )?;
        num_mt.insertion_point = Vector3::new(cx, cy, 0.0);
        num_mt.value = format!("{{\\b1;{}}}", number.trim());
        num_mt.height = height * 0.90;
        num_mt.rectangle_width = 0.0;
        num_mt.attachment_point = AttachmentPoint::MiddleCenter;
        add_ent(doc, EntityType::MText(Box::new(num_mt)), space, summary)?;
        position[0] + 2.0 * r
    } else {
        position[0]
    };

    let sub_str = subtitle.map(str::trim).filter(|s| !s.is_empty());
    let bottom_text = match sub_str {
        Some(sub) => format!("{}  |  {sub}", scale_label.trim()),
        None => scale_label.trim().to_string(),
    };
    let bar_len = (title
        .chars()
        .count()
        .max(bottom_text.chars().count()) as f64
        * height
        * 0.72)
        .max(height * 10.0);
    let bar = make_line(
        doc,
        [bar_x0, cy],
        [bar_x0 + bar_len, cy],
        layer,
        None,
        Some(&LineWeightInput::Mm(0.35)),
        None,
        summary,
    )?;
    add_ent(doc, bar, space, summary)?;

    let text_x = if show_circle {
        bar_x0 + height * 0.35
    } else {
        bar_x0
    };

    let mut title_mt = MText::new();
    title_mt.common = build_common(
        doc,
        StyleRef {
            layer: Some(layer),
            color: None,
            line_weight: None,
            line_type: None,
            transparency: None,
        },
        summary,
    )?;
    title_mt.insertion_point = Vector3::new(text_x, cy + height * 0.25, 0.0);
    title_mt.value = format!("{{\\b1;{}}}", title.trim());
    title_mt.height = height * 1.15;
    title_mt.rectangle_width = 0.0;
    title_mt.attachment_point = AttachmentPoint::BottomLeft;
    add_ent(doc, EntityType::MText(Box::new(title_mt)), space, summary)?;

    let mut sc_mt = MText::new();
    sc_mt.common = build_common(
        doc,
        StyleRef {
            layer: Some(layer),
            color: None,
            line_weight: None,
            line_type: None,
            transparency: None,
        },
        summary,
    )?;
    sc_mt.insertion_point = Vector3::new(text_x, cy - height * 0.22, 0.0);
    sc_mt.value = bottom_text;
    sc_mt.height = height * 0.72;
    sc_mt.rectangle_width = 0.0;
    sc_mt.attachment_point = AttachmentPoint::TopLeft;
    add_ent(doc, EntityType::MText(Box::new(sc_mt)), space, summary)?;

    Ok(())
}

pub(crate) fn emit_north_arrow_entities(
    doc: &mut CadDocument,
    center: [f64; 2],
    radius: f64,
    rotation_deg: f64,
    style: &str,
    layer: &str,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<(), CadxError> {
    if !radius.is_finite() || radius <= 0.0 || !rotation_deg.is_finite() {
        return Err(CadxError::InvalidOperation(
            "add_north_arrow radius must be positive and rotation_deg finite".to_string(),
        ));
    }
    ensure_layer_styled(doc, layer, 7, 0.18, None, summary)?;

    let style_key = style.trim().to_ascii_lowercase();
    if matches!(style_key.as_str(), "compass" | "rosa" | "compass_rose") {
        emit_embedded_block(
            doc,
            EmbeddedBlockId::CompassRose,
            EmbeddedEmitOptions {
                center,
                angle_deg: rotation_deg,
                target_width: Some(radius * 2.15),
                target_depth: Some(radius * 2.15),
                uniform_scale_override: None,
                flip_x: false,
                layer,
                line_weight_mm: 0.13,
                skip_hatches: true,
                skip_texts: false,
            },
            space,
            summary,
        )?;
        return Ok(());
    }

    let rot = rotation_deg.to_radians();
    let rot_pt = |lx: f64, ly: f64| -> [f64; 2] {
        let (s, c) = rot.sin_cos();
        [center[0] + lx * c - ly * s, center[1] + lx * s + ly * c]
    };

    if matches!(style_key.as_str(), "chevron" | "north_chevron") {
        let tip = rot_pt(0.0, radius * 1.05);
        let left_wing = rot_pt(-radius * 0.42, -radius * 0.55);
        let mid_notch = rot_pt(0.0, -radius * 0.25);
        let right_wing = rot_pt(radius * 0.42, -radius * 0.55);

        let outline = make_closed_polyline(
            doc,
            &[tip, left_wing, mid_notch, right_wing],
            layer,
            None,
            Some(&LineWeightInput::Mm(0.18)),
            summary,
        )?;
        add_ent(doc, outline, space, summary)?;

        let mut solid = Solid::triangle(
            Vector3::new(tip[0], tip[1], 0.0),
            Vector3::new(mid_notch[0], mid_notch[1], 0.0),
            Vector3::new(right_wing[0], right_wing[1], 0.0),
        );
        solid.common = build_common(
            doc,
            StyleRef {
                layer: Some(layer),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
            },
            summary,
        )?;
        add_ent(doc, EntityType::Solid(solid), space, summary)?;

        let stem = make_line(
            doc,
            rot_pt(0.0, -radius * 0.78),
            mid_notch,
            layer,
            None,
            Some(&LineWeightInput::Mm(0.13)),
            None,
            summary,
        )?;
        add_ent(doc, stem, space, summary)?;

        let n_pos = rot_pt(0.0, -radius * 1.02);
        let mut n_mt = MText::new();
        n_mt.common = build_common(
            doc,
            StyleRef {
                layer: Some(layer),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
            },
            summary,
        )?;
        n_mt.insertion_point = Vector3::new(n_pos[0], n_pos[1], 0.0);
        n_mt.value = "{\\b1;N}".to_string();
        n_mt.height = radius * 0.44;
        n_mt.rectangle_width = 0.0;
        n_mt.attachment_point = AttachmentPoint::MiddleCenter;
        add_ent(doc, EntityType::MText(Box::new(n_mt)), space, summary)?;
        return Ok(());
    }

    let mut outer_circ =
        Circle::from_center_radius(Vector3::new(center[0], center[1], 0.0), radius * 0.88);
    outer_circ.common = build_common(
        doc,
        StyleRef {
            layer: Some(layer),
            color: None,
            line_weight: Some(&LineWeightInput::Mm(0.15)),
            line_type: None,
            transparency: None,
        },
        summary,
    )?;
    add_ent(doc, EntityType::Circle(outer_circ), space, summary)?;

    let mut inner_circ =
        Circle::from_center_radius(Vector3::new(center[0], center[1], 0.0), radius * 0.70);
    inner_circ.common = build_common(
        doc,
        StyleRef {
            layer: Some(layer),
            color: None,
            line_weight: Some(&LineWeightInput::Mm(0.09)),
            line_type: None,
            transparency: None,
        },
        summary,
    )?;
    add_ent(doc, EntityType::Circle(inner_circ), space, summary)?;

    for (a, b) in [
        (rot_pt(-radius * 1.06, 0.0), rot_pt(-radius * 0.62, 0.0)),
        (rot_pt(radius * 0.62, 0.0), rot_pt(radius * 1.06, 0.0)),
        (rot_pt(0.0, -radius * 1.06), rot_pt(0.0, -radius * 0.62)),
    ] {
        let tick = make_line(
            doc,
            a,
            b,
            layer,
            None,
            Some(&LineWeightInput::Mm(0.09)),
            None,
            summary,
        )?;
        add_ent(doc, tick, space, summary)?;
    }

    let tip = rot_pt(0.0, radius * 1.02);
    let left_base = rot_pt(-radius * 0.22, -radius * 0.40);
    let right_base = rot_pt(radius * 0.22, -radius * 0.40);
    let mid_base = rot_pt(0.0, -radius * 0.16);

    let outline = make_closed_polyline(
        doc,
        &[tip, left_base, mid_base, right_base],
        layer,
        None,
        Some(&LineWeightInput::Mm(0.18)),
        summary,
    )?;
    add_ent(doc, outline, space, summary)?;

    let mut solid = Solid::triangle(
        Vector3::new(tip[0], tip[1], 0.0),
        Vector3::new(mid_base[0], mid_base[1], 0.0),
        Vector3::new(right_base[0], right_base[1], 0.0),
    );
    solid.common = build_common(
        doc,
        StyleRef {
            layer: Some(layer),
            color: None,
            line_weight: None,
            line_type: None,
            transparency: None,
        },
        summary,
    )?;
    add_ent(doc, EntityType::Solid(solid), space, summary)?;

    let n_pos = rot_pt(0.0, radius * 1.30);
    let mut n_mt = MText::new();
    n_mt.common = build_common(
        doc,
        StyleRef {
            layer: Some(layer),
            color: None,
            line_weight: None,
            line_type: None,
            transparency: None,
        },
        summary,
    )?;
    n_mt.insertion_point = Vector3::new(n_pos[0], n_pos[1], 0.0);
    n_mt.value = "{\\b1;N}".to_string();
    n_mt.height = radius * 0.44;
    n_mt.rectangle_width = 0.0;
    n_mt.attachment_point = AttachmentPoint::MiddleCenter;
    add_ent(doc, EntityType::MText(Box::new(n_mt)), space, summary)?;
    Ok(())
}

pub(crate) fn emit_entry_arrow_entities(
    doc: &mut CadDocument,
    tip: [f64; 2],
    angle_deg: f64,
    size: f64,
    label: Option<&str>,
    layer: &str,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<(), CadxError> {
    if !size.is_finite() || size <= 0.0 || !angle_deg.is_finite() {
        return Err(CadxError::InvalidOperation(
            "add_entry_arrow size must be positive and angle_deg finite".to_string(),
        ));
    }
    ensure_layer_styled(doc, layer, 7, 0.20, None, summary)?;

    let rad = angle_deg.to_radians();
    let (sin_a, cos_a) = rad.sin_cos();
    let ux = cos_a;
    let uy = sin_a;
    let nx = -sin_a;
    let ny = cos_a;

    let tri_len = size * 0.72;
    let half_w = size * 0.30;
    let base_l = [
        tip[0] - ux * tri_len + nx * half_w,
        tip[1] - uy * tri_len + ny * half_w,
    ];
    let base_r = [
        tip[0] - ux * tri_len - nx * half_w,
        tip[1] - uy * tri_len - ny * half_w,
    ];

    let outline = make_closed_polyline(
        doc,
        &[tip, base_l, base_r],
        layer,
        None,
        Some(&LineWeightInput::Mm(0.25)),
        summary,
    )?;
    add_ent(doc, outline, space, summary)?;

    let mut solid = Solid::triangle(
        Vector3::new(tip[0], tip[1], 0.0),
        Vector3::new(base_l[0], base_l[1], 0.0),
        Vector3::new(base_r[0], base_r[1], 0.0),
    );
    solid.common = build_common(
        doc,
        StyleRef {
            layer: Some(layer),
            color: None,
            line_weight: None,
            line_type: None,
            transparency: None,
        },
        summary,
    )?;
    add_ent(doc, EntityType::Solid(solid), space, summary)?;

    if let Some(lbl) = label.map(str::trim).filter(|s| !s.is_empty()) {
        let lbl_pos = [tip[0] - ux * (size * 1.15), tip[1] - uy * (size * 1.15)];
        let mut mt = MText::new();
        mt.common = build_common(
            doc,
            StyleRef {
                layer: Some(layer),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
            },
            summary,
        )?;
        mt.insertion_point = Vector3::new(lbl_pos[0], lbl_pos[1], 0.0);
        mt.value = lbl.to_string();
        mt.height = size * 0.34;
        mt.rectangle_width = 0.0;
        mt.attachment_point = AttachmentPoint::MiddleCenter;
        add_ent(doc, EntityType::MText(Box::new(mt)), space, summary)?;
    }

    Ok(())
}

fn clean_room_name_from_label(plain: &str) -> String {
    let parts: Vec<&str> = plain
        .lines()
        .map(str::trim)
        .filter(|l| {
            let low = l.to_ascii_lowercase();
            !l.is_empty()
                && !low.contains("m²")
                && !low.contains("m^2")
                && !low.contains("m2")
                && !low.starts_with("perímetro")
                && !low.starts_with("perimetro")
        })
        .collect();
    parts.join(" ")
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_area_table_entities(
    doc: &mut CadDocument,
    top_left: [f64; 2],
    layers: &[String],
    title: &str,
    locale: CadLocale,
    table_layer: &str,
    text_layer: &str,
    width: f64,
    row_height: f64,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<f64, CadxError> {
    if !width.is_finite() || width <= 0.0 || !row_height.is_finite() || row_height <= 0.0 {
        return Err(CadxError::InvalidOperation(
            "add_area_table width and row_height must be finite and positive".to_string(),
        ));
    }
    ensure_layer_styled(doc, table_layer, 7, 0.18, None, summary)?;
    ensure_layer_styled(doc, text_layer, 7, 0.18, None, summary)?;

    let target_layers: Vec<String> = if layers.is_empty() {
        vec!["ARQ-PISO".to_string(), "ARQ-VEGETACAO".to_string()]
    } else {
        layers.to_vec()
    };

    let doc_unit = unit_from_code(doc.header.insertion_units);
    let is_excluded_label_layer = |lname: &str| -> bool {
        let up = lname.to_ascii_uppercase();
        [
            "ESQUADRIA",
            "SIMBOLO",
            "COTA",
            "DIM",
            "TABELA",
            "QUADRO",
            "PAREDE",
            "SOLEIRA",
            "NIVEL",
            "ESCALA",
            "PROJECAO",
            "PAISAGISMO",
        ]
        .iter()
        .any(|kw| up.contains(kw))
    };
    let mut texts: Vec<(String, String, [f64; 2])> = Vec::new();
    for ent in doc.model_space_entities() {
        let ent_layer = ent.common().layer.clone();
        if is_excluded_label_layer(&ent_layer) {
            continue;
        }
        match ent {
            EntityType::Text(t) => {
                texts.push((
                    t.value.trim().to_string(),
                    ent_layer,
                    [t.insertion_point.x, t.insertion_point.y],
                ));
            }
            EntityType::MText(m) => {
                if let Some(txt) = entity_plain_text(ent) {
                    texts.push((txt, ent_layer, [m.insertion_point.x, m.insertion_point.y]));
                }
            }
            _ => {}
        }
    }

    struct TableRow {
        col1: String,
        col2: String,
        col3: String,
        bold_sep: bool,
    }

    let mut rows: Vec<TableRow> = Vec::new();
    let mut grand_area = 0.0_f64;
    let mut grand_perim = 0.0_f64;
    let mut unnamed_idx = 0usize;

    for lpat in &target_layers {
        let mut layer_area = 0.0_f64;
        let mut layer_perim = 0.0_f64;
        let mut layer_count = 0usize;

        for ent in doc.model_space_entities() {
            if matches!(ent, EntityType::Circle(_)) {
                continue;
            }
            if !ent.common().layer.eq_ignore_ascii_case(lpat) {
                continue;
            }
            let Some(ring) = extract_polygon_from_entity(ent) else {
                continue;
            };
            let area_raw = ring_area_signed(&ring).abs();
            if area_raw <= 1e-6 {
                continue;
            }
            let perim_raw = ring_perimeter(&ring);
            let area_m2 = if doc_unit.code == 0 {
                area_raw
            } else {
                convert_area(area_raw, doc_unit.code, 6).unwrap_or(area_raw)
            };
            let perim_m = if doc_unit.code == 0 {
                perim_raw
            } else {
                convert_length(perim_raw, doc_unit.code, 6).unwrap_or(perim_raw)
            };

            let inside_candidates: Vec<(&str, &str)> = texts
                .iter()
                .filter(|(_, _, pt)| point_in_polygon_2d(*pt, &ring))
                .map(|(txt, lyr, _)| (txt.as_str(), lyr.as_str()))
                .collect();
            let has_area_token = |raw: &str| {
                let low = raw.to_ascii_lowercase();
                low.contains("m²") || low.contains("m^2") || low.contains("m2")
            };
            let is_room_text_layer = |lyr: &str| {
                lyr.eq_ignore_ascii_case(text_layer) || lyr.to_ascii_uppercase().contains("TEXTO")
            };
            let picked = inside_candidates
                .iter()
                .find(|(txt, lyr)| is_room_text_layer(lyr) && has_area_token(txt))
                .or_else(|| {
                    inside_candidates
                        .iter()
                        .find(|(_, lyr)| is_room_text_layer(lyr))
                })
                .or_else(|| inside_candidates.first())
                .map(|(txt, _)| clean_room_name_from_label(txt))
                .filter(|s| !s.is_empty());

            let name = picked.unwrap_or_else(|| {
                unnamed_idx += 1;
                format!("{lpat} #{unnamed_idx}")
            });

            layer_area += area_m2;
            layer_perim += perim_m;
            layer_count += 1;
            rows.push(TableRow {
                col1: name,
                col2: locale.format_float(area_m2, 2),
                col3: locale.format_float(perim_m, 2),
                bold_sep: false,
            });
        }

        if layer_count > 1 {
            rows.push(TableRow {
                col1: format!("{} ({lpat})", locale.strings().subtotal_label),
                col2: locale.format_float(layer_area, 2),
                col3: locale.format_float(layer_perim, 2),
                bold_sep: true,
            });
        }
        grand_area += layer_area;
        grand_perim += layer_perim;
    }

    rows.push(TableRow {
        col1: locale.strings().grand_total_label.to_string(),
        col2: locale.format_float(grand_area, 2),
        col3: locale.format_float(grand_perim, 2),
        bold_sep: true,
    });

    // Title row + column headers + data rows
    let total_rows = 2 + rows.len();
    let total_h = (total_rows as f64) * row_height;
    let x0 = top_left[0];
    let y_top = top_left[1];
    let y_bot = y_top - total_h;

    let outer = make_closed_polyline(
        doc,
        &[[x0, y_bot], [x0 + width, y_bot], [x0 + width, y_top], [x0, y_top]],
        table_layer,
        None,
        Some(&LineWeightInput::Mm(0.25)),
        summary,
    )?;
    add_ent(doc, outer, space, summary)?;

    let col2_x = x0 + width * 0.56;
    let col3_x = x0 + width * 0.78;
    // Vertical dividers starting below title row
    for vx in [col2_x, col3_x] {
        let vl = make_line(
            doc,
            [vx, y_top - row_height],
            [vx, y_bot],
            table_layer,
            None,
            Some(&LineWeightInput::Mm(0.13)),
            None,
            summary,
        )?;
        add_ent(doc, vl, space, summary)?;
    }

    // Horizontal row lines
    for r_idx in 1..total_rows {
        let ry = y_top - (r_idx as f64) * row_height;
        let is_header = r_idx <= 2 || rows.get(r_idx - 2).map(|r| r.bold_sep).unwrap_or(false);
        let hl = make_line(
            doc,
            [x0, ry],
            [x0 + width, ry],
            table_layer,
            None,
            Some(&LineWeightInput::Mm(if is_header { 0.20 } else { 0.13 })),
            None,
            summary,
        )?;
        add_ent(doc, hl, space, summary)?;
    }

    let text_h = (row_height * 0.36).max(0.10);
    let pad_x = row_height * 0.28;
    let title_layer_name = if text_layer.to_ascii_uppercase().starts_with("PRANCHA-") {
        "PRANCHA-TITULO"
    } else {
        text_layer
    };
    ensure_layer_styled(doc, title_layer_name, 7, 0.25, None, summary)?;

    let add_cell_text = |doc: &mut CadDocument,
                         txt: String,
                         px: f64,
                         py: f64,
                         h: f64,
                         att: AttachmentPoint,
                         max_w: f64,
                         bold: bool,
                         summary: &mut ApplyOpsSummary|
     -> Result<(), CadxError> {
        let chars = txt.chars().count().max(1) as f64;
        let h_fit = h
            .min(max_w / (chars * 0.62))
            .max(h * 0.55);
        let cell_layer = if bold { title_layer_name } else { text_layer };
        let mut mt = MText::new();
        mt.common = build_common(
            doc,
            StyleRef {
                layer: Some(cell_layer),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
            },
            summary,
        )?;
        mt.insertion_point = Vector3::new(px, py, 0.0);
        mt.value = txt;
        mt.height = h_fit;
        mt.rectangle_width = if matches!(
            att,
            AttachmentPoint::MiddleLeft | AttachmentPoint::TopLeft | AttachmentPoint::BottomLeft
        ) {
            max_w
        } else {
            0.0
        };
        mt.attachment_point = att;
        add_ent(doc, EntityType::MText(Box::new(mt)), space, summary)?;
        Ok(())
    };

    // Row 0: Table title
    add_cell_text(
        doc,
        title.trim().to_string(),
        x0 + width * 0.5,
        y_top - row_height * 0.5,
        text_h * 1.12,
        AttachmentPoint::MiddleCenter,
        width - 2.0 * pad_x,
        true,
        summary,
    )?;

    // Row 1: Column headers
    let hdr_y = y_top - row_height * 1.5;
    let ls = locale.strings();
    add_cell_text(
        doc,
        format!("{{\\b1;{}}}", ls.room_col),
        x0 + pad_x,
        hdr_y,
        text_h * 0.92,
        AttachmentPoint::MiddleLeft,
        (col2_x - x0) - 2.0 * pad_x,
        true,
        summary,
    )?;
    add_cell_text(
        doc,
        format!("{{\\b1;{}}}", ls.area_col),
        0.5 * (col2_x + col3_x),
        hdr_y,
        text_h * 0.92,
        AttachmentPoint::MiddleCenter,
        (col3_x - col2_x) - pad_x,
        true,
        summary,
    )?;
    add_cell_text(
        doc,
        format!("{{\\b1;{}}}", ls.perim_col),
        0.5 * (col3_x + x0 + width),
        hdr_y,
        text_h * 0.92,
        AttachmentPoint::MiddleCenter,
        (x0 + width - col3_x) - pad_x,
        true,
        summary,
    )?;

    for (idx, row) in rows.into_iter().enumerate() {
        let ry = y_top - (idx as f64 + 2.5) * row_height;
        let is_bold_row = row.bold_sep;
        let col1_txt = if is_bold_row {
            format!("{{\\b1;{}}}", row.col1)
        } else {
            row.col1
        };
        add_cell_text(
            doc,
            col1_txt,
            x0 + pad_x,
            ry,
            text_h,
            AttachmentPoint::MiddleLeft,
            (col2_x - x0) - 2.0 * pad_x,
            is_bold_row,
            summary,
        )?;
        add_cell_text(
            doc,
            row.col2,
            col3_x - pad_x,
            ry,
            text_h,
            AttachmentPoint::MiddleRight,
            (col3_x - col2_x) - 2.0 * pad_x,
            is_bold_row,
            summary,
        )?;
        add_cell_text(
            doc,
            row.col3,
            x0 + width - pad_x,
            ry,
            text_h,
            AttachmentPoint::MiddleRight,
            (x0 + width - col3_x) - 2.0 * pad_x,
            is_bold_row,
            summary,
        )?;
    }

    Ok(total_h)
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RevisionEntry {
    pub rev: String,
    pub date: String,
    pub description: String,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_column_entities(
    doc: &mut CadDocument,
    center: [f64; 2],
    width: f64,
    depth: f64,
    angle_deg: f64,
    shape: &str,
    layer: &str,
    hatch_layer: &str,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<(), CadxError> {
    if !width.is_finite() || width <= 0.0 || !depth.is_finite() || depth <= 0.0 {
        return Err(CadxError::InvalidOperation(
            "add_column width and depth must be finite and positive".to_string(),
        ));
    }
    ensure_layer_styled(doc, layer, 7, 0.35, None, summary)?;
    ensure_layer_styled(doc, hatch_layer, 251, 0.09, None, summary)?;

    let mut hatch = Hatch::solid();
    if shape.trim().eq_ignore_ascii_case("circle") {
        let r = width * 0.5;
        let mut circ = Circle::from_center_radius(Vector3::new(center[0], center[1], 0.0), r);
        circ.common = build_common(
            doc,
            StyleRef {
                layer: Some(layer),
                color: None,
                line_weight: Some(&LineWeightInput::Mm(0.35)),
                line_type: None,
                transparency: None,
            },
            summary,
        )?;
        add_ent(doc, EntityType::Circle(circ), space, summary)?;

        let mut poly_edge = PolylineEdge::new(Vec::new(), true);
        let steps = 24usize;
        for i in 0..steps {
            let a = 2.0 * PI * (i as f64) / (steps as f64);
            poly_edge.add_vertex(Vector2::new(center[0] + r * a.cos(), center[1] + r * a.sin()), 0.0);
        }
        let mut boundary = BoundaryPath::external();
        boundary.add_edge(BoundaryEdge::Polyline(poly_edge));
        hatch.add_path(boundary);
    } else {
        let rad = angle_deg.to_radians();
        let (sa, ca) = rad.sin_cos();
        let ring = rect_ring_oriented(center[0], center[1], ca, sa, width * 0.5, depth * 0.5);
        let poly = make_closed_polyline(
            doc,
            &ring,
            layer,
            None,
            Some(&LineWeightInput::Mm(0.35)),
            summary,
        )?;
        add_ent(doc, poly, space, summary)?;

        let ccw = ensure_ccw(&ring);
        let mut poly_edge = PolylineEdge::new(Vec::new(), true);
        for pt in &ccw {
            poly_edge.add_vertex(Vector2::new(pt[0], pt[1]), 0.0);
        }
        let mut boundary = BoundaryPath::external();
        boundary.add_edge(BoundaryEdge::Polyline(poly_edge));
        hatch.add_path(boundary);
    }

    hatch.common = build_common(
        doc,
        StyleRef {
            layer: Some(hatch_layer),
            color: None,
            line_weight: None,
            line_type: None,
            transparency: None,
        },
        summary,
    )?;
    add_ent(doc, EntityType::Hatch(Box::new(hatch)), space, summary)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_section_line_entities(
    doc: &mut CadDocument,
    start: [f64; 2],
    end: [f64; 2],
    label: &str,
    arrow_side: i8,
    marker_scale: f64,
    layer: &str,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<(), CadxError> {
    let dx = end[0] - start[0];
    let dy = end[1] - start[1];
    let len = dx.hypot(dy);
    if len <= 1e-6 || !marker_scale.is_finite() || marker_scale <= 0.0 {
        return Err(CadxError::InvalidOperation(
            "add_section_line endpoints must be distinct and marker_scale positive".to_string(),
        ));
    }
    ensure_layer_styled(doc, layer, 7, 0.30, Some("DASHDOT"), summary)?;

    let ux = dx / len;
    let uy = dy / len;
    let side = if arrow_side >= 0 { 1.0 } else { -1.0 };
    let nx = -uy * side;
    let ny = ux * side;

    // Main dashdot cutting line
    let cut = make_line(
        doc,
        start,
        end,
        layer,
        None,
        Some(&LineWeightInput::Mm(0.25)),
        Some("DASHDOT"),
        summary,
    )?;
    add_ent(doc, cut, space, summary)?;

    let stub_len = 0.42 * marker_scale;
    let tri_h = 0.24 * marker_scale;
    let tri_w = 0.16 * marker_scale;
    let circ_r = 0.24 * marker_scale;
    let lbl_txt = format!("{{\\b1;{}}}", label.trim());

    for (pt, dir_x, dir_y) in [(start, -ux, -uy), (end, ux, uy)] {
        // Bold end corner tick along cut + perpendicular leg pointing in view direction
        let leg_end = [pt[0] + nx * stub_len, pt[1] + ny * stub_len];
        let leg = make_line(
            doc,
            pt,
            leg_end,
            layer,
            None,
            Some(&LineWeightInput::Mm(0.45)),
            None,
            summary,
        )?;
        add_ent(doc, leg, space, summary)?;
        let tip = leg_end;
        let base_c = [tip[0] - nx * tri_h, tip[1] - ny * tri_h];
        let b1 = [base_c[0] - dir_x * tri_w, base_c[1] - dir_y * tri_w];
        let b2 = [base_c[0] + dir_x * tri_w, base_c[1] + dir_y * tri_w];
        let mut arrow = Solid::triangle(
            Vector3::new(tip[0], tip[1], 0.0),
            Vector3::new(b1[0], b1[1], 0.0),
            Vector3::new(b2[0], b2[1], 0.0),
        );
        arrow.common = build_common(
            doc,
            StyleRef {
                layer: Some(layer),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
            },
            summary,
        )?;
        add_ent(doc, EntityType::Solid(arrow), space, summary)?;

        let circ_c = [
            pt[0] + dir_x * (circ_r * 1.15) + nx * (circ_r * 0.45),
            pt[1] + dir_y * (circ_r * 1.15) + ny * (circ_r * 0.45),
        ];
        let mut circ = Circle::from_center_radius(Vector3::new(circ_c[0], circ_c[1], 0.0), circ_r);
        circ.common = build_common(
            doc,
            StyleRef {
                layer: Some(layer),
                color: None,
                line_weight: Some(&LineWeightInput::Mm(0.25)),
                line_type: None,
                transparency: None,
            },
            summary,
        )?;
        add_ent(doc, EntityType::Circle(circ), space, summary)?;

        let lbl = make_mtext_label(
            doc,
            circ_c,
            lbl_txt.clone(),
            circ_r * 1.05,
            0.0,
            AttachmentPoint::MiddleCenter,
            false,
            layer,
            summary,
        )?;
        add_ent(doc, lbl, space, summary)?;
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_projection_entities(
    doc: &mut CadDocument,
    points: &[[f64; 2]],
    closed: bool,
    label: Option<&str>,
    label_position: Option<[f64; 2]>,
    text_height: f64,
    layer: &str,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<(), CadxError> {
    if points.len() < 2 {
        return Err(CadxError::InvalidOperation(
            "add_projection requires at least 2 points".to_string(),
        ));
    }
    ensure_layer_styled(doc, layer, 8, 0.15, Some("DASHED"), summary)?;

    let mut poly = LwPolyline::new();
    poly.common = build_common(
        doc,
        StyleRef {
            layer: Some(layer),
            color: None,
            line_weight: Some(&LineWeightInput::Mm(0.15)),
            line_type: Some("DASHED"),
            transparency: None,
        },
        summary,
    )?;
    poly.is_closed = closed;
    poly.vertices = points
        .iter()
        .map(|p| LwVertex::new(Vector2::new(p[0], p[1])))
        .collect();
    add_ent(doc, EntityType::LwPolyline(poly), space, summary)?;

    if let Some(lbl) = label.map(str::trim).filter(|s| !s.is_empty()) {
        let pos = label_position.unwrap_or_else(|| {
            let mut sx = 0.0;
            let mut sy = 0.0;
            for p in points {
                sx += p[0];
                sy += p[1];
            }
            let n = points.len() as f64;
            [sx / n, sy / n]
        });
        let h = if text_height.is_finite() && text_height > 0.0 {
            text_height
        } else {
            0.11
        };
        let mt = make_mtext_label(
            doc,
            pos,
            lbl.to_string(),
            h,
            0.0,
            AttachmentPoint::MiddleCenter,
            true,
            layer,
            summary,
        )?;
        add_ent(doc, mt, space, summary)?;
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_stair_entities(
    doc: &mut CadDocument,
    start: [f64; 2],
    width: f64,
    tread_depth: f64,
    num_steps: usize,
    angle_deg: f64,
    break_step: Option<usize>,
    up_label: &str,
    layer: &str,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<(), CadxError> {
    if !width.is_finite() || width <= 0.0 || !tread_depth.is_finite() || tread_depth <= 0.0 || num_steps == 0 {
        return Err(CadxError::InvalidOperation(
            "add_stair width, tread_depth, and num_steps must be positive".to_string(),
        ));
    }
    ensure_layer_styled(doc, layer, 7, 0.18, None, summary)?;

    let rad = angle_deg.to_radians();
    let (sa, ca) = rad.sin_cos();
    let ux = ca;
    let uy = sa;
    let nx = -sa;
    let ny = ca;
    let hw = width * 0.5;
    let to_w = |lx: f64, ly: f64| -> [f64; 2] {
        [start[0] + lx * ux + ly * nx, start[1] + lx * uy + ly * ny]
    };

    let total_len = (num_steps as f64) * tread_depth;
    // Outer stringer rails
    for ly in [-hw, hw] {
        let rail = make_line(
            doc,
            to_w(0.0, ly),
            to_w(total_len, ly),
            layer,
            None,
            Some(&LineWeightInput::Mm(0.25)),
            None,
            summary,
        )?;
        add_ent(doc, rail, space, summary)?;
    }

    let brk = break_step.filter(|&b| b > 0 && b < num_steps);
    for i in 0..=num_steps {
        let lx = (i as f64) * tread_depth;
        let is_after_break = brk.is_some_and(|b| i > b);
        let lt = if is_after_break { Some("DASHED") } else { None };
        let lw = if i == 0 || i == num_steps { 0.25 } else { 0.13 };
        let tread = make_line(
            doc,
            to_w(lx, -hw),
            to_w(lx, hw),
            layer,
            None,
            Some(&LineWeightInput::Mm(lw)),
            lt,
            summary,
        )?;
        add_ent(doc, tread, space, summary)?;
    }

    if let Some(b) = brk {
        let bx = (b as f64 + 0.5) * tread_depth;
        let zig = make_line(
            doc,
            to_w(bx - tread_depth * 0.35, -hw * 1.05),
            to_w(bx + tread_depth * 0.35, hw * 1.05),
            layer,
            None,
            Some(&LineWeightInput::Mm(0.20)),
            None,
            summary,
        )?;
        add_ent(doc, zig, space, summary)?;
    }

    // Center walking line + directional arrowhead
    let arrow_end = to_w((total_len - tread_depth * 0.45).max(tread_depth * 0.5), 0.0);
    let arrow_start = to_w(tread_depth * 0.45, 0.0);
    let walk = make_line(
        doc,
        arrow_start,
        arrow_end,
        layer,
        None,
        Some(&LineWeightInput::Mm(0.15)),
        None,
        summary,
    )?;
    add_ent(doc, walk, space, summary)?;
    let start_dot = make_circle_marker(
        doc,
        arrow_start,
        (width * 0.055).clamp(0.035, 0.06),
        layer,
        summary,
    )?;
    add_ent(doc, start_dot, space, summary)?;
    let ah = (width * 0.14).clamp(0.09, 0.16);
    for sy in [-1.0_f64, 1.0] {
        let wing = make_line(
            doc,
            arrow_end,
            to_w(
                (total_len - tread_depth * 0.45).max(tread_depth * 0.5) - ah,
                sy * ah * 0.65,
            ),
            layer,
            None,
            Some(&LineWeightInput::Mm(0.18)),
            None,
            summary,
        )?;
        add_ent(doc, wing, space, summary)?;
    }
    if !up_label.trim().is_empty() {
        let lbl_mt = make_mtext_label(
            doc,
            to_w(tread_depth * 1.2, hw * 0.38),
            up_label.trim().to_string(),
            (width * 0.11).clamp(0.09, 0.13),
            0.0,
            AttachmentPoint::MiddleCenter,
            false,
            layer,
            summary,
        )?;
        add_ent(doc, lbl_mt, space, summary)?;
    }

    Ok(())
}

fn make_circle_marker(
    doc: &mut CadDocument,
    center: [f64; 2],
    radius: f64,
    layer: &str,
    summary: &mut ApplyOpsSummary,
) -> Result<EntityType, CadxError> {
    let mut c = Circle::from_center_radius(Vector3::new(center[0], center[1], 0.0), radius);
    c.common = build_common(
        doc,
        StyleRef {
            layer: Some(layer),
            color: None,
            line_weight: Some(&LineWeightInput::Mm(0.15)),
            line_type: None,
            transparency: None,
        },
        summary,
    )?;
    Ok(EntityType::Circle(c))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_notes_box_entities(
    doc: &mut CadDocument,
    top_left: [f64; 2],
    width: f64,
    notes: &[String],
    locale: CadLocale,
    table_layer: &str,
    text_layer: &str,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<f64, CadxError> {
    if notes.is_empty() {
        return Ok(0.0);
    }
    ensure_layer_styled(doc, table_layer, 7, 0.25, None, summary)?;
    ensure_layer_styled(doc, text_layer, 7, 0.15, None, summary)?;

    let hdr_h = 7.5;
    let line_h = 5.4;
    let pad_x = 3.5;
    let pad_y = 3.2;

    // Word-wrap each note so it fits strictly inside width - 2*pad_x
    let max_chars = ((width - 2.0 * pad_x) / 1.48).floor().max(26.0) as usize;
    let mut wrapped: Vec<String> = Vec::new();
    for (idx, note) in notes.iter().enumerate() {
        let prefixed = format!("{}. {}", idx + 1, note.trim());
        let mut cur = String::new();
        for word in prefixed.split_whitespace() {
            if cur.is_empty() {
                cur.push_str(word);
            } else if cur.chars().count() + 1 + word.chars().count() <= max_chars {
                cur.push(' ');
                cur.push_str(word);
            } else {
                wrapped.push(cur);
                cur = format!("   {word}");
            }
        }
        if !cur.is_empty() {
            wrapped.push(cur);
        }
    }

    let body_h = (wrapped.len() as f64) * line_h + 2.0 * pad_y;
    let total_h = hdr_h + body_h;
    let x0 = top_left[0];
    let y_top = top_left[1];
    let y_bot = y_top - total_h;

    let outer = make_closed_polyline(
        doc,
        &[[x0, y_bot], [x0 + width, y_bot], [x0 + width, y_top], [x0, y_top]],
        table_layer,
        None,
        Some(&LineWeightInput::Mm(0.25)),
        summary,
    )?;
    add_ent(doc, outer, space, summary)?;
    let div = make_line(
        doc,
        [x0, y_top - hdr_h],
        [x0 + width, y_top - hdr_h],
        table_layer,
        None,
        Some(&LineWeightInput::Mm(0.20)),
        None,
        summary,
    )?;
    add_ent(doc, div, space, summary)?;

    let mut h_mt = MText::new();
    h_mt.common = build_common(
        doc,
        StyleRef {
            layer: Some(text_layer),
            color: None,
            line_weight: None,
            line_type: None,
            transparency: None,
        },
        summary,
    )?;
    h_mt.insertion_point = Vector3::new(x0 + pad_x, y_top - hdr_h * 0.5, 0.0);
    h_mt.value = format!("{{\\b1;{}}}", locale.strings().notes_title);
    h_mt.height = 2.8;
    h_mt.rectangle_width = width - 2.0 * pad_x;
    h_mt.attachment_point = AttachmentPoint::MiddleLeft;
    add_ent(doc, EntityType::MText(Box::new(h_mt)), space, summary)?;

    for (i, line_str) in wrapped.into_iter().enumerate() {
        let mut mt = MText::new();
        mt.common = build_common(
            doc,
            StyleRef {
                layer: Some(text_layer),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
            },
            summary,
        )?;
        mt.insertion_point = Vector3::new(
            x0 + pad_x,
            y_top - hdr_h - pad_y - (i as f64 + 0.45) * line_h,
            0.0,
        );
        mt.value = line_str;
        mt.height = 2.25;
        mt.rectangle_width = width - 2.0 * pad_x;
        mt.attachment_point = AttachmentPoint::MiddleLeft;
        add_ent(doc, EntityType::MText(Box::new(mt)), space, summary)?;
    }

    Ok(total_h)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_graphic_legend_box_entities(
    doc: &mut CadDocument,
    top_left: [f64; 2],
    width: f64,
    locale: CadLocale,
    table_layer: &str,
    text_layer: &str,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<f64, CadxError> {
    ensure_layer_styled(doc, table_layer, 7, 0.25, None, summary)?;
    ensure_layer_styled(doc, text_layer, 7, 0.15, None, summary)?;

    // Auto-detect which plottable architectural layers exist in Model Space
    let has_layer = |kw: &str| -> bool {
        doc.model_space_entities().any(|e| {
            is_entity_plottable(doc, e, None)
                && e.common().layer.to_ascii_uppercase().contains(kw)
        })
    };

    let ls = locale.strings();
    let section_lbl = match locale {
        CadLocale::EnCa | CadLocale::EnUs | CadLocale::EnGb => "SECTION CUT LINE",
        CadLocale::FrCa => "LIGNE DE COUPE",
        CadLocale::Es => "LINEA DE CORTE",
        CadLocale::Neutral | CadLocale::PtBr => "LINHA DE CORTE",
    };
    enum SwatchKind {
        WallSolid,
        PillarSolid,
        DashedLine,
        DashdotLine,
        VegHatch,
        FloorOutline,
    }
    let mut entries: Vec<(SwatchKind, &str, &str)> = Vec::new();
    if has_layer("PAREDE") || has_layer("ALVENARIA") {
        entries.push((SwatchKind::WallSolid, ls.legend_masonry, "ARQ-ALVENARIA-HACH"));
    }
    if has_layer("PILAR") || has_layer("ESTRUTURA") {
        entries.push((SwatchKind::PillarSolid, ls.legend_column, "ARQ-ESTRUTURA-HACH"));
    }
    if has_layer("PROJECAO") {
        entries.push((SwatchKind::DashedLine, ls.legend_projection, "ARQ-PROJECAO"));
    }
    if has_layer("CORTE") {
        entries.push((SwatchKind::DashdotLine, section_lbl, "ARQ-CORTE"));
    }
    if has_layer("VEGETACAO") {
        entries.push((SwatchKind::VegHatch, ls.legend_permeable, "ARQ-VEGETACAO"));
    }
    if has_layer("PISO") {
        entries.push((SwatchKind::FloorOutline, ls.legend_wet_floor, "ARQ-PISO"));
    }
    if entries.is_empty() {
        return Ok(0.0);
    }

    let hdr_h = 7.5;
    let row_h = 7.0;
    let pad_x = 3.5;
    let pad_y = 2.5;
    let body_h = (entries.len() as f64) * row_h + 2.0 * pad_y;
    let total_h = hdr_h + body_h;
    let x0 = top_left[0];
    let y_top = top_left[1];
    let y_bot = y_top - total_h;

    let leg_outer = make_closed_polyline(
        doc,
        &[[x0, y_bot], [x0 + width, y_bot], [x0 + width, y_top], [x0, y_top]],
        table_layer,
        None,
        Some(&LineWeightInput::Mm(0.25)),
        summary,
    )?;
    add_ent(doc, leg_outer, space, summary)?;
    let leg_div = make_line(
        doc,
        [x0, y_top - hdr_h],
        [x0 + width, y_top - hdr_h],
        table_layer,
        None,
        Some(&LineWeightInput::Mm(0.20)),
        None,
        summary,
    )?;
    add_ent(doc, leg_div, space, summary)?;

    let mut h_mt = MText::new();
    h_mt.common = build_common(
        doc,
        StyleRef {
            layer: Some(text_layer),
            color: None,
            line_weight: None,
            line_type: None,
            transparency: None,
        },
        summary,
    )?;
    h_mt.insertion_point = Vector3::new(x0 + pad_x, y_top - hdr_h * 0.5, 0.0);
    h_mt.value = format!("{{\\b1;{}}}", ls.legend_title);
    h_mt.height = 2.8;
    h_mt.rectangle_width = width - 2.0 * pad_x;
    h_mt.attachment_point = AttachmentPoint::MiddleLeft;
    add_ent(doc, EntityType::MText(Box::new(h_mt)), space, summary)?;

    let sw_w = 12.0;
    let sw_h = 4.2;
    let sw_x0 = x0 + pad_x;
    let lbl_x = sw_x0 + sw_w + 4.0;

    for (idx, (kind, label, sw_layer)) in entries.into_iter().enumerate() {
        let cy = y_top - hdr_h - pad_y - (idx as f64 + 0.5) * row_h;
        let sx1 = sw_x0 + sw_w;
        let sy0 = cy - sw_h * 0.5;
        let sy1 = cy + sw_h * 0.5;

        match kind {
            SwatchKind::WallSolid | SwatchKind::PillarSolid | SwatchKind::VegHatch => {
                let mut h = Hatch::solid();
                let mut pe = PolylineEdge::new(Vec::new(), true);
                pe.add_vertex(Vector2::new(sw_x0, sy0), 0.0);
                pe.add_vertex(Vector2::new(sx1, sy0), 0.0);
                pe.add_vertex(Vector2::new(sx1, sy1), 0.0);
                pe.add_vertex(Vector2::new(sw_x0, sy1), 0.0);
                let mut bp = BoundaryPath::external();
                bp.add_edge(BoundaryEdge::Polyline(pe));
                h.add_path(bp);
                h.common = build_common(
                    doc,
                    StyleRef {
                        layer: Some(sw_layer),
                        color: None,
                        line_weight: None,
                        line_type: None,
                        transparency: None,
                    },
                    summary,
                )?;
                add_ent(doc, EntityType::Hatch(Box::new(h)), space, summary)?;

                let sw_box = make_closed_polyline(
                    doc,
                    &[[sw_x0, sy0], [sx1, sy0], [sx1, sy1], [sw_x0, sy1]],
                    table_layer,
                    None,
                    Some(&LineWeightInput::Mm(0.15)),
                    summary,
                )?;
                add_ent(doc, sw_box, space, summary)?;
            }
            SwatchKind::FloorOutline => {
                let fl_box = make_closed_polyline(
                    doc,
                    &[[sw_x0, sy0], [sx1, sy0], [sx1, sy1], [sw_x0, sy1]],
                    sw_layer,
                    None,
                    Some(&LineWeightInput::Mm(0.13)),
                    summary,
                )?;
                add_ent(doc, fl_box, space, summary)?;
            }
            SwatchKind::DashedLine => {
                let dsh = make_line(
                    doc,
                    [sw_x0, cy],
                    [sx1, cy],
                    sw_layer,
                    None,
                    Some(&LineWeightInput::Mm(0.20)),
                    Some("DASHED"),
                    summary,
                )?;
                add_ent(doc, dsh, space, summary)?;
            }
            SwatchKind::DashdotLine => {
                let ddot = make_line(
                    doc,
                    [sw_x0, cy],
                    [sx1, cy],
                    sw_layer,
                    None,
                    Some(&LineWeightInput::Mm(0.30)),
                    Some("DASHDOT"),
                    summary,
                )?;
                add_ent(doc, ddot, space, summary)?;
            }
        }

        let mut lbl_mt = MText::new();
        lbl_mt.common = build_common(
            doc,
            StyleRef {
                layer: Some(text_layer),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
            },
            summary,
        )?;
        lbl_mt.insertion_point = Vector3::new(lbl_x, cy, 0.0);
        lbl_mt.value = label.to_string();
        lbl_mt.height = 2.35;
        lbl_mt.rectangle_width = (x0 + width - lbl_x - pad_x).max(20.0);
        lbl_mt.attachment_point = AttachmentPoint::MiddleLeft;
        add_ent(doc, EntityType::MText(Box::new(lbl_mt)), space, summary)?;
    }

    Ok(total_h)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_revisions_box_entities(
    doc: &mut CadDocument,
    bottom_left: [f64; 2],
    width: f64,
    revisions: &[RevisionEntry],
    locale: CadLocale,
    table_layer: &str,
    text_layer: &str,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<f64, CadxError> {
    if revisions.is_empty() {
        return Ok(0.0);
    }
    ensure_layer_styled(doc, table_layer, 7, 0.25, None, summary)?;
    ensure_layer_styled(doc, text_layer, 7, 0.15, None, summary)?;

    let row_h = 6.5;
    let total_rows = 2 + revisions.len();
    let total_h = (total_rows as f64) * row_h;
    let x0 = bottom_left[0];
    let y_bot = bottom_left[1];
    let y_top = y_bot + total_h;
    let ls = locale.strings();

    let rev_outer = make_closed_polyline(
        doc,
        &[[x0, y_bot], [x0 + width, y_bot], [x0 + width, y_top], [x0, y_top]],
        table_layer,
        None,
        Some(&LineWeightInput::Mm(0.25)),
        summary,
    )?;
    add_ent(doc, rev_outer, space, summary)?;

    let col2_x = x0 + width * 0.14;
    let col3_x = x0 + width * 0.36;
    for vx in [col2_x, col3_x] {
        let vl = make_line(
            doc,
            [vx, y_top - row_h],
            [vx, y_bot],
            table_layer,
            None,
            Some(&LineWeightInput::Mm(0.13)),
            None,
            summary,
        )?;
        add_ent(doc, vl, space, summary)?;
    }
    for r_idx in 1..total_rows {
        let ry = y_top - (r_idx as f64) * row_h;
        let hl = make_line(
            doc,
            [x0, ry],
            [x0 + width, ry],
            table_layer,
            None,
            Some(&LineWeightInput::Mm(if r_idx <= 2 { 0.20 } else { 0.13 })),
            None,
            summary,
        )?;
        add_ent(doc, hl, space, summary)?;
    }

    let add_rev_txt = |doc: &mut CadDocument,
                       txt: String,
                       px: f64,
                       py: f64,
                       att: AttachmentPoint,
                       max_w: f64,
                       h: f64,
                       summary: &mut ApplyOpsSummary|
     -> Result<(), CadxError> {
        let mut mt = MText::new();
        mt.common = build_common(
            doc,
            StyleRef {
                layer: Some(text_layer),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
            },
            summary,
        )?;
        mt.insertion_point = Vector3::new(px, py, 0.0);
        mt.value = txt;
        mt.height = h;
        mt.rectangle_width = if matches!(att, AttachmentPoint::MiddleLeft) {
            max_w
        } else {
            0.0
        };
        mt.attachment_point = att;
        add_ent(doc, EntityType::MText(Box::new(mt)), space, summary)?;
        Ok(())
    };

    let pad_x = 2.5;
    add_rev_txt(
        doc,
        format!("{{\\b1;{}}}", ls.revisions_title),
        x0 + pad_x,
        y_top - row_h * 0.5,
        AttachmentPoint::MiddleLeft,
        width - 2.0 * pad_x,
        2.6,
        summary,
    )?;

    let hdr_y = y_top - row_h * 1.5;
    add_rev_txt(
        doc,
        format!("{{\\b1;{}}}", ls.rev_col),
        0.5 * (x0 + col2_x),
        hdr_y,
        AttachmentPoint::MiddleCenter,
        col2_x - x0,
        2.2,
        summary,
    )?;
    add_rev_txt(
        doc,
        format!("{{\\b1;{}}}", ls.date_col),
        0.5 * (col2_x + col3_x),
        hdr_y,
        AttachmentPoint::MiddleCenter,
        col3_x - col2_x,
        2.2,
        summary,
    )?;
    add_rev_txt(
        doc,
        format!("{{\\b1;{}}}", ls.desc_col),
        col3_x + pad_x,
        hdr_y,
        AttachmentPoint::MiddleLeft,
        (x0 + width - col3_x) - 2.0 * pad_x,
        2.2,
        summary,
    )?;

    for (idx, rev) in revisions.iter().enumerate() {
        let ry = y_top - (idx as f64 + 2.5) * row_h;
        add_rev_txt(
            doc,
            rev.rev.trim().to_string(),
            0.5 * (x0 + col2_x),
            ry,
            AttachmentPoint::MiddleCenter,
            col2_x - x0,
            2.15,
            summary,
        )?;
        add_rev_txt(
            doc,
            rev.date.trim().to_string(),
            0.5 * (col2_x + col3_x),
            ry,
            AttachmentPoint::MiddleCenter,
            col3_x - col2_x,
            2.15,
            summary,
        )?;
        add_rev_txt(
            doc,
            rev.description.trim().to_string(),
            col3_x + pad_x,
            ry,
            AttachmentPoint::MiddleLeft,
            (x0 + width - col3_x) - 2.0 * pad_x,
            2.15,
            summary,
        )?;
    }

    Ok(total_h)
}

fn point_in_rings_evenodd(pt: [f64; 2], rings: &[Vec<[f64; 2]>]) -> bool {
    let mut inside = false;
    for ring in rings {
        if point_in_polygon_2d(pt, ring) {
            inside = !inside;
        }
    }
    inside
}

fn clip_scanline_even_odd(
    origin: [f64; 2],
    dir: [f64; 2],
    rings: &[Vec<[f64; 2]>],
) -> Vec<([f64; 2], [f64; 2])> {
    let mut ts = Vec::new();
    let nx = -dir[1];
    let ny = dir[0];
    for ring in rings {
        let n = ring.len();
        if n < 3 {
            continue;
        }
        for i in 0..n {
            let a = ring[i];
            let b = ring[(i + 1) % n];
            let da = (a[0] - origin[0]) * nx + (a[1] - origin[1]) * ny;
            let db = (b[0] - origin[0]) * nx + (b[1] - origin[1]) * ny;
            // Half-open rule [da < 0, db >= 0) or (db < 0, da >= 0) avoids double-counting vertices
            if (da < 0.0 && db >= 0.0) || (db < 0.0 && da >= 0.0) {
                let frac = da / (da - db);
                let ix = a[0] + frac * (b[0] - a[0]);
                let iy = a[1] + frac * (b[1] - a[1]);
                let t = (ix - origin[0]) * dir[0] + (iy - origin[1]) * dir[1];
                ts.push(t);
            }
        }
    }
    ts.sort_by(|a, b| a.total_cmp(b));
    let mut segs = Vec::with_capacity(ts.len() / 2);
    for pair in ts.chunks_exact(2) {
        if (pair[1] - pair[0]).abs() > 1e-6 {
            segs.push((
                [origin[0] + pair[0] * dir[0], origin[1] + pair[0] * dir[1]],
                [origin[0] + pair[1] * dir[0], origin[1] + pair[1] * dir[1]],
            ));
        }
    }
    segs
}

/// Generate vector line segments for a `Hatch`, honoring explicit `HatchPatternLine`
/// definitions (angle, base_point, offset, and dash_lengths) when present and falling back
/// to built-in pattern synthesis (`generate_hatch_pattern_segments`) + `is_double`.
pub(crate) fn generate_hatch_segments(
    hatch: &Hatch,
    rings: &[Vec<[f64; 2]>],
) -> Vec<([f64; 2], [f64; 2])> {
    if rings.is_empty() {
        return Vec::new();
    }

    if !hatch.pattern.lines.is_empty() {
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for r in rings {
            for p in r {
                min_x = min_x.min(p[0]);
                min_y = min_y.min(p[1]);
                max_x = max_x.max(p[0]);
                max_y = max_y.max(p[1]);
            }
        }
        if !min_x.is_finite() || !max_x.is_finite() {
            return Vec::new();
        }

        const MAX_SEGS: usize = 2000;
        let mut out = Vec::new();
        let corners = [
            [min_x, min_y],
            [max_x, min_y],
            [max_x, max_y],
            [min_x, max_y],
        ];

        for pline in &hatch.pattern.lines {
            if out.len() >= MAX_SEGS {
                break;
            }
            if !pline.angle.is_finite() {
                continue;
            }
            let (s, c) = pline.angle.sin_cos();
            let dir = [c, s];
            let perp = [-s, c];
            let base = [pline.base_point.x, pline.base_point.y];
            let off = [pline.offset.x, pline.offset.y];
            let dy = off[0] * perp[0] + off[1] * perp[1];
            if !dy.is_finite() || dy.abs() <= 1e-9 {
                continue;
            }

            let mut p_min = f64::INFINITY;
            let mut p_max = f64::NEG_INFINITY;
            for corner in corners {
                let proj = (corner[0] - base[0]) * perp[0] + (corner[1] - base[1]) * perp[1];
                p_min = p_min.min(proj);
                p_max = p_max.max(proj);
            }
            let k_lo = (p_min / dy).min(p_max / dy).floor() as i64 - 1;
            let k_hi = (p_min / dy).max(p_max / dy).ceil() as i64 + 1;
            let total_k = (k_hi - k_lo + 1).max(1);
            let k_step = (total_k / 300).max(1);

            let cycle_len: f64 = pline.dash_lengths.iter().map(|d| d.abs()).sum();
            let has_dashes = !pline.dash_lengths.is_empty() && cycle_len > 1e-9;

            let mut k = k_lo;
            while k <= k_hi && out.len() < MAX_SEGS {
                let orig = [
                    base[0] + (k as f64) * off[0],
                    base[1] + (k as f64) * off[1],
                ];
                for (sa, sb) in clip_scanline_even_odd(orig, dir, rings) {
                    if out.len() >= MAX_SEGS {
                        break;
                    }
                    if !has_dashes {
                        out.push((sa, sb));
                        continue;
                    }
                    let t_a = (sa[0] - orig[0]) * dir[0] + (sa[1] - orig[1]) * dir[1];
                    let t_b = (sb[0] - orig[0]) * dir[0] + (sb[1] - orig[1]) * dir[1];
                    let (t_lo, t_hi) = if t_a <= t_b { (t_a, t_b) } else { (t_b, t_a) };
                    if t_hi - t_lo <= 1e-9 {
                        continue;
                    }

                    let mut cycle_idx = (t_lo / cycle_len).floor() as i64 - 1;
                    let max_cycle = (t_hi / cycle_len).ceil() as i64 + 1;
                    let mut guard = 0usize;
                    while cycle_idx <= max_cycle && out.len() < MAX_SEGS && guard < 1024 {
                        guard += 1;
                        let mut cursor = (cycle_idx as f64) * cycle_len;
                        for &d in &pline.dash_lengths {
                            if out.len() >= MAX_SEGS {
                                break;
                            }
                            let seg_len = if d == 0.0 {
                                (cycle_len * 0.02).min(0.05)
                            } else {
                                d.abs()
                            };
                            let d_end = cursor + d.abs();
                            if d >= 0.0 {
                                let draw_end = cursor + seg_len;
                                let s0 = cursor.max(t_lo);
                                let s1 = draw_end.min(t_hi);
                                if s1 > s0 + 1e-9 {
                                    out.push((
                                        [orig[0] + s0 * dir[0], orig[1] + s0 * dir[1]],
                                        [orig[0] + s1 * dir[0], orig[1] + s1 * dir[1]],
                                    ));
                                }
                            }
                            cursor = d_end;
                        }
                        cycle_idx += 1;
                    }
                }
                k += k_step;
            }
        }

        if !out.is_empty() {
            return out;
        }
    }

    generate_hatch_pattern_segments_inner(
        rings,
        &hatch.pattern.name,
        hatch.pattern_scale,
        hatch.pattern_angle,
        hatch.is_double,
    )
}

/// Generate vector line segments clipped inside `rings` (outer + holes) using Even-Odd parity.
fn generate_hatch_pattern_segments_inner(
    rings: &[Vec<[f64; 2]>],
    pattern_name: &str,
    scale: f64,
    angle_rad: f64,
    is_double: bool,
) -> Vec<([f64; 2], [f64; 2])> {
    if rings.is_empty() {
        return Vec::new();
    }
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for r in rings {
        for p in r {
            min_x = min_x.min(p[0]);
            min_y = min_y.min(p[1]);
            max_x = max_x.max(p[0]);
            max_y = max_y.max(p[1]);
        }
    }
    if !min_x.is_finite() || !max_x.is_finite() {
        return Vec::new();
    }
    let span_x = (max_x - min_x).max(1e-6);
    let span_y = (max_y - min_y).max(1e-6);
    let diag = span_x.hypot(span_y);
    let pat = pattern_name.trim().to_ascii_uppercase();
    let eff_scale = if scale.is_finite() && scale > 1e-4 {
        scale
    } else {
        1.0
    };

    const MAX_SEGS: usize = 1500;
    let mut out = Vec::new();

    if pat == "GRASS" {
        let mut step = (1.05 * eff_scale).max(diag / 18.0).max(0.28);
        let nx_cnt = ((span_x / step).ceil() as usize).max(1);
        let ny_cnt = ((span_y / step).ceil() as usize).max(1);
        if nx_cnt * ny_cnt > 70 {
            step = ((span_x * span_y) / 70.0).sqrt();
        }
        let tuft_h = step * 0.13;
        let tuft_w = step * 0.11;
        let mut row = 0usize;
        let mut y = min_y + step * 0.50;
        while y < max_y - step * 0.30 && out.len() < MAX_SEGS {
            let mut col = 0usize;
            let x_off = if row % 2 == 1 { step * 0.48 } else { 0.0 };
            let mut x = min_x + step * 0.50 + x_off;
            while x < max_x - step * 0.30 && out.len() + 3 <= MAX_SEGS {
                let h_val = ((row as f64) * 12.9898 + (col as f64) * 78.233).sin() * 43758.5453;
                let frac_x = h_val.fract().abs();
                let frac_y = (h_val * 1.618).fract().abs();
                if ((row + col * 3) % 5) != 0 {
                    let jx = x + (frac_x - 0.5) * step * 0.42;
                    let jy = y + (frac_y - 0.5) * step * 0.36;
                    if point_in_rings_evenodd([jx, jy], rings)
                        && point_in_rings_evenodd([jx, jy + tuft_h], rings)
                    {
                        out.push(([jx, jy], [jx, jy + tuft_h]));
                        out.push((
                            [jx - tuft_w * 0.32, jy],
                            [jx - tuft_w, jy + tuft_h * 0.72],
                        ));
                        out.push((
                            [jx + tuft_w * 0.32, jy],
                            [jx + tuft_w, jy + tuft_h * 0.72],
                        ));
                    }
                }
                col += 1;
                x += step;
            }
            row += 1;
            y += step * 0.90;
        }
        return out;
    }

    if pat == "AR-SAND" || pat == "DOTS" {
        let mut step = (0.42 * eff_scale).max(diag / 32.0).max(0.12);
        let est = (span_x / step) * (span_y / step);
        if est > 350.0 {
            step = ((span_x * span_y) / 350.0).sqrt();
        }
        let tick = step * 0.055;
        let mut row = 0usize;
        let mut y = min_y + step * 0.4;
        while y < max_y - step * 0.2 && out.len() < MAX_SEGS {
            let x_off = if row % 2 == 1 { step * 0.5 } else { 0.0 };
            let mut x = min_x + step * 0.4 + x_off;
            while x < max_x - step * 0.2 && out.len() < MAX_SEGS {
                if point_in_rings_evenodd([x, y], rings) {
                    out.push(([x - tick, y - tick * 0.5], [x + tick, y + tick * 0.5]));
                }
                x += step;
            }
            row += 1;
            y += step * 0.85;
        }
        return out;
    }

    let is_cross = is_double || matches!(pat.as_str(), "NET" | "AR-B816" | "GRID" | "ANSI37");
    let mut angles = vec![angle_rad];
    if is_cross {
        angles.push(angle_rad + PI * 0.5);
    }

    let base_spacing = if is_cross {
        0.5 * eff_scale
    } else {
        0.25 * eff_scale
    };
    let min_safe_spacing = (diag * (angles.len() as f64)) / 420.0;
    let spacing = base_spacing.max(min_safe_spacing).max(0.02);

    let cx = 0.5 * (min_x + max_x);
    let cy = 0.5 * (min_y + max_y);
    let half_span = diag * 0.65;

    for ang in angles {
        let (s, c) = ang.sin_cos();
        let dir = [c, s];
        let perp = [-s, c];
        let mut d = -half_span;
        while d <= half_span && out.len() < MAX_SEGS {
            let origin = [cx + d * perp[0], cy + d * perp[1]];
            for seg in clip_scanline_even_odd(origin, dir, rings) {
                if out.len() >= MAX_SEGS {
                    break;
                }
                out.push(seg);
            }
            d += spacing;
        }
    }

    out
}

/// Extract closed 2D rings (sampling any bulges/arcs) from a native CAD `Hatch`.
pub(crate) fn extract_hatch_rings(hatch: &Hatch) -> Vec<Vec<[f64; 2]>> {
    let mut rings = Vec::new();
    for path in &hatch.paths {
        let mut has_poly = false;
        for edge in &path.edges {
            if let BoundaryEdge::Polyline(pe) = edge {
                has_poly = true;
                let n = pe.vertices.len();
                if n < 3 {
                    continue;
                }
                let mut ring = Vec::with_capacity(n);
                let count = if pe.is_closed { n } else { n - 1 };
                ring.push([pe.vertices[0].x, pe.vertices[0].y]);
                for i in 0..count {
                    let v1 = pe.vertices[i];
                    let v2 = pe.vertices[(i + 1) % n];
                    let bulge = v1.z;
                    if bulge.abs() <= 1e-12 {
                        if !pe.is_closed || i + 1 < n {
                            ring.push([v2.x, v2.y]);
                        }
                    } else {
                        let sampled = sample_bulge_segment([v1.x, v1.y], [v2.x, v2.y], bulge, 12);
                        let skip_last = pe.is_closed && i + 1 == n;
                        let slen = sampled.len();
                        for (idx, sp) in sampled.into_iter().enumerate().skip(1) {
                            if skip_last && idx + 1 == slen {
                                continue;
                            }
                            ring.push(sp);
                        }
                    }
                }
                if ring.len() >= 3 {
                    rings.push(ring);
                }
            }
        }
        if !has_poly && !path.edges.is_empty() {
            let mut ring = Vec::new();
            for edge in &path.edges {
                match edge {
                    BoundaryEdge::Line(le) => {
                        if ring.is_empty() {
                            ring.push([le.start.x, le.start.y]);
                        }
                        ring.push([le.end.x, le.end.y]);
                    }
                    BoundaryEdge::CircularArc(ae) => {
                        let sweep = arc_sweep_radians(ae.start_angle, ae.end_angle);
                        let steps = 16usize;
                        for i in 0..=steps {
                            let a = ae.start_angle + sweep * (i as f64) / (steps as f64);
                            ring.push([ae.center.x + ae.radius * a.cos(), ae.center.y + ae.radius * a.sin()]);
                        }
                    }
                    _ => {}
                }
            }
            if ring.len() >= 3 {
                rings.push(ring);
            }
        }
    }
    rings
}
