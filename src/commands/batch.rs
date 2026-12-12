use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cad::geometry::wildcard_match;
use crate::cad::io::{file_sha256, SpaceSelector};
use crate::commands::{convert, inspect, lint, plot};
use crate::error::CadxError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchAction {
    Inspect,
    Lint,
    Plot,
    Convert,
}

impl BatchAction {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Inspect => "inspect",
            Self::Lint => "lint",
            Self::Plot => "plot",
            Self::Convert => "convert",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct BatchRequest {
    pub inputs: Vec<String>,
    pub action: BatchAction,
    #[serde(default)]
    pub output_dir: Option<PathBuf>,
    #[serde(default)]
    pub paper: Option<String>,
    #[serde(default)]
    pub orientation: Option<String>,
    #[serde(default)]
    pub margin_mm: Option<f64>,
    #[serde(default)]
    pub monochrome: bool,
    #[serde(default = "default_true")]
    pub show_frame: bool,
    #[serde(default)]
    pub target_ext: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub strict: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize)]
pub struct BatchItemResult {
    pub file: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct BatchResponse {
    pub ok: bool,
    pub action: &'static str,
    pub total: usize,
    pub succeeded: usize,
    pub failed: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub duplicate_groups: Vec<Vec<String>>,
    pub results: Vec<BatchItemResult>,
}

fn is_cad_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| matches!(ext.to_ascii_lowercase().as_str(), "dwg" | "dxf"))
        .unwrap_or(false)
}

fn expand_inputs(inputs: &[String]) -> Result<Vec<PathBuf>, CadxError> {
    if inputs.is_empty() {
        return Err(CadxError::InvalidOperation(
            "batch requires at least one input path, directory, or wildcard pattern".to_string(),
        ));
    }

    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    for raw in inputs {
        let p = Path::new(raw);
        if p.is_file() {
            seen.insert(p.to_path_buf());
            continue;
        }
        if p.is_dir() {
            let entries = std::fs::read_dir(p).map_err(|e| {
                CadxError::IoError(format!("cannot read directory '{}': {e}", p.display()))
            })?;
            for entry in entries.flatten() {
                let ep = entry.path();
                if ep.is_file() && is_cad_file(&ep) {
                    seen.insert(ep);
                }
            }
            continue;
        }
        if raw.contains('*') || raw.contains('?') {
            let dir = p
                .parent()
                .filter(|d| !d.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            let pat = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(raw.as_str());
            if dir.is_dir() {
                let entries = std::fs::read_dir(dir).map_err(|e| {
                    CadxError::IoError(format!("cannot read directory '{}': {e}", dir.display()))
                })?;
                for entry in entries.flatten() {
                    let ep = entry.path();
                    if ep.is_file() {
                        let fname = ep.file_name().and_then(|n| n.to_str()).unwrap_or("");
                        if wildcard_match(pat, fname) && is_cad_file(&ep) {
                            seen.insert(ep);
                        }
                    }
                }
            }
            continue;
        }
        // Keep missing explicit file so individual result records FileNotFound cleanly unless nothing matches.
        seen.insert(p.to_path_buf());
    }

    if seen.is_empty() {
        return Err(CadxError::FileNotFound(format!(
            "no .dwg/.dxf files matched inputs: {}",
            inputs.join(", ")
        )));
    }
    Ok(seen.into_iter().collect())
}

fn target_output_path(
    input: &Path,
    output_dir: Option<&PathBuf>,
    ext: &str,
) -> Result<PathBuf, CadxError> {
    let dir = output_dir.ok_or_else(|| {
        CadxError::InvalidOperation(
            "output_dir is required for batch plot and convert actions".to_string(),
        )
    })?;
    let stem = input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("drawing");
    let clean_ext = ext.trim_start_matches('.');
    Ok(dir.join(format!("{stem}.{clean_ext}")))
}

pub fn run(req: &BatchRequest) -> Result<BatchResponse, CadxError> {
    let files = expand_inputs(&req.inputs)?;
    if matches!(req.action, BatchAction::Plot | BatchAction::Convert) {
        if let Some(ref dir) = req.output_dir {
            std::fs::create_dir_all(dir).map_err(|e| {
                CadxError::IoError(format!(
                    "failed to create output directory '{}': {e}",
                    dir.display()
                ))
            })?;
        } else {
            return Err(CadxError::InvalidOperation(
                "output_dir is required for batch plot and convert actions".to_string(),
            ));
        }
    }

    let results: Vec<BatchItemResult> = files
        .par_iter()
        .map(|path| execute_one(path, req))
        .collect();

    let mut dup_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for item in &results {
        if let Some(ref h) = item.sha256 {
            dup_map.entry(h.clone()).or_default().push(item.file.clone());
        }
    }
    let duplicate_groups: Vec<Vec<String>> = dup_map
        .into_values()
        .filter(|group| group.len() > 1)
        .collect();

    let total = results.len();
    let succeeded = results.iter().filter(|r| r.ok).count();
    let failed = total - succeeded;

    Ok(BatchResponse {
        ok: failed == 0,
        action: req.action.as_str(),
        total,
        succeeded,
        failed,
        duplicate_groups,
        results,
    })
}

fn execute_one(path: &Path, req: &BatchRequest) -> BatchItemResult {
    let file_str = path.display().to_string();
    match req.action {
        BatchAction::Inspect => {
            let outcome = inspect::run(&inspect::InspectRequest {
                path: path.to_path_buf(),
                space: SpaceSelector::Model,
                audit: false,
                strict: req.strict,
                recover: false,
                max_layers: 50,
                max_blocks: 50,
                include_system_blocks: false,
            });
            match outcome {
                Ok(resp) => BatchItemResult {
                    file: file_str,
                    ok: true,
                    sha256: Some(resp.sha256.clone()),
                    output: None,
                    summary: serde_json::to_value(resp).ok(),
                    error: None,
                },
                Err(e) => BatchItemResult {
                    file: file_str,
                    ok: false,
                    sha256: file_sha256(path).ok(),
                    output: None,
                    summary: None,
                    error: Some(e.to_string()),
                },
            }
        }
        BatchAction::Lint => {
            let outcome = lint::run(&lint::LintRequest {
                path: path.to_path_buf(),
                space: SpaceSelector::Model,
                gap_tolerance: 5.0,
                dup_tolerance: 1e-3,
                max_samples: 10,
                include_audit: false,
                strict: req.strict,
                fix: false,
                output: None,
                overwrite: false,
                fix_purge: true,
            });
            match outcome {
                Ok(resp) => BatchItemResult {
                    file: file_str,
                    ok: true,
                    sha256: file_sha256(path).ok(),
                    output: None,
                    summary: serde_json::to_value(resp).ok(),
                    error: None,
                },
                Err(e) => BatchItemResult {
                    file: file_str,
                    ok: false,
                    sha256: None,
                    output: None,
                    summary: None,
                    error: Some(e.to_string()),
                },
            }
        }
        BatchAction::Plot => {
            let out_res = target_output_path(path, req.output_dir.as_ref(), "pdf");
            match out_res {
                Ok(out) => {
                    let outcome = plot::run(&plot::PlotRequest {
                        path: path.to_path_buf(),
                        output: out,
                        png_output: None,
                        paper: req.paper.clone().unwrap_or_else(|| "auto".to_string()),
                        orientation: req
                            .orientation
                            .clone()
                            .unwrap_or_else(|| "auto".to_string()),
                        margin_mm: req.margin_mm,
                        margins_mm: None,
                        space: SpaceSelector::Model,
                        filter: Default::default(),
                        region: None,
                        show_frame: req.show_frame,
                        show_labels: true,
                        show_legend: true,
                        layer_descriptions: Default::default(),
                        include_hidden: false,
                        monochrome: req.monochrome,
                        style: None,
                        ctb: None,
                        all_layouts: false,
                        locale: None,
                        title: None,
                        overwrite: req.overwrite,
                        strict: req.strict,
                        inline_png: false,
                        preview_width: 1200,
                        preview_height: 850,
                    });
                    match outcome {
                        Ok(resp) => BatchItemResult {
                            file: file_str,
                            ok: true,
                            sha256: None,
                            output: Some(resp.output.clone()),
                            summary: serde_json::to_value(resp).ok(),
                            error: None,
                        },
                        Err(e) => BatchItemResult {
                            file: file_str,
                            ok: false,
                            sha256: None,
                            output: None,
                            summary: None,
                            error: Some(e.to_string()),
                        },
                    }
                }
                Err(e) => BatchItemResult {
                    file: file_str,
                    ok: false,
                    sha256: None,
                    output: None,
                    summary: None,
                    error: Some(e.to_string()),
                },
            }
        }
        BatchAction::Convert => {
            let ext = req.target_ext.as_deref().unwrap_or("dxf");
            let out_res = target_output_path(path, req.output_dir.as_ref(), ext);
            match out_res {
                Ok(out) => {
                    let outcome = convert::run(&convert::ConvertRequest {
                        input: path.to_path_buf(),
                        output: out,
                        version: req.version.clone(),
                        binary_dxf: false,
                        overwrite: req.overwrite,
                        strict: req.strict,
                        recover: false,
                    });
                    match outcome {
                        Ok(resp) => BatchItemResult {
                            file: file_str,
                            ok: true,
                            sha256: None,
                            output: Some(resp.output.clone()),
                            summary: serde_json::to_value(resp).ok(),
                            error: None,
                        },
                        Err(e) => BatchItemResult {
                            file: file_str,
                            ok: false,
                            sha256: None,
                            output: None,
                            summary: None,
                            error: Some(e.to_string()),
                        },
                    }
                }
                Err(e) => BatchItemResult {
                    file: file_str,
                    ok: false,
                    sha256: None,
                    output: None,
                    summary: None,
                    error: Some(e.to_string()),
                },
            }
        }
    }
}
