use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use acadrust::EntityType;
use serde::{Deserialize, Serialize};

use crate::cad::cache::open_cached;
use crate::cad::geometry::{
    entity_bounds, entity_plain_text, extract_polygon_from_entity, format_handle,
    is_entity_visible, point_in_polygon_2d, Bounds3D,
};
use crate::cad::io::{collect_space_entities, OpenMode, SpaceSelector};
use crate::cad::parcel::{ensure_ccw, measure_ring_with_exclusions, ring_area_signed, ring_perimeter};
use crate::cad::units::{convert_area, parse_unit, unit_from_code};
use crate::commands::inspect::{AuditIssueDigest, AuditSummary};
use crate::error::CadxError;

#[derive(Debug, Clone, Deserialize)]
pub struct LintRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub space: SpaceSelector,
    #[serde(default = "default_gap_tol")]
    pub gap_tolerance: f64,
    #[serde(default = "default_dup_tol")]
    pub dup_tolerance: f64,
    #[serde(default = "default_max_samples")]
    pub max_samples: usize,
    #[serde(default)]
    pub include_audit: bool,
    #[serde(default)]
    pub strict: bool,
}

fn default_gap_tol() -> f64 {
    5.0
}
fn default_dup_tol() -> f64 {
    1e-3
}
fn default_max_samples() -> usize {
    20
}

#[derive(Debug, Serialize)]
pub struct LintCheck {
    pub rule: &'static str,
    pub severity: &'static str,
    pub count: usize,
    pub message: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub samples: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct LintResponse {
    pub ok: bool,
    pub file: String,
    pub space: String,
    pub clean: bool,
    pub total_issues: usize,
    pub verified_area_labels: usize,
    pub checks: Vec<LintCheck>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audit: Option<AuditSummary>,
}

fn push_check(
    checks: &mut Vec<LintCheck>,
    rule: &'static str,
    severity: &'static str,
    samples_all: Vec<String>,
    message: String,
    cap: usize,
) {
    if samples_all.is_empty() {
        return;
    }
    let count = samples_all.len();
    checks.push(LintCheck {
        rule,
        severity,
        count,
        message,
        samples: samples_all.into_iter().take(cap).collect(),
    });
}

pub fn run(req: &LintRequest) -> Result<LintResponse, CadxError> {
    let mode = if req.strict {
        OpenMode::Strict
    } else {
        OpenMode::Failsafe
    };
    let (loaded, _) = open_cached(&req.path, mode)?;
    let doc = &loaded.document;
    let entities = collect_space_entities(doc, &req.space)?;
    let cap = req.max_samples.clamp(1, 200);
    let dup_tol = req.dup_tolerance.max(1e-9);
    let gap_tol = req.gap_tolerance.max(1e-6);

    let mut checks = Vec::new();

    if doc.header.insertion_units == 0 {
        checks.push(LintCheck {
            rule: "unitless_drawing",
            severity: "warning",
            count: 1,
            message: "Drawing $INSUNITS is 0 (unitless).".to_string(),
            samples: Vec::new(),
        });
    }

    // 1. Duplicate lines & zero-length entities
    let mut lines: Vec<(String, [f64; 3], [f64; 3])> = Vec::new();
    let mut zero_len = Vec::new();
    let mut nearly_closed = Vec::new();
    let mut layer_zero = Vec::new();
    let mut hidden_ents = Vec::new();
    let mut broken_blocks = Vec::new();
    let mut texts: Vec<(String, String, [f64; 2])> = Vec::new();
    let mut closed_polys: Vec<(String, Vec<[f64; 2]>, f64)> = Vec::new();
    let mut overall_bounds: Option<Bounds3D> = None;
    let mut open_area_boundaries: Vec<String> = Vec::new();
    let mut area_layer_lines: HashMap<String, LooseLineList> = HashMap::new();
    let mut cota_layer_lines: HashMap<String, usize> = HashMap::new();
    let mut cota_layer_dims: HashMap<String, usize> = HashMap::new();
    let mut cota_layer_texts: HashMap<String, Vec<(String, String)>> = HashMap::new();

    for ent in &entities {
        let h = format_handle(ent.common().handle);
        let layer_name = ent.common().layer.clone();
        if layer_name == "0" {
            layer_zero.push(h.clone());
        }
        if !is_entity_visible(doc, ent, None) {
            hidden_ents.push(h.clone());
        }
        if let Some(b) = entity_bounds(doc, ent) {
            match &mut overall_bounds {
                Some(acc) => acc.merge(&b),
                None => overall_bounds = Some(b),
            }
        }
        if !is_non_area_structural_or_sheet_layer(&layer_name) {
            if let Some(ring) = extract_polygon_from_entity(ent) {
                let area = ring_area_signed(&ring).abs();
                if area > 1e-4 {
                    closed_polys.push((h.clone(), ring, area));
                }
            }
        }

        match ent {
            EntityType::Line(line) => {
                if line.length() <= dup_tol {
                    zero_len.push(h.clone());
                } else {
                    lines.push((
                        h.clone(),
                        [line.start.x, line.start.y, line.start.z],
                        [line.end.x, line.end.y, line.end.z],
                    ));
                    if is_area_layer(&layer_name) {
                        area_layer_lines
                            .entry(layer_name.clone())
                            .or_default()
                            .push((
                                h.clone(),
                                [line.start.x, line.start.y],
                                [line.end.x, line.end.y],
                            ));
                    }
                    if is_dim_layer(&layer_name) {
                        *cota_layer_lines.entry(layer_name.clone()).or_default() += 1;
                    }
                }
            }
            EntityType::Circle(c) if c.radius <= dup_tol => {
                zero_len.push(h.clone());
            }
            EntityType::LwPolyline(poly) => {
                if !poly.is_closed
                    && poly.vertices.len() >= 3
                    && !is_decorative_detail_layer(&layer_name)
                {
                    let first = poly.vertices.first().unwrap().location;
                    let last = poly.vertices.last().unwrap().location;
                    let gap = ((last.x - first.x).powi(2) + (last.y - first.y).powi(2)).sqrt();
                    if gap <= gap_tol {
                        nearly_closed.push(format!("{h} (gap={gap:.4})"));
                    } else if is_area_layer(&layer_name) {
                        open_area_boundaries.push(format!(
                            "{h} (layer={}, open LWPOLYLINE, gap={gap:.4})",
                            layer_name
                        ));
                    }
                }
            }
            EntityType::Polyline2D(poly) => {
                if !poly.flags.is_closed()
                    && poly.vertices.len() >= 3
                    && !is_decorative_detail_layer(&layer_name)
                {
                    let first = poly.vertices.first().unwrap().location;
                    let last = poly.vertices.last().unwrap().location;
                    let gap = ((last.x - first.x).powi(2) + (last.y - first.y).powi(2)).sqrt();
                    if gap <= gap_tol {
                        nearly_closed.push(format!("{h} (gap={gap:.4})"));
                    } else if is_area_layer(&layer_name) {
                        open_area_boundaries.push(format!(
                            "{h} (layer={}, open POLYLINE2D, gap={gap:.4})",
                            layer_name
                        ));
                    }
                }
            }
            EntityType::Dimension(_) => {
                *cota_layer_dims.entry(layer_name.clone()).or_default() += 1;
            }
            EntityType::Insert(ins) => {
                if doc.block_records.get(&ins.block_name).is_none() {
                    broken_blocks.push(format!("{h} -> {}", ins.block_name));
                }
            }
            EntityType::Text(t) => {
                let txt = t.value.trim().to_string();
                if is_dim_layer(&layer_name) {
                    cota_layer_texts
                        .entry(layer_name.clone())
                        .or_default()
                        .push((h.clone(), txt.clone()));
                }
                texts.push((
                    h.clone(),
                    txt,
                    [t.insertion_point.x, t.insertion_point.y],
                ));
            }
            EntityType::MText(m) => {
                let clean = entity_plain_text(ent).unwrap_or_default();
                if is_dim_layer(&layer_name) {
                    cota_layer_texts
                        .entry(layer_name.clone())
                        .or_default()
                        .push((h.clone(), clean.clone()));
                }
                texts.push((
                    h.clone(),
                    clean,
                    [m.insertion_point.x, m.insertion_point.y],
                ));
            }
            _ => {}
        }
    }

    // Check duplicate lines (canonical endpoint ordering, O(N^2) capped safely at 5000 lines)
    let mut dup_lines = Vec::new();
    let scan_cap = lines.len().min(5000);
    for (i, (ref h1, a1, b1)) in lines.iter().take(scan_cap).enumerate() {
        for (ref h2, a2, b2) in lines.iter().take(scan_cap).skip(i + 1) {
            let same_dir = dist3(*a1, *a2) <= dup_tol && dist3(*b1, *b2) <= dup_tol;
            let rev_dir = dist3(*a1, *b2) <= dup_tol && dist3(*b1, *a2) <= dup_tol;
            if same_dir || rev_dir {
                dup_lines.push(format!("{h1} == {h2}"));
            }
        }
    }

    // Check overlapping texts at identical positions
    let mut overlap_texts = Vec::new();
    let txt_cap = texts.len().min(2000);
    for i in 0..txt_cap {
        for j in (i + 1)..txt_cap {
            let dx = texts[i].2[0] - texts[j].2[0];
            let dy = texts[i].2[1] - texts[j].2[1];
            if (dx * dx + dy * dy).sqrt() <= dup_tol && !texts[i].1.is_empty() {
                overlap_texts.push(format!("{} / {} ({})", texts[i].0, texts[j].0, texts[i].1));
            }
        }
    }

    // Check broken XREFs
    let mut broken_xrefs = Vec::new();
    let base_dir = req.path.parent();
    for br in doc.block_records.iter() {
        let xp = br.xref_path.trim();
        if !xp.is_empty() {
            let p = Path::new(xp);
            let exists = if p.is_absolute() {
                p.exists()
            } else if let Some(dir) = base_dir {
                dir.join(p).exists()
            } else {
                p.exists()
            };
            if !exists {
                broken_xrefs.push(format!("{} -> {}", br.name, xp));
            }
        }
    }

    let exploded_stroke_text = detect_exploded_stroke_text(&lines, &texts, &overall_bounds, dup_tol);
    let (verified_area_labels, unverified_area_labels) =
        detect_unverified_area_labels(doc, &texts, &closed_polys);
    detect_line_cycles_on_area_layers(&area_layer_lines, dup_tol.max(1e-2), &mut open_area_boundaries);
    let non_native_dimensions = detect_non_native_dimensions(
        &cota_layer_lines,
        &cota_layer_dims,
        &cota_layer_texts,
    );

    push_check(
        &mut checks,
        "duplicate_lines",
        "warning",
        dup_lines,
        "Coincident LINE entities detected.".to_string(),
        cap,
    );
    push_check(
        &mut checks,
        "nearly_closed_polylines",
        "warning",
        nearly_closed,
        format!("Open polylines with start/end gap <= {gap_tol} (preventing area calculation)."),
        cap,
    );
    push_check(
        &mut checks,
        "zero_length_entities",
        "warning",
        zero_len,
        "Degenerate zero-length LINE or zero-radius CIRCLE entities.".to_string(),
        cap,
    );
    push_check(
        &mut checks,
        "layer_zero_entities",
        "info",
        layer_zero,
        "Entities placed directly on layer '0'. Organize CAD drawings using semantic layers (e.g., PISO, VEGETACAO, PAREDES, COTAS, TEXTO).".to_string(),
        cap,
    );
    push_check(
        &mut checks,
        "hidden_layer_entities",
        "info",
        hidden_ents,
        "Invisible entities or entities on OFF/FROZEN layers.".to_string(),
        cap,
    );
    push_check(
        &mut checks,
        "broken_block_refs",
        "error",
        broken_blocks,
        "INSERT entities referencing missing block definitions.".to_string(),
        cap,
    );
    push_check(
        &mut checks,
        "broken_xrefs",
        "error",
        broken_xrefs,
        "BlockRecords with unresolved XREF file paths.".to_string(),
        cap,
    );
    push_check(
        &mut checks,
        "overlapping_texts",
        "warning",
        overlap_texts,
        "TEXT/MTEXT entities stacked at identical coordinates.".to_string(),
        cap,
    );
    push_check(
        &mut checks,
        "exploded_stroke_text",
        "warning",
        exploded_stroke_text,
        "Cluster of tiny line segments without real TEXT/MTEXT (resembles vector-drawn text). Never draw text with lines — use TEXT/MTEXT.".to_string(),
        cap,
    );
    push_check(
        &mut checks,
        "unverified_area_labels",
        "warning",
        unverified_area_labels,
        "Area text label disagrees with enclosing CAD polygon area (>2%). Always measure areas from CAD or use add_area_label.".to_string(),
        cap,
    );
    push_check(
        &mut checks,
        "open_area_boundaries",
        "warning",
        open_area_boundaries,
        "Area layer contains open polylines or closed loops built from loose LINE segments. Always use closed LWPOLYLINE (closed=true).".to_string(),
        cap,
    );
    push_check(
        &mut checks,
        "non_native_dimensions",
        "warning",
        non_native_dimensions,
        "Dimension layer uses loose LINE + TEXT instead of native CAD DIMENSION entities.".to_string(),
        cap,
    );

    let audit = if req.include_audit {
        let report = doc.audit();
        let top_issues = report
            .issues
            .iter()
            .take(10)
            .map(|issue| AuditIssueDigest {
                severity: format!("{:?}", issue.severity),
                code: format!("{:?}", issue.code),
                message: issue.message.clone(),
            })
            .collect();
        Some(AuditSummary {
            clean: report.is_clean(),
            scanned_records: report.scanned_records,
            errors: report.error_count(),
            warnings: report.warning_count(),
            top_issues,
        })
    } else {
        None
    };

    let total_issues: usize = checks.iter().map(|c| c.count).sum();
    let clean = total_issues == 0 && audit.as_ref().map(|a| a.clean).unwrap_or(true);

    Ok(LintResponse {
        ok: true,
        file: req.path.display().to_string(),
        space: req.space.label(),
        clean,
        total_issues,
        verified_area_labels,
        checks,
        audit,
    })
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn detect_exploded_stroke_text(
    lines: &[(String, [f64; 3], [f64; 3])],
    texts: &[(String, String, [f64; 2])],
    overall: &Option<Bounds3D>,
    dup_tol: f64,
) -> Vec<String> {
    if lines.len() < 12 {
        return Vec::new();
    }
    let diag = overall
        .as_ref()
        .map(|b| {
            ((b.max[0] - b.min[0]).powi(2) + (b.max[1] - b.min[1]).powi(2))
                .sqrt()
                .max(1.0)
        })
        .unwrap_or(100.0);
    let max_short = (diag * 0.015).max(2.5);
    let cell = (diag * 0.06).max(10.0);

    type StrokeCellMap = HashMap<(i64, i64), Vec<(usize, [f64; 2])>>;
    let mut cells: StrokeCellMap = HashMap::new();
    for (idx, (_, a, b)) in lines.iter().enumerate() {
        let len = dist3(*a, *b);
        if len > dup_tol && len <= max_short {
            let mid = [0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1])];
            let key = ((mid[0] / cell).floor() as i64, (mid[1] / cell).floor() as i64);
            cells.entry(key).or_default().push((idx, mid));
        }
    }

    let mut visited: HashSet<(i64, i64)> = HashSet::new();
    let mut findings = Vec::new();
    let keys: Vec<(i64, i64)> = cells.keys().copied().collect();

    for start in keys {
        if !visited.insert(start) {
            continue;
        }
        let mut stack = vec![start];
        let mut cluster_indices: Vec<usize> = Vec::new();
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;

        while let Some(cur) = stack.pop() {
            if let Some(items) = cells.get(&cur) {
                for &(idx, pt) in items {
                    cluster_indices.push(idx);
                    min_x = min_x.min(pt[0]);
                    min_y = min_y.min(pt[1]);
                    max_x = max_x.max(pt[0]);
                    max_y = max_y.max(pt[1]);
                }
            }
            for dx in -1..=1 {
                for dy in -1..=1 {
                    let nb = (cur.0 + dx, cur.1 + dy);
                    if cells.contains_key(&nb) && visited.insert(nb) {
                        stack.push(nb);
                    }
                }
            }
        }

        if cluster_indices.len() >= 12 {
            let w = (max_x - min_x).max(0.0);
            let h = (max_y - min_y).max(0.0);
            let compact = h <= (diag * 0.08).max(25.0) || (w / h.max(1e-6)) >= 1.5;
            if !compact {
                continue;
            }
            let has_real_text = texts.iter().any(|(_, _, pt)| {
                pt[0] >= min_x - cell
                    && pt[0] <= max_x + cell
                    && pt[1] >= min_y - cell
                    && pt[1] <= max_y + cell
            });
            if !has_real_text {
                let first_h = &lines[cluster_indices[0]].0;
                findings.push(format!(
                    "{first_h} (cluster of {} tiny lines)",
                    cluster_indices.len()
                ));
            }
        }
    }

    findings
}

fn parse_area_mentions(text: &str) -> Vec<(f64, &'static str, String)> {
    let mut out = Vec::new();
    let lower = text.to_ascii_lowercase();
    let units: &[(&str, &str)] = &[
        ("m²", "m"),
        ("m^2", "m"),
        ("m2", "m"),
        ("cm²", "cm"),
        ("cm^2", "cm"),
        ("cm2", "cm"),
        ("mm²", "mm"),
        ("mm^2", "mm"),
        ("mm2", "mm"),
        ("ft²", "ft"),
        ("ft^2", "ft"),
        ("ft2", "ft"),
    ];

    let mut i = 0usize;
    while i < lower.len() {
        if !lower.is_char_boundary(i) {
            i += 1;
            continue;
        }
        let mut matched_len = 0usize;
        for &(unit_pat, linear_sym) in units {
            if lower[i..].starts_with(unit_pat) {
                let after = &lower[i + unit_pat.len()..];
                let boundary_ok = after
                    .chars()
                    .next()
                    .map(|c| !c.is_alphanumeric())
                    .unwrap_or(true);
                if boundary_ok && i > 0 {
                    let before = lower[..i].trim_end();
                    let num_start = before
                        .rfind(|c: char| !c.is_ascii_digit() && c != '.' && c != ',')
                        .map(|p| p + 1)
                        .unwrap_or(0);
                    let num_raw = &before[num_start..];
                    if !num_raw.is_empty() && num_raw.chars().any(|c| c.is_ascii_digit()) {
                        let normalized = if num_raw.contains(',') && num_raw.contains('.') {
                            num_raw.replace('.', "").replace(',', ".")
                        } else {
                            num_raw.replace(',', ".")
                        };
                        if let Ok(val) = normalized.parse::<f64>() {
                            if val.is_finite() && val > 0.0 {
                                out.push((val, linear_sym, format!("{num_raw} {unit_pat}")));
                            }
                        }
                    }
                }
                matched_len = unit_pat.len();
                break;
            }
        }
        i += matched_len.max(1);
    }
    out
}

fn ring_bbox_2d(ring: &[[f64; 2]]) -> ([f64; 2], [f64; 2]) {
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

fn detect_unverified_area_labels(
    doc: &acadrust::CadDocument,
    texts: &[(String, String, [f64; 2])],
    closed_polys: &[(String, Vec<[f64; 2]>, f64)],
) -> (usize, Vec<String>) {
    if closed_polys.is_empty() || texts.is_empty() {
        return (0, Vec::new());
    }
    let doc_unit = unit_from_code(doc.header.insertion_units);
    let mut findings = Vec::new();
    let mut verified_count = 0usize;

    for (h, txt, pos) in texts {
        for (val, unit_sym, raw_str) in parse_area_mentions(txt) {
            let label_area_doc = if doc_unit.code == 0 {
                val
            } else if let Some(src_u) = parse_unit(unit_sym) {
                convert_area(val, src_u.code, doc_unit.code).unwrap_or(val)
            } else {
                val
            };

            let enclosing = closed_polys
                .iter()
                .filter(|(_, ring, area)| {
                    *area >= label_area_doc * 0.01 && point_in_polygon_2d(*pos, ring)
                })
                .min_by(|a, b| a.2.total_cmp(&b.2));

            if let Some((poly_h, ring, gross_area)) = enclosing {
                let rel_gross = (label_area_doc - gross_area).abs() / gross_area.max(1e-9);
                let abs_gross = (label_area_doc - gross_area).abs();
                if rel_gross <= 0.02 || abs_gross <= 0.05 {
                    verified_count += 1;
                    continue;
                }

                // Subtract smaller overlapping exclusion polygons (e.g., pillars/APP) inside enclosing bbox that do not contain `pos`.
                let (bmin, bmax) = ring_bbox_2d(ring);
                let excl_rings: Vec<Vec<[f64; 2]>> = closed_polys
                    .iter()
                    .filter(|(oh, oring, oarea)| {
                        oh != poly_h
                            && *oarea < *gross_area - 1e-4
                            && !point_in_polygon_2d(*pos, oring)
                            && {
                                let (omin, omax) = ring_bbox_2d(oring);
                                omin[0] <= bmax[0]
                                    && omax[0] >= bmin[0]
                                    && omin[1] <= bmax[1]
                                    && omax[1] >= bmin[1]
                            }
                    })
                    .map(|(_, oring, _)| ensure_ccw(oring))
                    .collect();

                if !excl_rings.is_empty() {
                    let ccw = ensure_ccw(ring);
                    let perim = ring_perimeter(&ccw);
                    let (_g, _shapes, net_area, _ex, _lbl) =
                        measure_ring_with_exclusions(&ccw, &excl_rings, perim);
                    if net_area > 1e-4 {
                        let rel_net = (label_area_doc - net_area).abs() / net_area.max(1e-9);
                        let abs_net = (label_area_doc - net_area).abs();
                        if rel_net <= 0.02 || abs_net <= 0.05 {
                            verified_count += 1;
                            continue;
                        }
                    }
                }

                let cad_in_label_unit = if doc_unit.code == 0 {
                    *gross_area
                } else if let Some(dst_u) = parse_unit(unit_sym) {
                    convert_area(*gross_area, doc_unit.code, dst_u.code).unwrap_or(*gross_area)
                } else {
                    *gross_area
                };
                findings.push(format!(
                    "{h}: label='{raw_str}' vs cad={cad_in_label_unit:.2} {unit_sym}^2 (poly {poly_h})"
                ));
            }
        }
    }

    (verified_count, findings)
}

fn is_decorative_detail_layer(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    [
        "PAISAGISMO",
        "MOBILIARIO",
        "LOUCAS",
        "CORTE",
        "SECAO",
        "ESCADA",
        "SIMBOLO",
        "NORTE",
        "PROJECAO",
        "ESQUADRIA",
        "SOLEIRA",
        "TABELA",
        "PRANCHA-",
        "MARGEM",
        "CARIMBO",
    ]
    .iter()
    .any(|kw| up.contains(kw))
}

fn is_non_area_structural_or_sheet_layer(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    [
        "PRANCHA-",
        "TABELA",
        "QUADRO",
        "CARIMBO",
        "MARGEM",
        "HACH",
        "PAREDE",
        "ALVENARIA",
        "ESQUADRIA",
        "PROJECAO",
        "SOLEIRA",
        "SIMBOLO",
        "NORTE",
    ]
    .iter()
    .any(|kw| up.contains(kw))
}

fn is_area_layer(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    [
        "PISO",
        "PERIMETRO",
        "AREA",
        "LOTE",
        "GLEBA",
        "AMBIENTE",
        "SALA",
        "TERRENO",
        "QUADRA",
        "APP",
    ]
    .iter()
    .any(|kw| up.contains(kw))
}

fn is_dim_layer(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    up.contains("COTA") || up.contains("DIM")
}

type LooseLineList = Vec<(String, [f64; 2], [f64; 2])>;

fn detect_line_cycles_on_area_layers(
    by_layer: &HashMap<String, LooseLineList>,
    snap_tol: f64,
    out: &mut Vec<String>,
) {
    let quant = |pt: [f64; 2]| -> (i64, i64) {
        (
            (pt[0] / snap_tol).round() as i64,
            (pt[1] / snap_tol).round() as i64,
        )
    };
    for (layer, segs) in by_layer {
        if segs.len() < 3 {
            continue;
        }
        type GridNode = (i64, i64);
        let mut adj: HashMap<GridNode, Vec<(GridNode, usize)>> = HashMap::new();
        for (idx, (_, a, b)) in segs.iter().enumerate() {
            let qa = quant(*a);
            let qb = quant(*b);
            if qa != qb {
                adj.entry(qa).or_default().push((qb, idx));
                adj.entry(qb).or_default().push((qa, idx));
            }
        }
        let mut visited: HashSet<(i64, i64)> = HashSet::new();
        let nodes: Vec<(i64, i64)> = adj.keys().copied().collect();
        for start in nodes {
            if !visited.insert(start) {
                continue;
            }
            let mut comp_nodes = 0usize;
            let mut comp_edges: HashSet<usize> = HashSet::new();
            let mut stack = vec![start];
            let mut first_handle = String::new();
            while let Some(u) = stack.pop() {
                comp_nodes += 1;
                if let Some(nbs) = adj.get(&u) {
                    for &(v, seg_idx) in nbs {
                        comp_edges.insert(seg_idx);
                        if first_handle.is_empty() {
                            first_handle = segs[seg_idx].0.clone();
                        }
                        if visited.insert(v) {
                            stack.push(v);
                        }
                    }
                }
            }
            if comp_nodes >= 3 && comp_edges.len() >= comp_nodes {
                out.push(format!(
                    "{first_handle} (layer={layer}, closed loop of {} loose LINEs)",
                    comp_edges.len()
                ));
            }
        }
    }
}

fn detect_non_native_dimensions(
    lines_by_layer: &HashMap<String, usize>,
    dims_by_layer: &HashMap<String, usize>,
    texts_by_layer: &HashMap<String, Vec<(String, String)>>,
) -> Vec<String> {
    let mut out = Vec::new();
    for (layer, &line_cnt) in lines_by_layer {
        if line_cnt == 0 {
            continue;
        }
        let dim_cnt = dims_by_layer.get(layer).copied().unwrap_or(0);
        if dim_cnt > 0 {
            continue;
        }
        if let Some(txts) = texts_by_layer.get(layer) {
            let linear_sample = txts.iter().find(|(_, t)| {
                let lower = t.to_ascii_lowercase();
                t.chars().any(|c| c.is_ascii_digit())
                    && !lower.contains("m²")
                    && !lower.contains("m2")
                    && !lower.contains("m^2")
            });
            if let Some((h, sample)) = linear_sample {
                out.push(format!(
                    "{h} (layer={layer}, '{sample}' with {line_cnt} LINEs and 0 native DIMENSIONs)"
                ));
            }
        }
    }
    out
}
