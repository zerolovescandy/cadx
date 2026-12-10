use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use acadrust::{CadDocument, EntityType};
use serde::{Deserialize, Serialize};

use crate::cad::cache::open_cached;
use crate::cad::geometry::{
    distance_point_to_bounds_2d, effective_block_name, entity_area, entity_bounds, entity_length,
    entity_measurement, entity_plain_text, entity_type_name, expand_insert_metrics,
    extract_entity_geometry, format_handle, insert_attributes, is_entity_visible, matches_filter,
    Bounds3D, EntityFilter, EntityGeometryDigest,
};
use crate::cad::io::{collect_space_entities, OpenMode, SpaceSelector};
use crate::cad::units::{convert_area, convert_length, parse_unit, unit_from_code};
use crate::commands::format_color;
use crate::commands::inspect::BoundsDigest;
use crate::error::CadxError;
use crate::output::{round4, round_pt3};

#[derive(Debug, Clone, Deserialize)]
pub struct QueryRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub space: SpaceSelector,
    #[serde(default)]
    pub filter: EntityFilter,
    #[serde(default)]
    pub expand_blocks: bool,
    #[serde(default)]
    pub include_geometry: bool,
    #[serde(default)]
    pub target_unit: Option<String>,
    #[serde(default = "default_limit")]
    pub limit: usize,
    #[serde(default)]
    pub strict: bool,
}

fn default_limit() -> usize {
    50
}

#[derive(Debug, Serialize)]
pub struct QueryUnits {
    pub source_symbol: &'static str,
    pub output_symbol: &'static str,
    pub converted: bool,
}

#[derive(Debug, Serialize)]
pub struct LayerMetrics {
    pub layer: String,
    pub count: usize,
    pub length: f64,
    pub area: f64,
}

#[derive(Debug, Serialize)]
pub struct TypeMetrics {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub count: usize,
    pub length: f64,
    pub area: f64,
}

#[derive(Debug, Serialize)]
pub struct BlockMetrics {
    pub block: String,
    pub inserts: usize,
}

#[derive(Debug, Serialize)]
pub struct EntityDigest {
    pub handle: String,
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub layer: String,
    pub color: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bbox: Option<[f64; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measurement: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_block: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attributes: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pos: Option<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rot_deg: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale: Option<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub geometry: Option<EntityGeometryDigest>,
}

#[derive(Debug, Serialize)]
pub struct QueryResponse {
    pub ok: bool,
    pub file: String,
    pub space: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cache_hit: bool,
    pub matched_count: usize,
    pub returned_count: usize,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    pub loose_count: usize,
    pub insert_count: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub expanded_block_entities: usize,
    pub units: QueryUnits,
    pub total_length: f64,
    pub total_area: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<BoundsDigest>,
    pub by_layer: Vec<LayerMetrics>,
    pub by_type: Vec<TypeMetrics>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub by_block: Vec<BlockMetrics>,
    pub items: Vec<EntityDigest>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

fn is_zero(v: &usize) -> bool {
    *v == 0
}

#[derive(Default)]
struct Accumulator {
    count: usize,
    length: f64,
    area: f64,
}

pub fn run(req: &QueryRequest) -> Result<QueryResponse, CadxError> {
    req.filter.validate()?;
    let mode = if req.strict {
        OpenMode::Strict
    } else {
        OpenMode::Failsafe
    };
    let (loaded, cache_hit) = open_cached(&req.path, mode)?;
    let doc = &loaded.document;

    let src_unit = unit_from_code(doc.header.insertion_units);
    let mut warnings = Vec::new();

    let target_unit = match req.target_unit.as_deref() {
        Some(raw) => {
            let info = parse_unit(raw).ok_or_else(|| {
                CadxError::InvalidOperation(format!("unknown target unit '{raw}'"))
            })?;
            Some(info)
        }
        None => None,
    };

    let (output_symbol, converted, out_unit_code) = match target_unit {
        Some(dst) if dst.code != src_unit.code => {
            if src_unit.to_meters.is_none() || dst.to_meters.is_none() {
                warnings.push(format!(
                    "Cannot convert between '{}' and '{}'; returning raw drawing units.",
                    src_unit.symbol, dst.symbol
                ));
                (src_unit.symbol, false, src_unit.code)
            } else {
                (dst.symbol, true, dst.code)
            }
        }
        _ => (src_unit.symbol, false, src_unit.code),
    };

    let conv_len = |v: f64| -> f64 {
        if converted {
            convert_length(v, src_unit.code, out_unit_code).unwrap_or(v)
        } else {
            v
        }
    };
    let conv_area = |v: f64| -> f64 {
        if converted {
            convert_area(v, src_unit.code, out_unit_code).unwrap_or(v)
        } else {
            v
        }
    };

    let space_entities = collect_space_entities(doc, &req.space)?;
    let limit = req.limit.clamp(1, 500);
    let sort_by_distance = req.filter.near.is_some();

    let mut matched_count = 0usize;
    let mut hidden_matched = 0usize;
    let mut loose_count = 0usize;
    let mut insert_count = 0usize;
    let mut expanded_block_entities = 0usize;
    let mut total_length = 0.0f64;
    let mut total_area = 0.0f64;
    let mut overall_bounds: Option<Bounds3D> = None;

    let mut by_layer_map: HashMap<String, Accumulator> = HashMap::new();
    let mut by_type_map: BTreeMap<&'static str, Accumulator> = BTreeMap::new();
    let mut by_block_map: HashMap<String, usize> = HashMap::new();
    let mut items: Vec<EntityDigest> = Vec::new();

    for ent in space_entities {
        if !matches_filter(doc, ent, &req.filter) {
            continue;
        }
        matched_count += 1;
        if !is_entity_visible(doc, ent, None) {
            hidden_matched += 1;
        }

        let kind = entity_type_name(ent);
        let layer_name = ent.common().layer.clone();
        let bounds = entity_bounds(doc, ent);
        if let Some(ref b) = bounds {
            match &mut overall_bounds {
                Some(acc) => acc.merge(b),
                None => overall_bounds = Some(*b),
            }
        }

        let (ent_len, ent_area) = match ent {
            EntityType::Insert(ins) => {
                insert_count += 1;
                let eff = effective_block_name(doc, &ins.block_name);
                *by_block_map.entry(eff).or_insert(0) += 1;
                if req.expand_blocks {
                    let (bl, ba, bc) = expand_insert_metrics(doc, ins);
                    expanded_block_entities += bc;
                    (Some(conv_len(bl)), Some(conv_area(ba)))
                } else {
                    (None, None)
                }
            }
            _ => {
                loose_count += 1;
                (entity_length(ent).map(conv_len), entity_area(ent).map(conv_area))
            }
        };

        let ent_meas = entity_measurement(ent).map(conv_len);
        let l_val = ent_len.unwrap_or(0.0);
        let a_val = ent_area.unwrap_or(0.0);
        total_length += l_val;
        total_area += a_val;

        let layer_acc = by_layer_map.entry(layer_name.clone()).or_default();
        layer_acc.count += 1;
        layer_acc.length += l_val;
        layer_acc.area += a_val;

        let type_acc = by_type_map.entry(kind).or_default();
        type_acc.count += 1;
        type_acc.length += l_val;
        type_acc.area += a_val;

        let distance = req.filter.near.and_then(|n| {
            bounds
                .as_ref()
                .map(|b| conv_len(distance_point_to_bounds_2d(n.x, n.y, b)))
        });

        if sort_by_distance || items.len() < limit {
            items.push(build_entity_digest(
                doc,
                ent,
                kind,
                bounds.as_ref(),
                distance,
                ent_len,
                ent_area,
                ent_meas,
                req.include_geometry,
            ));
        }
    }

    if sort_by_distance {
        items.sort_by(|a, b| {
            let da = a.distance.unwrap_or(f64::INFINITY);
            let db = b.distance.unwrap_or(f64::INFINITY);
            da.total_cmp(&db)
        });
        items.truncate(limit);
    }

    if hidden_matched > 0 && !req.filter.visible_only {
        warnings.push(format!(
            "{hidden_matched} matched entity(ies) are invisible or on OFF/FROZEN layers; pass visible_only=true to exclude them."
        ));
    }

    let mut by_layer: Vec<LayerMetrics> = by_layer_map
        .into_iter()
        .map(|(layer, acc)| LayerMetrics {
            layer,
            count: acc.count,
            length: round4(acc.length),
            area: round4(acc.area),
        })
        .collect();
    by_layer.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.layer.cmp(&b.layer)));

    let mut by_type: Vec<TypeMetrics> = by_type_map
        .into_iter()
        .map(|(kind, acc)| TypeMetrics {
            kind,
            count: acc.count,
            length: round4(acc.length),
            area: round4(acc.area),
        })
        .collect();
    by_type.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.kind.cmp(b.kind)));

    let mut by_block: Vec<BlockMetrics> = by_block_map
        .into_iter()
        .map(|(block, inserts)| BlockMetrics { block, inserts })
        .collect();
    by_block.sort_by(|a, b| b.inserts.cmp(&a.inserts).then_with(|| a.block.cmp(&b.block)));

    let returned_count = items.len();
    let truncated = matched_count > returned_count;

    Ok(QueryResponse {
        ok: true,
        file: req.path.display().to_string(),
        space: req.space.label(),
        cache_hit,
        matched_count,
        returned_count,
        truncated,
        loose_count,
        insert_count,
        expanded_block_entities,
        units: QueryUnits {
            source_symbol: src_unit.symbol,
            output_symbol,
            converted,
        },
        total_length: round4(total_length),
        total_area: round4(total_area),
        bounds: overall_bounds.as_ref().map(BoundsDigest::from_bounds),
        by_layer,
        by_type,
        by_block,
        items,
        warnings,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_entity_digest(
    doc: &CadDocument,
    ent: &EntityType,
    kind: &'static str,
    bounds: Option<&Bounds3D>,
    distance: Option<f64>,
    length: Option<f64>,
    area: Option<f64>,
    measurement: Option<f64>,
    include_geometry: bool,
) -> EntityDigest {
    let common = ent.common();
    let bbox = bounds.map(|b| {
        [
            round4(b.min[0]),
            round4(b.min[1]),
            round4(b.max[0]),
            round4(b.max[1]),
        ]
    });

    let closed = match ent {
        EntityType::LwPolyline(p) => Some(p.is_closed),
        EntityType::Polyline2D(p) => Some(p.flags.is_closed()),
        EntityType::Polyline(p) => Some(p.flags.is_closed()),
        EntityType::Polyline3D(p) => Some(p.flags.closed),
        EntityType::Circle(_) => Some(true),
        _ => None,
    };

    let pattern = match ent {
        EntityType::Hatch(h) => Some(if h.is_solid {
            "SOLID".to_string()
        } else {
            h.pattern.name.clone()
        }),
        _ => None,
    };

    let (block, effective_block, attributes, pos, rot_deg, scale) = match ent {
        EntityType::Insert(ins) => {
            let eff = effective_block_name(doc, &ins.block_name);
            let effective_block = if eff != ins.block_name { Some(eff) } else { None };
            let attrs_vec = insert_attributes(ins);
            let attributes = if attrs_vec.is_empty() {
                None
            } else {
                Some(attrs_vec.into_iter().collect::<BTreeMap<_, _>>())
            };
            (
                Some(ins.block_name.clone()),
                effective_block,
                attributes,
                Some(round_pt3([
                    ins.insert_point.x,
                    ins.insert_point.y,
                    ins.insert_point.z,
                ])),
                Some(round4(ins.rotation.to_degrees())),
                Some(round_pt3([ins.x_scale(), ins.y_scale(), ins.z_scale()])),
            )
        }
        EntityType::Text(t) => (
            None,
            None,
            None,
            Some(round_pt3([
                t.insertion_point.x,
                t.insertion_point.y,
                t.insertion_point.z,
            ])),
            Some(round4(t.rotation.to_degrees())),
            None,
        ),
        EntityType::MText(m) => (
            None,
            None,
            None,
            Some(round_pt3([
                m.insertion_point.x,
                m.insertion_point.y,
                m.insertion_point.z,
            ])),
            Some(round4(m.rotation.to_degrees())),
            None,
        ),
        EntityType::Circle(c) => (
            None,
            None,
            None,
            Some(round_pt3([c.center.x, c.center.y, c.center.z])),
            None,
            None,
        ),
        EntityType::Point(p) => (
            None,
            None,
            None,
            Some(round_pt3([p.location.x, p.location.y, p.location.z])),
            None,
            None,
        ),
        _ => (None, None, None, None, None, None),
    };

    let text = entity_plain_text(ent).map(|s| {
        if s.chars().count() > 120 {
            let truncated: String = s.chars().take(117).collect();
            format!("{truncated}...")
        } else {
            s
        }
    });

    EntityDigest {
        handle: format_handle(common.handle),
        kind,
        layer: common.layer.clone(),
        color: format_color(&common.color),
        bbox,
        distance: distance.map(round4),
        length: length.map(round4),
        area: area.map(round4),
        measurement: measurement.map(round4),
        closed,
        pattern,
        block,
        effective_block,
        attributes,
        pos,
        rot_deg,
        scale,
        text,
        geometry: if include_geometry {
            extract_entity_geometry(ent)
        } else {
            None
        },
    }
}
