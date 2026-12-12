use std::collections::HashMap;
use std::io::Cursor;
use std::sync::{OnceLock, RwLock};

use acadrust::entities::{EntityType, MirrorPlane};
use acadrust::types::{Color, Vector3};
use acadrust::{CadDocument, DxfReader, DxfReaderConfiguration};

use crate::cad::geometry::entity_bounds;
use crate::cad::io::SpaceSelector;
use crate::cad::ops::{ApplyOpsSummary, LineWeightInput};
use crate::error::CadxError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EmbeddedBlockId {
    Sofa3,
    Sofa2,
    Armchair,
    ChairWood,
    DiningChair,
    TableRect4,
    TableRect6,
    TableRound,
    CoffeeTable,
    BedDouble,
    BedSingle,
    Nightstand,
    Desk,
    MediaUnit,
    Tv55,
    SectionalArmL,
    SectionalCorner,
    SectionalLoungeR,
    Stove4,
    Fridge,
    KitchenSink,
    Washer,
    Toilet,
    SinkOval,
    Shower,
    Bathtub,
    TreeCanopy,
    TreeDeciduous,
    ShrubDeciduous,
    ShrubTextured,
    CompassRose,
}

impl EmbeddedBlockId {
    pub const ALL: &'static [Self] = &[
        Self::Sofa3,
        Self::Sofa2,
        Self::Armchair,
        Self::ChairWood,
        Self::DiningChair,
        Self::TableRect4,
        Self::TableRect6,
        Self::TableRound,
        Self::CoffeeTable,
        Self::BedDouble,
        Self::BedSingle,
        Self::Nightstand,
        Self::Desk,
        Self::MediaUnit,
        Self::Tv55,
        Self::SectionalArmL,
        Self::SectionalCorner,
        Self::SectionalLoungeR,
        Self::Stove4,
        Self::Fridge,
        Self::KitchenSink,
        Self::Washer,
        Self::Toilet,
        Self::SinkOval,
        Self::Shower,
        Self::Bathtub,
        Self::TreeCanopy,
        Self::TreeDeciduous,
        Self::ShrubDeciduous,
        Self::ShrubTextured,
        Self::CompassRose,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Sofa3 => "sofa_3",
            Self::Sofa2 => "sofa_2",
            Self::Armchair => "armchair",
            Self::ChairWood => "chair_wood",
            Self::DiningChair => "dining_chair",
            Self::TableRect4 => "table_rect_4",
            Self::TableRect6 => "table_rect_6",
            Self::TableRound => "table_round",
            Self::CoffeeTable => "coffee_table",
            Self::BedDouble => "bed_double",
            Self::BedSingle => "bed_single",
            Self::Nightstand => "nightstand",
            Self::Desk => "desk",
            Self::MediaUnit => "media_unit",
            Self::Tv55 => "tv_55",
            Self::SectionalArmL => "sectional_arm_l",
            Self::SectionalCorner => "sectional_corner",
            Self::SectionalLoungeR => "sectional_lounge_r",
            Self::Stove4 => "stove_4",
            Self::Fridge => "fridge",
            Self::KitchenSink => "kitchen_sink",
            Self::Washer => "washer",
            Self::Toilet => "toilet",
            Self::SinkOval => "sink_oval",
            Self::Shower => "shower",
            Self::Bathtub => "bathtub",
            Self::TreeCanopy => "tree_canopy",
            Self::TreeDeciduous => "tree_deciduous",
            Self::ShrubDeciduous => "shrub_deciduous",
            Self::ShrubTextured => "shrub_textured",
            Self::CompassRose => "compass_rose",
        }
    }

    pub fn bytes(self) -> &'static [u8] {
        match self {
            Self::Sofa3 => include_bytes!("../../assets/blocks/furniture/sofa_3.dxf"),
            Self::Sofa2 => include_bytes!("../../assets/blocks/furniture/sofa_2.dxf"),
            Self::Armchair => include_bytes!("../../assets/blocks/furniture/armchair.dxf"),
            Self::ChairWood => include_bytes!("../../assets/blocks/furniture/chair_wood.dxf"),
            Self::DiningChair => include_bytes!("../../assets/blocks/furniture/dining_chair.dxf"),
            Self::TableRect4 => include_bytes!("../../assets/blocks/furniture/table_rect_4.dxf"),
            Self::TableRect6 => include_bytes!("../../assets/blocks/furniture/table_rect_6.dxf"),
            Self::TableRound => include_bytes!("../../assets/blocks/furniture/table_round.dxf"),
            Self::CoffeeTable => include_bytes!("../../assets/blocks/furniture/coffee_table.dxf"),
            Self::BedDouble => include_bytes!("../../assets/blocks/furniture/bed_double.dxf"),
            Self::BedSingle => include_bytes!("../../assets/blocks/furniture/bed_single.dxf"),
            Self::Nightstand => include_bytes!("../../assets/blocks/furniture/nightstand.dxf"),
            Self::Desk => include_bytes!("../../assets/blocks/furniture/desk.dxf"),
            Self::MediaUnit => include_bytes!("../../assets/blocks/furniture/media_unit.dxf"),
            Self::Tv55 => include_bytes!("../../assets/blocks/furniture/tv_55.dxf"),
            Self::SectionalArmL => {
                include_bytes!("../../assets/blocks/furniture/sectional_arm_l.dxf")
            }
            Self::SectionalCorner => {
                include_bytes!("../../assets/blocks/furniture/sectional_corner.dxf")
            }
            Self::SectionalLoungeR => {
                include_bytes!("../../assets/blocks/furniture/sectional_lounge_r.dxf")
            }
            Self::Stove4 => include_bytes!("../../assets/blocks/furniture/stove_4.dxf"),
            Self::Fridge => include_bytes!("../../assets/blocks/furniture/fridge.dxf"),
            Self::KitchenSink => include_bytes!("../../assets/blocks/furniture/kitchen_sink.dxf"),
            Self::Washer => include_bytes!("../../assets/blocks/furniture/washer.dxf"),
            Self::Toilet => include_bytes!("../../assets/blocks/fixtures/toilet.dxf"),
            Self::SinkOval => include_bytes!("../../assets/blocks/fixtures/sink_oval.dxf"),
            Self::Shower => include_bytes!("../../assets/blocks/fixtures/shower.dxf"),
            Self::Bathtub => include_bytes!("../../assets/blocks/fixtures/bathtub.dxf"),
            Self::TreeCanopy => include_bytes!("../../assets/blocks/landscaping/tree_canopy.dxf"),
            Self::TreeDeciduous => {
                include_bytes!("../../assets/blocks/landscaping/tree_deciduous.dxf")
            }
            Self::ShrubDeciduous => {
                include_bytes!("../../assets/blocks/landscaping/shrub_deciduous.dxf")
            }
            Self::ShrubTextured => {
                include_bytes!("../../assets/blocks/landscaping/shrub_textured.dxf")
            }
            Self::CompassRose => include_bytes!("../../assets/blocks/symbols/compass_rose.dxf"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ParsedBlockTemplate {
    pub entities: Vec<EntityType>,
    pub min: [f64; 2],
    pub max: [f64; 2],
}

impl ParsedBlockTemplate {
    pub fn width(&self) -> f64 {
        (self.max[0] - self.min[0]).abs().max(1e-6)
    }

    pub fn depth(&self) -> f64 {
        (self.max[1] - self.min[1]).abs().max(1e-6)
    }

    pub fn center(&self) -> [f64; 2] {
        [
            0.5 * (self.min[0] + self.max[0]),
            0.5 * (self.min[1] + self.max[1]),
        ]
    }
}

fn cache() -> &'static RwLock<HashMap<EmbeddedBlockId, ParsedBlockTemplate>> {
    static CACHE: OnceLock<RwLock<HashMap<EmbeddedBlockId, ParsedBlockTemplate>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn collect_flattened_entities(
    src_doc: &CadDocument,
    block_name: &str,
    depth: usize,
    out: &mut Vec<EntityType>,
) {
    if depth > 4 {
        return;
    }
    for ent in src_doc.entities_in_block(block_name) {
        if let EntityType::Insert(ins) = ent {
            let mut sub = Vec::new();
            collect_flattened_entities(src_doc, &ins.block_name, depth + 1, &mut sub);
            for mut s in sub {
                if (ins.x_scale() - 1.0).abs() > 1e-6
                    || (ins.y_scale() - 1.0).abs() > 1e-6
                    || (ins.z_scale() - 1.0).abs() > 1e-6
                {
                    s.apply_scaling_with_origin(
                        Vector3::new(ins.x_scale(), ins.y_scale(), ins.z_scale()),
                        Vector3::ZERO,
                    );
                }
                if ins.rotation.abs() > 1e-9 {
                    s.rotate(Vector3::ZERO, ins.rotation);
                }
                s.translate(ins.insert_point);
                out.push(s);
            }
        } else {
            out.push(ent.clone());
        }
    }
}

/// Load (and memoize) an embedded open-license DXF block template.
pub fn load_embedded_block(id: EmbeddedBlockId) -> Result<ParsedBlockTemplate, CadxError> {
    if let Ok(guard) = cache().read() {
        if let Some(tpl) = guard.get(&id) {
            return Ok(tpl.clone());
        }
    }

    let config = DxfReaderConfiguration {
        failsafe: true,
        ..Default::default()
    };
    let reader = DxfReader::from_reader(Cursor::new(id.bytes()))
        .map_err(|e| CadxError::ParseError(format!("embedded block '{}': {e}", id.name())))?
        .with_configuration(config);
    let src_doc = reader
        .read()
        .map_err(|e| CadxError::ParseError(format!("embedded block '{}': {e}", id.name())))?;

    let mut entities = Vec::new();
    collect_flattened_entities(&src_doc, "*Model_Space", 0, &mut entities);
    if entities.is_empty() {
        return Err(CadxError::ParseError(format!(
            "embedded block '{}' contains no Model Space entities",
            id.name()
        )));
    }

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    for ent in &entities {
        if let Some(b) = entity_bounds(&src_doc, ent) {
            min_x = min_x.min(b.min[0]);
            min_y = min_y.min(b.min[1]);
            max_x = max_x.max(b.max[0]);
            max_y = max_y.max(b.max[1]);
        }
    }

    if !min_x.is_finite() || !max_x.is_finite() {
        min_x = -0.5;
        min_y = -0.5;
        max_x = 0.5;
        max_y = 0.5;
    }

    let tpl = ParsedBlockTemplate {
        entities,
        min: [min_x, min_y],
        max: [max_x, max_y],
    };

    if let Ok(mut guard) = cache().write() {
        guard.insert(id, tpl.clone());
    }
    Ok(tpl)
}

#[derive(Debug, Clone, Copy)]
pub struct EmbeddedEmitOptions<'a> {
    pub center: [f64; 2],
    pub angle_deg: f64,
    pub target_width: Option<f64>,
    pub target_depth: Option<f64>,
    pub uniform_scale_override: Option<f64>,
    pub flip_x: bool,
    pub layer: &'a str,
    pub line_weight_mm: f64,
    pub skip_hatches: bool,
    pub skip_texts: bool,
}

/// Emit a uniformly scaled, oriented, and layer-assigned copy of an embedded DXF CAD block.
fn compute_block_scale(
    id: EmbeddedBlockId,
    bw: f64,
    bd: f64,
    target_width: Option<f64>,
    target_depth: Option<f64>,
    uniform_scale_override: Option<f64>,
) -> Result<f64, CadxError> {
    let scale = if let Some(s) = uniform_scale_override {
        s
    } else {
        match (target_width, target_depth) {
            (Some(tw), Some(td)) => (tw / bw).min(td / bd),
            (Some(tw), None) => tw / bw,
            (None, Some(td)) => td / bd,
            (None, None) => 1.0,
        }
    };
    if !scale.is_finite() || scale <= 0.0 {
        return Err(CadxError::InvalidOperation(format!(
            "computed non-positive scale for embedded block '{}'",
            id.name()
        )));
    }
    Ok(scale)
}

/// Return the exact post-scale `[width, depth]` footprint of an embedded CAD block.
pub fn embedded_block_actual_size(
    id: EmbeddedBlockId,
    target_width: Option<f64>,
    target_depth: Option<f64>,
    uniform_scale_override: Option<f64>,
) -> Result<[f64; 2], CadxError> {
    let tpl = load_embedded_block(id)?;
    let bw = tpl.width();
    let bd = tpl.depth();
    let scale = compute_block_scale(
        id,
        bw,
        bd,
        target_width,
        target_depth,
        uniform_scale_override,
    )?;
    Ok([bw * scale, bd * scale])
}

pub fn emit_embedded_block(
    doc: &mut CadDocument,
    id: EmbeddedBlockId,
    opts: EmbeddedEmitOptions<'_>,
    space: Option<&SpaceSelector>,
    summary: &mut ApplyOpsSummary,
) -> Result<[f64; 2], CadxError> {
    let tpl = load_embedded_block(id)?;
    let bw = tpl.width();
    let bd = tpl.depth();
    let [bcx, bcy] = tpl.center();

    let scale = compute_block_scale(
        id,
        bw,
        bd,
        opts.target_width,
        opts.target_depth,
        opts.uniform_scale_override,
    )?;

    let lw = LineWeightInput::Mm(opts.line_weight_mm).to_line_weight()?;
    let rot_rad = opts.angle_deg.to_radians();

    for src in &tpl.entities {
        if opts.skip_hatches && matches!(src, EntityType::Hatch(_)) {
            continue;
        }
        if opts.skip_texts && matches!(src, EntityType::Text(_) | EntityType::MText(_)) {
            continue;
        }

        let mut ent = src.clone();
        ent.common_mut().handle = doc.allocate_handle();
        ent.common_mut().layer = opts.layer.to_string();
        ent.common_mut().color = Color::ByLayer;
        ent.common_mut().line_weight = lw;

        ent.translate(Vector3::new(-bcx, -bcy, 0.0));
        ent.apply_scaling_with_origin(Vector3::new(scale, scale, 1.0), Vector3::ZERO);
        if opts.flip_x {
            ent.mirror3d(MirrorPlane::YZ {
                point: Vector3::ZERO,
            });
        }
        if rot_rad.abs() > 1e-12 {
            ent.rotate(Vector3::ZERO, rot_rad);
        }
        ent.translate(Vector3::new(opts.center[0], opts.center[1], 0.0));

        if let EntityType::LwPolyline(ref mut poly) = ent {
            if !poly.is_closed && poly.vertices.len() >= 3 {
                let first = poly.vertices.first().unwrap().location;
                let last = poly.vertices.last().unwrap().location;
                if ((last.x - first.x).powi(2) + (last.y - first.y).powi(2)).sqrt() <= 1e-4 {
                    poly.is_closed = true;
                }
            }
        }

        crate::cad::arch::add_ent(doc, ent, space, summary)?;
    }

    Ok([bw * scale, bd * scale])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_embedded_dxf_blocks_parse_and_have_valid_bounds() {
        for &id in EmbeddedBlockId::ALL {
            let tpl = load_embedded_block(id)
                .unwrap_or_else(|e| panic!("failed loading {}: {e}", id.name()));
            assert!(
                !tpl.entities.is_empty(),
                "{} must contain entities",
                id.name()
            );
            assert!(tpl.width() > 0.0, "{} width must be > 0", id.name());
            assert!(tpl.depth() > 0.0, "{} depth must be > 0", id.name());
        }
    }
}
