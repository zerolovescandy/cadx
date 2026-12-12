use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use acadrust::entities::AttachmentPoint;
use acadrust::types::Handle;
use acadrust::{CadDocument, EntityType};
use serde::{Deserialize, Serialize};

use crate::cad::cache::open_cached;
use crate::cad::geometry::{
    collect_furniture_footprints, entity_bounds, entity_plain_text, extract_polygon_from_entity,
    format_handle, is_entity_visible, is_furniture_or_fixture_layer, point_in_polygon_2d,
    Bounds3D,
};
use crate::cad::text::strip_mtext_formatting;
use crate::cad::io::{
    collect_space_entities, ensure_safe_output_path, open_document, save_document, OpenMode,
    SaveOptions, SpaceSelector,
};
use crate::cad::ops::{apply_ops, CadOp};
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
    #[serde(default)]
    pub fix: bool,
    #[serde(default)]
    pub output: Option<PathBuf>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default = "default_true")]
    pub fix_purge: bool,
}

fn default_true() -> bool {
    true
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
pub struct LintRepairSummary {
    pub output: String,
    pub bytes_written: u64,
    pub closed_polylines: usize,
    pub removed_zero_length: usize,
    pub removed_duplicate_lines: usize,
    pub purged_layers: usize,
    pub purged_blocks: usize,
    pub issues_before: usize,
    pub issues_after: usize,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repair: Option<LintRepairSummary>,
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

struct LintAnalysis {
    clean: bool,
    total_issues: usize,
    verified_area_labels: usize,
    checks: Vec<LintCheck>,
    audit: Option<AuditSummary>,
    zero_len_handles: HashSet<Handle>,
    dup_remove_handles: HashSet<Handle>,
    close_poly_handles: HashSet<Handle>,
}

pub fn run(req: &LintRequest) -> Result<LintResponse, CadxError> {
    let mode = if req.strict {
        OpenMode::Strict
    } else {
        OpenMode::Failsafe
    };

    if req.fix {
        let out_path = req.output.as_ref().ok_or_else(|| {
            CadxError::InvalidOperation(
                "lint --fix requires --output <path> to preserve the original file".to_string(),
            )
        })?;
        ensure_safe_output_path(Some(&req.path), out_path, req.overwrite)?;

        let mut loaded = open_document(&req.path, mode)?;
        let before = analyze_document(&loaded.document, req)?;
        let issues_before = before.total_issues;

        let mut closed_polylines = 0usize;
        for &h in &before.close_poly_handles {
            if let Some(ent) = loaded.document.get_entity_mut(h) {
                match ent {
                    EntityType::LwPolyline(poly) if !poly.is_closed && poly.vertices.len() >= 3 => {
                        let first = poly.vertices.first().unwrap().location;
                        let last = poly.vertices.last().unwrap().location;
                        let gap = ((last.x - first.x).powi(2) + (last.y - first.y).powi(2)).sqrt();
                        poly.is_closed = true;
                        if gap <= req.dup_tolerance.max(1e-9) && poly.vertices.len() > 3 {
                            poly.vertices.pop();
                        }
                        closed_polylines += 1;
                    }
                    EntityType::Polyline2D(poly)
                        if !poly.flags.is_closed() && poly.vertices.len() >= 3 =>
                    {
                        let first = poly.vertices.first().unwrap().location;
                        let last = poly.vertices.last().unwrap().location;
                        let gap = ((last.x - first.x).powi(2) + (last.y - first.y).powi(2)).sqrt();
                        poly.flags.set_closed(true);
                        if gap <= req.dup_tolerance.max(1e-9) && poly.vertices.len() > 3 {
                            poly.vertices.pop();
                        }
                        closed_polylines += 1;
                    }
                    _ => {}
                }
            }
        }

        let mut removed_zero_length = 0usize;
        for &h in &before.zero_len_handles {
            if loaded.document.remove_entity(h).is_some() {
                removed_zero_length += 1;
            }
        }

        let mut removed_duplicate_lines = 0usize;
        for &h in &before.dup_remove_handles {
            if loaded.document.remove_entity(h).is_some() {
                removed_duplicate_lines += 1;
            }
        }

        let (purged_layers, purged_blocks) = if req.fix_purge {
            let layers_before = loaded.document.layers.len();
            let blocks_before = loaded.document.block_records.len();
            let _ = apply_ops(
                &mut loaded.document,
                &[CadOp::Purge {
                    layers: true,
                    blocks: true,
                }],
            )?;
            (
                layers_before.saturating_sub(loaded.document.layers.len()),
                blocks_before.saturating_sub(loaded.document.block_records.len()),
            )
        } else {
            (0, 0)
        };

        let saved = save_document(
            &mut loaded.document,
            out_path,
            &SaveOptions {
                overwrite: req.overwrite,
                version: None,
                binary_dxf: false,
            },
        )?;
        let after = analyze_document(&loaded.document, req)?;

        return Ok(LintResponse {
            ok: true,
            file: req.path.display().to_string(),
            space: req.space.label(),
            clean: after.clean,
            total_issues: after.total_issues,
            verified_area_labels: after.verified_area_labels,
            checks: after.checks,
            audit: after.audit,
            repair: Some(LintRepairSummary {
                output: saved.path.display().to_string(),
                bytes_written: saved.bytes_written,
                closed_polylines,
                removed_zero_length,
                removed_duplicate_lines,
                purged_layers,
                purged_blocks,
                issues_before,
                issues_after: after.total_issues,
            }),
        });
    }

    let (loaded, _) = open_cached(&req.path, mode)?;
    let analysis = analyze_document(&loaded.document, req)?;

    Ok(LintResponse {
        ok: true,
        file: req.path.display().to_string(),
        space: req.space.label(),
        clean: analysis.clean,
        total_issues: analysis.total_issues,
        verified_area_labels: analysis.verified_area_labels,
        checks: analysis.checks,
        audit: analysis.audit,
        repair: None,
    })
}

fn analyze_document(doc: &CadDocument, req: &LintRequest) -> Result<LintAnalysis, CadxError> {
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
    let mut line_meta: Vec<(Handle, String)> = Vec::new();
    let mut zero_len = Vec::new();
    let mut zero_len_handles = HashSet::new();
    let mut nearly_closed = Vec::new();
    let mut close_poly_handles = HashSet::new();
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
        let raw_h = ent.common().handle;
        let h = format_handle(raw_h);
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
                    zero_len_handles.insert(raw_h);
                } else {
                    lines.push((
                        h.clone(),
                        [line.start.x, line.start.y, line.start.z],
                        [line.end.x, line.end.y, line.end.z],
                    ));
                    line_meta.push((raw_h, layer_name.clone()));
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
                zero_len_handles.insert(raw_h);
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
                        close_poly_handles.insert(raw_h);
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
                        close_poly_handles.insert(raw_h);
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
    let mut dup_remove_handles = HashSet::new();
    let scan_cap = lines.len().min(5000);
    for (i, (ref h1, a1, b1)) in lines.iter().take(scan_cap).enumerate() {
        let (raw_h1, ref lay1) = line_meta[i];
        for (offset, (ref h2, a2, b2)) in lines.iter().take(scan_cap).skip(i + 1).enumerate() {
            let j = i + 1 + offset;
            let (raw_h2, ref lay2) = line_meta[j];
            let same_dir = dist3(*a1, *a2) <= dup_tol && dist3(*b1, *b2) <= dup_tol;
            let rev_dir = dist3(*a1, *b2) <= dup_tol && dist3(*b1, *a2) <= dup_tol;
            if same_dir || rev_dir {
                dup_lines.push(format!("{h1} == {h2}"));
                if lay1.eq_ignore_ascii_case(lay2)
                    && !dup_remove_handles.contains(&raw_h1)
                {
                    dup_remove_handles.insert(raw_h2);
                }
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
    let text_overlaps_furniture =
        if matches!(req.space, SpaceSelector::Model | SpaceSelector::All) {
            detect_text_overlaps_furniture(doc)
        } else {
            Vec::new()
        };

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
    push_check(
        &mut checks,
        "text_overlaps_furniture",
        "warning",
        text_overlaps_furniture,
        "TEXT/MTEXT annotation overlaps furniture or fixture bounding box. Move label to clear floor space or omit position in add_area_label for automatic collision-free placement.".to_string(),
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

    Ok(LintAnalysis {
        clean,
        total_issues,
        verified_area_labels,
        checks,
        audit,
        zero_len_handles,
        dup_remove_handles,
        close_poly_handles,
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

fn is_sheet_or_table_layer(layer: &str) -> bool {
    let u = layer.trim().to_ascii_uppercase();
    [
        "CARIMBO",
        "PRANCHA",
        "MARGEM",
        "QUADRO",
        "LEGENDA",
        "SELO",
        "TITLE",
        "BORDER",
    ]
    .iter()
    .any(|kw| u.contains(kw))
}

fn approx_text_box_2d(
    ins: [f64; 2],
    w: f64,
    h: f64,
    rot_rad: f64,
    horiz_align: i8, // -1 left, 0 center, 1 right
    vert_align: i8,  // -1 bottom, 0 middle, 1 top
) -> [f64; 4] {
    let (x0, x1) = match horiz_align {
        0 => (-w * 0.5, w * 0.5),
        1 => (-w, 0.0),
        _ => (0.0, w),
    };
    let (y0, y1) = match vert_align {
        0 => (-h * 0.5, h * 0.5),
        1 => (-h, 0.0),
        _ => (0.0, h),
    };
    let (s, c) = rot_rad.sin_cos();
    let corners = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for [lx, ly] in corners {
        let wx = ins[0] + lx * c - ly * s;
        let wy = ins[1] + lx * s + ly * c;
        min_x = min_x.min(wx);
        min_y = min_y.min(wy);
        max_x = max_x.max(wx);
        max_y = max_y.max(wy);
    }
    [min_x, min_y, max_x, max_y]
}

fn detect_text_overlaps_furniture(doc: &CadDocument) -> Vec<String> {
    let footprints = collect_furniture_footprints(doc, &SpaceSelector::Model);
    if footprints.is_empty() {
        return Vec::new();
    }
    let Ok(entities) = collect_space_entities(doc, &SpaceSelector::Model) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for ent in entities {
        if !is_entity_visible(doc, ent, None) {
            continue;
        }
        let layer = ent.common().layer.as_str();
        if is_furniture_or_fixture_layer(layer) || is_sheet_or_table_layer(layer) {
            continue;
        }
        let (handle, preview, tb, text_h) = match ent {
            EntityType::Text(t) => {
                let clean = entity_plain_text(ent).unwrap_or_default();
                if clean.trim().is_empty() {
                    continue;
                }
                let h = t.height.abs().max(0.05);
                let w = (clean.chars().count().max(1) as f64) * h * 0.58;
                let tb = approx_text_box_2d(
                    [t.insertion_point.x, t.insertion_point.y],
                    w,
                    h,
                    t.rotation,
                    -1,
                    -1,
                );
                (format_handle(t.common.handle), clean, tb, h)
            }
            EntityType::MText(m) => {
                let raw = m.value.replace('\r', "");
                let lines: Vec<String> = raw
                    .split("\\P")
                    .flat_map(|s| s.split('\n'))
                    .map(|s| strip_mtext_formatting(s).trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                if lines.is_empty() {
                    continue;
                }
                let h = m.height.abs().max(0.05);
                let max_chars = lines.iter().map(|l| l.chars().count()).max().unwrap_or(1);
                let total_h = (lines.len() as f64) * h * 1.25;
                let w = (max_chars as f64) * h * 0.58;
                let (ha, va) = match m.attachment_point {
                    AttachmentPoint::TopLeft => (-1, 1),
                    AttachmentPoint::TopCenter => (0, 1),
                    AttachmentPoint::TopRight => (1, 1),
                    AttachmentPoint::MiddleLeft => (-1, 0),
                    AttachmentPoint::MiddleCenter => (0, 0),
                    AttachmentPoint::MiddleRight => (1, 0),
                    AttachmentPoint::BottomLeft => (-1, -1),
                    AttachmentPoint::BottomCenter => (0, -1),
                    AttachmentPoint::BottomRight => (1, -1),
                };
                let tb = approx_text_box_2d(
                    [m.insertion_point.x, m.insertion_point.y],
                    w,
                    total_h,
                    m.rotation,
                    ha,
                    va,
                );
                (format_handle(m.common.handle), lines.join(" "), tb, h)
            }
            _ => continue,
        };

        let tol = (text_h * 0.15).max(0.02);
        for fb in &footprints {
            let ox = tb[2].min(fb.max[0]) - tb[0].max(fb.min[0]);
            let oy = tb[3].min(fb.max[1]) - tb[1].max(fb.min[1]);
            if ox > tol && oy > tol {
                out.push(format!(
                    "{handle} ('{preview}' on {layer}) overlaps furniture bbox [{:.2},{:.2}]..[{:.2},{:.2}]",
                    fb.min[0], fb.min[1], fb.max[0], fb.max[1]
                ));
                break;
            }
        }
    }
    out
}
