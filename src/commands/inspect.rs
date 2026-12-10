use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use acadrust::EntityType;
use serde::{Deserialize, Serialize};

use crate::cad::cache::open_cached;
use crate::cad::geometry::{
    effective_block_name, entity_bounds, entity_type_name, is_system_block, Bounds3D,
};
use crate::cad::io::{
    collect_space_entities, file_sha256, list_layouts, version_label, DiagnosticDigest, LayoutInfo,
    OpenMode, SpaceSelector,
};
use crate::cad::units::{measurement_label, unit_from_code, UnitInfo};
use crate::commands::format_color;
use crate::error::CadxError;
use crate::output::round_pt3;

#[derive(Debug, Clone, Deserialize)]
pub struct InspectRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub space: SpaceSelector,
    #[serde(default)]
    pub audit: bool,
    #[serde(default)]
    pub strict: bool,
    #[serde(default)]
    pub recover: bool,
    #[serde(default = "default_max_items")]
    pub max_layers: usize,
    #[serde(default = "default_max_items")]
    pub max_blocks: usize,
    #[serde(default)]
    pub include_system_blocks: bool,
}

fn default_max_items() -> usize {
    50
}

#[derive(Debug, Serialize)]
pub struct UnitsSummary {
    pub code: i16,
    pub name: &'static str,
    pub symbol: &'static str,
    pub system: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_meters: Option<f64>,
    pub measurement: &'static str,
}

impl UnitsSummary {
    pub fn from_doc(info: UnitInfo, measurement: i16) -> Self {
        Self {
            code: info.code,
            name: info.name,
            symbol: info.symbol,
            system: info.system,
            to_meters: info.to_meters,
            measurement: measurement_label(measurement),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct BoundsDigest {
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub size: [f64; 3],
}

impl BoundsDigest {
    pub fn from_bounds(b: &Bounds3D) -> Self {
        let r = b.rounded();
        Self {
            min: r.min,
            max: r.max,
            size: round_pt3(b.size()),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct InspectTotals {
    pub space_entities: usize,
    pub model_entities: usize,
    pub loose_entities: usize,
    pub inserts: usize,
    pub paper_entities: usize,
    pub layers: usize,
    pub user_blocks: usize,
    pub layouts: usize,
}

#[derive(Debug, Serialize)]
pub struct TypeCount {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub count: usize,
}

#[derive(Debug, Serialize)]
pub struct LayerSummary {
    pub name: String,
    pub entities: usize,
    pub color: String,
    pub visible: bool,
    pub frozen: bool,
    pub locked: bool,
}

#[derive(Debug, Serialize)]
pub struct BlockSummary {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_name: Option<String>,
    pub entities: usize,
    pub inserts: usize,
    pub units: &'static str,
    pub base_point: [f64; 3],
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub anonymous: bool,
}

#[derive(Debug, Serialize)]
pub struct AuditIssueDigest {
    pub severity: String,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct AuditSummary {
    pub clean: bool,
    pub scanned_records: usize,
    pub errors: usize,
    pub warnings: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub top_issues: Vec<AuditIssueDigest>,
}

#[derive(Debug, Serialize)]
pub struct DrawingStandardsDigest {
    pub text_styles: Vec<String>,
    pub dim_styles: Vec<String>,
    pub line_types: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub title_block_candidates: Vec<String>,
    pub has_layout_plot_settings: bool,
}

#[derive(Debug, Serialize)]
pub struct InspectResponse {
    pub ok: bool,
    pub file: String,
    pub sha256: String,
    pub format: &'static str,
    pub version: String,
    pub space: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cache_hit: bool,
    pub units: UnitsSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<BoundsDigest>,
    pub totals: InspectTotals,
    pub by_type: Vec<TypeCount>,
    pub layers: Vec<LayerSummary>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub layers_truncated: bool,
    pub blocks: Vec<BlockSummary>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub blocks_truncated: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub layouts_detail: Vec<LayoutInfo>,
    pub standards: DrawingStandardsDigest,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audit: Option<AuditSummary>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub read_diagnostics: Vec<DiagnosticDigest>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

pub fn run(req: &InspectRequest) -> Result<InspectResponse, CadxError> {
    let mode = if req.recover {
        OpenMode::Recover
    } else if req.strict {
        OpenMode::Strict
    } else {
        OpenMode::Failsafe
    };

    let (loaded, cache_hit) = open_cached(&req.path, mode)?;
    let sha256 = file_sha256(&req.path)?;
    let doc = &loaded.document;

    let selected_entities = collect_space_entities(doc, &req.space)?;
    let space_entities = selected_entities.len();
    let model_entities = doc.model_space_entities().count();

    let mut loose_entities = 0usize;
    let mut inserts = 0usize;
    let mut type_counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut layer_counts: HashMap<String, usize> = HashMap::new();
    let mut insert_counts: HashMap<String, usize> = HashMap::new();
    let mut effective_insert_counts: HashMap<String, usize> = HashMap::new();
    let mut bounds: Option<Bounds3D> = None;

    for ent in selected_entities {
        let kind = entity_type_name(ent);
        *type_counts.entry(kind).or_insert(0) += 1;
        *layer_counts
            .entry(ent.common().layer.to_ascii_lowercase())
            .or_insert(0) += 1;

        match ent {
            EntityType::Insert(ins) => {
                inserts += 1;
                *insert_counts
                    .entry(ins.block_name.to_ascii_lowercase())
                    .or_insert(0) += 1;
                let eff = effective_block_name(doc, &ins.block_name);
                *effective_insert_counts
                    .entry(eff.to_ascii_lowercase())
                    .or_insert(0) += 1;
            }
            _ => {
                loose_entities += 1;
            }
        }

        if let Some(eb) = entity_bounds(doc, ent) {
            match &mut bounds {
                Some(acc) => acc.merge(&eb),
                None => bounds = Some(eb),
            }
        }
    }

    let mut paper_entities = 0usize;
    let mut paper_inserted_blocks: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    for br in doc.block_records.iter() {
        if br.name.to_ascii_uppercase().starts_with("*PAPER_SPACE") {
            for ent in doc.entities_in_block(&br.name) {
                paper_entities += 1;
                if let EntityType::Insert(ins) = ent {
                    paper_inserted_blocks.insert(effective_block_name(doc, &ins.block_name));
                }
            }
        }
    }

    let layouts_detail = list_layouts(doc);
    let layouts = layouts_detail.len();

    let mut text_styles: Vec<String> = doc.text_styles.iter().map(|s| s.name.clone()).collect();
    text_styles.sort();
    text_styles.dedup();
    let mut dim_styles: Vec<String> = doc.dim_styles.iter().map(|s| s.name.clone()).collect();
    dim_styles.sort();
    dim_styles.dedup();
    let mut line_types: Vec<String> = doc.line_types.iter().map(|s| s.name.clone()).collect();
    line_types.sort();
    line_types.dedup();

    let mut title_set: std::collections::BTreeSet<String> = paper_inserted_blocks;
    for br in doc.block_records.iter() {
        if is_system_block(br) {
            continue;
        }
        let upper = br.name.to_ascii_uppercase();
        if [
            "CARIMBO",
            "SELO",
            "TITLE",
            "PRANCHA",
            "LEGENDA",
            "FORMATO",
            "FOLHA",
        ]
        .iter()
        .any(|kw| upper.contains(kw))
        {
            title_set.insert(br.name.clone());
        }
    }
    let has_layout_plot_settings = layouts_detail
        .iter()
        .any(|l| l.paper_width_mm.is_some() && l.paper_height_mm.is_some());
    let standards = DrawingStandardsDigest {
        text_styles,
        dim_styles,
        line_types,
        title_block_candidates: title_set.into_iter().collect(),
        has_layout_plot_settings,
    };

    let mut by_type: Vec<TypeCount> = type_counts
        .into_iter()
        .map(|(kind, count)| TypeCount { kind, count })
        .collect();
    by_type.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.kind.cmp(b.kind)));

    let mut all_layers: Vec<LayerSummary> = doc
        .layers
        .iter()
        .map(|layer| LayerSummary {
            name: layer.name.clone(),
            entities: *layer_counts
                .get(&layer.name.to_ascii_lowercase())
                .unwrap_or(&0),
            color: format_color(&layer.color),
            visible: layer.is_visible(),
            frozen: layer.flags.frozen,
            locked: layer.flags.locked,
        })
        .collect();
    all_layers.sort_by(|a, b| b.entities.cmp(&a.entities).then_with(|| a.name.cmp(&b.name)));
    let total_layers = all_layers.len();
    let max_layers = req.max_layers.max(1);
    let layers_truncated = total_layers > max_layers;
    all_layers.truncate(max_layers);

    let mut all_blocks: Vec<BlockSummary> = Vec::new();
    let mut user_blocks = 0usize;
    for br in doc.block_records.iter() {
        let sys = is_system_block(br);
        if !sys {
            user_blocks += 1;
        }
        if sys && !req.include_system_blocks {
            continue;
        }
        let ent_count = doc.entities_in_block(&br.name).count();
        let key = br.name.to_ascii_lowercase();
        let direct_ins = *insert_counts.get(&key).unwrap_or(&0);
        let eff_ins = *effective_insert_counts.get(&key).unwrap_or(&0);
        let ins_count = direct_ins.max(eff_ins);
        let eff_name = effective_block_name(doc, &br.name);
        let effective_name = if eff_name != br.name {
            Some(eff_name)
        } else {
            None
        };
        all_blocks.push(BlockSummary {
            name: br.name.clone(),
            effective_name,
            entities: ent_count,
            inserts: ins_count,
            units: unit_from_code(br.units).symbol,
            base_point: round_pt3([br.base_point.x, br.base_point.y, br.base_point.z]),
            anonymous: br.is_anonymous(),
        });
    }
    all_blocks.sort_by(|a, b| b.inserts.cmp(&a.inserts).then_with(|| a.name.cmp(&b.name)));
    let max_blocks = req.max_blocks.max(1);
    let blocks_truncated = all_blocks.len() > max_blocks;
    all_blocks.truncate(max_blocks);

    let unit_info = unit_from_code(doc.header.insertion_units);
    let mut warnings = Vec::new();
    if unit_info.code == 0 {
        warnings.push(
            "Drawing insertion units ($INSUNITS) are unitless (0); lengths/areas are in raw drawing units."
                .to_string(),
        );
    }

    for (bkey, count) in &insert_counts {
        if doc.block_records.get(bkey).is_none() {
            warnings.push(format!(
                "{count} INSERT(s) reference missing block definition '{bkey}'."
            ));
        }
    }

    if loaded.diagnostics.total_diagnostics > 0 || loaded.diagnostics.skipped_records > 0 {
        warnings.push(format!(
            "Reader recorded {} diagnostic(s) and skipped {} record(s) (recovered_errors={}, repair_actions={}).",
            loaded.diagnostics.total_diagnostics,
            loaded.diagnostics.skipped_records,
            loaded.diagnostics.recovered_errors,
            loaded.diagnostics.repair_actions
        ));
    }

    let audit = if req.audit {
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

    Ok(InspectResponse {
        ok: true,
        file: req.path.display().to_string(),
        sha256,
        format: loaded.format.as_str(),
        version: version_label(doc.version),
        space: req.space.label(),
        cache_hit,
        units: UnitsSummary::from_doc(unit_info, doc.header.measurement),
        bounds: bounds.as_ref().map(BoundsDigest::from_bounds),
        totals: InspectTotals {
            space_entities,
            model_entities,
            loose_entities,
            inserts,
            paper_entities,
            layers: total_layers,
            user_blocks,
            layouts,
        },
        by_type,
        layers: all_layers,
        layers_truncated,
        blocks: all_blocks,
        blocks_truncated,
        layouts_detail,
        standards,
        audit,
        read_diagnostics: loaded.diagnostics.sample_diagnostics.clone(),
        warnings,
    })
}
