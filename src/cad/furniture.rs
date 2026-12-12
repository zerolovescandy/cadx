use acadrust::entities::AttachmentPoint;
use acadrust::CadDocument;

use crate::cad::arch::{
    add_ent, ensure_layer_styled, make_closed_bulge_polyline, make_closed_polyline, make_line,
    make_mtext_label,
};
use crate::cad::block_library::{
    embedded_block_actual_size, emit_embedded_block, EmbeddedBlockId, EmbeddedEmitOptions,
};
use crate::cad::io::SpaceSelector;
use crate::cad::ops::{ApplyOpsSummary, LineWeightInput};
use crate::error::CadxError;

#[derive(Debug, Clone, Copy)]
struct LocalXform {
    cx: f64,
    cy: f64,
    sin_a: f64,
    cos_a: f64,
    sx: f64,
}

impl LocalXform {
    fn new(center: [f64; 2], angle_deg: f64, flip_x: bool) -> Self {
        let (sin_a, cos_a) = angle_deg.to_radians().sin_cos();
        Self {
            cx: center[0],
            cy: center[1],
            sin_a,
            cos_a,
            sx: if flip_x { -1.0 } else { 1.0 },
        }
    }

    fn pt(&self, lx: f64, ly: f64) -> [f64; 2] {
        let x = lx * self.sx;
        [
            self.cx + x * self.cos_a - ly * self.sin_a,
            self.cy + x * self.sin_a + ly * self.cos_a,
        ]
    }
}

fn canonical_kind(raw: &str) -> Result<(&'static str, f64, f64, bool), CadxError> {
    let norm: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| match c {
            '-' | ' ' => '_',
            other => other,
        })
        .collect();
    let spec = match norm.as_str() {
        "sofa_3" | "sofa" | "couch_3" | "sofa3" => ("sofa_3", 2.20, 0.90, false),
        "sofa_2" | "loveseat" | "sofa2" => ("sofa_2", 1.62, 0.90, false),
        "sofa_l" | "sectional" | "sofa_canto" => ("sofa_l", 2.40, 1.52, false),
        "armchair" | "poltrona" | "chair_lounge" => ("armchair", 0.96, 0.88, false),
        "chair_wood" | "poltrona_madeira" => ("chair_wood", 0.80, 0.85, false),
        "coffee_table" | "mesa_centro" => ("coffee_table", 1.20, 0.60, false),
        "tv_rack" | "rack" | "rack_tv" | "media_console" => ("tv_rack", 1.60, 0.50, false),
        "dining_table_4" | "mesa_jantar_4" | "dining_4" => ("dining_table_4", 1.35, 0.85, false),
        "dining_table_6" | "mesa_jantar_6" | "dining_6" => ("dining_table_6", 1.85, 0.95, false),
        "bed_double" | "cama_casal" | "queen_bed" | "double_bed" => ("bed_double", 1.65, 2.00, false),
        "bed_single" | "cama_solteiro" | "single_bed" => ("bed_single", 0.90, 2.00, false),
        "nightstand" | "criado_mudo" | "mesa_cabeceira" => ("nightstand", 0.56, 0.40, false),
        "wardrobe" | "guarda_roupa" | "armario" | "closet" => ("wardrobe", 1.80, 0.60, false),
        "desk" | "escrivaninha" | "study_desk" => ("desk", 1.25, 1.15, false),
        "kitchen_counter" | "bancada_cozinha" | "bancada" | "counter_sink" => {
            ("kitchen_counter", 2.00, 0.62, false)
        }
        "stove_4" | "fogao" | "stove" | "cooktop" => ("stove_4", 0.72, 0.65, false),
        "fridge" | "geladeira" | "refrigerator" => ("fridge", 0.84, 0.70, false),
        "washer" | "maquina_lavar" | "laundry" => ("washer", 0.65, 0.65, true),
        "toilet" | "vaso_sanitario" | "wc" | "bacia" => ("toilet", 0.44, 0.68, true),
        "sink_vanity" | "lavatorio" | "pia_banheiro" | "vanity" => ("sink_vanity", 0.80, 0.52, true),
        "shower" | "box" | "box_banheiro" => ("shower", 0.90, 0.90, true),
        "bathtub" | "banheira" | "tub" => ("bathtub", 1.52, 0.76, true),
        "outdoor_set" | "mesa_varanda" | "bistro_set" => ("outdoor_set", 1.35, 0.80, false),
        "lounger" | "espreguicadeira" => ("lounger", 1.90, 0.68, false),
        _ => {
            return Err(CadxError::InvalidOperation(format!(
                "unsupported furniture kind '{raw}' (available: sofa_3, sofa_2, sofa_l, armchair, chair_wood, coffee_table, tv_rack, dining_table_4, dining_table_6, bed_double, bed_single, nightstand, wardrobe, desk, kitchen_counter, stove_4, fridge, washer, toilet, sink_vanity, shower, bathtub, outdoor_set, lounger)"
            )));
        }
    };
    Ok(spec)
}

fn emit_rect_beveled(
    doc: &mut CadDocument,
    xf: &LocalXform,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    r: f64,
    lw_mm: f64,
    layer: &str,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<(), CadxError> {
    let rad = r.min(0.4 * (x1 - x0).abs()).min(0.4 * (y1 - y0).abs());
    let ent = if rad > 1e-4 {
        let bulge = (std::f64::consts::FRAC_PI_4 * 0.5).tan();
        make_closed_bulge_polyline(
            doc,
            &[
                (xf.pt(x0 + rad, y0), 0.0),
                (xf.pt(x1 - rad, y0), bulge),
                (xf.pt(x1, y0 + rad), 0.0),
                (xf.pt(x1, y1 - rad), bulge),
                (xf.pt(x1 - rad, y1), 0.0),
                (xf.pt(x0 + rad, y1), bulge),
                (xf.pt(x0, y1 - rad), 0.0),
                (xf.pt(x0, y0 + rad), bulge),
            ],
            layer,
            None,
            Some(&LineWeightInput::Mm(lw_mm)),
            summary,
        )?
    } else {
        make_closed_polyline(
            doc,
            &[xf.pt(x0, y0), xf.pt(x1, y0), xf.pt(x1, y1), xf.pt(x0, y1)],
            layer,
            None,
            Some(&LineWeightInput::Mm(lw_mm)),
            summary,
        )?
    };
    add_ent(doc, ent, space, summary)?;
    Ok(())
}

fn emit_line_local(
    doc: &mut CadDocument,
    xf: &LocalXform,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    lw_mm: f64,
    layer: &str,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<(), CadxError> {
    let l = make_line(
        doc,
        xf.pt(x0, y0),
        xf.pt(x1, y1),
        layer,
        None,
        Some(&LineWeightInput::Mm(lw_mm)),
        None,
        summary,
    )?;
    add_ent(doc, l, space, summary)?;
    Ok(())
}

/// Native orientation convention for all directional furniture/fixtures at `angle_deg = 0.0`:
/// - Back / wall-resting side is at `+Y` (North).
/// - Front / user-facing side faces `-Y` (South).
/// CCW rotation (`angle_deg`): `0° = faces South (-Y)`, `90° = faces East (+X)`,
/// `180° = faces North (+Y)`, `270° = faces West (-X)`.
fn parse_cardinal_facing(raw: &str) -> Result<f64, CadxError> {
    let norm = raw.trim().to_ascii_lowercase();
    match norm.as_str() {
        "south" | "sul" | "s" | "-y" => Ok(0.0),
        "east" | "leste" | "e" | "l" | "+x" => Ok(90.0),
        "north" | "norte" | "n" | "+y" => Ok(180.0),
        "west" | "oeste" | "w" | "o" | "-x" => Ok(270.0),
        _ => Err(CadxError::InvalidOperation(format!(
            "unsupported furniture facing '{raw}' (expected: north, south, east, west / norte, sul, leste, oeste)"
        ))),
    }
}

fn parse_against_wall_facing(raw: &str) -> Result<f64, CadxError> {
    let norm = raw.trim().to_ascii_lowercase();
    match norm.as_str() {
        "north" | "norte" | "n" | "+y" => Ok(0.0),   // backed against North wall -> faces South
        "west" | "oeste" | "w" | "o" | "-x" => Ok(90.0), // backed against West wall -> faces East
        "south" | "sul" | "s" | "-y" => Ok(180.0),  // backed against South wall -> faces North
        "east" | "leste" | "e" | "l" | "+x" => Ok(270.0), // backed against East wall -> faces West
        _ => Err(CadxError::InvalidOperation(format!(
            "unsupported against_wall '{raw}' (expected: north, south, east, west / norte, sul, leste, oeste)"
        ))),
    }
}

/// Resolve the effective CCW rotation angle from `angle_deg`, `facing`, and `against_wall`.
pub fn resolve_furniture_angle(
    angle_deg: f64,
    facing: Option<&str>,
    against_wall: Option<&str>,
) -> Result<f64, CadxError> {
    let f_ang = facing
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(parse_cardinal_facing)
        .transpose()?;
    let w_ang = against_wall
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(parse_against_wall_facing)
        .transpose()?;

    match (f_ang, w_ang) {
        (Some(fa), Some(wa)) => {
            let diff = ((fa - wa).rem_euclid(360.0)).min((wa - fa).rem_euclid(360.0));
            if diff > 1e-6 {
                return Err(CadxError::InvalidOperation(format!(
                    "conflicting furniture orientation: facing resolves to {fa}° while against_wall resolves to {wa}°"
                )));
            }
            Ok(fa)
        }
        (Some(fa), None) => Ok(fa),
        (None, Some(wa)) => Ok(wa),
        (None, None) => Ok(angle_deg),
    }
}

fn actual_local_footprint(canon: &str, w: f64, d: f64) -> Result<[f64; 2], CadxError> {
    match canon {
        "sofa_3" => embedded_block_actual_size(EmbeddedBlockId::Sofa3, Some(w), Some(d), None),
        "sofa_2" => embedded_block_actual_size(EmbeddedBlockId::Sofa2, Some(w), Some(d), None),
        "armchair" => embedded_block_actual_size(EmbeddedBlockId::Armchair, Some(w), Some(d), None),
        "chair_wood" => {
            embedded_block_actual_size(EmbeddedBlockId::ChairWood, Some(w), Some(d), None)
        }
        "coffee_table" => {
            embedded_block_actual_size(EmbeddedBlockId::CoffeeTable, Some(w), Some(d), None)
        }
        "bed_double" => {
            embedded_block_actual_size(EmbeddedBlockId::BedDouble, Some(w), Some(d), None)
        }
        "bed_single" => {
            embedded_block_actual_size(EmbeddedBlockId::BedSingle, Some(w), Some(d), None)
        }
        "nightstand" => {
            embedded_block_actual_size(EmbeddedBlockId::Nightstand, Some(w), Some(d), None)
        }
        "desk" => embedded_block_actual_size(EmbeddedBlockId::Desk, Some(w), Some(d), None),
        "stove_4" => embedded_block_actual_size(EmbeddedBlockId::Stove4, Some(w), Some(d), None),
        "fridge" => embedded_block_actual_size(EmbeddedBlockId::Fridge, Some(w), Some(d), None),
        "washer" => embedded_block_actual_size(EmbeddedBlockId::Washer, Some(w), Some(d), None),
        "toilet" => embedded_block_actual_size(EmbeddedBlockId::Toilet, Some(w), Some(d), None),
        "shower" => embedded_block_actual_size(EmbeddedBlockId::Shower, Some(w), Some(d), None),
        "bathtub" => embedded_block_actual_size(EmbeddedBlockId::Bathtub, Some(w), Some(d), None),
        "sofa_l" => {
            let inch_scale = (w / 96.0).min(d / 60.0);
            Ok([96.0 * inch_scale, 60.0 * inch_scale])
        }
        "tv_rack" => {
            embedded_block_actual_size(EmbeddedBlockId::MediaUnit, Some(w), Some(d), None)
        }
        "dining_table_4" => {
            let [tw, td] =
                embedded_block_actual_size(EmbeddedBlockId::TableRect4, Some(w), Some(d), None)?;
            let ch_w = (tw * 0.34).clamp(0.38, 0.46);
            let [_, ch_d] =
                embedded_block_actual_size(EmbeddedBlockId::DiningChair, Some(ch_w), None, None)?;
            let ch_off = td * 0.5 + ch_w * 0.28;
            Ok([tw, 2.0 * (ch_off + ch_d * 0.5).max(td * 0.5)])
        }
        "dining_table_6" => {
            let [tw, td] =
                embedded_block_actual_size(EmbeddedBlockId::TableRect6, Some(w), Some(d), None)?;
            let ch_w = (tw * 0.24).clamp(0.38, 0.46);
            let [_, ch_d] =
                embedded_block_actual_size(EmbeddedBlockId::DiningChair, Some(ch_w), None, None)?;
            let ch_off_y = td * 0.5 + ch_w * 0.28;
            let ch_off_x = tw * 0.5 + ch_w * 0.28;
            Ok([
                2.0 * (ch_off_x + ch_d * 0.5).max(tw * 0.5),
                2.0 * (ch_off_y + ch_d * 0.5).max(td * 0.5),
            ])
        }
        "outdoor_set" => {
            let tbl_dia = (w.min(d) * 0.82).clamp(0.55, 0.88);
            let [tw, td] = embedded_block_actual_size(
                EmbeddedBlockId::TableRound,
                Some(tbl_dia),
                Some(tbl_dia),
                None,
            )?;
            let ch_w = (tbl_dia * 0.72).clamp(0.38, 0.45);
            let [_, ch_d] =
                embedded_block_actual_size(EmbeddedBlockId::DiningChair, Some(ch_w), None, None)?;
            let c_off = tbl_dia * 0.5 + ch_w * 0.28;
            Ok([
                2.0 * (c_off + ch_d * 0.5).max(tw * 0.5),
                td.max(ch_w),
            ])
        }
        "wardrobe" | "kitchen_counter" | "sink_vanity" | "lounger" => Ok([w, d]),
        _ => Ok([w, d]),
    }
}

/// Shift `position` according to `anchor` and the exact post-scale rotated footprint `[actual_w, actual_d]`
/// so corners and wall-backed edges sit 100% flush with zero aspect-ratio gaps.
pub fn resolve_anchored_center(
    position: [f64; 2],
    actual_size: [f64; 2],
    angle_deg: f64,
    anchor: Option<&str>,
) -> Result<[f64; 2], CadxError> {
    let Some(raw) = anchor.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(position);
    };
    let norm: String = raw
        .to_ascii_lowercase()
        .chars()
        .map(|c| match c {
            '-' | ' ' => '_',
            other => other,
        })
        .collect();

    let (sin_a, cos_a) = angle_deg.to_radians().sin_cos();
    let half_wx = 0.5 * (actual_size[0] * cos_a.abs() + actual_size[1] * sin_a.abs());
    let half_wy = 0.5 * (actual_size[0] * sin_a.abs() + actual_size[1] * cos_a.abs());

    match norm.as_str() {
        "center" | "centro" => Ok(position),
        "bottom_left" | "sw" | "south_west" | "inferior_esquerdo" => {
            Ok([position[0] + half_wx, position[1] + half_wy])
        }
        "bottom_right" | "se" | "south_east" | "inferior_direito" => {
            Ok([position[0] - half_wx, position[1] + half_wy])
        }
        "top_left" | "nw" | "north_west" | "superior_esquerdo" => {
            Ok([position[0] + half_wx, position[1] - half_wy])
        }
        "top_right" | "ne" | "north_east" | "superior_direito" => {
            Ok([position[0] - half_wx, position[1] - half_wy])
        }
        "top_center" | "top" | "north" | "norte" => Ok([position[0], position[1] - half_wy]),
        "bottom_center" | "bottom" | "south" | "sul" => Ok([position[0], position[1] + half_wy]),
        "left_center" | "left" | "west" | "oeste" => Ok([position[0] + half_wx, position[1]]),
        "right_center" | "right" | "east" | "leste" => Ok([position[0] - half_wx, position[1]]),
        "back" | "back_center" | "traseira" => Ok([
            position[0] + sin_a * actual_size[1] * 0.5,
            position[1] - cos_a * actual_size[1] * 0.5,
        ]),
        _ => Err(CadxError::InvalidOperation(format!(
            "unsupported furniture anchor '{raw}' (expected: center, bottom_left, bottom_right, top_left, top_right, top_center, bottom_center, left_center, right_center, back)"
        ))),
    }
}

/// Emit architectural furniture or sanitary fixture using real CC0 / Public Domain DXF CAD blocks.
#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_furniture_entities(
    doc: &mut CadDocument,
    kind: &str,
    position: [f64; 2],
    angle_deg: f64,
    facing_opt: Option<&str>,
    against_wall_opt: Option<&str>,
    anchor_opt: Option<&str>,
    width_opt: Option<f64>,
    depth_opt: Option<f64>,
    flip_x: bool,
    label_opt: Option<&str>,
    layer_opt: Option<&str>,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<(), CadxError> {
    if !angle_deg.is_finite() {
        return Err(CadxError::InvalidOperation(
            "add_furniture angle_deg must be finite".to_string(),
        ));
    }
    let (canon, def_w, def_d, is_fixture) = canonical_kind(kind)?;
    let w = width_opt.unwrap_or(def_w);
    let d = depth_opt.unwrap_or(def_d);
    if !w.is_finite() || w <= 0.0 || !d.is_finite() || d <= 0.0 {
        return Err(CadxError::InvalidOperation(
            "add_furniture width and depth must be finite and positive".to_string(),
        ));
    }

    let eff_angle = resolve_furniture_angle(angle_deg, facing_opt, against_wall_opt)?;
    let actual_size = actual_local_footprint(canon, w, d)?;
    let eff_center = resolve_anchored_center(position, actual_size, eff_angle, anchor_opt)?;

    let default_layer = if is_fixture {
        "ARQ-LOUCAS"
    } else {
        "ARQ-MOBILIARIO"
    };
    let layer = layer_opt
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_layer);
    ensure_layer_styled(doc, layer, 8, 0.11, None, summary)?;

    let xf = LocalXform::new(eff_center, eff_angle, flip_x);
    let flip_sign = if flip_x { -1.0 } else { 1.0 };

    let emit_single = |doc: &mut CadDocument,
                       id: EmbeddedBlockId,
                       center: [f64; 2],
                       ang: f64,
                       tw: Option<f64>,
                       td: Option<f64>,
                       lw: f64,
                       summary: &mut ApplyOpsSummary|
     -> Result<[f64; 2], CadxError> {
        emit_embedded_block(
            doc,
            id,
            EmbeddedEmitOptions {
                center,
                angle_deg: ang,
                target_width: tw,
                target_depth: td,
                uniform_scale_override: None,
                flip_x,
                layer,
                line_weight_mm: lw,
                skip_hatches: false,
                skip_texts: true,
            },
            space,
            summary,
        )
    };

    match canon {
        "sofa_3" => {
            emit_single(doc, EmbeddedBlockId::Sofa3, eff_center, eff_angle, Some(w), Some(d), 0.11, summary)?;
        }
        "sofa_2" => {
            emit_single(doc, EmbeddedBlockId::Sofa2, eff_center, eff_angle, Some(w), Some(d), 0.11, summary)?;
        }
        "armchair" => {
            emit_single(doc, EmbeddedBlockId::Armchair, eff_center, eff_angle, Some(w), Some(d), 0.11, summary)?;
        }
        "chair_wood" => {
            emit_single(doc, EmbeddedBlockId::ChairWood, eff_center, eff_angle, Some(w), Some(d), 0.11, summary)?;
        }
        "coffee_table" => {
            emit_single(doc, EmbeddedBlockId::CoffeeTable, eff_center, eff_angle, Some(w), Some(d), 0.10, summary)?;
        }
        "bed_double" => {
            emit_single(doc, EmbeddedBlockId::BedDouble, eff_center, eff_angle, Some(w), Some(d), 0.11, summary)?;
        }
        "bed_single" => {
            emit_single(doc, EmbeddedBlockId::BedSingle, eff_center, eff_angle, Some(w), Some(d), 0.11, summary)?;
        }
        "nightstand" => {
            emit_single(doc, EmbeddedBlockId::Nightstand, eff_center, eff_angle, Some(w), Some(d), 0.10, summary)?;
        }
        "desk" => {
            emit_single(doc, EmbeddedBlockId::Desk, eff_center, eff_angle, Some(w), Some(d), 0.10, summary)?;
        }
        "stove_4" => {
            emit_single(doc, EmbeddedBlockId::Stove4, eff_center, eff_angle, Some(w), Some(d), 0.10, summary)?;
        }
        "fridge" => {
            emit_single(doc, EmbeddedBlockId::Fridge, eff_center, eff_angle, Some(w), Some(d), 0.11, summary)?;
        }
        "washer" => {
            emit_single(doc, EmbeddedBlockId::Washer, eff_center, eff_angle, Some(w), Some(d), 0.11, summary)?;
        }
        "toilet" => {
            emit_single(doc, EmbeddedBlockId::Toilet, eff_center, eff_angle, Some(w), Some(d), 0.11, summary)?;
        }
        "shower" => {
            emit_single(doc, EmbeddedBlockId::Shower, eff_center, eff_angle, Some(w), Some(d), 0.11, summary)?;
        }
        "bathtub" => {
            emit_single(doc, EmbeddedBlockId::Bathtub, eff_center, eff_angle, Some(w), Some(d), 0.11, summary)?;
        }
        "sofa_l" => {
            // Stitch Sofa2 (64x36 in) + SectionalLoungeR (32x60 in) flush along top backrest
            let inch_scale = (w / 96.0).min(d / 60.0);
            let s2_w = 64.0 * inch_scale;
            let lr_w = 32.0 * inch_scale;
            let s2_d = 36.0 * inch_scale;
            let lr_d = 60.0 * inch_scale;
            let total_w = s2_w + lr_w;
            let top_y = lr_d * 0.5;
            emit_embedded_block(
                doc,
                EmbeddedBlockId::Sofa2,
                EmbeddedEmitOptions {
                    center: xf.pt(-total_w * 0.5 + s2_w * 0.5, top_y - s2_d * 0.5),
                    angle_deg: eff_angle,
                    target_width: None,
                    target_depth: None,
                    uniform_scale_override: Some(inch_scale),
                    flip_x,
                    layer,
                    line_weight_mm: 0.11,
                    skip_hatches: false,
                    skip_texts: true,
                },
                space,
                summary,
            )?;
            emit_embedded_block(
                doc,
                EmbeddedBlockId::SectionalLoungeR,
                EmbeddedEmitOptions {
                    center: xf.pt(total_w * 0.5 - lr_w * 0.5, 0.0),
                    angle_deg: eff_angle,
                    target_width: None,
                    target_depth: None,
                    uniform_scale_override: Some(inch_scale),
                    flip_x,
                    layer,
                    line_weight_mm: 0.11,
                    skip_hatches: false,
                    skip_texts: true,
                },
                space,
                summary,
            )?;
        }
        "tv_rack" => {
            let [_, md] = emit_single(doc, EmbeddedBlockId::MediaUnit, eff_center, eff_angle, Some(w), Some(d), 0.11, summary)?;
            emit_single(
                doc,
                EmbeddedBlockId::Tv55,
                xf.pt(0.0, md * 0.18),
                eff_angle,
                Some(w * 0.72),
                None,
                0.12,
                summary,
            )?;
        }
        "dining_table_4" => {
            let [tw, td] = emit_single(
                doc,
                EmbeddedBlockId::TableRect4,
                eff_center,
                eff_angle,
                Some(w),
                Some(d),
                0.11,
                summary,
            )?;
            let ch_w = (tw * 0.34).clamp(0.38, 0.46);
            let ch_off = td * 0.5 + ch_w * 0.28;
            for cx in [-tw * 0.24, tw * 0.24] {
                emit_single(
                    doc,
                    EmbeddedBlockId::DiningChair,
                    xf.pt(cx, ch_off),
                    eff_angle,
                    Some(ch_w),
                    None,
                    0.10,
                    summary,
                )?;
                emit_single(
                    doc,
                    EmbeddedBlockId::DiningChair,
                    xf.pt(cx, -ch_off),
                    eff_angle + 180.0,
                    Some(ch_w),
                    None,
                    0.10,
                    summary,
                )?;
            }
        }
        "dining_table_6" => {
            let [tw, td] = emit_single(
                doc,
                EmbeddedBlockId::TableRect6,
                eff_center,
                eff_angle,
                Some(w),
                Some(d),
                0.11,
                summary,
            )?;
            let ch_w = (tw * 0.24).clamp(0.38, 0.46);
            let ch_off_y = td * 0.5 + ch_w * 0.28;
            for cx in [-tw * 0.24, tw * 0.24] {
                emit_single(
                    doc,
                    EmbeddedBlockId::DiningChair,
                    xf.pt(cx, ch_off_y),
                    eff_angle,
                    Some(ch_w),
                    None,
                    0.10,
                    summary,
                )?;
                emit_single(
                    doc,
                    EmbeddedBlockId::DiningChair,
                    xf.pt(cx, -ch_off_y),
                    eff_angle + 180.0,
                    Some(ch_w),
                    None,
                    0.10,
                    summary,
                )?;
            }
            let ch_off_x = tw * 0.5 + ch_w * 0.28;
            emit_single(
                doc,
                EmbeddedBlockId::DiningChair,
                xf.pt(-ch_off_x, 0.0),
                eff_angle + 90.0 * flip_sign,
                Some(ch_w),
                None,
                0.10,
                summary,
            )?;
            emit_single(
                doc,
                EmbeddedBlockId::DiningChair,
                xf.pt(ch_off_x, 0.0),
                eff_angle - 90.0 * flip_sign,
                Some(ch_w),
                None,
                0.10,
                summary,
            )?;
        }
        "outdoor_set" => {
            let tbl_dia = (w.min(d) * 0.82).clamp(0.55, 0.88);
            emit_single(
                doc,
                EmbeddedBlockId::TableRound,
                eff_center,
                eff_angle,
                Some(tbl_dia),
                Some(tbl_dia),
                0.11,
                summary,
            )?;
            let ch_w = (tbl_dia * 0.72).clamp(0.38, 0.45);
            let c_off = tbl_dia * 0.5 + ch_w * 0.28;
            emit_single(
                doc,
                EmbeddedBlockId::DiningChair,
                xf.pt(-c_off, 0.0),
                eff_angle + 90.0 * flip_sign,
                Some(ch_w),
                None,
                0.10,
                summary,
            )?;
            emit_single(
                doc,
                EmbeddedBlockId::DiningChair,
                xf.pt(c_off, 0.0),
                eff_angle - 90.0 * flip_sign,
                Some(ch_w),
                None,
                0.10,
                summary,
            )?;
        }
        "kitchen_counter" => {
            let hw = w * 0.5;
            let hd = d * 0.5;
            emit_rect_beveled(doc, &xf, -hw, -hd, hw, hd, 0.02, 0.12, layer, space, summary)?;
            emit_single(
                doc,
                EmbeddedBlockId::KitchenSink,
                eff_center,
                eff_angle,
                Some((w * 0.42).clamp(0.65, 0.85)),
                Some((d * 0.80).clamp(0.42, 0.50)),
                0.10,
                summary,
            )?;
        }
        "sink_vanity" => {
            let hw = w * 0.5;
            let hd = d * 0.5;
            emit_rect_beveled(doc, &xf, -hw, -hd, hw, hd, 0.02, 0.12, layer, space, summary)?;
            emit_single(
                doc,
                EmbeddedBlockId::SinkOval,
                eff_center,
                eff_angle,
                Some((w * 0.68).clamp(0.42, 0.56)),
                Some((d * 0.78).clamp(0.36, 0.44)),
                0.10,
                summary,
            )?;
        }
        "wardrobe" => {
            let hw = w * 0.5;
            let hd = d * 0.5;
            emit_rect_beveled(doc, &xf, -hw, -hd, hw, hd, 0.02, 0.12, layer, space, summary)?;
            emit_rect_beveled(
                doc,
                &xf,
                -hw + 0.03,
                -hd + 0.03,
                hw - 0.03,
                hd - 0.03,
                0.015,
                0.09,
                layer,
                space,
                summary,
            )?;
            emit_line_local(doc, &xf, -hw + 0.05, 0.0, hw - 0.05, 0.0, 0.09, layer, space, summary)?;
            let bays = ((w / 0.75).round() as usize).clamp(2, 5);
            for i in 1..bays {
                let bx = -hw + w * (i as f64) / (bays as f64);
                emit_line_local(doc, &xf, bx, -hd + 0.03, bx, hd - 0.03, 0.09, layer, space, summary)?;
            }
            let hangers = ((w / 0.26).round() as usize).clamp(3, 9);
            for i in 0..hangers {
                let hx = -hw + 0.14 + (w - 0.28) * (i as f64) / ((hangers - 1).max(1) as f64);
                emit_line_local(
                    doc,
                    &xf,
                    hx - 0.03,
                    -hd * 0.45,
                    hx + 0.03,
                    hd * 0.45,
                    0.08,
                    layer,
                    space,
                    summary,
                )?;
            }
        }
        "lounger" => {
            let hw = w * 0.5;
            let hd = d * 0.5;
            emit_rect_beveled(doc, &xf, -hw, -hd, hw, hd, 0.04, 0.12, layer, space, summary)?;
            let head_x = hw - w * 0.30;
            emit_line_local(doc, &xf, head_x, -hd + 0.03, head_x, hd - 0.03, 0.10, layer, space, summary)?;
            emit_rect_beveled(
                doc,
                &xf,
                head_x + 0.06,
                -hd + 0.08,
                hw - 0.07,
                hd - 0.08,
                0.05,
                0.09,
                layer,
                space,
                summary,
            )?;
        }
        _ => unreachable!(),
    }

    if let Some(lbl) = label_opt.map(str::trim).filter(|s| !s.is_empty()) {
        let ent = make_mtext_label(
            doc,
            eff_center,
            lbl.to_string(),
            0.09,
            0.0,
            AttachmentPoint::MiddleCenter,
            true,
            layer,
            summary,
        )?;
        add_ent(doc, ent, space, summary)?;
    }

    Ok(())
}
