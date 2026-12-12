use std::collections::{BTreeMap, HashSet};
use std::f64::consts::PI;

use acadrust::types::Vector3;
use acadrust::{CadDocument, Entity, EntityType};
use serde_json::{json, Map, Value};

use crate::cad::arch::extract_hatch_rings;
use crate::cad::geometry::{
    arc_sweep_radians, block_unit_scale, effective_entity_layer, entity_bounds, format_handle,
    insert_instance_offsets, is_entity_visible, matches_filter, point_in_polygon_2d,
    sample_bulge_segment, sample_spline_points, wipeout_world_polygon_2d, Bounds3D, EntityFilter,
    RegionFilter,
};
use crate::cad::io::{collect_space_entities, SpaceSelector};
use crate::cad::parcel::{ensure_ccw, ring_area_signed, ring_perimeter};
use crate::cad::text::{expand_cad_control_codes, strip_mtext_formatting};
use crate::commands::format_color;
use crate::error::CadxError;
use crate::output::round4;

const MAX_GEOJSON_BLOCK_DEPTH: usize = 6;

#[derive(Debug, Clone)]
pub struct GeoJsonOptions {
    pub space: SpaceSelector,
    pub filter: EntityFilter,
    pub region: Option<RegionFilter>,
    pub include_hidden: bool,
    pub expand_blocks: bool,
    pub include_text: bool,
    pub curve_segments: usize,
}

impl Default for GeoJsonOptions {
    fn default() -> Self {
        Self {
            space: SpaceSelector::Model,
            filter: EntityFilter::default(),
            region: None,
            include_hidden: false,
            expand_blocks: true,
            include_text: true,
            curve_segments: 32,
        }
    }
}

#[derive(Debug, Clone)]
pub struct GeoJsonExport {
    pub feature_collection: Value,
    pub feature_count: usize,
    pub bounds: Option<Bounds3D>,
    pub geometry_counts: BTreeMap<String, usize>,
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
        base: Vector3,
        pos: Vector3,
        sx: f64,
        sy: f64,
        rot: f64,
    ) -> Self {
        let (sin_r, cos_r) = rot.sin_cos();
        let a = sx * cos_r;
        let b = sx * sin_r;
        let c = -sy * sin_r;
        let d = sy * cos_r;
        let tx = pos.x - (a * base.x + c * base.y);
        let ty = pos.y - (b * base.x + d * base.y);
        Self { a, b, c, d, tx, ty }
    }
}

/// Export filtered entities of `doc` into an RFC 7946 GeoJSON `FeatureCollection`.
pub fn export_geojson(doc: &CadDocument, opts: &GeoJsonOptions) -> Result<GeoJsonExport, CadxError> {
    opts.filter.validate()?;
    if let Some(ref r) = opts.region {
        r.validate()?;
    }

    let space_entities = collect_space_entities(doc, &opts.space)?;
    let mut features = Vec::new();
    let mut geometry_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut bounds: Option<Bounds3D> = None;
    let mut visited = HashSet::new();
    let curve_segs = opts.curve_segments.clamp(8, 256);

    for ent in space_entities {
        if !opts.include_hidden && !is_entity_visible(doc, ent, None) {
            continue;
        }
        if !matches_filter(doc, ent, &opts.filter) {
            continue;
        }
        if matches!(ent, EntityType::Viewport(v) if v.id == 1) {
            continue;
        }
        if let Some(ref reg) = opts.region {
            match entity_bounds(doc, ent) {
                Some(b) if reg.matches(&b) => {}
                _ => continue,
            }
        }
        collect_entity_features(
            doc,
            ent,
            &Mat2D::identity(),
            None,
            None,
            None,
            opts,
            curve_segs,
            0,
            &mut visited,
            &mut features,
            &mut geometry_counts,
            &mut bounds,
        );
    }

    let feature_count = features.len();
    let mut root = Map::new();
    root.insert("type".to_string(), json!("FeatureCollection"));
    if let Some(b) = bounds {
        root.insert(
            "bbox".to_string(),
            json!([
                round4(b.min[0]),
                round4(b.min[1]),
                round4(b.max[0]),
                round4(b.max[1])
            ]),
        );
    }
    root.insert("features".to_string(), Value::Array(features));

    Ok(GeoJsonExport {
        feature_collection: Value::Object(root),
        feature_count,
        bounds,
        geometry_counts,
    })
}

fn close_ring(pts: &[[f64; 2]]) -> Option<Vec<[f64; 2]>> {
    if pts.len() < 3 {
        return None;
    }
    let mut out: Vec<[f64; 2]> = pts.to_vec();
    let first = out[0];
    let last = *out.last().unwrap();
    let gap = ((last[0] - first[0]).powi(2) + (last[1] - first[1]).powi(2)).sqrt();
    if gap > 1e-9 {
        out.push(first);
    }
    if out.len() >= 4 {
        Some(out)
    } else {
        None
    }
}

fn polyline_length(pts: &[[f64; 2]]) -> f64 {
    pts.windows(2)
        .map(|w| ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt())
        .sum()
}

fn json_pt(p: [f64; 2]) -> Value {
    json!([round4(p[0]), round4(p[1])])
}

fn json_ring(ring: &[[f64; 2]]) -> Value {
    Value::Array(ring.iter().map(|&p| json_pt(p)).collect())
}

fn update_bounds_pts(bounds: &mut Option<Bounds3D>, pts: &[[f64; 2]]) {
    for p in pts {
        if p[0].is_finite() && p[1].is_finite() {
            match bounds {
                Some(b) => b.expand_point([p[0], p[1], 0.0]),
                None => *bounds = Some(Bounds3D::from_point([p[0], p[1], 0.0])),
            }
        }
    }
}

fn base_properties(
    entity: &EntityType,
    parent_layer: Option<&str>,
    block_name: Option<&str>,
    attribs: Option<&BTreeMap<String, String>>,
) -> Map<String, Value> {
    let mut props = Map::new();
    props.insert(
        "handle".to_string(),
        json!(format_handle(entity.common().handle)),
    );
    props.insert("entity_type".to_string(), json!(entity.entity_type()));
    props.insert(
        "layer".to_string(),
        json!(effective_entity_layer(entity, parent_layer)),
    );
    props.insert(
        "color".to_string(),
        json!(format_color(&entity.common().color)),
    );
    if let Some(bn) = block_name {
        props.insert("block_name".to_string(), json!(bn));
    }
    if let Some(attrs) = attribs {
        if !attrs.is_empty() {
            props.insert("attribs".to_string(), json!(attrs));
        }
    }
    props
}

fn push_feature(
    geom_type: &'static str,
    coordinates: Value,
    props: Map<String, Value>,
    features: &mut Vec<Value>,
    geometry_counts: &mut BTreeMap<String, usize>,
) {
    *geometry_counts.entry(geom_type.to_string()).or_default() += 1;
    features.push(json!({
        "type": "Feature",
        "geometry": {
            "type": geom_type,
            "coordinates": coordinates
        },
        "properties": Value::Object(props)
    }));
}

#[allow(clippy::too_many_arguments)]
fn collect_entity_features(
    doc: &CadDocument,
    entity: &EntityType,
    xform: &Mat2D,
    parent_layer: Option<&str>,
    block_name: Option<&str>,
    block_attribs: Option<&BTreeMap<String, String>>,
    opts: &GeoJsonOptions,
    curve_segs: usize,
    depth: usize,
    visited: &mut HashSet<String>,
    features: &mut Vec<Value>,
    geometry_counts: &mut BTreeMap<String, usize>,
    bounds: &mut Option<Bounds3D>,
) {
    if !opts.include_hidden && !is_entity_visible(doc, entity, parent_layer) {
        return;
    }

    let mut props = base_properties(entity, parent_layer, block_name, block_attribs);

    match entity {
        EntityType::Point(pt) => {
            let p = xform.apply(pt.location.x, pt.location.y);
            update_bounds_pts(bounds, &[p]);
            push_feature("Point", json_pt(p), props, features, geometry_counts);
        }
        EntityType::Text(t) if opts.include_text => {
            let clean = expand_cad_control_codes(&t.value);
            if clean.trim().is_empty() {
                return;
            }
            let p = xform.apply(t.insertion_point.x, t.insertion_point.y);
            update_bounds_pts(bounds, &[p]);
            props.insert("text".to_string(), json!(clean));
            props.insert("height".to_string(), json!(round4(t.height)));
            props.insert(
                "rotation_deg".to_string(),
                json!(round4(t.rotation.to_degrees())),
            );
            push_feature("Point", json_pt(p), props, features, geometry_counts);
        }
        EntityType::MText(m) if opts.include_text => {
            let clean = strip_mtext_formatting(&m.value);
            if clean.trim().is_empty() {
                return;
            }
            let p = xform.apply(m.insertion_point.x, m.insertion_point.y);
            update_bounds_pts(bounds, &[p]);
            props.insert("text".to_string(), json!(clean));
            props.insert("height".to_string(), json!(round4(m.height)));
            props.insert(
                "rotation_deg".to_string(),
                json!(round4(m.rotation.to_degrees())),
            );
            push_feature("Point", json_pt(p), props, features, geometry_counts);
        }
        EntityType::Line(line) => {
            let p1 = xform.apply(line.start.x, line.start.y);
            let p2 = xform.apply(line.end.x, line.end.y);
            let pts = [p1, p2];
            update_bounds_pts(bounds, &pts);
            props.insert("length".to_string(), json!(round4(polyline_length(&pts))));
            push_feature(
                "LineString",
                Value::Array(pts.iter().map(|&p| json_pt(p)).collect()),
                props,
                features,
                geometry_counts,
            );
        }
        EntityType::Arc(arc) => {
            let sweep = arc_sweep_radians(arc.start_angle, arc.end_angle);
            let steps = ((sweep / (2.0 * PI)) * (curve_segs as f64))
                .ceil()
                .clamp(6.0, curve_segs as f64) as usize;
            let pts: Vec<[f64; 2]> = (0..=steps)
                .map(|i| {
                    let a = arc.start_angle + sweep * (i as f64) / (steps as f64);
                    xform.apply(
                        arc.center.x + arc.radius * a.cos(),
                        arc.center.y + arc.radius * a.sin(),
                    )
                })
                .collect();
            update_bounds_pts(bounds, &pts);
            props.insert("length".to_string(), json!(round4(polyline_length(&pts))));
            push_feature(
                "LineString",
                Value::Array(pts.iter().map(|&p| json_pt(p)).collect()),
                props,
                features,
                geometry_counts,
            );
        }
        EntityType::Spline(spline) => {
            let raw = sample_spline_points(spline, 12);
            if raw.len() < 2 {
                return;
            }
            let pts: Vec<[f64; 2]> = raw.iter().map(|p| xform.apply(p.x, p.y)).collect();
            update_bounds_pts(bounds, &pts);
            props.insert("length".to_string(), json!(round4(polyline_length(&pts))));
            push_feature(
                "LineString",
                Value::Array(pts.iter().map(|&p| json_pt(p)).collect()),
                props,
                features,
                geometry_counts,
            );
        }
        EntityType::Circle(c) => {
            let pts: Vec<[f64; 2]> = (0..curve_segs)
                .map(|i| {
                    let a = 2.0 * PI * (i as f64) / (curve_segs as f64);
                    xform.apply(c.center.x + c.radius * a.cos(), c.center.y + c.radius * a.sin())
                })
                .collect();
            if let Some(ring) = close_ring(&pts) {
                let ccw = ensure_ccw(&ring[..ring.len() - 1]);
                let closed = close_ring(&ccw).unwrap_or(ring);
                update_bounds_pts(bounds, &closed);
                props.insert("radius".to_string(), json!(round4(c.radius)));
                props.insert(
                    "area".to_string(),
                    json!(round4(ring_area_signed(&closed[..closed.len() - 1]).abs())),
                );
                props.insert(
                    "perimeter".to_string(),
                    json!(round4(ring_perimeter(&closed[..closed.len() - 1]))),
                );
                push_feature(
                    "Polygon",
                    Value::Array(vec![json_ring(&closed)]),
                    props,
                    features,
                    geometry_counts,
                );
            }
        }
        EntityType::Ellipse(e) => {
            let maj = [e.major_axis.x, e.major_axis.y];
            let maj_len = maj[0].hypot(maj[1]);
            if maj_len <= 1e-12 {
                return;
            }
            let min_len = maj_len * e.minor_axis_ratio.abs();
            let ux = maj[0] / maj_len;
            let uy = maj[1] / maj_len;
            let vx = -uy;
            let vy = ux;
            let sweep = if e.is_full() {
                2.0 * PI
            } else {
                arc_sweep_radians(e.start_parameter, e.end_parameter)
            };
            let is_closed = sweep >= 2.0 * PI - 1e-4;
            let steps = ((sweep / (2.0 * PI)) * (curve_segs as f64))
                .ceil()
                .clamp(8.0, curve_segs as f64) as usize;
            let limit = if is_closed { steps } else { steps + 1 };
            let pts: Vec<[f64; 2]> = (0..limit)
                .map(|i| {
                    let t = e.start_parameter + sweep * (i as f64) / (steps as f64);
                    let ca = maj_len * t.cos();
                    let sa = min_len * t.sin();
                    xform.apply(e.center.x + ca * ux + sa * vx, e.center.y + ca * uy + sa * vy)
                })
                .collect();
            if is_closed {
                if let Some(ring) = close_ring(&pts) {
                    update_bounds_pts(bounds, &ring);
                    props.insert(
                        "area".to_string(),
                        json!(round4(ring_area_signed(&ring[..ring.len() - 1]).abs())),
                    );
                    props.insert(
                        "perimeter".to_string(),
                        json!(round4(ring_perimeter(&ring[..ring.len() - 1]))),
                    );
                    push_feature(
                        "Polygon",
                        Value::Array(vec![json_ring(&ring)]),
                        props,
                        features,
                        geometry_counts,
                    );
                }
            } else if pts.len() >= 2 {
                update_bounds_pts(bounds, &pts);
                props.insert("length".to_string(), json!(round4(polyline_length(&pts))));
                push_feature(
                    "LineString",
                    Value::Array(pts.iter().map(|&p| json_pt(p)).collect()),
                    props,
                    features,
                    geometry_counts,
                );
            }
        }
        EntityType::LwPolyline(poly) => {
            if poly.vertices.len() < 2 {
                return;
            }
            let n = poly.vertices.len();
            let count = if poly.is_closed { n } else { n - 1 };
            let mut pts = Vec::new();
            pts.push(xform.apply(poly.vertices[0].location.x, poly.vertices[0].location.y));
            for i in 0..count {
                let v1 = &poly.vertices[i];
                let v2 = &poly.vertices[(i + 1) % n];
                let p1 = xform.apply(v1.location.x, v1.location.y);
                let p2 = xform.apply(v2.location.x, v2.location.y);
                if v1.bulge.abs() > 1e-12 {
                    let seg = sample_bulge_segment(p1, p2, v1.bulge, 10);
                    let skip_last = poly.is_closed && i + 1 == n;
                    let slen = seg.len();
                    for (idx, sp) in seg.into_iter().enumerate().skip(1) {
                        if skip_last && idx + 1 == slen {
                            continue;
                        }
                        pts.push(sp);
                    }
                } else if !poly.is_closed || i + 1 < n {
                    pts.push(p2);
                }
            }
            emit_polyline_feature(
                &pts,
                poly.is_closed,
                props,
                features,
                geometry_counts,
                bounds,
            );
        }
        EntityType::Polyline2D(poly) => {
            if poly.vertices.len() < 2 {
                return;
            }
            let closed = poly.flags.is_closed();
            let n = poly.vertices.len();
            let count = if closed { n } else { n - 1 };
            let mut pts = Vec::new();
            pts.push(xform.apply(poly.vertices[0].location.x, poly.vertices[0].location.y));
            for i in 0..count {
                let v1 = &poly.vertices[i];
                let v2 = &poly.vertices[(i + 1) % n];
                let p1 = xform.apply(v1.location.x, v1.location.y);
                let p2 = xform.apply(v2.location.x, v2.location.y);
                if v1.bulge.abs() > 1e-12 {
                    let seg = sample_bulge_segment(p1, p2, v1.bulge, 10);
                    let skip_last = closed && i + 1 == n;
                    let slen = seg.len();
                    for (idx, sp) in seg.into_iter().enumerate().skip(1) {
                        if skip_last && idx + 1 == slen {
                            continue;
                        }
                        pts.push(sp);
                    }
                } else if !closed || i + 1 < n {
                    pts.push(p2);
                }
            }
            emit_polyline_feature(&pts, closed, props, features, geometry_counts, bounds);
        }
        EntityType::Polyline(poly) => {
            let pts: Vec<[f64; 2]> = poly
                .vertices
                .iter()
                .map(|v| xform.apply(v.location.x, v.location.y))
                .collect();
            emit_polyline_feature(
                &pts,
                poly.flags.is_closed(),
                props,
                features,
                geometry_counts,
                bounds,
            );
        }
        EntityType::Polyline3D(poly) => {
            let pts: Vec<[f64; 2]> = poly
                .vertices
                .iter()
                .map(|v| xform.apply(v.position.x, v.position.y))
                .collect();
            emit_polyline_feature(
                &pts,
                poly.flags.closed,
                props,
                features,
                geometry_counts,
                bounds,
            );
        }
        EntityType::Solid(s) => {
            let pts = [
                xform.apply(s.first_corner.x, s.first_corner.y),
                xform.apply(s.second_corner.x, s.second_corner.y),
                xform.apply(s.fourth_corner.x, s.fourth_corner.y),
                xform.apply(s.third_corner.x, s.third_corner.y),
            ];
            if let Some(ring) = close_ring(&pts) {
                update_bounds_pts(bounds, &ring);
                props.insert(
                    "area".to_string(),
                    json!(round4(ring_area_signed(&ring[..ring.len() - 1]).abs())),
                );
                push_feature(
                    "Polygon",
                    Value::Array(vec![json_ring(&ring)]),
                    props,
                    features,
                    geometry_counts,
                );
            }
        }
        EntityType::Face3D(f) => {
            let pts = [
                xform.apply(f.first_corner.x, f.first_corner.y),
                xform.apply(f.second_corner.x, f.second_corner.y),
                xform.apply(f.third_corner.x, f.third_corner.y),
                xform.apply(f.fourth_corner.x, f.fourth_corner.y),
            ];
            if let Some(ring) = close_ring(&pts) {
                update_bounds_pts(bounds, &ring);
                push_feature(
                    "Polygon",
                    Value::Array(vec![json_ring(&ring)]),
                    props,
                    features,
                    geometry_counts,
                );
            }
        }
        EntityType::Wipeout(w) => {
            let pts: Vec<[f64; 2]> = wipeout_world_polygon_2d(w)
                .into_iter()
                .map(|p| xform.apply(p[0], p[1]))
                .collect();
            if let Some(ring) = close_ring(&pts) {
                update_bounds_pts(bounds, &ring);
                push_feature(
                    "Polygon",
                    Value::Array(vec![json_ring(&ring)]),
                    props,
                    features,
                    geometry_counts,
                );
            }
        }
        EntityType::Hatch(hatch) => {
            let raw_rings = extract_hatch_rings(hatch);
            let mut rings: Vec<Vec<[f64; 2]>> = Vec::new();
            for r in raw_rings {
                let tr: Vec<[f64; 2]> = r.into_iter().map(|p| xform.apply(p[0], p[1])).collect();
                if let Some(closed) = close_ring(&tr) {
                    rings.push(closed);
                }
            }
            if rings.is_empty() {
                return;
            }
            // Group into outer polygons + holes when rings are nested, or separate Polygons if disjoint.
            let n = rings.len();
            let mut is_hole = vec![false; n];
            let mut parent_of: Vec<Option<usize>> = vec![None; n];
            for i in 0..n {
                for j in 0..n {
                    if i == j {
                        continue;
                    }
                    let area_i = ring_area_signed(&rings[i][..rings[i].len() - 1]).abs();
                    let area_j = ring_area_signed(&rings[j][..rings[j].len() - 1]).abs();
                    if area_j > area_i && point_in_polygon_2d(rings[i][0], &rings[j][..rings[j].len() - 1]) {
                        is_hole[i] = true;
                        parent_of[i] = Some(j);
                        break;
                    }
                }
            }

            let pat = hatch.pattern.name.trim();
            if !pat.is_empty() {
                props.insert("pattern".to_string(), json!(pat));
            }
            if let Some(area) = hatch.area() {
                props.insert("area".to_string(), json!(round4(area)));
            }

            let mut emitted_any = false;
            for (idx, outer) in rings.iter().enumerate() {
                if is_hole[idx] {
                    continue;
                }
                emitted_any = true;
                let mut poly_rings = vec![json_ring(outer)];
                update_bounds_pts(bounds, outer);
                for (h_idx, hole) in rings.iter().enumerate() {
                    if parent_of[h_idx] == Some(idx) {
                        poly_rings.push(json_ring(hole));
                    }
                }
                push_feature(
                    "Polygon",
                    Value::Array(poly_rings),
                    props.clone(),
                    features,
                    geometry_counts,
                );
            }
            if !emitted_any {
                let first = &rings[0];
                update_bounds_pts(bounds, first);
                let all_rings: Vec<Value> = rings.iter().map(|r| json_ring(r)).collect();
                push_feature(
                    "Polygon",
                    Value::Array(all_rings),
                    props,
                    features,
                    geometry_counts,
                );
            }
        }
        EntityType::Insert(ins) => {
            let mut attribs = BTreeMap::new();
            for attr in &ins.attributes {
                let tag = attr.tag.trim();
                let val = strip_mtext_formatting(&attr.value);
                if !tag.is_empty() && !val.is_empty() {
                    attribs.insert(tag.to_string(), val);
                }
            }
            if !opts.expand_blocks || depth >= MAX_GEOJSON_BLOCK_DEPTH {
                let p = xform.apply(ins.insert_point.x, ins.insert_point.y);
                update_bounds_pts(bounds, &[p]);
                props.insert("block_name".to_string(), json!(ins.block_name));
                if !attribs.is_empty() {
                    props.insert("attribs".to_string(), json!(attribs));
                }
                push_feature("Point", json_pt(p), props, features, geometry_counts);
                return;
            }
            let key = ins.block_name.to_ascii_lowercase();
            if !visited.insert(key.clone()) {
                return;
            }
            let base_point = doc
                .block_records
                .get(&ins.block_name)
                .map(|br| br.base_point)
                .unwrap_or_default();
            let unit_scale = block_unit_scale(doc, &ins.block_name);
            let ins_layer = effective_entity_layer(entity, parent_layer);
            let attr_ref = if attribs.is_empty() {
                block_attribs
            } else {
                Some(&attribs)
            };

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
                    collect_entity_features(
                        doc,
                        child,
                        &combined,
                        Some(ins_layer),
                        Some(&ins.block_name),
                        attr_ref,
                        opts,
                        curve_segs,
                        depth + 1,
                        visited,
                        features,
                        geometry_counts,
                        bounds,
                    );
                }
            }
            visited.remove(&key);
        }
        _ => {}
    }
}

fn emit_polyline_feature(
    pts: &[[f64; 2]],
    explicit_closed: bool,
    mut props: Map<String, Value>,
    features: &mut Vec<Value>,
    geometry_counts: &mut BTreeMap<String, usize>,
    bounds: &mut Option<Bounds3D>,
) {
    if pts.len() < 2 {
        return;
    }
    let endpoint_closed = if pts.len() >= 3 {
        let first = pts[0];
        let last = *pts.last().unwrap();
        ((last[0] - first[0]).powi(2) + (last[1] - first[1]).powi(2)).sqrt() <= 1e-9
    } else {
        false
    };
    if (explicit_closed || endpoint_closed) && pts.len() >= 3 {
        if let Some(ring) = close_ring(pts) {
            update_bounds_pts(bounds, &ring);
            props.insert(
                "area".to_string(),
                json!(round4(ring_area_signed(&ring[..ring.len() - 1]).abs())),
            );
            props.insert(
                "perimeter".to_string(),
                json!(round4(ring_perimeter(&ring[..ring.len() - 1]))),
            );
            push_feature(
                "Polygon",
                Value::Array(vec![json_ring(&ring)]),
                props,
                features,
                geometry_counts,
            );
            return;
        }
    }

    update_bounds_pts(bounds, pts);
    props.insert("length".to_string(), json!(round4(polyline_length(pts))));
    push_feature(
        "LineString",
        Value::Array(pts.iter().map(|&p| json_pt(p)).collect()),
        props,
        features,
        geometry_counts,
    );
}
