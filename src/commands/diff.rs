use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use acadrust::{CadDocument, EntityType};
use serde::{Deserialize, Serialize};

use crate::cad::cache::open_cached;
use crate::cad::geometry::{
    effective_block_name, entity_area, entity_bounds, entity_length, entity_plain_text,
    entity_type_name, expand_insert_metrics, format_handle, insert_attributes,
};
use crate::cad::io::{collect_space_entities, version_label, OpenMode, SpaceSelector};
use crate::cad::units::{convert_area, convert_length, parse_unit, unit_from_code};
use crate::error::CadxError;
use crate::output::round4;

#[derive(Debug, Clone, Deserialize)]
pub struct DiffRequest {
    pub before: PathBuf,
    pub after: PathBuf,
    #[serde(default)]
    pub space: SpaceSelector,
    #[serde(default)]
    pub expand_blocks: bool,
    #[serde(default)]
    pub target_unit: Option<String>,
    #[serde(default = "default_max_changes")]
    pub max_changes: usize,
    #[serde(default)]
    pub strict: bool,
}

fn default_max_changes() -> usize {
    50
}

#[derive(Debug, Serialize)]
pub struct DiffMetricDelta {
    pub before: f64,
    pub after: f64,
    pub delta: f64,
}

#[derive(Debug, Serialize)]
pub struct LayerDiff {
    pub layer: String,
    pub status: &'static str,
    pub count_before: usize,
    pub count_after: usize,
    pub length_delta: f64,
    pub area_delta: f64,
}

#[derive(Debug, Serialize)]
pub struct TypeDiff {
    #[serde(rename = "type")]
    pub kind: String,
    pub count_before: usize,
    pub count_after: usize,
    pub delta: isize,
}

#[derive(Debug, Serialize)]
pub struct BlockDiff {
    pub block: String,
    pub inserts_before: usize,
    pub inserts_after: usize,
    pub delta: isize,
}

#[derive(Debug, Serialize)]
pub struct ModifiedEntityDiff {
    pub handle: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub changes: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer_before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer_after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length_delta: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area_delta: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct DiffResponse {
    pub ok: bool,
    pub before: String,
    pub after: String,
    pub space: String,
    pub version_before: String,
    pub version_after: String,
    pub unit_symbol: &'static str,
    pub entities_before: usize,
    pub entities_after: usize,
    pub entities_delta: isize,
    pub length: DiffMetricDelta,
    pub area: DiffMetricDelta,
    pub layers_added: Vec<String>,
    pub layers_removed: Vec<String>,
    pub layer_changes: Vec<LayerDiff>,
    pub type_changes: Vec<TypeDiff>,
    pub block_changes: Vec<BlockDiff>,
    pub modified_count: usize,
    pub modified_entities: Vec<ModifiedEntityDiff>,
    pub added_handles: Vec<String>,
    pub removed_handles: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub handles_truncated: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

struct EntitySignature {
    kind: String,
    layer: String,
    bbox_2d: Option<[f64; 4]>,
    length: f64,
    area: f64,
    text: Option<String>,
    block: Option<String>,
    attributes: Vec<(String, String)>,
}

#[derive(Default)]
struct Snapshot {
    entity_count: usize,
    total_length: f64,
    total_area: f64,
    by_layer: HashMap<String, (usize, f64, f64)>,
    by_type: BTreeMap<String, usize>,
    by_block: HashMap<String, usize>,
    handles: BTreeSet<String>,
    signatures: BTreeMap<String, EntitySignature>,
}

fn summarize_doc(
    doc: &CadDocument,
    space: &SpaceSelector,
    expand_blocks: bool,
    conv_len: &dyn Fn(f64) -> f64,
    conv_area: &dyn Fn(f64) -> f64,
) -> Result<Snapshot, CadxError> {
    let mut snap = Snapshot::default();
    for ent in collect_space_entities(doc, space)? {
        snap.entity_count += 1;
        let handle = format_handle(ent.common().handle);
        snap.handles.insert(handle.clone());
        let kind = entity_type_name(ent).to_string();
        *snap.by_type.entry(kind.clone()).or_insert(0) += 1;

        let (len, area, block, attributes) = match ent {
            EntityType::Insert(ins) => {
                let eff = effective_block_name(doc, &ins.block_name);
                *snap.by_block.entry(eff.clone()).or_insert(0) += 1;
                let attrs = insert_attributes(ins);
                if expand_blocks {
                    let (bl, ba, _) = expand_insert_metrics(doc, ins);
                    (conv_len(bl), conv_area(ba), Some(eff), attrs)
                } else {
                    (0.0, 0.0, Some(eff), attrs)
                }
            }
            _ => (
                entity_length(ent).map(conv_len).unwrap_or(0.0),
                entity_area(ent).map(conv_area).unwrap_or(0.0),
                None,
                Vec::new(),
            ),
        };

        let bbox_2d = entity_bounds(doc, ent).map(|b| {
            [
                round4(b.min[0]),
                round4(b.min[1]),
                round4(b.max[0]),
                round4(b.max[1]),
            ]
        });

        snap.signatures.insert(
            handle,
            EntitySignature {
                kind,
                layer: ent.common().layer.clone(),
                bbox_2d,
                length: len,
                area,
                text: entity_plain_text(ent),
                block,
                attributes,
            },
        );

        snap.total_length += len;
        snap.total_area += area;
        let entry = snap
            .by_layer
            .entry(ent.common().layer.clone())
            .or_insert((0, 0.0, 0.0));
        entry.0 += 1;
        entry.1 += len;
        entry.2 += area;
    }
    Ok(snap)
}

pub fn run(req: &DiffRequest) -> Result<DiffResponse, CadxError> {
    let mode = if req.strict {
        OpenMode::Strict
    } else {
        OpenMode::Failsafe
    };
    let (before_loaded, _) = open_cached(&req.before, mode)?;
    let (after_loaded, _) = open_cached(&req.after, mode)?;

    let before_doc = &before_loaded.document;
    let after_doc = &after_loaded.document;

    let before_unit = unit_from_code(before_doc.header.insertion_units);
    let after_unit = unit_from_code(after_doc.header.insertion_units);
    let mut warnings = Vec::new();

    let target_unit = match req.target_unit.as_deref() {
        Some(raw) => Some(parse_unit(raw).ok_or_else(|| {
            CadxError::InvalidOperation(format!("unknown target unit '{raw}'"))
        })?),
        None => None,
    };

    let out_unit = target_unit.unwrap_or(after_unit);
    let conv_before_len = |v: f64| -> f64 {
        convert_length(v, before_unit.code, out_unit.code).unwrap_or(v)
    };
    let conv_before_area = |v: f64| -> f64 {
        convert_area(v, before_unit.code, out_unit.code).unwrap_or(v)
    };
    let conv_after_len = |v: f64| -> f64 {
        convert_length(v, after_unit.code, out_unit.code).unwrap_or(v)
    };
    let conv_after_area = |v: f64| -> f64 {
        convert_area(v, after_unit.code, out_unit.code).unwrap_or(v)
    };

    if before_unit.code != after_unit.code
        && (before_unit.to_meters.is_none() || after_unit.to_meters.is_none())
    {
        warnings.push(format!(
            "Unit mismatch between before ({}) and after ({}); one drawing is unitless.",
            before_unit.symbol, after_unit.symbol
        ));
    }

    let snap_b = summarize_doc(
        before_doc,
        &req.space,
        req.expand_blocks,
        &conv_before_len,
        &conv_before_area,
    )?;
    let snap_a = summarize_doc(
        after_doc,
        &req.space,
        req.expand_blocks,
        &conv_after_len,
        &conv_after_area,
    )?;

    let before_layer_set: BTreeSet<String> =
        before_doc.layers.iter().map(|l| l.name.clone()).collect();
    let after_layer_set: BTreeSet<String> =
        after_doc.layers.iter().map(|l| l.name.clone()).collect();
    let layers_added: Vec<String> = after_layer_set.difference(&before_layer_set).cloned().collect();
    let layers_removed: Vec<String> = before_layer_set.difference(&after_layer_set).cloned().collect();

    let all_entity_layers: BTreeSet<String> = snap_b
        .by_layer
        .keys()
        .chain(snap_a.by_layer.keys())
        .cloned()
        .collect();
    let mut layer_changes = Vec::new();
    for layer in all_entity_layers {
        let (cb, lb, ab) = snap_b.by_layer.get(&layer).copied().unwrap_or((0, 0.0, 0.0));
        let (ca, la, aa) = snap_a.by_layer.get(&layer).copied().unwrap_or((0, 0.0, 0.0));
        let ld = round4(la - lb);
        let ad = round4(aa - ab);
        if cb != ca || ld != 0.0 || ad != 0.0 {
            let status = if cb == 0 {
                "added"
            } else if ca == 0 {
                "removed"
            } else {
                "modified"
            };
            layer_changes.push(LayerDiff {
                layer,
                status,
                count_before: cb,
                count_after: ca,
                length_delta: ld,
                area_delta: ad,
            });
        }
    }

    let all_types: BTreeSet<String> = snap_b
        .by_type
        .keys()
        .chain(snap_a.by_type.keys())
        .cloned()
        .collect();
    let mut type_changes = Vec::new();
    for kind in all_types {
        let cb = snap_b.by_type.get(&kind).copied().unwrap_or(0);
        let ca = snap_a.by_type.get(&kind).copied().unwrap_or(0);
        if cb != ca {
            type_changes.push(TypeDiff {
                kind,
                count_before: cb,
                count_after: ca,
                delta: (ca as isize) - (cb as isize),
            });
        }
    }

    let all_blocks: BTreeSet<String> = snap_b
        .by_block
        .keys()
        .chain(snap_a.by_block.keys())
        .cloned()
        .collect();
    let mut block_changes = Vec::new();
    for block in all_blocks {
        let cb = snap_b.by_block.get(&block).copied().unwrap_or(0);
        let ca = snap_a.by_block.get(&block).copied().unwrap_or(0);
        if cb != ca {
            block_changes.push(BlockDiff {
                block,
                inserts_before: cb,
                inserts_after: ca,
                delta: (ca as isize) - (cb as isize),
            });
        }
    }

    let cap = req.max_changes.clamp(1, 500);
    let mut modified_all = Vec::new();
    for (handle, sb) in &snap_b.signatures {
        let Some(sa) = snap_a.signatures.get(handle) else {
            continue;
        };
        let mut changes = Vec::new();
        if !sb.layer.eq_ignore_ascii_case(&sa.layer) {
            changes.push("layer_changed");
        }
        let ld = round4(sa.length - sb.length);
        let ad = round4(sa.area - sb.area);
        if ld != 0.0 || ad != 0.0 {
            changes.push("geometry_changed");
        }
        if sb.bbox_2d != sa.bbox_2d && ld == 0.0 && ad == 0.0 {
            changes.push("moved");
        }
        if sb.text != sa.text {
            changes.push("text_changed");
        }
        if sb.block != sa.block {
            changes.push("block_changed");
        }
        if sb.attributes != sa.attributes {
            changes.push("attributes_changed");
        }
        if !changes.is_empty() {
            let layer_changed = sb.layer != sa.layer;
            modified_all.push(ModifiedEntityDiff {
                handle: handle.clone(),
                kind: sa.kind.clone(),
                changes,
                layer_before: if layer_changed { Some(sb.layer.clone()) } else { None },
                layer_after: if layer_changed { Some(sa.layer.clone()) } else { None },
                length_delta: if ld != 0.0 { Some(ld) } else { None },
                area_delta: if ad != 0.0 { Some(ad) } else { None },
            });
        }
    }

    let modified_count = modified_all.len();
    let added_all: Vec<String> = snap_a.handles.difference(&snap_b.handles).cloned().collect();
    let removed_all: Vec<String> = snap_b.handles.difference(&snap_a.handles).cloned().collect();
    let handles_truncated = added_all.len() > cap || removed_all.len() > cap || modified_count > cap;

    Ok(DiffResponse {
        ok: true,
        before: req.before.display().to_string(),
        after: req.after.display().to_string(),
        space: req.space.label(),
        version_before: version_label(before_doc.version),
        version_after: version_label(after_doc.version),
        unit_symbol: out_unit.symbol,
        entities_before: snap_b.entity_count,
        entities_after: snap_a.entity_count,
        entities_delta: (snap_a.entity_count as isize) - (snap_b.entity_count as isize),
        length: DiffMetricDelta {
            before: round4(snap_b.total_length),
            after: round4(snap_a.total_length),
            delta: round4(snap_a.total_length - snap_b.total_length),
        },
        area: DiffMetricDelta {
            before: round4(snap_b.total_area),
            after: round4(snap_a.total_area),
            delta: round4(snap_a.total_area - snap_b.total_area),
        },
        layers_added,
        layers_removed,
        layer_changes,
        type_changes,
        block_changes,
        modified_count,
        modified_entities: modified_all.into_iter().take(cap).collect(),
        added_handles: added_all.into_iter().take(cap).collect(),
        removed_handles: removed_all.into_iter().take(cap).collect(),
        handles_truncated,
        warnings,
    })
}
