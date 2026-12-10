use std::cmp::Ordering;
use std::collections::BinaryHeap;

use acadrust::{CadDocument, EntityType};
use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::float::overlay::FloatOverlay;
use serde::{Deserialize, Serialize};

use crate::cad::geometry::{
    azimuth_deg_2d, entity_plain_text, extract_polygon_from_entity, format_handle, parse_handle,
    point_in_polygon_2d,
};
use crate::cad::io::{collect_space_entities, SpaceSelector};
use crate::error::CadxError;
use crate::output::{round4, round_pt2};

pub type Ring2D = Vec<[f64; 2]>;
pub type Shape2D = Vec<Ring2D>;

pub fn ring_area_signed(ring: &[[f64; 2]]) -> f64 {
    let n = ring.len();
    if n < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    0.5 * sum
}

pub fn shape_net_area(shape: &[Ring2D]) -> f64 {
    if shape.is_empty() {
        return 0.0;
    }
    let outer = ring_area_signed(&shape[0]).abs();
    let holes: f64 = shape[1..].iter().map(|h| ring_area_signed(h).abs()).sum();
    (outer - holes).max(0.0)
}

pub fn shapes_net_area(shapes: &[Shape2D]) -> f64 {
    shapes.iter().map(|s| shape_net_area(s)).sum()
}

pub fn ensure_ccw(ring: &[[f64; 2]]) -> Ring2D {
    if ring_area_signed(ring) < 0.0 {
        ring.iter().copied().rev().collect()
    } else {
        ring.to_vec()
    }
}

pub fn boolean_difference(subj: &[Ring2D], clip: &[Ring2D]) -> Vec<Shape2D> {
    if subj.is_empty() {
        return Vec::new();
    }
    if clip.is_empty() {
        return subj.iter().map(|r| vec![ensure_ccw(r)]).collect();
    }
    let mut overlay = FloatOverlay::<[f64; 2], i64>::from_subj_and_clip(&subj.to_vec(), &clip.to_vec());
    overlay.overlay(OverlayRule::Difference, FillRule::EvenOdd)
}

pub fn boolean_intersection(subj: &[Ring2D], clip: &[Ring2D]) -> Vec<Shape2D> {
    if subj.is_empty() || clip.is_empty() {
        return Vec::new();
    }
    let mut overlay = FloatOverlay::<[f64; 2], i64>::from_subj_and_clip(&subj.to_vec(), &clip.to_vec());
    overlay.overlay(OverlayRule::Intersect, FillRule::EvenOdd)
}

pub fn boolean_difference_shapes(subj: &[Shape2D], clip: &[Ring2D]) -> Vec<Shape2D> {
    if subj.is_empty() {
        return Vec::new();
    }
    if clip.is_empty() {
        return subj.to_vec();
    }
    let mut overlay =
        FloatOverlay::<[f64; 2], i64>::from_subj_and_clip(&subj.to_vec(), &clip.to_vec());
    overlay.overlay(OverlayRule::Difference, FillRule::EvenOdd)
}

pub fn boolean_intersection_shapes(subj: &[Shape2D], clip: &[Ring2D]) -> Vec<Shape2D> {
    if subj.is_empty() || clip.is_empty() {
        return Vec::new();
    }
    let mut overlay =
        FloatOverlay::<[f64; 2], i64>::from_subj_and_clip(&subj.to_vec(), &clip.to_vec());
    overlay.overlay(OverlayRule::Intersect, FillRule::EvenOdd)
}

fn ring_bbox(ring: &[[f64; 2]]) -> ([f64; 2], [f64; 2]) {
    let mut min = [f64::INFINITY, f64::INFINITY];
    let mut max = [f64::NEG_INFINITY, f64::NEG_INFINITY];
    for p in ring {
        min[0] = min[0].min(p[0]);
        min[1] = min[1].min(p[1]);
        max[0] = max[0].max(p[0]);
        max[1] = max[1].max(p[1]);
    }
    (min, max)
}

fn halfplane_polygon(p1: [f64; 2], p2: [f64; 2], span: f64, keep_left: bool) -> Ring2D {
    let dx = p2[0] - p1[0];
    let dy = p2[1] - p1[1];
    let len = (dx * dx + dy * dy).sqrt().max(1e-12);
    let ux = dx / len;
    let uy = dy / len;
    // Left normal = (-uy, ux), Right normal = (uy, -ux)
    let (nx, ny) = if keep_left { (-uy, ux) } else { (uy, -ux) };
    let extent = span.max(10.0) * 20.0;
    let a = [p1[0] - ux * extent, p1[1] - uy * extent];
    let b = [p2[0] + ux * extent, p2[1] + uy * extent];
    let c = [b[0] + nx * extent, b[1] + ny * extent];
    let d = [a[0] + nx * extent, a[1] + ny * extent];
    ensure_ccw(&[a, b, c, d])
}

pub fn clip_shapes_by_halfplane(
    subj: &[Shape2D],
    p1: [f64; 2],
    p2: [f64; 2],
    span: f64,
    keep_left: bool,
) -> Vec<Shape2D> {
    let hp = halfplane_polygon(p1, p2, span, keep_left);
    boolean_intersection_shapes(subj, &[hp])
}

fn point_to_segment_dist_sq(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let mut x = a[0];
    let mut y = a[1];
    let mut dx = b[0] - x;
    let mut dy = b[1] - y;
    if dx != 0.0 || dy != 0.0 {
        let t = ((p[0] - x) * dx + (p[1] - y) * dy) / (dx * dx + dy * dy);
        if t > 1.0 {
            x = b[0];
            y = b[1];
        } else if t > 0.0 {
            x += dx * t;
            y += dy * t;
        }
    }
    dx = p[0] - x;
    dy = p[1] - y;
    dx * dx + dy * dy
}

fn point_to_rings_signed_dist(p: [f64; 2], rings: &[Ring2D]) -> f64 {
    if rings.is_empty() {
        return 0.0;
    }
    let mut inside = point_in_polygon_2d(p, &rings[0]);
    if inside {
        for hole in &rings[1..] {
            if point_in_polygon_2d(p, hole) {
                inside = false;
                break;
            }
        }
    }
    let mut min_d2 = f64::INFINITY;
    for ring in rings {
        let n = ring.len();
        for i in 0..n {
            let d2 = point_to_segment_dist_sq(p, ring[i], ring[(i + 1) % n]);
            if d2 < min_d2 {
                min_d2 = d2;
            }
        }
    }
    let d = min_d2.sqrt();
    if inside { d } else { -d }
}

#[derive(Clone, Copy)]
struct Cell {
    cx: f64,
    cy: f64,
    half: f64,
    dist: f64,
    max_dist: f64,
}

impl PartialEq for Cell {
    fn eq(&self, other: &Self) -> bool {
        self.max_dist == other.max_dist
    }
}
impl Eq for Cell {}
impl PartialOrd for Cell {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Cell {
    fn cmp(&self, other: &Self) -> Ordering {
        self.max_dist.total_cmp(&other.max_dist)
    }
}

fn make_cell(cx: f64, cy: f64, half: f64, rings: &[Ring2D]) -> Cell {
    let dist = point_to_rings_signed_dist([cx, cy], rings);
    Cell {
        cx,
        cy,
        half,
        dist,
        max_dist: dist + half * std::f64::consts::SQRT_2,
    }
}

/// Find the deepest interior point (pole of inaccessibility) inside `rings[0]` outside holes `rings[1..]`.
pub fn pole_of_inaccessibility(rings: &[Ring2D], precision: f64) -> [f64; 2] {
    if rings.is_empty() || rings[0].is_empty() {
        return [0.0, 0.0];
    }
    let (min, max) = ring_bbox(&rings[0]);
    let width = max[0] - min[0];
    let height = max[1] - min[1];
    let cell_size = width.min(height);
    if cell_size <= 1e-12 {
        return [min[0], min[1]];
    }
    let prec = precision.max(cell_size * 1e-4).max(1e-6);
    let h = cell_size / 2.0;

    let mut heap = BinaryHeap::new();
    let mut x = min[0];
    while x < max[0] {
        let mut y = min[1];
        while y < max[1] {
            heap.push(make_cell(x + h, y + h, h, rings));
            y += cell_size;
        }
        x += cell_size;
    }

    // Seed with bbox center
    let mut best = make_cell(min[0] + width * 0.5, min[1] + height * 0.5, 0.0, rings);
    // Also seed with centroid of outer ring
    let n = rings[0].len() as f64;
    let cx = rings[0].iter().map(|p| p[0]).sum::<f64>() / n;
    let cy = rings[0].iter().map(|p| p[1]).sum::<f64>() / n;
    let centroid_cell = make_cell(cx, cy, 0.0, rings);
    if centroid_cell.dist > best.dist {
        best = centroid_cell;
    }

    let mut iters = 0usize;
    while let Some(cell) = heap.pop() {
        if cell.dist > best.dist {
            best = cell;
        }
        if cell.max_dist - best.dist <= prec || iters > 4000 {
            continue;
        }
        iters += 1;
        let nh = cell.half / 2.0;
        heap.push(make_cell(cell.cx - nh, cell.cy - nh, nh, rings));
        heap.push(make_cell(cell.cx + nh, cell.cy - nh, nh, rings));
        heap.push(make_cell(cell.cx - nh, cell.cy + nh, nh, rings));
        heap.push(make_cell(cell.cx + nh, cell.cy + nh, nh, rings));
    }

    [best.cx, best.cy]
}

fn cardinal_from_azimuth(az: f64) -> &'static str {
    let a = ((az % 360.0) + 360.0) % 360.0;
    if !(22.5..337.5).contains(&a) {
        "N"
    } else if a < 67.5 {
        "NE"
    } else if a < 112.5 {
        "E"
    } else if a < 157.5 {
        "SE"
    } else if a < 202.5 {
        "S"
    } else if a < 247.5 {
        "SW"
    } else if a < 292.5 {
        "W"
    } else {
        "NW"
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ParcelEdge {
    pub index: usize,
    pub start: [f64; 2],
    pub end: [f64; 2],
    pub length: f64,
    pub azimuth_deg: f64,
    pub cardinal: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nearest_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nearest_label_distance: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ParcelAnalysis {
    pub boundary_handle: String,
    pub boundary_layer: String,
    pub vertices: Vec<[f64; 2]>,
    pub edges: Vec<ParcelEdge>,
    pub perimeter: f64,
    pub gross_area: f64,
    pub excluded_area: f64,
    pub net_area: f64,
    pub label_point: [f64; 2],
    #[serde(skip_serializing)]
    pub ccw_outer: Ring2D,
    #[serde(skip_serializing)]
    pub exclude_rings: Vec<Ring2D>,
    #[serde(skip_serializing)]
    pub net_shapes: Vec<Shape2D>,
}

pub fn resolve_parcel_boundary<'a>(
    doc: &'a CadDocument,
    space: &SpaceSelector,
    handle: Option<&str>,
    layer: Option<&str>,
) -> Result<&'a EntityType, CadxError> {
    if let Some(raw_h) = handle {
        let h = parse_handle(raw_h)?;
        let ent = doc.get_entity(h).ok_or_else(|| {
            CadxError::InvalidFilter(format!("boundary handle '{raw_h}' not found"))
        })?;
        if extract_polygon_from_entity(ent).is_none() {
            return Err(CadxError::InvalidOperation(format!(
                "entity '{raw_h}' is not a closed polygon/circle/hatch boundary"
            )));
        }
        return Ok(ent);
    }

    let entities = collect_space_entities(doc, space)?;
    let mut best: Option<(&EntityType, f64)> = None;
    for ent in entities {
        if let Some(target_l) = layer {
            if !ent.common().layer.eq_ignore_ascii_case(target_l) {
                continue;
            }
        }
        if let Some(poly) = extract_polygon_from_entity(ent) {
            let area = ring_area_signed(&poly).abs();
            if best.is_none_or(|(_, ba)| area > ba) {
                best = Some((ent, area));
            }
        }
    }
    best.map(|(e, _)| e).ok_or_else(|| {
        CadxError::InvalidOperation(
            "no closed polygon boundary found (specify handle or layer)".to_string(),
        )
    })
}

pub fn collect_exclusion_rings(
    doc: &CadDocument,
    space: &SpaceSelector,
    exclude_layers: &[String],
    exclude_handles: &[String],
    boundary_handle: &str,
) -> Result<Vec<Ring2D>, CadxError> {
    let mut rings = Vec::new();
    let entities = collect_space_entities(doc, space)?;
    for ent in entities {
        let h = format_handle(ent.common().handle);
        if h.eq_ignore_ascii_case(boundary_handle) {
            continue;
        }
        let layer_match = exclude_layers
            .iter()
            .any(|l| ent.common().layer.eq_ignore_ascii_case(l));
        let handle_match = exclude_handles.iter().any(|eh| {
            parse_handle(eh)
                .map(|ph| ph == ent.common().handle)
                .unwrap_or(false)
        });
        if layer_match || handle_match {
            if let Some(poly) = extract_polygon_from_entity(ent) {
                rings.push(ensure_ccw(&poly));
            }
        }
    }
    Ok(rings)
}

pub fn analyze_parcel(
    doc: &CadDocument,
    space: &SpaceSelector,
    boundary_handle: Option<&str>,
    boundary_layer: Option<&str>,
    exclude_layers: &[String],
    exclude_handles: &[String],
) -> Result<ParcelAnalysis, CadxError> {
    let boundary = resolve_parcel_boundary(doc, space, boundary_handle, boundary_layer)?;
    let bh = format_handle(boundary.common().handle);
    let bl = boundary.common().layer.clone();
    let raw_poly = extract_polygon_from_entity(boundary).ok_or_else(|| {
        CadxError::InvalidOperation("failed to extract polygon from boundary".to_string())
    })?;
    let ccw_outer = ensure_ccw(&raw_poly);
    let exclude_rings =
        collect_exclusion_rings(doc, space, exclude_layers, exclude_handles, &bh)?;

    // Gather text entities in space to match street/confrontante labels to edges
    let mut labels: Vec<(String, [f64; 2])> = Vec::new();
    for ent in collect_space_entities(doc, space)? {
        match ent {
            EntityType::Text(t) => {
                let txt = t.value.trim();
                if !txt.is_empty() {
                    labels.push((txt.to_string(), [t.insertion_point.x, t.insertion_point.y]));
                }
            }
            EntityType::MText(m) => {
                if let Some(clean) = entity_plain_text(ent) {
                    if !clean.is_empty() {
                        labels.push((clean, [m.insertion_point.x, m.insertion_point.y]));
                    }
                }
            }
            _ => {}
        }
    }

    let n = ccw_outer.len();
    let mut edges = Vec::with_capacity(n);
    let mut perimeter = 0.0;
    for i in 0..n {
        let a = ccw_outer[i];
        let b = ccw_outer[(i + 1) % n];
        let len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
        perimeter += len;
        let az = azimuth_deg_2d(a, b);
        let mut nearest_label = None;
        let mut nearest_dist = None;
        for (txt, pt) in &labels {
            let d = point_to_segment_dist_sq(*pt, a, b).sqrt();
            if nearest_dist.is_none_or(|nd| d < nd) {
                nearest_dist = Some(d);
                nearest_label = Some(txt.clone());
            }
        }
        edges.push(ParcelEdge {
            index: i,
            start: round_pt2(a),
            end: round_pt2(b),
            length: round4(len),
            azimuth_deg: round4(az),
            cardinal: cardinal_from_azimuth(az),
            nearest_label,
            nearest_label_distance: nearest_dist.map(round4),
        });
    }

    let (gross_area, net_shapes, net_area, excluded_area, label_pt) =
        measure_ring_with_exclusions(&ccw_outer, &exclude_rings, perimeter);

    Ok(ParcelAnalysis {
        boundary_handle: bh,
        boundary_layer: bl,
        vertices: ccw_outer.iter().copied().map(round_pt2).collect(),
        edges,
        perimeter: round4(perimeter),
        gross_area: round4(gross_area),
        excluded_area: round4(excluded_area),
        net_area: round4(net_area),
        label_point: round_pt2(label_pt),
        ccw_outer,
        exclude_rings,
        net_shapes,
    })
}

/// Measure gross, excluded, and net areas plus interior label point for a CCW outer ring minus exclusion rings.
pub fn measure_ring_with_exclusions(
    ccw_outer: &[[f64; 2]],
    exclude_rings: &[Ring2D],
    perimeter_hint: f64,
) -> (f64, Vec<Shape2D>, f64, f64, [f64; 2]) {
    let gross_area = ring_area_signed(ccw_outer).abs();
    let net_shapes = boolean_difference(std::slice::from_ref(&ccw_outer.to_vec()), exclude_rings);
    let net_area = shapes_net_area(&net_shapes);
    let excluded_area = (gross_area - net_area).max(0.0);

    let best_shape = net_shapes
        .iter()
        .max_by(|a, b| shape_net_area(a).total_cmp(&shape_net_area(b)));
    let label_pt = match best_shape {
        Some(sh) => pole_of_inaccessibility(sh, (perimeter_hint / 2000.0).max(1e-3)),
        None => pole_of_inaccessibility(
            std::slice::from_ref(&ccw_outer.to_vec()),
            (perimeter_hint / 2000.0).max(1e-3),
        ),
    };
    (gross_area, net_shapes, net_area, excluded_area, label_pt)
}

/// Compute closed 2D ring perimeter.
pub fn ring_perimeter(ring: &[[f64; 2]]) -> f64 {
    if ring.len() < 2 {
        return 0.0;
    }
    let mut p = 0.0;
    for i in 0..ring.len() {
        let a = ring[i];
        let b = ring[(i + 1) % ring.len()];
        p += (b[0] - a[0]).hypot(b[1] - a[1]);
    }
    p
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitMode {
    #[default]
    FrontageAndArea,
    Parallel,
}

#[derive(Debug, Clone)]
pub struct LotSplitOutput {
    pub name: String,
    pub outer_ring: Ring2D,
    pub net_shapes: Vec<Shape2D>,
    pub gross_area: f64,
    pub excluded_area: f64,
    pub net_area: f64,
    pub net_pct: f64,
    pub frontage_length: f64,
    pub frontage_pct: f64,
    pub area_error_pct: f64,
    pub label_point: [f64; 2],
}

#[derive(Debug, Clone)]
pub struct SplitResult {
    pub lots: Vec<LotSplitOutput>,
    pub dividers: Vec<([f64; 2], [f64; 2])>,
    pub frontage_edges_used: Vec<usize>,
    pub total_frontage_length: f64,
}

/// Resolve frontage edge indices from explicit list or selector (`"Carlos Chagas"`, `"top"`, `"north"`, etc.).
pub fn resolve_frontage_edges(
    analysis: &ParcelAnalysis,
    frontage_edges: &[usize],
    frontage_selector: Option<&str>,
) -> Result<Vec<usize>, CadxError> {
    let n = analysis.edges.len();
    if !frontage_edges.is_empty() {
        for &idx in frontage_edges {
            if idx >= n {
                return Err(CadxError::InvalidOperation(format!(
                    "frontage edge index {idx} out of bounds (0..{n})"
                )));
            }
        }
        return Ok(frontage_edges.to_vec());
    }

    let Some(sel) = frontage_selector else {
        // Default: longest edge
        let best = analysis
            .edges
            .iter()
            .max_by(|a, b| a.length.total_cmp(&b.length))
            .map(|e| e.index)
            .unwrap_or(0);
        return Ok(vec![best]);
    };

    let s = sel.trim().to_ascii_lowercase();
    match s.as_str() {
        "top" | "north" | "norte" | "superior" => {
            let best = analysis
                .edges
                .iter()
                .max_by(|a, b| {
                    let ya = 0.5 * (a.start[1] + a.end[1]);
                    let yb = 0.5 * (b.start[1] + b.end[1]);
                    ya.total_cmp(&yb)
                })
                .map(|e| e.index)
                .unwrap_or(0);
            return Ok(vec![best]);
        }
        "bottom" | "south" | "sul" | "inferior" => {
            let best = analysis
                .edges
                .iter()
                .min_by(|a, b| {
                    let ya = 0.5 * (a.start[1] + a.end[1]);
                    let yb = 0.5 * (b.start[1] + b.end[1]);
                    ya.total_cmp(&yb)
                })
                .map(|e| e.index)
                .unwrap_or(0);
            return Ok(vec![best]);
        }
        "right" | "east" | "leste" | "direita" => {
            let best = analysis
                .edges
                .iter()
                .max_by(|a, b| {
                    let xa = 0.5 * (a.start[0] + a.end[0]);
                    let xb = 0.5 * (b.start[0] + b.end[0]);
                    xa.total_cmp(&xb)
                })
                .map(|e| e.index)
                .unwrap_or(0);
            return Ok(vec![best]);
        }
        "left" | "west" | "oeste" | "esquerda" => {
            let best = analysis
                .edges
                .iter()
                .min_by(|a, b| {
                    let xa = 0.5 * (a.start[0] + a.end[0]);
                    let xb = 0.5 * (b.start[0] + b.end[0]);
                    xa.total_cmp(&xb)
                })
                .map(|e| e.index)
                .unwrap_or(0);
            return Ok(vec![best]);
        }
        _ => {}
    }

    // Match nearest_label substring
    let matched = analysis
        .edges
        .iter()
        .filter(|e| {
            e.nearest_label
                .as_deref()
                .is_some_and(|lbl| lbl.to_ascii_lowercase().contains(&s))
        })
        .min_by(|a, b| {
            let da = a.nearest_label_distance.unwrap_or(f64::INFINITY);
            let db = b.nearest_label_distance.unwrap_or(f64::INFINITY);
            da.total_cmp(&db)
        })
        .map(|e| e.index)
        .ok_or_else(|| {
            CadxError::InvalidOperation(format!(
                "frontage_selector '{sel}' did not match any edge label or cardinal direction"
            ))
        })?;

    Ok(vec![matched])
}

fn point_along_polyline(pts: &[[f64; 2]], fraction: f64) -> ([f64; 2], f64) {
    let mut total = 0.0;
    let mut segs = Vec::with_capacity(pts.len().saturating_sub(1));
    for w in pts.windows(2) {
        let l = ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt();
        segs.push(l);
        total += l;
    }
    if total <= 1e-12 || pts.is_empty() {
        return (pts.first().copied().unwrap_or([0.0, 0.0]), 0.0);
    }
    let target = fraction.clamp(0.0, 1.0) * total;
    let mut acc = 0.0;
    for (i, &l) in segs.iter().enumerate() {
        if acc + l >= target || i + 1 == segs.len() {
            let t = if l <= 1e-12 {
                0.0
            } else {
                ((target - acc) / l).clamp(0.0, 1.0)
            };
            let a = pts[i];
            let b = pts[i + 1];
            return ([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t], total);
        }
        acc += l;
    }
    (*pts.last().unwrap(), total)
}

fn build_frontage_and_rear_chains(
    ccw: &[[f64; 2]],
    front_edges: &[usize],
) -> Result<(Ring2D, Ring2D), CadxError> {
    let n = ccw.len();
    if n < 3 || front_edges.is_empty() {
        return Err(CadxError::InvalidOperation(
            "parcel requires at least 3 vertices and 1 frontage edge".to_string(),
        ));
    }

    // Order contiguous frontage edges along CCW traversal.
    // Find an edge whose previous edge (mod n) is NOT in front_edges => start of chain.
    let start_edge = front_edges
        .iter()
        .copied()
        .find(|&e| !front_edges.contains(&((e + n - 1) % n)))
        .unwrap_or(front_edges[0]);

    let mut ordered_edges = vec![start_edge];
    loop {
        let next_e = (*ordered_edges.last().unwrap() + 1) % n;
        if front_edges.contains(&next_e) && !ordered_edges.contains(&next_e) {
            ordered_edges.push(next_e);
        } else {
            break;
        }
    }

    let mut front_pts = Vec::with_capacity(ordered_edges.len() + 1);
    front_pts.push(ccw[ordered_edges[0]]);
    for &e in &ordered_edges {
        front_pts.push(ccw[(e + 1) % n]);
    }

    let end_vertex_idx = (*ordered_edges.last().unwrap() + 1) % n;
    let start_vertex_idx = ordered_edges[0];
    let mut rear_pts = Vec::new();
    let mut idx = end_vertex_idx;
    rear_pts.push(ccw[idx]);
    while idx != start_vertex_idx {
        idx = (idx + 1) % n;
        rear_pts.push(ccw[idx]);
    }

    Ok((front_pts, rear_pts))
}

/// Subdivide a parcel into N lots by exact frontage + net-area bisection (or parallel cut).
#[allow(clippy::too_many_arguments)]
pub fn split_parcel(
    analysis: &ParcelAnalysis,
    frontage_edges: &[usize],
    ratios: &[f64],
    flip: bool,
    mode: SplitMode,
    lot_names: &[String],
) -> Result<SplitResult, CadxError> {
    if ratios.len() < 2 {
        return Err(CadxError::InvalidOperation(
            "split requires at least 2 ratios".to_string(),
        ));
    }
    if ratios.iter().any(|r| !r.is_finite() || *r <= 0.0) {
        return Err(CadxError::InvalidOperation(
            "all split ratios must be positive finite numbers".to_string(),
        ));
    }
    let sum_r: f64 = ratios.iter().sum();
    let mut norm_ratios: Vec<f64> = ratios.iter().map(|r| r / sum_r).collect();
    if flip {
        norm_ratios.reverse();
    }

    let (front_pts, rear_pts) = build_frontage_and_rear_chains(&analysis.ccw_outer, frontage_edges)?;
    let (_, total_frontage) = point_along_polyline(&front_pts, 0.0);

    let (min_b, max_b) = ring_bbox(&analysis.ccw_outer);
    let span = (max_b[0] - min_b[0]).hypot(max_b[1] - min_b[1]);
    let gross_shapes = vec![vec![analysis.ccw_outer.clone()]];
    let net_shapes = if analysis.net_shapes.is_empty() {
        gross_shapes.clone()
    } else {
        analysis.net_shapes.clone()
    };
    let total_net_area = shapes_net_area(&net_shapes);
    if total_net_area <= 1e-9 {
        return Err(CadxError::InvalidOperation(
            "parcel net usable area is zero after exclusions".to_string(),
        ));
    }

    let mut dividers: Vec<([f64; 2], [f64; 2])> = Vec::new();
    let mut prev_gross: Vec<Shape2D> = gross_shapes.clone();
    let mut prev_net: Vec<Shape2D> = net_shapes.clone();
    let mut cum_ratio = 0.0;
    let mut lots = Vec::with_capacity(norm_ratios.len());

    // Frontage unit direction for parallel mode
    let fp0 = front_pts[0];
    let fp1 = *front_pts.last().unwrap();
    let fdx = fp1[0] - fp0[0];
    let fdy = fp1[1] - fp0[1];
    let flen = fdx.hypot(fdy).max(1e-12);
    let fux = fdx / flen;
    let fuy = fdy / flen;

    for (idx, &ratio) in norm_ratios.iter().enumerate() {
        let orig_idx = if flip {
            norm_ratios.len() - 1 - idx
        } else {
            idx
        };
        let name = lot_names
            .get(orig_idx)
            .cloned()
            .unwrap_or_else(|| format!("Lote {}", orig_idx + 1));

        if idx + 1 == norm_ratios.len() {
            // Final remainder lot
            let gross_area = shapes_net_area(&prev_gross);
            let net_area = shapes_net_area(&prev_net);
            let excluded_area = (gross_area - net_area).max(0.0);
            let outer_ring = prev_gross
                .iter()
                .max_by(|a, b| shape_net_area(a).total_cmp(&shape_net_area(b)))
                .and_then(|s| s.first().cloned())
                .unwrap_or_default();
            let best_net = prev_net
                .iter()
                .max_by(|a, b| shape_net_area(a).total_cmp(&shape_net_area(b)))
                .cloned()
                .unwrap_or_else(|| vec![outer_ring.clone()]);
            let label_pt = pole_of_inaccessibility(&best_net, (span / 1500.0).max(1e-3));
            let f_len = match mode {
                SplitMode::FrontageAndArea => total_frontage * ratio,
                SplitMode::Parallel => total_frontage * ratio,
            };
            let net_pct = (net_area / total_net_area) * 100.0;
            let f_pct = if total_frontage > 0.0 {
                (f_len / total_frontage) * 100.0
            } else {
                0.0
            };
            let err_pct = (net_pct - ratio * 100.0).abs();

            lots.push(LotSplitOutput {
                name,
                outer_ring: outer_ring.into_iter().map(round_pt2).collect(),
                net_shapes: prev_net.clone(),
                gross_area: round4(gross_area),
                excluded_area: round4(excluded_area),
                net_area: round4(net_area),
                net_pct: round4(net_pct),
                frontage_length: round4(f_len),
                frontage_pct: round4(f_pct),
                area_error_pct: round4(err_pct),
                label_point: round_pt2(label_pt),
            });
            break;
        }

        cum_ratio += ratio;
        let target_cum_area = cum_ratio * total_net_area;

        let (cut_p1, cut_p2, lot_gross_shapes, lot_net_shapes, rem_gross, rem_net) = match mode {
            SplitMode::FrontageAndArea => {
                let (f_pt, _) = point_along_polyline(&front_pts, cum_ratio);
                let mut lo = 1e-5_f64;
                let mut hi = 1.0 - 1e-5_f64;
                let mut best_t = 0.5;
                for _ in 0..64 {
                    let mid = 0.5 * (lo + hi);
                    let (b_pt, _) = point_along_polyline(&rear_pts, mid);
                    let left_net = clip_shapes_by_halfplane(&net_shapes, f_pt, b_pt, span, true);
                    let a = shapes_net_area(&left_net);
                    best_t = mid;
                    if (a - target_cum_area).abs() <= total_net_area * 1e-9 {
                        break;
                    }
                    // Left area decreases monotonically as t moves from 0 (end) to 1 (start).
                    if a > target_cum_area {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                let (b_pt, _) = point_along_polyline(&rear_pts, best_t);
                let lot_g = clip_shapes_by_halfplane(&prev_gross, f_pt, b_pt, span, true);
                let lot_n = clip_shapes_by_halfplane(&prev_net, f_pt, b_pt, span, true);
                let rem_g = clip_shapes_by_halfplane(&prev_gross, f_pt, b_pt, span, false);
                let rem_n = clip_shapes_by_halfplane(&prev_net, f_pt, b_pt, span, false);
                (f_pt, b_pt, lot_g, lot_n, rem_g, rem_n)
            }
            SplitMode::Parallel => {
                // Cut parallel to frontage vector (fux, fuy) along normal (-fuy, fux)
                let nx = -fuy;
                let ny = fux;
                let mut min_proj = f64::INFINITY;
                let mut max_proj = f64::NEG_INFINITY;
                for p in &analysis.ccw_outer {
                    let d = (p[0] - fp0[0]) * nx + (p[1] - fp0[1]) * ny;
                    min_proj = min_proj.min(d);
                    max_proj = max_proj.max(d);
                }
                let mut lo = min_proj;
                let mut hi = max_proj;
                let mut best_d = 0.5 * (lo + hi);
                for _ in 0..64 {
                    let mid = 0.5 * (lo + hi);
                    let p1 = [fp0[0] + nx * mid, fp0[1] + ny * mid];
                    let p2 = [p1[0] + fux * span, p1[1] + fuy * span];
                    // Keep right of (p1 -> p2) which is below `mid` (closer to frontage)
                    let left_net = clip_shapes_by_halfplane(&net_shapes, p1, p2, span, false);
                    let a = shapes_net_area(&left_net);
                    best_d = mid;
                    if (a - target_cum_area).abs() <= total_net_area * 1e-9 {
                        break;
                    }
                    if a < target_cum_area {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                let p1 = [fp0[0] + nx * best_d, fp0[1] + ny * best_d];
                let p2 = [p1[0] + fux * span, p1[1] + fuy * span];
                let lot_g = clip_shapes_by_halfplane(&prev_gross, p1, p2, span, false);
                let lot_n = clip_shapes_by_halfplane(&prev_net, p1, p2, span, false);
                let rem_g = clip_shapes_by_halfplane(&prev_gross, p1, p2, span, true);
                let rem_n = clip_shapes_by_halfplane(&prev_net, p1, p2, span, true);
                (p1, p2, lot_g, lot_n, rem_g, rem_n)
            }
        };

        dividers.push((round_pt2(cut_p1), round_pt2(cut_p2)));
        prev_gross = rem_gross;
        prev_net = rem_net;

        let gross_area = shapes_net_area(&lot_gross_shapes);
        let net_area = shapes_net_area(&lot_net_shapes);
        let excluded_area = (gross_area - net_area).max(0.0);
        let outer_ring = lot_gross_shapes
            .iter()
            .max_by(|a, b| shape_net_area(a).total_cmp(&shape_net_area(b)))
            .and_then(|s| s.first().cloned())
            .unwrap_or_default();
        let best_net = lot_net_shapes
            .iter()
            .max_by(|a, b| shape_net_area(a).total_cmp(&shape_net_area(b)))
            .cloned()
            .unwrap_or_else(|| vec![outer_ring.clone()]);
        let label_pt = pole_of_inaccessibility(&best_net, (span / 1500.0).max(1e-3));
        let f_len = total_frontage * ratio;
        let net_pct = (net_area / total_net_area) * 100.0;
        let f_pct = if total_frontage > 0.0 {
            (f_len / total_frontage) * 100.0
        } else {
            0.0
        };
        let err_pct = (net_pct - ratio * 100.0).abs();

        lots.push(LotSplitOutput {
            name,
            outer_ring: outer_ring.into_iter().map(round_pt2).collect(),
            net_shapes: lot_net_shapes,
            gross_area: round4(gross_area),
            excluded_area: round4(excluded_area),
            net_area: round4(net_area),
            net_pct: round4(net_pct),
            frontage_length: round4(f_len),
            frontage_pct: round4(f_pct),
            area_error_pct: round4(err_pct),
            label_point: round_pt2(label_pt),
        });
    }

    if flip {
        lots.reverse();
    }

    Ok(SplitResult {
        lots,
        dividers,
        frontage_edges_used: frontage_edges.to_vec(),
        total_frontage_length: round4(total_frontage),
    })
}
