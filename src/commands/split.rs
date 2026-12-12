use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::cad::io::{
    ensure_safe_output_path, open_document, parse_version, save_document, version_label,
    OpenMode, SaveOptions, SpaceSelector,
};
use crate::cad::ops::{
    apply_ops, ApplyOpsSummary, CadOp, ColorInput, LineWeightInput, PointInput, PolyPointInput,
};
use crate::cad::parcel::{
    analyze_parcel, resolve_frontage_edges, split_parcel, ParcelEdge, SplitMode,
};
use crate::cad::units::unit_from_code;
use crate::error::CadxError;
use crate::output::round4;

#[derive(Debug, Clone, Deserialize)]
pub struct SplitRequest {
    pub input: PathBuf,
    #[serde(default)]
    pub output: Option<PathBuf>,
    #[serde(default)]
    pub space: SpaceSelector,
    #[serde(default)]
    pub boundary_handle: Option<String>,
    #[serde(default)]
    pub boundary_layer: Option<String>,
    #[serde(default)]
    pub exclude_layers: Vec<String>,
    #[serde(default)]
    pub exclude_handles: Vec<String>,
    #[serde(default)]
    pub frontage_edges: Vec<usize>,
    #[serde(default)]
    pub frontage_selector: Option<String>,
    pub ratios: Vec<f64>,
    #[serde(default)]
    pub flip: bool,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub lot_names: Vec<String>,
    #[serde(default)]
    pub lot_colors: Vec<ColorInput>,
    #[serde(default)]
    pub divider_layer: Option<String>,
    #[serde(default)]
    pub lot_layer_prefix: Option<String>,
    #[serde(default)]
    pub label_layer: Option<String>,
    #[serde(default)]
    pub hatch_transparency: Option<f64>,
    #[serde(default)]
    pub label_height: Option<f64>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub binary_dxf: bool,
    #[serde(default)]
    pub strict: bool,
}

#[derive(Debug, Serialize)]
pub struct SplitLotDigest {
    pub name: String,
    pub gross_area: f64,
    pub excluded_area: f64,
    pub net_area: f64,
    pub net_pct: f64,
    pub frontage_length: f64,
    pub frontage_pct: f64,
    pub area_error_pct: f64,
    pub label_point: [f64; 2],
    pub vertices: Vec<[f64; 2]>,
}

#[derive(Debug, Serialize)]
pub struct SplitResponse {
    pub ok: bool,
    pub dry_run: bool,
    pub written: bool,
    pub input: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<&'static str>,
    pub version: String,
    pub bytes_written: u64,
    pub units: &'static str,
    pub boundary_handle: String,
    pub boundary_layer: String,
    pub total_gross_area: f64,
    pub total_excluded_area: f64,
    pub total_net_area: f64,
    pub frontage_edges_used: Vec<usize>,
    pub total_frontage_length: f64,
    pub flip: bool,
    pub dividers: Vec<[[f64; 2]; 2]>,
    pub lots: Vec<SplitLotDigest>,
    pub boundary_edges: Vec<ParcelEdge>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ops_summary: Option<ApplyOpsSummary>,
}

fn default_lot_colors() -> [ColorInput; 6] {
    [
        ColorInput::Name("#0ea5e9".to_string()),
        ColorInput::Name("#10b981".to_string()),
        ColorInput::Name("#f59e0b".to_string()),
        ColorInput::Name("#ec4899".to_string()),
        ColorInput::Name("#8b5cf6".to_string()),
        ColorInput::Name("#ef4444".to_string()),
    ]
}

fn parse_split_mode(raw: Option<&str>) -> Result<SplitMode, CadxError> {
    match raw.unwrap_or("frontage_and_area").trim().to_ascii_lowercase().as_str() {
        "frontage_and_area" | "frontage" | "frente_area" => Ok(SplitMode::FrontageAndArea),
        "parallel" | "paralelo" => Ok(SplitMode::Parallel),
        other => Err(CadxError::InvalidOperation(format!(
            "unsupported split mode '{other}' (use frontage_and_area or parallel)"
        ))),
    }
}

pub fn run(req: &SplitRequest) -> Result<SplitResponse, CadxError> {
    if !req.input.exists() {
        return Err(CadxError::FileNotFound(req.input.display().to_string()));
    }
    if !req.dry_run {
        let out = req.output.as_deref().ok_or_else(|| {
            CadxError::InvalidOperation(
                "output path is required unless dry_run=true".to_string(),
            )
        })?;
        ensure_safe_output_path(Some(&req.input), out, req.overwrite)?;
    }

    let target_version = req.version.as_deref().map(parse_version).transpose()?;
    let open_mode = if req.strict {
        OpenMode::Strict
    } else {
        OpenMode::Failsafe
    };
    let split_mode = parse_split_mode(req.mode.as_deref())?;

    let mut loaded = open_document(&req.input, open_mode)?;
    let analysis = analyze_parcel(
        &loaded.document,
        &req.space,
        req.boundary_handle.as_deref(),
        req.boundary_layer.as_deref(),
        &req.exclude_layers,
        &req.exclude_handles,
    )?;

    let frontage_used = resolve_frontage_edges(
        &analysis,
        &req.frontage_edges,
        req.frontage_selector.as_deref(),
    )?;
    let result = split_parcel(
        &analysis,
        &frontage_used,
        &req.ratios,
        req.flip,
        split_mode,
        &req.lot_names,
    )?;

    let units = unit_from_code(loaded.document.header.insertion_units).symbol;
    let diag = ((analysis.gross_area.sqrt()) * 0.045).max(0.5);
    let label_h = req.label_height.unwrap_or(diag);
    let hatch_tr = req.hatch_transparency.unwrap_or(0.65);
    let div_layer = req
        .divider_layer
        .clone()
        .unwrap_or_else(|| "DIVISA_SUBDIVISAO".to_string());
    let lot_prefix = req
        .lot_layer_prefix
        .clone()
        .unwrap_or_else(|| "LOTE".to_string());
    let lbl_layer = req
        .label_layer
        .clone()
        .unwrap_or_else(|| "TEXTO_SUBDIVISAO".to_string());

    let palette = default_lot_colors();
    let mut ops: Vec<CadOp> = Vec::new();
    ops.push(CadOp::CreateLayer {
        name: div_layer.clone(),
        color: Some(ColorInput::Name("red".to_string())),
        line_weight: Some(LineWeightInput::Mm(0.50)),
        line_type: Some("DASHED".to_string()),
        transparency: None,
        frozen: false,
        locked: false,
        off: false,
        plottable: None,
    });
    ops.push(CadOp::CreateLayer {
        name: lbl_layer.clone(),
        color: Some(ColorInput::Name("white".to_string())),
        line_weight: Some(LineWeightInput::Mm(0.25)),
        line_type: None,
        transparency: None,
        frozen: false,
        locked: false,
        off: false,
        plottable: None,
    });

    for (idx, lot) in result.lots.iter().enumerate() {
        let color = req
            .lot_colors
            .get(idx)
            .cloned()
            .unwrap_or_else(|| palette[idx % palette.len()].clone());
        let layer_name = format!("{lot_prefix}_{:02}", idx + 1);
        let hatch_layer = format!("{layer_name}_HATCH");

        ops.push(CadOp::CreateLayer {
            name: layer_name.clone(),
            color: Some(color.clone()),
            line_weight: Some(LineWeightInput::Mm(0.35)),
            line_type: None,
            transparency: None,
            frozen: false,
            locked: false,
            off: false,
            plottable: None,
        });
        ops.push(CadOp::CreateLayer {
            name: hatch_layer.clone(),
            color: Some(color.clone()),
            line_weight: Some(LineWeightInput::Mm(0.15)),
            line_type: None,
            transparency: Some(hatch_tr),
            frozen: false,
            locked: false,
            off: false,
            plottable: None,
        });

        let outer_pts: Vec<PolyPointInput> = lot
            .outer_ring
            .iter()
            .map(|&p| PolyPointInput::P2(p))
            .collect();
        ops.push(CadOp::AddPolyline {
            layer: Some(layer_name),
            color: Some(ColorInput::Name("bylayer".to_string())),
            line_weight: Some(LineWeightInput::Name("bylayer".to_string())),
            line_type: None,
            transparency: None,
            space: Some(req.space.clone()),
            points: outer_pts,
            closed: true,
        });

        for shape in &lot.net_shapes {
            if shape.is_empty() || shape[0].len() < 3 {
                continue;
            }
            let points: Vec<PolyPointInput> = shape[0]
                .iter()
                .map(|&p| PolyPointInput::P2(p))
                .collect();
            let holes: Vec<Vec<PolyPointInput>> = shape[1..]
                .iter()
                .filter(|r| r.len() >= 3)
                .map(|r| r.iter().map(|&p| PolyPointInput::P2(p)).collect())
                .collect();
            ops.push(CadOp::AddHatch {
                layer: Some(hatch_layer.clone()),
                color: Some(color.clone()),
                transparency: Some(hatch_tr),
                space: Some(req.space.clone()),
                points,
                holes,
                pattern: Some("SOLID".to_string()),
                scale: 1.0,
                angle_deg: 0.0,
            });
        }

        let label_text = format!(
            "{}\\P{:.2} {unit}^2 ({:.2}%)\\PFrente: {:.2} {unit}",
            lot.name,
            lot.net_area,
            lot.net_pct,
            lot.frontage_length,
            unit = units
        );
        ops.push(CadOp::AddMtext {
            layer: Some(lbl_layer.clone()),
            color: Some(color),
            space: Some(req.space.clone()),
            position: PointInput::P2(lot.label_point),
            value: label_text,
            height: label_h,
            width: None,
            rotation_deg: 0.0,
            attachment: Some("middle_center".to_string()),
            background_mask: true,
            background_color: None,
            background_scale: Some(1.35),
            text_frame: true,
        });
    }

    for &(p1, p2) in &result.dividers {
        ops.push(CadOp::AddLine {
            layer: Some(div_layer.clone()),
            color: Some(ColorInput::Name("red".to_string())),
            line_weight: Some(LineWeightInput::Mm(0.50)),
            line_type: Some("DASHED".to_string()),
            transparency: None,
            space: Some(req.space.clone()),
            start: PointInput::P2(p1),
            end: PointInput::P2(p2),
        });
    }

    let ops_summary = if req.dry_run {
        None
    } else {
        Some(apply_ops(&mut loaded.document, &ops)?)
    };

    let lot_digests: Vec<SplitLotDigest> = result
        .lots
        .into_iter()
        .map(|l| SplitLotDigest {
            name: l.name,
            gross_area: round4(l.gross_area),
            excluded_area: round4(l.excluded_area),
            net_area: round4(l.net_area),
            net_pct: round4(l.net_pct),
            frontage_length: round4(l.frontage_length),
            frontage_pct: round4(l.frontage_pct),
            area_error_pct: round4(l.area_error_pct),
            label_point: [round4(l.label_point[0]), round4(l.label_point[1])],
            vertices: l
                .outer_ring
                .into_iter()
                .map(|p| [round4(p[0]), round4(p[1])])
                .collect(),
        })
        .collect();
    let dividers: Vec<[[f64; 2]; 2]> = result
        .dividers
        .into_iter()
        .map(|(a, b)| [[round4(a[0]), round4(a[1])], [round4(b[0]), round4(b[1])]])
        .collect();

    if req.dry_run {
        let ver = target_version.unwrap_or(loaded.document.version);
        return Ok(SplitResponse {
            ok: true,
            dry_run: true,
            written: false,
            input: req.input.display().to_string(),
            output: req.output.as_ref().map(|p| p.display().to_string()),
            format: None,
            version: version_label(ver),
            bytes_written: 0,
            units,
            boundary_handle: analysis.boundary_handle,
            boundary_layer: analysis.boundary_layer,
            total_gross_area: round4(analysis.gross_area),
            total_excluded_area: round4(analysis.excluded_area),
            total_net_area: round4(analysis.net_area),
            frontage_edges_used: result.frontage_edges_used,
            total_frontage_length: round4(result.total_frontage_length),
            flip: req.flip,
            dividers,
            lots: lot_digests,
            boundary_edges: analysis.edges,
            ops_summary,
        });
    }

    let out_path = req.output.as_deref().expect("checked non-none above");
    let save_opts = SaveOptions {
        overwrite: req.overwrite,
        version: target_version,
        binary_dxf: req.binary_dxf,
    };
    let saved = save_document(&mut loaded.document, out_path, &save_opts)?;

    Ok(SplitResponse {
        ok: true,
        dry_run: false,
        written: true,
        input: req.input.display().to_string(),
        output: Some(saved.path.display().to_string()),
        format: Some(saved.format.as_str()),
        version: version_label(saved.version),
        bytes_written: saved.bytes_written,
        units,
        boundary_handle: analysis.boundary_handle,
        boundary_layer: analysis.boundary_layer,
        total_gross_area: round4(analysis.gross_area),
        total_excluded_area: round4(analysis.excluded_area),
        total_net_area: round4(analysis.net_area),
        frontage_edges_used: result.frontage_edges_used,
        total_frontage_length: round4(result.total_frontage_length),
        flip: req.flip,
        dividers,
        lots: lot_digests,
        boundary_edges: analysis.edges,
        ops_summary,
    })
}
