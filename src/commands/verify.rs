use std::collections::BTreeMap;
use std::path::PathBuf;

use acadrust::objects::ObjectType;
use serde::{Deserialize, Serialize};

use crate::cad::cache::open_cached;
use crate::cad::geometry::effective_entity_layer;
use crate::cad::io::{collect_space_entities, OpenMode, SpaceSelector};
use crate::cad::pdf_ref::{parse_mediaboxes, PdfPageBox};
use crate::cad::plot::{plot_pdf, MarginsMm, Orientation, PaperSelection, PlotOptions, PlotStyle};
use crate::commands::lint;
use crate::error::CadxError;

#[derive(Debug, Clone, Deserialize)]
pub struct VerifyRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub space: SpaceSelector,
    #[serde(default = "default_paper")]
    pub paper: String,
    #[serde(default = "default_orientation")]
    pub orientation: String,
    #[serde(default)]
    pub margin_mm: Option<f64>,
    #[serde(default)]
    pub margins_mm: Option<MarginsMm>,
    #[serde(default)]
    pub pdf_path: Option<PathBuf>,
    #[serde(default = "default_gap_tol")]
    pub gap_tolerance: f64,
    #[serde(default)]
    pub include_audit: bool,
    #[serde(default)]
    pub strict: bool,
}

fn default_paper() -> String {
    "auto".to_string()
}
fn default_orientation() -> String {
    "auto".to_string()
}
fn default_gap_tol() -> f64 {
    5.0
}

#[derive(Debug, Serialize)]
pub struct VerifyCheck {
    pub rule: &'static str,
    pub passed: bool,
    pub issues: usize,
    pub message: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub samples: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct PdfVerifyCheck {
    pub path: String,
    pub valid_header: bool,
    pub pages: Vec<PdfPageBox>,
}

#[derive(Debug, Serialize)]
pub struct VerifyResponse {
    pub ok: bool,
    pub passed: bool,
    pub file: String,
    pub space: String,
    pub paper: String,
    pub paper_source: &'static str,
    pub page_size_mm: [f64; 2],
    pub requested_margins_mm: MarginsMm,
    pub actual_margins_mm: MarginsMm,
    pub margin_ok: bool,
    pub verified_area_labels: usize,
    pub failed_checks: Vec<&'static str>,
    pub checks: Vec<VerifyCheck>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdf_check: Option<PdfVerifyCheck>,
}

pub fn run(req: &VerifyRequest) -> Result<VerifyResponse, CadxError> {
    let lint_resp = lint::run(&lint::LintRequest {
        path: req.path.clone(),
        space: req.space.clone(),
        gap_tolerance: req.gap_tolerance,
        dup_tolerance: 1e-3,
        max_samples: 20,
        include_audit: req.include_audit,
        strict: req.strict,
        fix: false,
        output: None,
        overwrite: false,
        fix_purge: true,
    })?;

    let paper = PaperSelection::parse(&req.paper)?;
    let orientation = Orientation::parse(&req.orientation)?;
    let margins = req
        .margins_mm
        .or_else(|| req.margin_mm.map(MarginsMm::uniform));
    let mode = if req.strict {
        OpenMode::Strict
    } else {
        OpenMode::Failsafe
    };
    let (loaded, _) = open_cached(&req.path, mode)?;
    let plot_space = if matches!(req.space, SpaceSelector::All) {
        let mut sheet_layout: Option<String> = None;
        for obj in loaded.document.objects.values() {
            if let ObjectType::Layout(layout) = obj {
                if !layout.name.eq_ignore_ascii_case("Model")
                    && layout.paper_width > 0.0
                    && layout.paper_height > 0.0
                {
                    let candidate = SpaceSelector::Layout(layout.name.clone());
                    if let Ok(ents) = collect_space_entities(&loaded.document, &candidate) {
                        if ents
                            .iter()
                            .any(|e| effective_entity_layer(e, None).eq_ignore_ascii_case("PRANCHA-MARGEM"))
                        {
                            sheet_layout = Some(layout.name.clone());
                            break;
                        }
                    }
                }
            }
        }
        sheet_layout
            .map(SpaceSelector::Layout)
            .unwrap_or_else(|| req.space.clone())
    } else {
        req.space.clone()
    };
    let plot_res = plot_pdf(
        &loaded.document,
        &PlotOptions {
            space: plot_space,
            filter: Default::default(),
            region: None,
            paper,
            orientation,
            margins,
            show_frame: true,
            show_labels: true,
            show_legend: false,
            layer_descriptions: BTreeMap::new(),
            include_hidden: false,
            monochrome: false,
            style: PlotStyle::Color,
            locale: None,
            title: None,
            plot_style_table: None,
        },
    )?;

    let find_rule = |name: &str| -> (usize, Vec<String>) {
        lint_resp
            .checks
            .iter()
            .find(|c| c.rule == name)
            .map(|c| (c.count, c.samples.clone()))
            .unwrap_or((0, Vec::new()))
    };

    let mut checks = Vec::new();

    // Gate (a): no loose entities on layer "0"
    let (l0_cnt, l0_samples) = find_rule("layer_zero_entities");
    checks.push(VerifyCheck {
        rule: "no_layer_zero_entities",
        passed: l0_cnt == 0,
        issues: l0_cnt,
        message: if l0_cnt == 0 {
            "All entities are organized on semantic layers.".to_string()
        } else {
            format!("{l0_cnt} entity(ies) found on layer '0'; move them to semantic layers (e.g., ARQ-PISO, ARQ-PAREDE, ARQ-TEXTO).")
        },
        samples: l0_samples,
    });

    // Gate (b): closed area polylines (no open or line-loop boundaries)
    let (nc_cnt, mut nc_samples) = find_rule("nearly_closed_polylines");
    let (oa_cnt, oa_samples) = find_rule("open_area_boundaries");
    nc_samples.extend(oa_samples);
    let closed_issues = nc_cnt + oa_cnt;
    checks.push(VerifyCheck {
        rule: "closed_area_polylines",
        passed: closed_issues == 0,
        issues: closed_issues,
        message: if closed_issues == 0 {
            "All area/room/perimeter polylines are closed native LWPOLYLINEs.".to_string()
        } else {
            format!("{closed_issues} open area polyline(s) or loose LINE loops detected.")
        },
        samples: nc_samples,
    });

    // Gate (b2): native TEXT/MTEXT and native DIMENSION entities
    let (st_cnt, mut nat_samples) = find_rule("exploded_stroke_text");
    let (nd_cnt, nd_samples) = find_rule("non_native_dimensions");
    nat_samples.extend(nd_samples);
    let native_issues = st_cnt + nd_cnt;
    checks.push(VerifyCheck {
        rule: "native_text_and_dimensions",
        passed: native_issues == 0,
        issues: native_issues,
        message: if native_issues == 0 {
            "All annotations use native CAD TEXT/MTEXT and DIMENSION entities.".to_string()
        } else {
            format!("{native_issues} exploded stroke-text cluster(s) or non-native LINE+TEXT dimension(s) detected.")
        },
        samples: nat_samples,
    });

    // Gate (c): exact match between CAD geometry areas and annotated area labels
    let (ua_cnt, ua_samples) = find_rule("unverified_area_labels");
    checks.push(VerifyCheck {
        rule: "verified_area_annotations",
        passed: ua_cnt == 0,
        issues: ua_cnt,
        message: if ua_cnt == 0 {
            format!(
                "Verified {} area annotation(s) matching CAD polygon geometry.",
                lint_resp.verified_area_labels
            )
        } else {
            format!("{ua_cnt} area annotation(s) disagree (>2%) with CAD geometry.")
        },
        samples: ua_samples,
    });

    // Gate (c2): no TEXT/MTEXT annotations overlapping furniture/fixture footprints
    let (tof_cnt, tof_samples) = find_rule("text_overlaps_furniture");
    checks.push(VerifyCheck {
        rule: "text_overlaps_furniture",
        passed: tof_cnt == 0,
        issues: tof_cnt,
        message: if tof_cnt == 0 {
            "No TEXT/MTEXT annotations overlap furniture or fixture footprints.".to_string()
        } else {
            format!("{tof_cnt} TEXT/MTEXT annotation(s) overlap furniture or fixture footprints.")
        },
        samples: tof_samples,
    });

    // Gate (d): sheet margins & framing
    let mut pdf_check = None;
    let mut pdf_err: Option<String> = None;
    if let Some(ref pdf_path) = req.pdf_path {
        if !pdf_path.exists() {
            pdf_err = Some(format!("PDF file not found: {}", pdf_path.display()));
        } else {
            let bytes = std::fs::read(pdf_path).map_err(|e| {
                CadxError::IoError(format!("failed to read '{}': {e}", pdf_path.display()))
            })?;
            let valid_header = bytes.starts_with(b"%PDF-");
            let pages = parse_mediaboxes(&bytes);
            if !valid_header || pages.is_empty() {
                pdf_err = Some(format!(
                    "invalid or empty PDF MediaBox in '{}'",
                    pdf_path.display()
                ));
            }
            pdf_check = Some(PdfVerifyCheck {
                path: pdf_path.display().to_string(),
                valid_header,
                pages,
            });
        }
    }

    let framing_ok = plot_res.entities_rendered > 0 && plot_res.margin_ok && pdf_err.is_none();
    let mut framing_samples = Vec::new();
    if let Some(err) = pdf_err {
        framing_samples.push(err);
    }
    checks.push(VerifyCheck {
        rule: "sheet_margins_and_framing",
        passed: framing_ok,
        issues: usize::from(!framing_ok),
        message: if framing_ok {
            format!(
                "{} ({}) margins OK: actual {:.1}/{:.1}/{:.1}/{:.1} mm >= requested {:.1}/{:.1}/{:.1}/{:.1} mm ({} entities).",
                plot_res.paper,
                plot_res.paper_source,
                plot_res.actual_margins_mm.top,
                plot_res.actual_margins_mm.right,
                plot_res.actual_margins_mm.bottom,
                plot_res.actual_margins_mm.left,
                plot_res.requested_margins_mm.top,
                plot_res.requested_margins_mm.right,
                plot_res.requested_margins_mm.bottom,
                plot_res.requested_margins_mm.left,
                plot_res.entities_rendered
            )
        } else {
            format!(
                "Sheet framing/margins check failed (entities_rendered={}, margin_ok={}).",
                plot_res.entities_rendered, plot_res.margin_ok
            )
        },
        samples: framing_samples,
    });

    if req.include_audit {
        if let Some(ref audit) = lint_resp.audit {
            checks.push(VerifyCheck {
                rule: "structural_audit",
                passed: audit.clean,
                issues: audit.errors + audit.warnings,
                message: if audit.clean {
                    "Document structural audit is clean.".to_string()
                } else {
                    format!(
                        "Audit reported {} error(s) and {} warning(s).",
                        audit.errors, audit.warnings
                    )
                },
                samples: audit
                    .top_issues
                    .iter()
                    .map(|i| format!("{}: {}", i.code, i.message))
                    .collect(),
            });
        }
    }

    let failed_checks: Vec<&'static str> = checks
        .iter()
        .filter(|c| !c.passed)
        .map(|c| c.rule)
        .collect();
    let passed = failed_checks.is_empty();

    Ok(VerifyResponse {
        ok: true,
        passed,
        file: req.path.display().to_string(),
        space: req.space.label(),
        paper: plot_res.paper,
        paper_source: plot_res.paper_source,
        page_size_mm: plot_res.page_size_mm,
        requested_margins_mm: plot_res.requested_margins_mm,
        actual_margins_mm: plot_res.actual_margins_mm,
        margin_ok: plot_res.margin_ok,
        verified_area_labels: lint_resp.verified_area_labels,
        failed_checks,
        checks,
        pdf_check,
    })
}
