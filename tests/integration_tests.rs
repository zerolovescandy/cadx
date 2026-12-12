use std::collections::BTreeMap;
use std::fs;
use std::io::Cursor;

use acadrust::{CadDocument, DxfReader, DxfWriter};
use serde_json::{json, Value};
use tempfile::tempdir;

use cadx::cad::geometry::{EntityFilter, NearFilter, RegionFilter, RegionMode};
use cadx::cad::io::SpaceSelector;
use cadx::cad::ops::{
    ArraySpec, CadOp, ColorInput, DimKind, LineWeightInput, PointInput, PolyPointInput, RotateSpec,
    ScaleInput, ScaleSpec,
};
use cadx::commands::batch::BatchAction;
use cadx::commands::preview::PreviewFormat;
use cadx::commands::takeoff::TakeoffFormat;
use cadx::commands::{
    batch, convert, diff, edit, generate, geojson, inspect, lint, parcel, pdf_ref, plot, preview,
    query, split, takeoff, verify,
};
use cadx::error::CadxError;
use cadx::mcp::serve_io;

fn sample_plan_ops() -> Vec<CadOp> {
    vec![
        CadOp::CreateLayer {
            name: "WALLS".to_string(),
            color: Some(ColorInput::Name("white".to_string())),
            line_weight: None,
            line_type: None,
            transparency: None,
            frozen: false,
            locked: false,
            off: false,
            plottable: None,
        },
        CadOp::CreateLayer {
            name: "DOORS".to_string(),
            color: Some(ColorInput::Name("yellow".to_string())),
            line_weight: None,
            line_type: None,
            transparency: None,
            frozen: false,
            locked: false,
            off: false,
            plottable: None,
        },
        CadOp::CreateLayer {
            name: "TEXT".to_string(),
            color: Some(ColorInput::Name("cyan".to_string())),
            line_weight: None,
            line_type: None,
            transparency: None,
            frozen: false,
            locked: false,
            off: false,
            plottable: None,
        },
        CadOp::CreateBlock {
            name: "DOOR_90".to_string(),
            base_point: Some(PointInput::P2([0.0, 0.0])),
            entities: vec![
                CadOp::AddLine {
                    layer: Some("DOORS".to_string()),
                    color: None,
                    line_weight: None,
                    line_type: None,
                    transparency: None,
                    space: None,
                    start: PointInput::P2([0.0, 0.0]),
                    end: PointInput::P2([0.0, 900.0]),
                },
                CadOp::AddArc {
                    layer: Some("DOORS".to_string()),
                    color: None,
                    line_weight: None,
                    line_type: None,
                    transparency: None,
                    space: None,
                    center: PointInput::P2([0.0, 0.0]),
                    radius: 900.0,
                    start_deg: 0.0,
                    end_deg: 90.0,
                },
            ],
        },
        CadOp::AddRect {
            layer: Some("WALLS".to_string()),
            color: None,
            line_weight: None,
            line_type: None,
            transparency: None,
            space: None,
            origin: PointInput::P2([0.0, 0.0]),
            width: 5000.0,
            height: 4000.0,
            rotation_deg: 0.0,
        },
        CadOp::AddLine {
            layer: Some("WALLS".to_string()),
            color: None,
            line_weight: None,
            line_type: None,
            transparency: None,
            space: None,
            start: PointInput::P2([2500.0, 0.0]),
            end: PointInput::P2([2500.0, 4000.0]),
        },
        CadOp::AddCircle {
            layer: Some("WALLS".to_string()),
            color: Some(ColorInput::Name("red".to_string())),
            line_weight: None,
            line_type: None,
            transparency: None,
            space: None,
            center: PointInput::P2([1000.0, 2000.0]),
            radius: 150.0,
        },
        CadOp::AddText {
            layer: Some("TEXT".to_string()),
            color: None,
            space: None,
            position: PointInput::P2([500.0, 3500.0]),
            value: "SALA PRINCIPAL".to_string(),
            height: 200.0,
            rotation_deg: 0.0,
        },
        CadOp::AddMtext {
            layer: Some("TEXT".to_string()),
            color: None,
            space: None,
            position: PointInput::P2([3000.0, 3500.0]),
            value: r"{\fArial|b1;\H200;ESCRITORIO\P20 m\U+00B2}".to_string(),
            height: 200.0,
            width: Some(1500.0),
            rotation_deg: 0.0,
            attachment: None,
            background_mask: false,
            background_color: None,
            background_scale: None,
            text_frame: false,
        },
        CadOp::InsertBlock {
            layer: Some("DOORS".to_string()),
            color: None,
            space: None,
            block: "DOOR_90".to_string(),
            position: PointInput::P2([1000.0, 0.0]),
            scale: Some(ScaleInput::Uniform(1.0)),
            rotation_deg: 0.0,
        },
        CadOp::InsertBlock {
            layer: Some("DOORS".to_string()),
            color: None,
            space: None,
            block: "DOOR_90".to_string(),
            position: PointInput::P2([4000.0, 4000.0]),
            scale: Some(ScaleInput::Uniform(2.0)),
            rotation_deg: 180.0,
        },
    ]
}

#[test]
fn generate_inspect_query_and_edit_roundtrip_dxf_and_dwg() {
    let dir = tempdir().unwrap();

    for ext in ["dxf", "dwg"] {
        let path = dir.path().join(format!("plan.{ext}"));
        let gen_resp = generate::run(&generate::GenerateRequest {
            output: path.clone(),
            version: Some("R2018".to_string()),
            units: Some("mm".to_string()),
            binary_dxf: false,
            overwrite: false,
            require_layers: false,
            ops: sample_plan_ops(),
        })
        .expect("generate should succeed");

        assert!(gen_resp.ok);
        assert_eq!(gen_resp.units.symbol, "mm");
        assert_eq!(gen_resp.summary.blocks_created, 1);
        assert!(path.exists());

        let insp = inspect::run(&inspect::InspectRequest {
            path: path.clone(),
            space: SpaceSelector::Model,
            audit: true,
            strict: false,
            recover: false,
            max_layers: 50,
            max_blocks: 50,
            include_system_blocks: false,
        })
        .expect("inspect should succeed");

        assert!(!insp.cache_hit);
        assert_eq!(insp.format, ext);
        assert_eq!(insp.units.symbol, "mm");
        assert_eq!(insp.units.to_meters, Some(0.001));
        assert_eq!(insp.totals.model_entities, 7);
        assert_eq!(insp.totals.loose_entities, 5);
        assert_eq!(insp.totals.inserts, 2);
        assert_eq!(insp.totals.user_blocks, 1);

        let insp_cached = inspect::run(&inspect::InspectRequest {
            path: path.clone(),
            space: SpaceSelector::Model,
            audit: false,
            strict: false,
            recover: false,
            max_layers: 50,
            max_blocks: 50,
            include_system_blocks: false,
        })
        .unwrap();
        assert!(insp_cached.cache_hit);

        let door_block = insp
            .blocks
            .iter()
            .find(|b| b.name == "DOOR_90")
            .expect("DOOR_90 block should be listed");
        assert_eq!(door_block.entities, 2);
        assert_eq!(door_block.inserts, 2);

        let bounds = insp.bounds.expect("bounds should be present");
        assert!(bounds.min[0] <= 0.0);
        assert!(bounds.max[0] >= 5000.0);
        assert!(bounds.max[1] >= 4000.0);

        let q_walls = query::run(&query::QueryRequest {
            path: path.clone(),
            space: SpaceSelector::Model,
            filter: EntityFilter {
                layers: vec!["WALLS".to_string()],
                ..Default::default()
            },
            expand_blocks: false,
            target_unit: Some("m".to_string()),
            include_geometry: false,
            limit: 50,
            strict: false,
        })
        .expect("query walls should succeed");

        assert_eq!(q_walls.matched_count, 3);
        assert!(q_walls.units.converted);
        assert_eq!(q_walls.units.output_symbol, "m");
        assert!((q_walls.total_length - 22.9425).abs() < 0.01);
        assert!((q_walls.total_area - 20.0707).abs() < 0.01);

        let q_doors_raw = query::run(&query::QueryRequest {
            path: path.clone(),
            space: SpaceSelector::Model,
            filter: EntityFilter {
                blocks: vec!["DOOR_*".to_string()],
                ..Default::default()
            },
            expand_blocks: false,
            target_unit: None,
            include_geometry: false,
            limit: 50,
            strict: false,
        })
        .unwrap();
        assert_eq!(q_doors_raw.insert_count, 2);
        assert_eq!(q_doors_raw.total_length, 0.0);

        let q_doors_expanded = query::run(&query::QueryRequest {
            path: path.clone(),
            space: SpaceSelector::Model,
            filter: EntityFilter {
                blocks: vec!["DOOR_*".to_string()],
                ..Default::default()
            },
            expand_blocks: true,
            target_unit: Some("m".to_string()),
            include_geometry: false,
            limit: 50,
            strict: false,
        })
        .unwrap();
        assert_eq!(q_doors_expanded.expanded_block_entities, 4);
        assert!((q_doors_expanded.total_length - 6.9412).abs() < 0.01);

        let q_mtext = query::run(&query::QueryRequest {
            path: path.clone(),
            space: SpaceSelector::Model,
            filter: EntityFilter {
                text_contains: Some("escritorio".to_string()),
                ..Default::default()
            },
            expand_blocks: false,
            target_unit: None,
            include_geometry: false,
            limit: 50,
            strict: false,
        })
        .unwrap();
        assert_eq!(q_mtext.matched_count, 1);
        assert_eq!(
            q_mtext.items[0].text.as_deref(),
            Some("ESCRITORIO\n20 m²")
        );

        let q_inside = query::run(&query::QueryRequest {
            path: path.clone(),
            space: SpaceSelector::Model,
            filter: EntityFilter {
                types: vec!["CIRCLE".to_string()],
                region: Some(RegionFilter {
                    min_x: 800.0,
                    min_y: 1800.0,
                    max_x: 1200.0,
                    max_y: 2200.0,
                    mode: RegionMode::Inside,
                }),
                ..Default::default()
            },
            expand_blocks: false,
            target_unit: None,
            include_geometry: false,
            limit: 50,
            strict: false,
        })
        .unwrap();
        assert_eq!(q_inside.matched_count, 1);

        let overwrite_err = edit::run(&edit::EditRequest {
            input: path.clone(),
            output: Some(path.clone()),
            ops: vec![CadOp::Delete {
                target: EntityFilter {
                    types: vec!["CIRCLE".to_string()],
                    ..Default::default()
                },
                space: None,
            }],
            overwrite: false,
            dry_run: false,
            require_layers: false,
            version: None,
            binary_dxf: false,
            strict: false,
        })
        .unwrap_err();
        assert!(matches!(overwrite_err, CadxError::OutputExists(_)));

        let dry_path = dir.path().join(format!("dry_not_written.{ext}"));
        let dry_resp = edit::run(&edit::EditRequest {
            input: path.clone(),
            output: Some(dry_path.clone()),
            ops: vec![CadOp::Delete {
                target: EntityFilter {
                    types: vec!["CIRCLE".to_string()],
                    ..Default::default()
                },
                space: None,
            }],
            overwrite: false,
            dry_run: true,
            require_layers: false,
            version: None,
            binary_dxf: false,
            strict: false,
        })
        .unwrap();
        assert!(dry_resp.dry_run);
        assert!(!dry_resp.written);
        assert!(!dry_path.exists());

        let edited_path = dir.path().join(format!("plan_edited.{ext}"));
        let edit_resp = edit::run(&edit::EditRequest {
            input: path.clone(),
            output: Some(edited_path.clone()),
            ops: vec![
                CadOp::Delete {
                    target: EntityFilter {
                        types: vec!["CIRCLE".to_string()],
                        ..Default::default()
                    },
                    space: None,
                },
                CadOp::Transform {
                    target: EntityFilter {
                        layers: vec!["WALLS".to_string()],
                        ..Default::default()
                    },
                    space: None,
                    translate: Some(PointInput::P2([1000.0, 0.0])),
                    rotate_deg: Some(RotateSpec {
                        angle: 0.0,
                        origin: None,
                    }),
                    scale: Some(ScaleSpec {
                        factor: ScaleInput::Uniform(1.0),
                        origin: None,
                    }),
                    mirror: None,
                },
                CadOp::SetLayer {
                    target: EntityFilter {
                        types: vec!["TEXT".to_string()],
                        ..Default::default()
                    },
                    space: None,
                    layer: "ANNOTATIONS".to_string(),
                    create_if_missing: true,
                },
                CadOp::AddLine {
                    layer: Some("WALLS".to_string()),
                    color: None,
                    line_weight: None,
                    line_type: None,
                    transparency: None,
                    space: None,
                    start: PointInput::P2([0.0, 0.0]),
                    end: PointInput::P2([1000.0, 0.0]),
                },
            ],
            overwrite: false,
            dry_run: false,
            require_layers: false,
            version: None,
            binary_dxf: false,
            strict: false,
        })
        .expect("edit should succeed");

        assert!(edit_resp.ok);
        assert!(edit_resp.written);
        assert_eq!(edit_resp.summary.entities_deleted, 1);
        assert_eq!(edit_resp.summary.entities_added, 1);

        let insp_edited = inspect::run(&inspect::InspectRequest {
            path: edited_path,
            space: SpaceSelector::Model,
            audit: false,
            strict: false,
            recover: false,
            max_layers: 50,
            max_blocks: 50,
            include_system_blocks: false,
        })
        .unwrap();
        assert_eq!(insp_edited.totals.model_entities, 7);
        assert!(insp_edited
            .layers
            .iter()
            .any(|l| l.name == "ANNOTATIONS" && l.entities == 1));
    }
}

#[test]
fn advanced_ops_hatch_dimension_attrib_array_explode_purge_diff_convert_preview() {
    let dir = tempdir().unwrap();
    let v1_dxf = dir.path().join("v1.dxf");

    generate::run(&generate::GenerateRequest {
        output: v1_dxf.clone(),
        version: Some("R2018".to_string()),
        units: Some("m".to_string()),
        binary_dxf: false,
        overwrite: false,
        require_layers: false,
        ops: vec![
            CadOp::CreateLayer {
                name: "UNUSED_LAYER".to_string(),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::CreateBlock {
                name: "UNUSED_BLOCK".to_string(),
                base_point: None,
                entities: vec![CadOp::AddCircle {
                    layer: None,
                    color: None,
                    line_weight: None,
                    line_type: None,
                    transparency: None,
                    space: None,
                    center: PointInput::P2([0.0, 0.0]),
                    radius: 1.0,
                }],
            },
            CadOp::CreateBlock {
                name: "CHAIR".to_string(),
                base_point: None,
                entities: vec![CadOp::AddRect {
                    layer: Some("FURN".to_string()),
                    color: None,
                    line_weight: None,
                    line_type: None,
                    transparency: None,
                    space: None,
                    origin: PointInput::P2([0.0, 0.0]),
                    width: 0.5,
                    height: 0.5,
                    rotation_deg: 0.0,
                }],
            },
            CadOp::AddHatch {
                layer: Some("FLOOR".to_string()),
                color: Some(ColorInput::Name("green".to_string())),
                transparency: None,
                space: None,
                points: vec![
                    PolyPointInput::P2([0.0, 0.0]),
                    PolyPointInput::P2([6.0, 0.0]),
                    PolyPointInput::P2([6.0, 4.0]),
                    PolyPointInput::P2([0.0, 4.0]),
                ],
                holes: vec![],
                pattern: Some("SOLID".to_string()),
                scale: 1.0,
                angle_deg: 0.0,
            },
            CadOp::AddDimension {
                layer: Some("DIMS".to_string()),
                color: None,
                space: None,
                start: PointInput::P2([0.0, 0.0]),
                end: PointInput::P2([6.0, 0.0]),
                offset: 0.5,
                kind: DimKind::Horizontal,
                text_override: None,
            },
            CadOp::InsertBlock {
                layer: Some("FURN".to_string()),
                color: None,
                space: None,
                block: "CHAIR".to_string(),
                position: PointInput::P2([1.0, 1.0]),
                scale: None,
                rotation_deg: 0.0,
            },
            CadOp::SetAttrib {
                target: EntityFilter {
                    blocks: vec!["CHAIR".to_string()],
                    ..Default::default()
                },
                space: None,
                tag: "CODE".to_string(),
                value: "CAD-01".to_string(),
                create_if_missing: true,
            },
            CadOp::AddText {
                layer: Some("TITLE".to_string()),
                color: None,
                space: Some(SpaceSelector::Paper),
                position: PointInput::P2([10.0, 10.0]),
                value: "PRANCHA 01".to_string(),
                height: 5.0,
                rotation_deg: 0.0,
            },
        ],
    })
    .unwrap();

    let q_paper = query::run(&query::QueryRequest {
        path: v1_dxf.clone(),
        space: SpaceSelector::Paper,
        filter: EntityFilter::default(),
        expand_blocks: false,
        target_unit: None,
        include_geometry: false,
        limit: 50,
        strict: false,
    })
    .unwrap();
    assert_eq!(q_paper.matched_count, 1);
    assert_eq!(q_paper.items[0].text.as_deref(), Some("PRANCHA 01"));

    let q_hatch = query::run(&query::QueryRequest {
        path: v1_dxf.clone(),
        space: SpaceSelector::Model,
        filter: EntityFilter {
            types: vec!["HATCH".to_string()],
            ..Default::default()
        },
        expand_blocks: false,
        target_unit: None,
        include_geometry: false,
        limit: 50,
        strict: false,
    })
    .unwrap();
    assert!((q_hatch.total_area - 24.0).abs() < 1e-6);

    let q_dim = query::run(&query::QueryRequest {
        path: v1_dxf.clone(),
        space: SpaceSelector::Model,
        filter: EntityFilter {
            types: vec!["DIMENSION".to_string()],
            ..Default::default()
        },
        expand_blocks: false,
        target_unit: None,
        include_geometry: false,
        limit: 50,
        strict: false,
    })
    .unwrap();
    assert_eq!(q_dim.items[0].measurement, Some(6.0));
    assert_eq!(q_dim.total_length, 0.0);

    let q_attr = query::run(&query::QueryRequest {
        path: v1_dxf.clone(),
        space: SpaceSelector::Model,
        filter: EntityFilter {
            text_contains: Some("cad-01".to_string()),
            ..Default::default()
        },
        expand_blocks: false,
        target_unit: None,
        include_geometry: false,
        limit: 50,
        strict: false,
    })
    .unwrap();
    assert_eq!(q_attr.matched_count, 1);
    assert_eq!(
        q_attr.items[0]
            .attributes
            .as_ref()
            .and_then(|m| m.get("CODE"))
            .map(String::as_str),
        Some("CAD-01")
    );

    let v2_dxf = dir.path().join("v2.dxf");
    let v2_edit = edit::run(&edit::EditRequest {
        input: v1_dxf.clone(),
        output: Some(v2_dxf.clone()),
        ops: vec![
            CadOp::Array {
                target: EntityFilter {
                    blocks: vec!["CHAIR".to_string()],
                    ..Default::default()
                },
                space: None,
                kind: ArraySpec::Rectangular {
                    rows: 2,
                    cols: 2,
                    row_spacing: 1.5,
                    col_spacing: 1.5,
                },
            },
            CadOp::Purge {
                layers: true,
                blocks: true,
            },
        ],
        overwrite: false,
        dry_run: false,
        require_layers: false,
        version: None,
        binary_dxf: false,
        strict: false,
    })
    .unwrap();
    assert_eq!(v2_edit.summary.layers_purged, 1);
    assert_eq!(v2_edit.summary.blocks_purged, 1);

    let v2_overwrite = edit::run(&edit::EditRequest {
        input: v2_dxf.clone(),
        output: Some(v2_dxf.clone()),
        ops: vec![CadOp::EditText {
            target: EntityFilter::default(),
            space: Some(SpaceSelector::Paper),
            value: Some("PRANCHA 01 REV A".to_string()),
            find: None,
            replace: None,
        }],
        overwrite: true,
        dry_run: false,
        require_layers: false,
        version: None,
        binary_dxf: false,
        strict: false,
    })
    .unwrap();
    assert!(v2_overwrite.written);

    let d = diff::run(&diff::DiffRequest {
        before: v1_dxf.clone(),
        after: v2_dxf.clone(),
        space: SpaceSelector::Model,
        expand_blocks: true,
        target_unit: None,
        max_changes: 50,
        strict: false,
    })
    .unwrap();
    assert_eq!(d.entities_delta, 3);
    assert!(d.layers_removed.iter().any(|l| l == "UNUSED_LAYER"));
    assert_eq!(d.block_changes[0].inserts_before, 1);
    assert_eq!(d.block_changes[0].inserts_after, 4);

    let v2_dwg = dir.path().join("v2.dwg");
    let conv = convert::run(&convert::ConvertRequest {
        input: v2_dxf.clone(),
        output: v2_dwg.clone(),
        version: Some("R2018".to_string()),
        binary_dxf: false,
        overwrite: false,
        strict: false,
        recover: false,
    })
    .unwrap();
    assert_eq!(conv.source_format, "dxf");
    assert_eq!(conv.target_format, "dwg");
    assert!(v2_dwg.exists());

    let v2_exp = dir.path().join("v2_exploded.dxf");
    let exp_resp = edit::run(&edit::EditRequest {
        input: v2_dwg.clone(),
        output: Some(v2_exp.clone()),
        ops: vec![CadOp::Explode {
            target: EntityFilter {
                blocks: vec!["CHAIR".to_string()],
                ..Default::default()
            },
            space: None,
            keep_original: false,
        }],
        overwrite: false,
        dry_run: false,
        require_layers: false,
        version: None,
        binary_dxf: false,
        strict: false,
    })
    .unwrap();
    assert_eq!(exp_resp.summary.entities_exploded, 4);

    let svg_path = dir.path().join("preview.svg");
    let prev = preview::run(&preview::PreviewRequest {
        path: v2_dwg,
        output: Some(svg_path.clone()),
        format: Some(PreviewFormat::Svg),
        overwrite: false,
        inline_svg: true,
        space: SpaceSelector::Model,
        filter: EntityFilter::default(),
        region: None,
        width: 800,
        height: 600,
        background: "#11161d".to_string(),
        show_grid: true,
        show_labels: true,
        include_hidden: false,
        monochrome: false,
        style: None,
        ctb: None,
        locale: None,
        strict: false,
    })
    .unwrap();
    assert!(svg_path.exists());
    assert!(prev.entities_rendered >= 5);
    let svg = prev.svg.expect("inline_svg=true should return SVG");
    assert!(svg.contains("<svg"));
    assert!(svg.contains("cadx-grid"));
}

#[test]
fn layer_preservation_visibility_spatial_diff_lint_takeoff_and_png() {
    let dir = tempdir().unwrap();
    let dxf_v1 = dir.path().join("suite_v1.dxf");
    let dxf_v2 = dir.path().join("suite_v2.dxf");

    // 1. Generate drawing with:
    // - Room boundary rect (0,0)-(100,100)
    // - Hatch with hole: 100x100 outer - 20x20 hole = 9600
    // - Hidden layer AUX_OFF with a line (should be skipped in render unless include_hidden=true)
    // - Coincident duplicate lines, nearly-closed polyline, overlapping texts, layer 0 line
    // - Spline and Ellipse
    generate::run(&generate::GenerateRequest {
        output: dxf_v1.clone(),
        version: Some("R2018".to_string()),
        units: Some("m".to_string()),
        binary_dxf: false,
        overwrite: false,
        require_layers: false,
        ops: vec![
            CadOp::CreateLayer {
                name: "WALLS".to_string(),
                color: Some(ColorInput::Name("blue".to_string())),
                line_weight: None,
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::CreateLayer {
                name: "AUX_OFF".to_string(),
                color: Some(ColorInput::Name("red".to_string())),
                line_weight: None,
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: true,
                plottable: None,
            },
            CadOp::CreateBlock {
                name: "OLD_BLK".to_string(),
                base_point: None,
                entities: vec![CadOp::AddCircle {
                    layer: None,
                    color: None,
                    line_weight: None,
                    line_type: None,
                    transparency: None,
                    space: None,
                    center: PointInput::P2([0.0, 0.0]),
                    radius: 1.0,
                }],
            },
            CadOp::AddRect {
                layer: Some("WALLS".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                origin: PointInput::P2([0.0, 0.0]),
                width: 100.0,
                height: 100.0,
                rotation_deg: 0.0,
            },
            CadOp::AddHatch {
                layer: Some("WALLS".to_string()),
                color: None,
                transparency: None,
                space: None,
                points: vec![
                    PolyPointInput::P2([0.0, 0.0]),
                    PolyPointInput::P2([100.0, 0.0]),
                    PolyPointInput::P2([100.0, 100.0]),
                    PolyPointInput::P2([0.0, 100.0]),
                ],
                holes: vec![vec![
                    PolyPointInput::P2([40.0, 40.0]),
                    PolyPointInput::P2([60.0, 40.0]),
                    PolyPointInput::P2([60.0, 60.0]),
                    PolyPointInput::P2([40.0, 60.0]),
                ]],
                pattern: Some("SOLID".to_string()),
                scale: 1.0,
                angle_deg: 0.0,
            },
            CadOp::AddCircle {
                layer: Some("WALLS".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                center: PointInput::P2([20.0, 20.0]),
                radius: 2.0,
            },
            CadOp::AddCircle {
                layer: Some("WALLS".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                center: PointInput::P2([80.0, 80.0]),
                radius: 2.0,
            },
            CadOp::AddLine {
                layer: Some("AUX_OFF".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                start: PointInput::P2([10.0, 10.0]),
                end: PointInput::P2([90.0, 90.0]),
            },
            // Duplicate coincident lines on layer "0"
            CadOp::AddLine {
                layer: None,
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                start: PointInput::P2([200.0, 0.0]),
                end: PointInput::P2([210.0, 0.0]),
            },
            CadOp::AddLine {
                layer: None,
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                start: PointInput::P2([210.0, 0.0]),
                end: PointInput::P2([200.0, 0.0]),
            },
            // Nearly-closed polyline (gap = 1.0 <= 5.0)
            CadOp::AddPolyline {
                layer: Some("WALLS".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                points: vec![
                    PolyPointInput::P2([300.0, 0.0]),
                    PolyPointInput::P2([310.0, 0.0]),
                    PolyPointInput::P2([310.0, 10.0]),
                    PolyPointInput::P2([300.0, 1.0]),
                ],
                closed: false,
            },
            // Overlapping texts
            CadOp::AddText {
                layer: Some("WALLS".to_string()),
                color: None,
                space: None,
                position: PointInput::P2([50.0, 50.0]),
                value: "SALA".to_string(),
                height: 2.0,
                rotation_deg: 0.0,
            },
            CadOp::AddText {
                layer: Some("WALLS".to_string()),
                color: None,
                space: None,
                position: PointInput::P2([50.0, 50.0]),
                value: "SALA".to_string(),
                height: 2.0,
                rotation_deg: 0.0,
            },
            CadOp::AddSpline {
                layer: Some("WALLS".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                control_points: vec![
                    PointInput::P2([0.0, 120.0]),
                    PointInput::P2([50.0, 140.0]),
                    PointInput::P2([100.0, 120.0]),
                ],
                degree: 2,
                closed: false,
            },
            CadOp::AddEllipse {
                layer: Some("WALLS".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                center: PointInput::P2([50.0, 200.0]),
                major_axis: PointInput::P2([10.0, 0.0]),
                minor_ratio: 0.5,
                start_deg: 0.0,
                end_deg: 360.0,
            },
            CadOp::InsertBlock {
                layer: Some("WALLS".to_string()),
                color: None,
                space: None,
                block: "OLD_BLK".to_string(),
                position: PointInput::P2([10.0, 80.0]),
                scale: None,
                rotation_deg: 0.0,
            },
            CadOp::AddLayout {
                name: "PLANTA_02".to_string(),
            },
        ],
    })
    .unwrap();

    // Check Hatch with hole area: 10000 - 400 = 9600
    let q_hatch = query::run(&query::QueryRequest {
        path: dxf_v1.clone(),
        space: SpaceSelector::Model,
        filter: EntityFilter {
            types: vec!["HATCH".to_string()],
            ..Default::default()
        },
        expand_blocks: false,
        target_unit: None,
        include_geometry: false,
        limit: 50,
        strict: false,
    })
    .unwrap();
    assert!((q_hatch.total_area - 9600.0).abs() < 1e-4);

    // Check CreateLayer handle preservation when editing layer via CreateLayer / EditLayer
    let doc_before: CadDocument = DxfReader::from_file(&dxf_v1).unwrap().read().unwrap();
    let walls_handle_before = doc_before.layers.get("WALLS").unwrap().handle;

    // Spatial query: inside_handle (using the 100x100 rect handle)
    let q_rect = query::run(&query::QueryRequest {
        path: dxf_v1.clone(),
        space: SpaceSelector::Model,
        filter: EntityFilter {
            types: vec!["LWPOLYLINE".to_string()],
            region: Some(RegionFilter {
                min_x: -1.0,
                min_y: -1.0,
                max_x: 101.0,
                max_y: 101.0,
                mode: RegionMode::Inside,
            }),
            ..Default::default()
        },
        expand_blocks: false,
        target_unit: None,
        include_geometry: false,
        limit: 10,
        strict: false,
    })
    .unwrap();
    let room_handle = q_rect.items[0].handle.clone();

    let q_in_room = query::run(&query::QueryRequest {
        path: dxf_v1.clone(),
        space: SpaceSelector::Model,
        filter: EntityFilter {
            types: vec!["CIRCLE".to_string()],
            inside_handle: Some(room_handle),
            ..Default::default()
        },
        expand_blocks: false,
        target_unit: None,
        include_geometry: false,
        limit: 50,
        strict: false,
    })
    .unwrap();
    assert_eq!(q_in_room.matched_count, 2);

    // Spatial query: near (19, 19) radius 150 => nearest circle (20,20) comes first
    let q_near = query::run(&query::QueryRequest {
        path: dxf_v1.clone(),
        space: SpaceSelector::Model,
        filter: EntityFilter {
            types: vec!["CIRCLE".to_string()],
            near: Some(NearFilter {
                x: 19.0,
                y: 19.0,
                radius: 150.0,
            }),
            ..Default::default()
        },
        expand_blocks: false,
        target_unit: None,
        include_geometry: false,
        limit: 50,
        strict: false,
    })
    .unwrap();
    assert_eq!(q_near.matched_count, 2);
    assert!(q_near.items[0].distance.unwrap() < q_near.items[1].distance.unwrap());

    // Visibility warning + visible_only filter
    let q_all_lines = query::run(&query::QueryRequest {
        path: dxf_v1.clone(),
        space: SpaceSelector::Model,
        filter: EntityFilter {
            types: vec!["LINE".to_string()],
            ..Default::default()
        },
        expand_blocks: false,
        target_unit: None,
        include_geometry: false,
        limit: 50,
        strict: false,
    })
    .unwrap();
    assert_eq!(q_all_lines.matched_count, 3);
    assert!(!q_all_lines.warnings.is_empty());

    let q_vis_lines = query::run(&query::QueryRequest {
        path: dxf_v1.clone(),
        space: SpaceSelector::Model,
        filter: EntityFilter {
            types: vec!["LINE".to_string()],
            visible_only: true,
            ..Default::default()
        },
        expand_blocks: false,
        target_unit: None,
        include_geometry: false,
        limit: 50,
        strict: false,
    })
    .unwrap();
    assert_eq!(q_vis_lines.matched_count, 2);

    // Render visibility: hidden line excluded by default, included with include_hidden=true
    let prev_vis = preview::run(&preview::PreviewRequest {
        path: dxf_v1.clone(),
        output: None,
        format: Some(PreviewFormat::Svg),
        overwrite: false,
        inline_svg: true,
        space: SpaceSelector::Model,
        filter: EntityFilter {
            layers: vec!["AUX_OFF".to_string()],
            ..Default::default()
        },
        region: None,
        width: 400,
        height: 300,
        background: "#11161d".to_string(),
        show_grid: false,
        show_labels: false,
        include_hidden: false,
        monochrome: false,
        style: None,
        ctb: None,
        locale: None,
        strict: false,
    })
    .unwrap();
    assert_eq!(prev_vis.entities_rendered, 0);

    let prev_hidden = preview::run(&preview::PreviewRequest {
        path: dxf_v1.clone(),
        output: None,
        format: Some(PreviewFormat::Svg),
        overwrite: false,
        inline_svg: true,
        space: SpaceSelector::Model,
        filter: EntityFilter {
            layers: vec!["AUX_OFF".to_string()],
            ..Default::default()
        },
        region: None,
        width: 400,
        height: 300,
        background: "#11161d".to_string(),
        show_grid: false,
        show_labels: false,
        include_hidden: true,
        monochrome: false,
        style: None,
        ctb: None,
        locale: None,
        strict: false,
    })
    .unwrap();
    assert_eq!(prev_hidden.entities_rendered, 1);

    // Lint checks
    let lint_res = lint::run(&lint::LintRequest {
        path: dxf_v1.clone(),
        space: SpaceSelector::Model,
        gap_tolerance: 5.0,
        dup_tolerance: 1e-3,
        max_samples: 20,
        include_audit: true,
        strict: false,
        fix: false,
        output: None,
        overwrite: false,
        fix_purge: true,
    })
    .unwrap();
    assert!(!lint_res.clean);
    let rules: Vec<&str> = lint_res.checks.iter().map(|c| c.rule).collect();
    assert!(rules.contains(&"duplicate_lines"));
    assert!(rules.contains(&"nearly_closed_polylines"));
    assert!(rules.contains(&"layer_zero_entities"));
    assert!(rules.contains(&"hidden_layer_entities"));
    assert!(rules.contains(&"overlapping_texts"));

    // Takeoff CSV & Markdown
    let csv_out = dir.path().join("takeoff.csv");
    let tk_csv = takeoff::run(&takeoff::TakeoffRequest {
        path: dxf_v1.clone(),
        space: SpaceSelector::Model,
        filter: EntityFilter::default(),
        expand_blocks: false,
        target_unit: None,
        format: TakeoffFormat::Csv,
        output: Some(csv_out.clone()),
        overwrite: false,
        strict: false,
    })
    .unwrap();
    assert!(csv_out.exists());
    assert!(tk_csv.content.unwrap().contains("layer,WALLS,"));

    // Edit v1 -> v2: test CreateLayer preserving handle, EditLayer, RenameLayer, RenameBlock, Transform
    edit::run(&edit::EditRequest {
        input: dxf_v1.clone(),
        output: Some(dxf_v2.clone()),
        ops: vec![
            CadOp::CreateLayer {
                name: "WALLS".to_string(),
                color: Some(ColorInput::Name("cyan".to_string())),
                line_weight: None,
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::RenameLayer {
                from: "WALLS".to_string(),
                to: "PAREDES".to_string(),
            },
            CadOp::RenameBlock {
                from: "OLD_BLK".to_string(),
                to: "NEW_BLK".to_string(),
            },
            CadOp::EditText {
                target: EntityFilter {
                    types: vec!["TEXT".to_string()],
                    ..Default::default()
                },
                space: None,
                value: Some("RECEPÇÃO".to_string()),
                find: None,
                replace: None,
            },
            CadOp::Transform {
                target: EntityFilter {
                    types: vec!["CIRCLE".to_string()],
                    ..Default::default()
                },
                space: None,
                translate: Some(PointInput::P2([5.0, 0.0])),
                rotate_deg: None,
                scale: None,
                mirror: None,
            },
        ],
        overwrite: false,
        dry_run: false,
        require_layers: false,
        version: None,
        binary_dxf: false,
        strict: false,
    })
    .unwrap();

    let doc_after: CadDocument = DxfReader::from_file(&dxf_v2).unwrap().read().unwrap();
    let renamed_handle = doc_after.layers.get("PAREDES").unwrap().handle;
    assert_eq!(walls_handle_before, renamed_handle);

    // Diff detects modified_entities (layer_changed, moved, text_changed, block_changed)
    let df = diff::run(&diff::DiffRequest {
        before: dxf_v1.clone(),
        after: dxf_v2,
        space: SpaceSelector::Model,
        expand_blocks: false,
        target_unit: None,
        max_changes: 50,
        strict: false,
    })
    .unwrap();
    assert!(df.modified_count >= 5);
    assert!(df
        .modified_entities
        .iter()
        .any(|m| m.changes.contains(&"layer_changed")));
    assert!(df
        .modified_entities
        .iter()
        .any(|m| m.changes.contains(&"moved")));
    assert!(df
        .modified_entities
        .iter()
        .any(|m| m.changes.contains(&"text_changed")));
    assert!(df
        .modified_entities
        .iter()
        .any(|m| m.changes.contains(&"block_changed")));

    // PNG rasterization via resvg
    let png_path = dir.path().join("preview.png");
    let png_resp = preview::run(&preview::PreviewRequest {
        path: dxf_v1,
        output: Some(png_path.clone()),
        format: Some(PreviewFormat::Png),
        overwrite: false,
        inline_svg: true,
        space: SpaceSelector::Model,
        filter: EntityFilter::default(),
        region: None,
        width: 640,
        height: 480,
        background: "#11161d".to_string(),
        show_grid: true,
        show_labels: true,
        include_hidden: false,
        monochrome: false,
        style: None,
        ctb: None,
        locale: None,
        strict: false,
    })
    .unwrap();
    assert_eq!(png_resp.format, "png");
    assert!(png_resp.png_base64.is_some());
    let png_bytes = fs::read(&png_path).unwrap();
    assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
}

#[test]
fn real_world_style_raw_dxf_fixture() {
    let dir = tempdir().unwrap();
    let raw_dxf = dir.path().join("real_fixture.dxf");
    let dxf_content = "\
0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1027\n9\n$INSUNITS\n70\n6\n9\n$MEASUREMENT\n70\n1\n0\nENDSEC\n\
0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n70\n1\n0\nLAYER\n2\nARQ_PAREDES\n70\n0\n62\n7\n6\nCONTINUOUS\n0\nENDTAB\n0\nENDSEC\n\
0\nSECTION\n2\nENTITIES\n\
0\nLINE\n8\nARQ_PAREDES\n10\n0.0\n20\n0.0\n30\n0.0\n11\n12.5\n21\n0.0\n31\n0.0\n\
0\nMTEXT\n8\nARQ_PAREDES\n10\n2.0\n20\n2.0\n30\n0.0\n40\n0.35\n1\n{\\fArial|b1;SALA DE REUNI\\U+00C3O\\P25,00 m\\U+00B2}\n\
0\nENDSEC\n0\nEOF\n";
    fs::write(&raw_dxf, dxf_content).unwrap();

    let insp = inspect::run(&inspect::InspectRequest {
        path: raw_dxf.clone(),
        space: SpaceSelector::Model,
        audit: false,
        strict: false,
        recover: false,
        max_layers: 50,
        max_blocks: 50,
        include_system_blocks: false,
    })
    .unwrap();
    assert_eq!(insp.units.symbol, "m");
    assert_eq!(insp.totals.model_entities, 2);

    let q = query::run(&query::QueryRequest {
        path: raw_dxf,
        space: SpaceSelector::Model,
        filter: EntityFilter {
            text_contains: Some("reuni".to_string()),
            ..Default::default()
        },
        expand_blocks: false,
        target_unit: Some("cm".to_string()),
        include_geometry: false,
        limit: 50,
        strict: false,
    })
    .unwrap();
    assert_eq!(q.matched_count, 1);
    assert_eq!(
        q.items[0].text.as_deref(),
        Some("SALA DE REUNIÃO\n25,00 m²")
    );
}

#[test]
fn handles_missing_and_corrupt_files_gracefully() {
    let dir = tempdir().unwrap();

    let missing = inspect::run(&inspect::InspectRequest {
        path: dir.path().join("does_not_exist.dwg"),
        space: SpaceSelector::Model,
        audit: false,
        strict: false,
        recover: false,
        max_layers: 50,
        max_blocks: 50,
        include_system_blocks: false,
    })
    .unwrap_err();
    assert!(matches!(missing, CadxError::FileNotFound(_)));

    let corrupt_dwg = dir.path().join("corrupt.dwg");
    fs::write(&corrupt_dwg, b"AC1032_TRUNCATED_GARBAGE_BYTES").unwrap();
    let err_dwg = inspect::run(&inspect::InspectRequest {
        path: corrupt_dwg,
        space: SpaceSelector::Model,
        audit: false,
        strict: false,
        recover: false,
        max_layers: 50,
        max_blocks: 50,
        include_system_blocks: false,
    })
    .unwrap_err();
    assert!(matches!(err_dwg, CadxError::ParseError(_)));

    let corrupt_dxf = dir.path().join("corrupt.dxf");
    fs::write(&corrupt_dxf, b"not a valid dxf file at all").unwrap();
    let err_dxf = inspect::run(&inspect::InspectRequest {
        path: corrupt_dxf,
        space: SpaceSelector::Model,
        audit: false,
        strict: true,
        recover: false,
        max_layers: 50,
        max_blocks: 50,
        include_system_blocks: false,
    })
    .unwrap_err();
    assert!(matches!(err_dxf, CadxError::ParseError(_)));
}

#[test]
fn mcp_stdio_roundtrip_all_nine_tools_and_multimodal_png() {
    let dir = tempdir().unwrap();
    let out_dxf = dir.path().join("mcp_test.dxf");
    let out_dwg = dir.path().join("mcp_test.dwg");
    let out_pdf = dir.path().join("mcp_plot.pdf");
    let split_dxf = dir.path().join("mcp_split.dxf");

    let requests = [
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "test-client", "version": "1.0" }
            }
        }),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "cad_generate",
                "arguments": {
                    "output": out_dxf,
                    "units": "m",
                    "ops": [
                        { "op": "add_rect", "layer": "ROOM", "origin": [0, 0], "width": 4.0, "height": 3.0 }
                    ]
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "cad_inspect", "arguments": { "path": out_dxf } }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": { "name": "cad_inspect", "arguments": { "path": out_dxf } }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": { "name": "cad_convert", "arguments": { "input": out_dxf, "output": out_dwg } }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "cad_edit",
                "arguments": {
                    "input": out_dxf,
                    "dry_run": true,
                    "ops": [{ "op": "add_line", "start": [0, 0], "end": [4, 3] }]
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": { "name": "cad_diff", "arguments": { "before": out_dxf, "after": out_dwg } }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": "cad_preview",
                "arguments": { "path": out_dwg, "format": "png", "width": 320, "height": 240 }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": { "name": "cad_lint", "arguments": { "path": out_dwg } }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": { "name": "cad_takeoff", "arguments": { "path": out_dwg, "format": "markdown" } }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": { "name": "cad_generate", "arguments": { "output": out_dxf, "ops": [] } }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": {
                "name": "cad_analyze_parcel",
                "arguments": { "path": out_dxf, "boundary_layer": "ROOM" }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 14,
            "method": "tools/call",
            "params": {
                "name": "cad_split_area",
                "arguments": {
                    "input": out_dxf,
                    "output": split_dxf,
                    "boundary_layer": "ROOM",
                    "frontage_selector": "south",
                    "ratios": [46.15, 53.85]
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 15,
            "method": "tools/call",
            "params": {
                "name": "cad_plot",
                "arguments": {
                    "path": split_dxf,
                    "output": out_pdf,
                    "paper": "A3",
                    "margin_mm": 20.0
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 16,
            "method": "tools/call",
            "params": {
                "name": "cad_batch",
                "arguments": {
                    "inputs": [out_dxf, out_dwg],
                    "action": "inspect"
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 17,
            "method": "tools/call",
            "params": {
                "name": "cad_verify",
                "arguments": {
                    "path": split_dxf,
                    "pdf_path": out_pdf
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 18,
            "method": "tools/call",
            "params": {
                "name": "cad_extract_pdf_ref",
                "arguments": {
                    "path": out_pdf,
                    "max_texts": 50
                }
            }
        }),
    ];

    let input_blob: String = requests
        .iter()
        .map(|v| format!("{}\n", serde_json::to_string(v).unwrap()))
        .collect();

    let mut output_buf: Vec<u8> = Vec::new();
    serve_io(Cursor::new(input_blob.into_bytes()), &mut output_buf).unwrap();

    let lines: Vec<Value> = String::from_utf8(output_buf)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .collect();

    assert_eq!(lines.len(), 18);

    // initialize returns CAD engineering instructions for MCP agents
    let instr = lines[0]["result"]["instructions"].as_str().unwrap();
    assert!(instr.contains("NATIVE GEOMETRY"));
    assert!(instr.contains("CAD-MEASURED AREAS ONLY"));
    assert!(instr.contains("SEMANTIC LAYERS"));
    assert!(instr.contains("A0"));
    assert!(instr.contains("cad_verify"));
    assert!(instr.contains("cad_extract_pdf_ref"));

    // tools/list returns all 16 tools
    let tools = lines[1]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 16);
    assert!(tools.iter().any(|t| t["name"] == "cad_export_geojson"));

    // cad_inspect #2 hits LRU cache
    let insp2: Value =
        serde_json::from_str(lines[4]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(insp2["cache_hit"], true);

    // cad_preview PNG returns multimodal [text, image/png]
    let preview_content = lines[8]["result"]["content"].as_array().unwrap();
    assert_eq!(preview_content.len(), 2);
    assert_eq!(preview_content[0]["type"], "text");
    assert_eq!(preview_content[1]["type"], "image");
    assert_eq!(preview_content[1]["mimeType"], "image/png");
    assert!(!preview_content[1]["data"].as_str().unwrap().is_empty());

    // cad_lint succeeded
    let lint_json: Value =
        serde_json::from_str(lines[9]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(lint_json["ok"], true);

    // cad_takeoff succeeded
    let takeoff_json: Value =
        serde_json::from_str(lines[10]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(takeoff_json["ok"], true);
    assert!(takeoff_json["content"].as_str().unwrap().contains("| ROOM |"));

    // overwrite guard triggers isError=true
    assert_eq!(lines[11]["result"]["isError"], true);
    let err_json: Value =
        serde_json::from_str(lines[11]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(err_json["error"]["code"], "OUTPUT_EXISTS");

    // cad_analyze_parcel, cad_split_area, cad_plot, cad_batch via MCP
    let parcel_json: Value =
        serde_json::from_str(lines[12]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(parcel_json["ok"], true);
    assert!((parcel_json["net_area"].as_f64().unwrap() - 12.0).abs() < 1e-4);

    let split_json: Value =
        serde_json::from_str(lines[13]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(split_json["ok"], true);
    assert!((split_json["lots"][0]["net_pct"].as_f64().unwrap() - 46.15).abs() < 0.05);

    let plot_json: Value =
        serde_json::from_str(lines[14]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(plot_json["ok"], true);
    assert_eq!(plot_json["margin_ok"], true);

    let batch_json: Value =
        serde_json::from_str(lines[15]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(batch_json["ok"], true);
    assert_eq!(batch_json["total"], 2);

    let verify_json: Value =
        serde_json::from_str(lines[16]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(verify_json["ok"], true);
    assert!(verify_json["checks"].as_array().unwrap().len() >= 5);

    let pdf_ref_json: Value =
        serde_json::from_str(lines[17]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(pdf_ref_json["ok"], true);
    assert_eq!(pdf_ref_json["page_count"], 1);
}

#[test]
fn styling_sha256_and_include_geometry_roundtrip() {
    let dir = tempdir().unwrap();
    let dxf_path = dir.path().join("styled.dxf");
    let dwg_path = dir.path().join("styled.dwg");

    let ops = vec![
        CadOp::CreateLayer {
            name: "DIVISA".to_string(),
            color: Some(ColorInput::Name("red".to_string())),
            line_weight: Some(LineWeightInput::Mm(0.50)),
            line_type: Some("DASHED".to_string()),
            transparency: Some(0.25),
            frozen: false,
            locked: false,
            off: false,
            plottable: None,
        },
        CadOp::AddPolyline {
            layer: Some("DIVISA".to_string()),
            color: None,
            line_weight: Some(LineWeightInput::Mm(0.35)),
            line_type: Some("DASHED".to_string()),
            transparency: None,
            space: None,
            points: vec![
                PolyPointInput::P2([0.0, 0.0]),
                PolyPointInput::P2([30.0, 0.0]),
                PolyPointInput::P2([30.0, 20.0]),
                PolyPointInput::P2([0.0, 20.0]),
            ],
            closed: true,
        },
        CadOp::AddMtext {
            layer: Some("DIVISA".to_string()),
            color: Some(ColorInput::Name("#0ea5e9".to_string())),
            space: None,
            position: PointInput::P2([15.0, 10.0]),
            value: "LOTE A\\P276.90 m^2".to_string(),
            height: 1.5,
            width: Some(12.0),
            rotation_deg: 0.0,
            attachment: Some("middle_center".to_string()),
            background_mask: true,
            background_color: None,
            background_scale: Some(1.4),
            text_frame: true,
        },
    ];

    for path in [&dxf_path, &dwg_path] {
        generate::run(&generate::GenerateRequest {
            output: path.clone(),
            ops: ops.clone(),
            units: Some("m".to_string()),
            version: Some("R2018".to_string()),
            binary_dxf: false,
            overwrite: false,
            require_layers: false,
        })
        .unwrap();

        let insp = inspect::run(&inspect::InspectRequest {
            path: path.clone(),
            space: SpaceSelector::Model,
            audit: false,
            strict: false,
            recover: false,
            max_layers: 50,
            max_blocks: 50,
            include_system_blocks: false,
        })
        .unwrap();
        assert_eq!(insp.sha256.len(), 64);
        assert!(insp.sha256.chars().all(|c| c.is_ascii_hexdigit()));

        let q = query::run(&query::QueryRequest {
            path: path.clone(),
            space: SpaceSelector::Model,
            filter: EntityFilter {
                types: vec!["LWPOLYLINE".to_string()],
                ..Default::default()
            },
            expand_blocks: false,
            target_unit: None,
            include_geometry: true,
            limit: 20,
            strict: false,
        })
        .unwrap();
        assert_eq!(q.matched_count, 1);
        let geom = q.items[0].geometry.as_ref().expect("geometry digest expected");
        match geom {
            cadx::cad::geometry::EntityGeometryDigest::Polyline {
                closed,
                vertices,
                edges,
            } => {
                assert!(*closed);
                assert_eq!(vertices.len(), 4);
                assert_eq!(edges.len(), 4);
                assert!((edges[0].length - 30.0).abs() < 1e-6);
                assert!((edges[0].azimuth_deg - 90.0).abs() < 1e-3);
            }
            other => panic!("expected Polyline geometry digest, got {other:?}"),
        }

        let prev = preview::run(&preview::PreviewRequest {
            path: path.clone(),
            output: None,
            format: Some(PreviewFormat::Svg),
            overwrite: false,
            inline_svg: true,
            space: SpaceSelector::Model,
            filter: EntityFilter::default(),
            region: None,
            width: 800,
            height: 600,
            background: "#ffffff".to_string(),
            show_grid: false,
            show_labels: true,
            include_hidden: false,
            monochrome: false,
            style: None,
            ctb: None,
            locale: None,
            strict: false,
        })
        .unwrap();
        let svg = prev.svg.unwrap();
        assert!(svg.contains("stroke-dasharray=\"8,4\""));
    }
}

#[test]
fn parcel_analysis_and_46_15_53_85_split_with_app_and_flip() {
    let dir = tempdir().unwrap();
    let lot_dxf = dir.path().join("terreno_l_app.dxf");
    let out_opt1 = dir.path().join("divisao_opt1.dwg");
    let out_opt2 = dir.path().join("divisao_opt2.dwg");

    // L-shaped parcel (area = 40*30 + 20*20 = 1600 m2) minus APP setback strip on north-east corner (10*20 = 200 m2) => net = 1400 m2.
    // Frontage edge 0 (south, y=0, x=0..40) sits next to "Rua Carlos Chagas".
    generate::run(&generate::GenerateRequest {
        output: lot_dxf.clone(),
        units: Some("m".to_string()),
        version: Some("R2018".to_string()),
        binary_dxf: false,
        overwrite: false,
        require_layers: false,
        ops: vec![
            CadOp::CreateLayer {
                name: "PERIMETRO".to_string(),
                color: Some(ColorInput::Name("white".to_string())),
                line_weight: Some(LineWeightInput::Mm(0.40)),
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::CreateLayer {
                name: "APP".to_string(),
                color: Some(ColorInput::Name("green".to_string())),
                line_weight: None,
                line_type: None,
                transparency: Some(0.5),
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::CreateLayer {
                name: "RUA".to_string(),
                color: Some(ColorInput::Name("yellow".to_string())),
                line_weight: None,
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::AddPolyline {
                layer: Some("PERIMETRO".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                points: vec![
                    PolyPointInput::P2([0.0, 0.0]),
                    PolyPointInput::P2([40.0, 0.0]),
                    PolyPointInput::P2([40.0, 50.0]),
                    PolyPointInput::P2([20.0, 50.0]),
                    PolyPointInput::P2([20.0, 30.0]),
                    PolyPointInput::P2([0.0, 30.0]),
                ],
                closed: true,
            },
            CadOp::AddRect {
                layer: Some("APP".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                origin: PointInput::P2([30.0, 30.0]),
                width: 10.0,
                height: 20.0,
                rotation_deg: 0.0,
            },
            CadOp::AddText {
                layer: Some("RUA".to_string()),
                color: None,
                space: None,
                position: PointInput::P2([20.0, -3.5]),
                value: "Rua Carlos Chagas".to_string(),
                height: 2.0,
                rotation_deg: 0.0,
            },
        ],
    })
    .unwrap();

    let p = parcel::run(&parcel::ParcelRequest {
        path: lot_dxf.clone(),
        space: SpaceSelector::Model,
        boundary_handle: None,
        boundary_layer: Some("PERIMETRO".to_string()),
        exclude_layers: vec!["APP".to_string()],
        exclude_handles: vec![],
        strict: false,
    })
    .unwrap();

    assert_eq!(p.boundary_layer, "PERIMETRO");
    assert!((p.gross_area - 1600.0).abs() < 1e-4);
    assert!((p.excluded_area - 200.0).abs() < 1e-4);
    assert!((p.net_area - 1400.0).abs() < 1e-4);
    assert_eq!(p.edges[0].nearest_label.as_deref(), Some("Rua Carlos Chagas"));

    let split_1 = split::run(&split::SplitRequest {
        input: lot_dxf.clone(),
        output: Some(out_opt1.clone()),
        space: SpaceSelector::Model,
        boundary_handle: None,
        boundary_layer: Some("PERIMETRO".to_string()),
        exclude_layers: vec!["APP".to_string()],
        exclude_handles: vec![],
        frontage_edges: vec![],
        frontage_selector: Some("Carlos Chagas".to_string()),
        ratios: vec![46.15, 53.85],
        flip: false,
        mode: None,
        lot_names: vec!["GLEBA A".to_string(), "GLEBA B".to_string()],
        lot_colors: vec![],
        divider_layer: None,
        lot_layer_prefix: None,
        label_layer: None,
        hatch_transparency: None,
        label_height: None,
        overwrite: false,
        dry_run: false,
        version: Some("R2018".to_string()),
        binary_dxf: false,
        strict: false,
    })
    .unwrap();

    assert!(split_1.written);
    assert!(out_opt1.exists());
    assert_eq!(split_1.lots.len(), 2);
    assert!((split_1.lots[0].net_pct - 46.15).abs() < 0.05);
    assert!((split_1.lots[1].net_pct - 53.85).abs() < 0.05);
    assert!((split_1.lots[0].frontage_pct - 46.15).abs() < 0.05);
    assert!((split_1.lots[1].frontage_pct - 53.85).abs() < 0.05);

    let split_2 = split::run(&split::SplitRequest {
        input: lot_dxf,
        output: Some(out_opt2.clone()),
        space: SpaceSelector::Model,
        boundary_handle: None,
        boundary_layer: Some("PERIMETRO".to_string()),
        exclude_layers: vec!["APP".to_string()],
        exclude_handles: vec![],
        frontage_edges: vec![],
        frontage_selector: Some("Carlos Chagas".to_string()),
        ratios: vec![46.15, 53.85],
        flip: true,
        mode: None,
        lot_names: vec!["GLEBA A".to_string(), "GLEBA B".to_string()],
        lot_colors: vec![],
        divider_layer: None,
        lot_layer_prefix: None,
        label_layer: None,
        hatch_transparency: None,
        label_height: None,
        overwrite: false,
        dry_run: false,
        version: Some("R2018".to_string()),
        binary_dxf: false,
        strict: false,
    })
    .unwrap();

    assert!(out_opt2.exists());
    assert!((split_2.lots[0].net_pct - 46.15).abs() < 0.05);
    assert!((split_2.lots[1].net_pct - 53.85).abs() < 0.05);
    // Reversed divider X position compared to option 1
    assert!((split_1.dividers[0][0][0] - split_2.dividers[0][0][0]).abs() > 2.0);
}

#[test]
fn native_vector_pdf_plot_a3_20mm_and_a1_40mm_and_batch() {
    let dir = tempdir().unwrap();
    let dxf1 = dir.path().join("proj_one.dxf");
    let dxf2 = dir.path().join("proj_one_copy.dxf");
    let pdf_a3 = dir.path().join("proj_a3.pdf");
    let pdf_a1 = dir.path().join("proj_a1.pdf");

    generate::run(&generate::GenerateRequest {
        output: dxf1.clone(),
        units: Some("m".to_string()),
        version: Some("R2018".to_string()),
        binary_dxf: false,
        overwrite: false,
        require_layers: false,
        ops: vec![
            CadOp::CreateLayer {
                name: "LOTES".to_string(),
                color: Some(ColorInput::Name("blue".to_string())),
                line_weight: Some(LineWeightInput::Mm(0.35)),
                line_type: Some("DASHED".to_string()),
                transparency: Some(0.30),
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::AddRect {
                layer: Some("LOTES".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                origin: PointInput::P2([0.0, 0.0]),
                width: 80.0,
                height: 40.0,
                rotation_deg: 0.0,
            },
            CadOp::AddMtext {
                layer: Some("LOTES".to_string()),
                color: Some(ColorInput::Name("white".to_string())),
                space: None,
                position: PointInput::P2([40.0, 20.0]),
                value: "ÁREA ÚTIL: 3200 m²".to_string(),
                height: 3.0,
                width: None,
                rotation_deg: 0.0,
                attachment: Some("middle_center".to_string()),
                background_mask: true,
                background_color: None,
                background_scale: Some(1.3),
                text_frame: false,
            },
        ],
    })
    .unwrap();
    fs::copy(&dxf1, &dxf2).unwrap();

    // Plot A3 with 20mm margins
    let r_a3 = plot::run(&plot::PlotRequest {
        path: dxf1.clone(),
        output: pdf_a3.clone(),
        png_output: None,
        paper: "A3".to_string(),
        orientation: "auto".to_string(),
        margin_mm: Some(20.0),
        margins_mm: None,
        space: SpaceSelector::Model,
        filter: EntityFilter::default(),
        region: None,
        show_frame: true,
        show_labels: true,
        show_legend: true,
        layer_descriptions: BTreeMap::new(),
        include_hidden: false,
        monochrome: false,
        style: None,
        ctb: None,
        all_layouts: false,
        locale: None,
        title: Some("Projeto A3".to_string()),
        overwrite: false,
        strict: false,
        inline_png: false,
        preview_width: 800,
        preview_height: 600,
    })
    .unwrap();
    assert_eq!(r_a3.paper, "A3");
    assert_eq!(r_a3.orientation, "landscape");
    assert!(r_a3.margin_ok);
    assert!(r_a3.actual_margins_mm.left >= 19.9 && r_a3.actual_margins_mm.top >= 19.9);
    let bytes_a3 = fs::read(&pdf_a3).unwrap();
    let txt_a3 = String::from_utf8_lossy(&bytes_a3);
    assert!(txt_a3.starts_with("%PDF-"));
    assert!(txt_a3.contains("MediaBox [0 0 1190.5511 841.8898]") || txt_a3.contains("1190.55"));

    // Plot A1 with 40mm margins
    let r_a1 = plot::run(&plot::PlotRequest {
        path: dxf1.clone(),
        output: pdf_a1.clone(),
        png_output: None,
        paper: "A1".to_string(),
        orientation: "auto".to_string(),
        margin_mm: Some(40.0),
        margins_mm: None,
        space: SpaceSelector::Model,
        filter: EntityFilter::default(),
        region: None,
        show_frame: true,
        show_labels: true,
        show_legend: true,
        layer_descriptions: BTreeMap::new(),
        include_hidden: false,
        monochrome: true,
        style: None,
        ctb: None,
        all_layouts: false,
        locale: None,
        title: Some("Projeto A1".to_string()),
        overwrite: false,
        strict: false,
        inline_png: false,
        preview_width: 800,
        preview_height: 600,
    })
    .unwrap();
    assert_eq!(r_a1.paper, "A1");
    assert!(r_a1.margin_ok);
    assert!(r_a1.actual_margins_mm.left >= 39.9 && r_a1.actual_margins_mm.top >= 39.9);
    let bytes_a1 = fs::read(&pdf_a1).unwrap();
    let txt_a1 = String::from_utf8_lossy(&bytes_a1);
    assert!(txt_a1.starts_with("%PDF-"));
    assert!(txt_a1.contains("2383.9"));

    // Parallel batch inspect detects duplicate SHA-256 across dxf1 and dxf2
    let b_insp = batch::run(&batch::BatchRequest {
        inputs: vec![dir.path().display().to_string()],
        action: BatchAction::Inspect,
        output_dir: None,
        paper: None,
        orientation: None,
        margin_mm: None,
        monochrome: false,
        show_frame: true,
        target_ext: None,
        version: None,
        overwrite: false,
        strict: false,
    })
    .unwrap();
    assert!(b_insp.ok);
    assert_eq!(b_insp.total, 2);
    assert_eq!(b_insp.duplicate_groups.len(), 1);
    assert_eq!(b_insp.duplicate_groups[0].len(), 2);

    // Parallel batch plot into a1_out directory
    let out_dir = dir.path().join("a1_out");
    let b_plot = batch::run(&batch::BatchRequest {
        inputs: vec![format!("{}/*.dxf", dir.path().display())],
        action: BatchAction::Plot,
        output_dir: Some(out_dir.clone()),
        paper: Some("A1".to_string()),
        orientation: Some("auto".to_string()),
        margin_mm: Some(40.0),
        monochrome: false,
        show_frame: true,
        target_ext: None,
        version: None,
        overwrite: false,
        strict: false,
    })
    .unwrap();
    assert!(b_plot.ok);
    assert_eq!(b_plot.succeeded, 2);
    assert!(out_dir.join("proj_one.pdf").exists());
    assert!(out_dir.join("proj_one_copy.pdf").exists());
}

#[test]
fn add_area_label_measures_from_cad_and_require_layers_blocks_layer_0() {
    let dir = tempdir().unwrap();
    let dxf_err = dir.path().join("layer0_blocked.dxf");
    let dxf_warn = dir.path().join("layer0_warn.dxf");
    let dxf_clean = dir.path().join("areas_cad.dxf");

    // 1. require_layers=true blocks drawing on layer "0"
    let blocked = generate::run(&generate::GenerateRequest {
        output: dxf_err,
        units: Some("m".to_string()),
        version: Some("R2018".to_string()),
        binary_dxf: false,
        overwrite: false,
        require_layers: true,
        ops: vec![CadOp::AddLine {
            layer: None,
            color: None,
            line_weight: None,
            line_type: None,
            transparency: None,
            space: None,
            start: PointInput::P2([0.0, 0.0]),
            end: PointInput::P2([5.0, 0.0]),
        }],
    })
    .unwrap_err();
    assert!(matches!(blocked, CadxError::InvalidOperation(_)));

    // 2. require_layers=false warns when placing entities on layer "0"
    let warned = generate::run(&generate::GenerateRequest {
        output: dxf_warn,
        units: Some("m".to_string()),
        version: Some("R2018".to_string()),
        binary_dxf: false,
        overwrite: false,
        require_layers: false,
        ops: vec![CadOp::AddLine {
            layer: Some("0".to_string()),
            color: None,
            line_weight: None,
            line_type: None,
            transparency: None,
            space: None,
            start: PointInput::P2([0.0, 0.0]),
            end: PointInput::P2([5.0, 0.0]),
        }],
    })
    .unwrap();
    assert_eq!(warned.summary.entities_on_layer_0, 1);
    assert!(warned
        .summary
        .warnings
        .iter()
        .any(|w| w.contains("semantic layers")));

    // 3. AddAreaLabel measures a 10x5m PISO minus 2x5m PILAR = 40.00 m2 automatically from CAD
    let gen = generate::run(&generate::GenerateRequest {
        output: dxf_clean.clone(),
        units: Some("m".to_string()),
        version: Some("R2018".to_string()),
        binary_dxf: false,
        overwrite: false,
        require_layers: true,
        ops: vec![
            CadOp::CreateLayer {
                name: "PISO".to_string(),
                color: Some(ColorInput::Name("cyan".to_string())),
                line_weight: Some(LineWeightInput::Mm(0.30)),
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::CreateLayer {
                name: "PILAR".to_string(),
                color: Some(ColorInput::Name("red".to_string())),
                line_weight: Some(LineWeightInput::Mm(0.30)),
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::CreateLayer {
                name: "TEXTO_AREAS".to_string(),
                color: Some(ColorInput::Name("white".to_string())),
                line_weight: None,
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::AddRect {
                layer: Some("PISO".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                origin: PointInput::P2([0.0, 0.0]),
                width: 10.0,
                height: 5.0,
                rotation_deg: 0.0,
            },
            CadOp::AddRect {
                layer: Some("PILAR".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                origin: PointInput::P2([8.0, 0.0]),
                width: 2.0,
                height: 5.0,
                rotation_deg: 0.0,
            },
            CadOp::AddAreaLabel {
                target_handle: None,
                target_layer: Some("PISO".to_string()),
                points: None,
                exclude_layers: vec!["PILAR".to_string()],
                exclude_handles: vec![],
                prefix: Some("PISO SALA".to_string()),
                unit: Some("m".to_string()),
                decimals: Some(2),
                include_perimeter: true,
                position: None,
                layer: Some("TEXTO_AREAS".to_string()),
                color: None,
                space: None,
                height: 0.6,
                rotation_deg: 0.0,
                attachment: None,
                background_mask: true,
                text_frame: true,
                locale: None,
                avoid_furniture: true,
            },
        ],
    })
    .unwrap();

    assert_eq!(gen.summary.measured_labels.len(), 1);
    let lbl = &gen.summary.measured_labels[0];
    assert!((lbl.gross_area - 50.0).abs() < 1e-4);
    assert!((lbl.excluded_area - 10.0).abs() < 1e-4);
    assert!((lbl.net_area - 40.0).abs() < 1e-4);
    assert!(lbl.text.contains("40.00 m²"));
    assert!(lbl.text.contains("Perímetro: 30.00 m"));

    // Clean CAD drawing passes lint with 0 exploded text and 0 area mismatches
    let qa = lint::run(&lint::LintRequest {
        path: dxf_clean,
        space: SpaceSelector::Model,
        gap_tolerance: 5.0,
        dup_tolerance: 1e-3,
        max_samples: 20,
        include_audit: false,
        strict: false,
        fix: false,
        output: None,
        overwrite: false,
        fix_purge: true,
    })
    .unwrap();
    assert_eq!(
        qa.checks
            .iter()
            .find(|c| c.rule == "unverified_area_labels")
            .map(|c| c.count)
            .unwrap_or(0),
        0
    );
}

#[test]
fn lint_detects_exploded_stroke_text_and_mismatched_area_labels() {
    let dir = tempdir().unwrap();
    let bad_dxf = dir.path().join("bad_conventions.dxf");

    let mut ops = vec![
        CadOp::CreateLayer {
            name: "TEXTO_LINHAS".to_string(),
            color: Some(ColorInput::Name("white".to_string())),
            line_weight: None,
            line_type: None,
            transparency: None,
            frozen: false,
            locked: false,
            off: false,
            plottable: None,
        },
        CadOp::CreateLayer {
            name: "PISO".to_string(),
            color: Some(ColorInput::Name("green".to_string())),
            line_weight: None,
            line_type: None,
            transparency: None,
            frozen: false,
            locked: false,
            off: false,
            plottable: None,
        },
        // 10x10 = 100 m2 polygon with an invented "999.00 m2" label inside
        CadOp::AddRect {
            layer: Some("PISO".to_string()),
            color: None,
            line_weight: None,
            line_type: None,
            transparency: None,
            space: None,
            origin: PointInput::P2([0.0, 0.0]),
            width: 10.0,
            height: 10.0,
            rotation_deg: 0.0,
        },
        CadOp::AddMtext {
            layer: Some("PISO".to_string()),
            color: None,
            space: None,
            position: PointInput::P2([5.0, 5.0]),
            value: "AREA INVENTADA: 999.00 m²".to_string(),
            height: 0.5,
            width: None,
            rotation_deg: 0.0,
            attachment: Some("middle_center".to_string()),
            background_mask: true,
            background_color: None,
            background_scale: None,
            text_frame: false,
        },
    ];

    // 16 tiny line segments drawn around x=50..58, y=2..4 mimicking vector-drawn text
    for i in 0..16 {
        let x = 50.0 + (i as f64) * 0.45;
        ops.push(CadOp::AddLine {
            layer: Some("TEXTO_LINHAS".to_string()),
            color: None,
            line_weight: None,
            line_type: None,
            transparency: None,
            space: None,
            start: PointInput::P2([x, 2.0]),
            end: PointInput::P2([x + 0.1, 2.8]),
        });
    }

    let gen = generate::run(&generate::GenerateRequest {
        output: bad_dxf.clone(),
        units: Some("m".to_string()),
        version: Some("R2018".to_string()),
        binary_dxf: false,
        overwrite: false,
        require_layers: true,
        ops,
    })
    .unwrap();
    assert!(gen
        .summary
        .warnings
        .iter()
        .any(|w| w.contains("tiny line segments")));

    let qa = lint::run(&lint::LintRequest {
        path: bad_dxf,
        space: SpaceSelector::Model,
        gap_tolerance: 5.0,
        dup_tolerance: 1e-3,
        max_samples: 20,
        include_audit: false,
        strict: false,
        fix: false,
        output: None,
        overwrite: false,
        fix_purge: true,
    })
    .unwrap();

    let stroke_chk = qa
        .checks
        .iter()
        .find(|c| c.rule == "exploded_stroke_text")
        .expect("exploded_stroke_text rule expected");
    assert_eq!(stroke_chk.count, 1);

    let area_chk = qa
        .checks
        .iter()
        .find(|c| c.rule == "unverified_area_labels")
        .expect("unverified_area_labels rule expected");
    assert_eq!(area_chk.count, 1);
    assert!(area_chk.samples[0].contains("100.00 m^2"));
}

#[test]
fn plot_defaults_to_a0_respects_dwg_layout_and_renders_legend() {
    let dir = tempdir().unwrap();
    let arch_dxf = dir.path().join("arquitetura.dxf");
    let custom_dxf = dir.path().join("arquitetura_a3_layout.dxf");
    let pdf_default_a0 = dir.path().join("planta_a0.pdf");
    let pdf_dwg_std = dir.path().join("planta_dwg_std.pdf");

    generate::run(&generate::GenerateRequest {
        output: arch_dxf.clone(),
        units: Some("m".to_string()),
        version: Some("R2018".to_string()),
        binary_dxf: false,
        overwrite: false,
        require_layers: true,
        ops: vec![
            CadOp::CreateLayer {
                name: "PISO".to_string(),
                color: Some(ColorInput::Name("cyan".to_string())),
                line_weight: Some(LineWeightInput::Mm(0.30)),
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::CreateLayer {
                name: "VEGETACAO".to_string(),
                color: Some(ColorInput::Name("green".to_string())),
                line_weight: Some(LineWeightInput::Mm(0.25)),
                line_type: None,
                transparency: Some(0.45),
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::AddRect {
                layer: Some("PISO".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                origin: PointInput::P2([0.0, 0.0]),
                width: 30.0,
                height: 20.0,
                rotation_deg: 0.0,
            },
            CadOp::AddHatch {
                layer: Some("VEGETACAO".to_string()),
                color: None,
                transparency: Some(0.45),
                space: None,
                points: vec![
                    PolyPointInput::P2([2.0, 2.0]),
                    PolyPointInput::P2([8.0, 2.0]),
                    PolyPointInput::P2([8.0, 8.0]),
                    PolyPointInput::P2([2.0, 8.0]),
                ],
                holes: vec![],
                pattern: Some("SOLID".to_string()),
                scale: 1.0,
                angle_deg: 0.0,
            },
            CadOp::AddAreaLabel {
                target_handle: None,
                target_layer: Some("PISO".to_string()),
                points: None,
                exclude_layers: vec![],
                exclude_handles: vec![],
                prefix: Some("PISO PRINCIPAL".to_string()),
                unit: Some("m".to_string()),
                decimals: Some(2),
                include_perimeter: false,
                position: None,
                layer: Some("TEXTO_AREAS".to_string()),
                color: None,
                space: None,
                height: 1.0,
                rotation_deg: 0.0,
                attachment: None,
                background_mask: true,
                text_frame: false,
                locale: None,
                avoid_furniture: true,
            },
        ],
    })
    .unwrap();

    let mut descs = BTreeMap::new();
    descs.insert("PISO".to_string(), "Piso Ceramico".to_string());
    descs.insert("VEGETACAO".to_string(), "Area Verde / Jardim".to_string());

    // 1. Default paper='auto' without custom DWG layout picks A0 + ABNT 25/10/10/10mm margins + Layer Legend
    let plotted_a0 = plot::run(&plot::PlotRequest {
        path: arch_dxf.clone(),
        output: pdf_default_a0.clone(),
        png_output: None,
        paper: "auto".to_string(),
        orientation: "auto".to_string(),
        margin_mm: None,
        margins_mm: None,
        space: SpaceSelector::Model,
        filter: EntityFilter::default(),
        region: None,
        show_frame: true,
        show_labels: true,
        show_legend: true,
        layer_descriptions: descs.clone(),
        include_hidden: false,
        monochrome: false,
        style: None,
        ctb: None,
        all_layouts: false,
        locale: None,
        title: Some("Projeto Arquitetonico".to_string()),
        overwrite: false,
        strict: false,
        inline_png: false,
        preview_width: 800,
        preview_height: 600,
    })
    .unwrap();

    assert_eq!(plotted_a0.paper, "A0");
    assert_eq!(plotted_a0.paper_source, "default_a0");
    assert!(plotted_a0.margin_ok);
    assert!(
        plotted_a0.actual_margins_mm.left >= 24.9
            && plotted_a0.actual_margins_mm.top >= 9.9
            && plotted_a0.actual_margins_mm.right >= 9.9
            && plotted_a0.actual_margins_mm.bottom >= 9.9
    );
    assert!(plotted_a0.legend.iter().any(|l| l.layer == "PISO" && l.label == "Piso Ceramico"));
    assert!(plotted_a0
        .legend
        .iter()
        .any(|l| l.layer == "VEGETACAO" && l.label == "Area Verde / Jardim"));

    let pdf_txt = String::from_utf8_lossy(&fs::read(&pdf_default_a0).unwrap()).into_owned();
    assert!(pdf_txt.contains("LEGENDA / LAYERS"));
    assert!(pdf_txt.contains("Piso Ceramico"));
    assert!(pdf_txt.contains("Area Verde / Jardim"));

    // 2. When CAD file has existing DWG/DXF layout paper+margins, paper='auto' follows it
    let mut doc = DxfReader::from_file(&arch_dxf).unwrap().read().unwrap();
    for obj in doc.objects.values_mut() {
        if let acadrust::objects::ObjectType::Layout(l) = obj {
            if !l.name.eq_ignore_ascii_case("Model") {
                l.raw_plot_settings_codes = None;
                l.plot_paper_units = 1; // mm
                l.paper_width = 420.0;
                l.paper_height = 297.0;
                l.paper_size = "ISO_A3_(420.00_x_297.00_MM)".to_string();
                l.plot_margin_top = 20.0;
                l.plot_margin_right = 20.0;
                l.plot_margin_bottom = 20.0;
                l.plot_margin_left = 20.0;
            }
        }
    }
    DxfWriter::new(&doc).write_to_file(&custom_dxf).unwrap();

    let insp = inspect::run(&inspect::InspectRequest {
        path: custom_dxf.clone(),
        space: SpaceSelector::Model,
        audit: false,
        strict: false,
        recover: false,
        max_layers: 50,
        max_blocks: 50,
        include_system_blocks: false,
    })
    .unwrap();
    let sheet = insp
        .layouts_detail
        .iter()
        .find(|l| !l.name.eq_ignore_ascii_case("Model"))
        .unwrap();
    assert_eq!(sheet.paper_width_mm, Some(420.0));
    assert_eq!(sheet.paper_height_mm, Some(297.0));
    assert_eq!(sheet.margins_mm, Some([20.0, 20.0, 20.0, 20.0]));

    let plotted_std = plot::run(&plot::PlotRequest {
        path: custom_dxf,
        output: pdf_dwg_std,
        png_output: None,
        paper: "auto".to_string(),
        orientation: "auto".to_string(),
        margin_mm: None,
        margins_mm: None,
        space: SpaceSelector::Model,
        filter: EntityFilter::default(),
        region: None,
        show_frame: true,
        show_labels: true,
        show_legend: true,
        layer_descriptions: descs,
        include_hidden: false,
        monochrome: false,
        style: None,
        ctb: None,
        all_layouts: false,
        locale: None,
        title: None,
        overwrite: false,
        strict: false,
        inline_png: false,
        preview_width: 800,
        preview_height: 600,
    })
    .unwrap();
    assert_eq!(plotted_std.paper, "A3");
    assert_eq!(plotted_std.paper_source, "dwg_layout");
    assert!(plotted_std.margin_ok);
    assert!(plotted_std.actual_margins_mm.left >= 19.9);
}

#[test]
fn inspect_exposes_standards_and_configure_layout_creates_abnt_a0_sheet_with_viewport() {
    let dir = tempdir().unwrap();
    let dxf_path = dir.path().join("abnt_a0_sheet.dxf");
    let pdf_path = dir.path().join("abnt_a0_sheet.pdf");
    let png_path = dir.path().join("abnt_a0_sheet.png");

    generate::run(&generate::GenerateRequest {
        output: dxf_path.clone(),
        units: Some("m".to_string()),
        version: Some("R2018".to_string()),
        binary_dxf: false,
        overwrite: false,
        require_layers: true,
        ops: vec![
            CadOp::CreateLayer {
                name: "ARQ-PISO".to_string(),
                color: Some(ColorInput::Name("cyan".to_string())),
                line_weight: Some(LineWeightInput::Mm(0.30)),
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::AddRect {
                layer: Some("ARQ-PISO".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                origin: PointInput::P2([0.0, 0.0]),
                width: 20.0,
                height: 15.0,
                rotation_deg: 0.0,
            },
            CadOp::AddAreaLabel {
                target_handle: None,
                target_layer: Some("ARQ-PISO".to_string()),
                points: None,
                exclude_layers: vec![],
                exclude_handles: vec![],
                prefix: Some("SALAO".to_string()),
                unit: Some("m".to_string()),
                decimals: Some(2),
                include_perimeter: true,
                position: None,
                layer: Some("ARQ-TEXTO".to_string()),
                color: None,
                space: None,
                height: 0.6,
                rotation_deg: 0.0,
                attachment: None,
                background_mask: true,
                text_frame: false,
                locale: None,
                avoid_furniture: true,
            },
            CadOp::ConfigureLayout {
                layout_name: Some("Prancha A0".to_string()),
                paper: Some("A0".to_string()),
                orientation: Some("landscape".to_string()),
                margin_left_mm: None,
                margin_top_mm: None,
                margin_right_mm: None,
                margin_bottom_mm: None,
                scale: Some("1:50".to_string()),
                project: Some("Edificio Central".to_string()),
                title: Some("Planta Baixa".to_string()),
                author: Some("Eng. Teste".to_string()),
                sheet: Some("PR-01/01".to_string()),
                date: Some("2026-12-10".to_string()),
                client: None,
                address: None,
                registration: None,
                discipline: None,
                phase: None,
                revision: None,
                office: None,
                area_table_layers: vec![],
                area_table_title: None,
                sheet_template: "executive".to_string(),
                locale: None,
                include_legend_box: false,
                notes: vec![],
                revisions: vec![],
                draw_frame: true,
                draw_title_block: true,
                create_viewport: true,
            },
        ],
    })
    .unwrap();

    let insp = inspect::run(&inspect::InspectRequest {
        path: dxf_path.clone(),
        space: SpaceSelector::All,
        audit: false,
        strict: false,
        recover: false,
        max_layers: 50,
        max_blocks: 50,
        include_system_blocks: false,
    })
    .unwrap();
    assert!(!insp.standards.text_styles.is_empty());
    assert!(!insp.standards.dim_styles.is_empty());
    assert!(insp.standards.has_layout_plot_settings);
    let sheet = insp
        .layouts_detail
        .iter()
        .find(|l| l.name == "Prancha A0")
        .expect("configured ABNT layout expected");
    assert_eq!(sheet.paper_width_mm, Some(1189.0));
    assert_eq!(sheet.paper_height_mm, Some(841.0));
    assert_eq!(sheet.margins_mm, Some([10.0, 10.0, 10.0, 25.0]));

    let paper_q = query::run(&query::QueryRequest {
        path: dxf_path.clone(),
        space: SpaceSelector::parse("layout:Prancha A0").unwrap(),
        filter: EntityFilter::default(),
        expand_blocks: false,
        include_geometry: false,
        target_unit: None,
        limit: 100,
        strict: false,
    })
    .unwrap();
    assert!(paper_q
        .items
        .iter()
        .any(|e| e.kind == "VIEWPORT" && e.layer == "PRANCHA-VIEWPORT"));

    let plotted = plot::run(&plot::PlotRequest {
        path: dxf_path,
        output: pdf_path.clone(),
        png_output: Some(png_path.clone()),
        paper: "auto".to_string(),
        orientation: "auto".to_string(),
        margin_mm: None,
        margins_mm: None,
        space: SpaceSelector::parse("layout:Prancha A0").unwrap(),
        filter: EntityFilter::default(),
        region: None,
        show_frame: true,
        show_labels: true,
        show_legend: true,
        layer_descriptions: BTreeMap::new(),
        include_hidden: false,
        monochrome: false,
        style: None,
        ctb: None,
        all_layouts: false,
        locale: None,
        title: None,
        overwrite: false,
        strict: false,
        inline_png: false,
        preview_width: 1189,
        preview_height: 841,
    })
    .unwrap();
    assert_eq!(plotted.paper, "A0");
    assert!(plotted.margin_ok);
    assert!(plotted.png_output.as_deref().is_some());
    let png_bytes = fs::read(&png_path).unwrap();
    assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
}

#[test]
fn verify_gate_catches_violations_and_passes_clean_abnt_project() {
    let dir = tempdir().unwrap();
    let dirty_dxf = dir.path().join("dirty.dxf");
    let clean_dxf = dir.path().join("clean_abnt.dxf");
    let clean_pdf = dir.path().join("clean_abnt.pdf");

    // Dirty project: entity on layer "0", open polyline on ARQ-PISO, fake dim on ARQ-COTA, bad area label
    generate::run(&generate::GenerateRequest {
        output: dirty_dxf.clone(),
        units: Some("m".to_string()),
        version: Some("R2018".to_string()),
        binary_dxf: false,
        overwrite: false,
        require_layers: false,
        ops: vec![
            CadOp::AddLine {
                layer: None,
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                start: PointInput::P2([0.0, 0.0]),
                end: PointInput::P2([5.0, 0.0]),
            },
            CadOp::AddPolyline {
                layer: Some("ARQ-PISO".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                points: vec![
                    PolyPointInput::P2([0.0, 0.0]),
                    PolyPointInput::P2([10.0, 0.0]),
                    PolyPointInput::P2([10.0, 5.0]),
                ],
                closed: false,
            },
            CadOp::AddLine {
                layer: Some("ARQ-COTA".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                start: PointInput::P2([0.0, -1.0]),
                end: PointInput::P2([10.0, -1.0]),
            },
            CadOp::AddText {
                layer: Some("ARQ-COTA".to_string()),
                color: None,
                space: None,
                position: PointInput::P2([5.0, -1.3]),
                value: "10.00".to_string(),
                height: 0.3,
                rotation_deg: 0.0,
            },
            CadOp::AddRect {
                layer: Some("PERIMETRO".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                origin: PointInput::P2([20.0, 0.0]),
                width: 10.0,
                height: 5.0,
                rotation_deg: 0.0,
            },
            CadOp::AddText {
                layer: Some("TEXTO".to_string()),
                color: None,
                space: None,
                position: PointInput::P2([25.0, 2.5]),
                value: "Area: 999.00 m2".to_string(),
                height: 0.4,
                rotation_deg: 0.0,
            },
        ],
    })
    .unwrap();

    let v_bad = verify::run(&verify::VerifyRequest {
        path: dirty_dxf,
        space: SpaceSelector::All,
        paper: "auto".to_string(),
        orientation: "auto".to_string(),
        margin_mm: None,
        margins_mm: None,
        pdf_path: None,
        gap_tolerance: 5.0,
        include_audit: true,
        strict: false,
    })
    .unwrap();
    assert!(!v_bad.passed);
    assert!(v_bad.failed_checks.contains(&"no_layer_zero_entities"));
    assert!(v_bad.failed_checks.contains(&"closed_area_polylines"));
    assert!(v_bad.failed_checks.contains(&"native_text_and_dimensions"));
    assert!(v_bad.failed_checks.contains(&"verified_area_annotations"));

    // Clean ABNT project
    generate::run(&generate::GenerateRequest {
        output: clean_dxf.clone(),
        units: Some("m".to_string()),
        version: Some("R2018".to_string()),
        binary_dxf: false,
        overwrite: false,
        require_layers: true,
        ops: vec![
            CadOp::AddRect {
                layer: Some("ARQ-PISO".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                origin: PointInput::P2([0.0, 0.0]),
                width: 20.0,
                height: 15.0,
                rotation_deg: 0.0,
            },
            CadOp::AddDimension {
                layer: Some("ARQ-COTA".to_string()),
                color: None,
                space: None,
                start: PointInput::P2([0.0, 0.0]),
                end: PointInput::P2([20.0, 0.0]),
                offset: 2.0,
                kind: DimKind::Aligned,
                text_override: None,
            },
            CadOp::AddAreaLabel {
                target_handle: None,
                target_layer: Some("ARQ-PISO".to_string()),
                points: None,
                exclude_layers: vec![],
                exclude_handles: vec![],
                prefix: Some("PISO".to_string()),
                unit: Some("m".to_string()),
                decimals: Some(2),
                include_perimeter: false,
                position: None,
                layer: Some("ARQ-TEXTO".to_string()),
                color: None,
                space: None,
                height: 0.6,
                rotation_deg: 0.0,
                attachment: None,
                background_mask: true,
                text_frame: false,
                locale: None,
                avoid_furniture: true,
            },
            CadOp::ConfigureLayout {
                layout_name: Some("Layout1".to_string()),
                paper: Some("A0".to_string()),
                orientation: Some("landscape".to_string()),
                margin_left_mm: None,
                margin_top_mm: None,
                margin_right_mm: None,
                margin_bottom_mm: None,
                scale: Some("1:100".to_string()),
                project: Some("Projeto Limpo".to_string()),
                title: Some("Planta".to_string()),
                author: None,
                sheet: None,
                date: None,
                client: None,
                address: None,
                registration: None,
                discipline: None,
                phase: None,
                revision: None,
                office: None,
                area_table_layers: vec![],
                area_table_title: None,
                sheet_template: "executive".to_string(),
                locale: None,
                include_legend_box: false,
                notes: vec![],
                revisions: vec![],
                draw_frame: true,
                draw_title_block: true,
                create_viewport: true,
            },
        ],
    })
    .unwrap();

    plot::run(&plot::PlotRequest {
        path: clean_dxf.clone(),
        output: clean_pdf.clone(),
        png_output: None,
        paper: "auto".to_string(),
        orientation: "auto".to_string(),
        margin_mm: None,
        margins_mm: None,
        space: SpaceSelector::Model,
        filter: EntityFilter::default(),
        region: None,
        show_frame: true,
        show_labels: true,
        show_legend: true,
        layer_descriptions: BTreeMap::new(),
        include_hidden: false,
        monochrome: false,
        style: None,
        ctb: None,
        all_layouts: false,
        locale: None,
        title: None,
        overwrite: false,
        strict: false,
        inline_png: false,
        preview_width: 800,
        preview_height: 600,
    })
    .unwrap();

    let v_ok = verify::run(&verify::VerifyRequest {
        path: clean_dxf,
        space: SpaceSelector::All,
        paper: "auto".to_string(),
        orientation: "auto".to_string(),
        margin_mm: None,
        margins_mm: None,
        pdf_path: Some(clean_pdf),
        gap_tolerance: 5.0,
        include_audit: true,
        strict: false,
    })
    .unwrap();
    assert!(v_ok.passed, "failed checks: {:?}", v_ok.failed_checks);
    assert!(v_ok.failed_checks.is_empty());
    assert_eq!(v_ok.verified_area_labels, 1);
    assert!(v_ok.margin_ok);
    let pdf_chk = v_ok.pdf_check.expect("pdf_check expected");
    assert!(pdf_chk.valid_header);
    assert!(pdf_chk.pages[0].width_mm > 1188.0);
}

#[test]
fn pdf_ref_extracts_texts_vectors_and_classifies_semantic_layers() {
    let dir = tempdir().unwrap();
    let dxf_path = dir.path().join("ref_source.dxf");
    let pdf_path = dir.path().join("ref_source.pdf");

    generate::run(&generate::GenerateRequest {
        output: dxf_path.clone(),
        units: Some("m".to_string()),
        version: Some("R2018".to_string()),
        binary_dxf: false,
        overwrite: false,
        require_layers: true,
        ops: vec![
            CadOp::AddRect {
                layer: Some("ARQ-PISO".to_string()),
                color: Some(ColorInput::Name("cyan".to_string())),
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                origin: PointInput::P2([0.0, 0.0]),
                width: 12.0,
                height: 8.0,
                rotation_deg: 0.0,
            },
            CadOp::AddText {
                layer: Some("ARQ-TEXTO".to_string()),
                color: None,
                space: None,
                position: PointInput::P2([6.0, 4.0]),
                value: "PISO CERAMICO".to_string(),
                height: 0.4,
                rotation_deg: 0.0,
            },
            CadOp::AddText {
                layer: Some("ARQ-PAREDE".to_string()),
                color: None,
                space: None,
                position: PointInput::P2([2.0, 1.0]),
                value: "PAREDE ALVENARIA".to_string(),
                height: 0.4,
                rotation_deg: 0.0,
            },
            CadOp::AddText {
                layer: Some("ARQ-VEGETACAO".to_string()),
                color: None,
                space: None,
                position: PointInput::P2([10.0, 6.0]),
                value: "VEGETACAO NATIVA".to_string(),
                height: 0.4,
                rotation_deg: 0.0,
            },
        ],
    })
    .unwrap();

    let mut descs = BTreeMap::new();
    descs.insert("ARQ-PISO".to_string(), "Piso Ceramico".to_string());
    descs.insert("ARQ-VEGETACAO".to_string(), "Vegetacao / Jardim".to_string());

    plot::run(&plot::PlotRequest {
        path: dxf_path,
        output: pdf_path.clone(),
        png_output: None,
        paper: "A3".to_string(),
        orientation: "landscape".to_string(),
        margin_mm: Some(20.0),
        margins_mm: None,
        space: SpaceSelector::Model,
        filter: EntityFilter::default(),
        region: None,
        show_frame: true,
        show_labels: true,
        show_legend: true,
        layer_descriptions: descs,
        include_hidden: false,
        monochrome: false,
        style: None,
        ctb: None,
        all_layouts: false,
        locale: None,
        title: None,
        overwrite: false,
        strict: false,
        inline_png: false,
        preview_width: 800,
        preview_height: 600,
    })
    .unwrap();

    let resp = pdf_ref::run(&pdf_ref::PdfRefRequest {
        path: pdf_path,
        max_texts: 200,
    })
    .unwrap();
    assert!(resp.ok);
    assert_eq!(resp.page_count, 1);
    assert!(resp.total_vector_paths > 0);
    assert!(resp.total_text_items > 0);
    assert!(!resp.suggested_layers.is_empty());
    assert!(resp
        .suggested_layers
        .iter()
        .any(|s| s.layer == "ARQ-PISO" || s.layer == "ARQ-PAREDE" || s.layer == "ARQ-VEGETACAO"));
}

#[test]
fn configure_layout_clears_layer_zero_and_renders_monochrome_multiline_mtext_and_dimension_arrows() {
    let dir = tempdir().unwrap();
    let dxf_path = dir.path().join("clean_layout_render.dxf");
    let pdf_path = dir.path().join("clean_layout_render.pdf");

    generate::run(&generate::GenerateRequest {
        output: dxf_path.clone(),
        units: Some("m".to_string()),
        version: Some("R2018".to_string()),
        binary_dxf: false,
        overwrite: false,
        require_layers: true,
        ops: vec![
            CadOp::CreateLayer {
                name: "ARQ-PISO".to_string(),
                color: Some(ColorInput::Name("cyan".to_string())),
                line_weight: Some(LineWeightInput::Mm(0.18)),
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::CreateLayer {
                name: "ARQ-COTA".to_string(),
                color: Some(ColorInput::Name("red".to_string())),
                line_weight: Some(LineWeightInput::Mm(0.13)),
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::AddRect {
                layer: Some("ARQ-PISO".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                origin: PointInput::P2([0.0, 0.0]),
                width: 5.0,
                height: 4.0,
                rotation_deg: 0.0,
            },
            CadOp::AddAreaLabel {
                target_handle: None,
                target_layer: Some("ARQ-PISO".to_string()),
                points: None,
                exclude_layers: vec![],
                exclude_handles: vec![],
                prefix: Some("SALA".to_string()),
                unit: Some("m".to_string()),
                decimals: Some(2),
                include_perimeter: false,
                position: None,
                layer: Some("ARQ-TEXTO".to_string()),
                color: None,
                space: None,
                height: 0.24,
                rotation_deg: 0.0,
                attachment: Some("middle_center".to_string()),
                background_mask: true,
                text_frame: false,
                locale: None,
                avoid_furniture: true,
            },
            CadOp::AddDimension {
                layer: Some("ARQ-COTA".to_string()),
                color: None,
                space: None,
                start: PointInput::P2([0.0, 0.0]),
                end: PointInput::P2([5.0, 0.0]),
                offset: -0.75,
                kind: cadx::cad::ops::DimKind::Horizontal,
                text_override: None,
            },
            CadOp::AddDimension {
                layer: Some("ARQ-COTA".to_string()),
                color: None,
                space: None,
                start: PointInput::P2([0.0, 0.0]),
                end: PointInput::P2([0.0, 4.0]),
                offset: -0.85,
                kind: cadx::cad::ops::DimKind::Vertical,
                text_override: None,
            },
            CadOp::ConfigureLayout {
                layout_name: Some("Prancha A0".to_string()),
                paper: Some("A0".to_string()),
                orientation: Some("landscape".to_string()),
                margin_left_mm: Some(25.0),
                margin_top_mm: Some(10.0),
                margin_right_mm: Some(10.0),
                margin_bottom_mm: Some(10.0),
                scale: Some("1:20".to_string()),
                project: Some("Teste Visual".to_string()),
                title: Some("Planta Baixa".to_string()),
                author: Some("Eng. Teste".to_string()),
                sheet: Some("01/01".to_string()),
                date: Some("2026-12-10".to_string()),
                client: None,
                address: None,
                registration: None,
                discipline: None,
                phase: None,
                revision: None,
                office: None,
                area_table_layers: vec![],
                area_table_title: None,
                sheet_template: "executive".to_string(),
                locale: None,
                include_legend_box: false,
                notes: vec![],
                revisions: vec![],
                draw_frame: true,
                draw_title_block: true,
                create_viewport: true,
            },
        ],
    })
    .unwrap();

    // 1. configure_layout must move root viewport off layer "0" so verify passes on first run
    let insp = inspect::run(&inspect::InspectRequest {
        path: dxf_path.clone(),
        space: SpaceSelector::All,
        audit: true,
        strict: false,
        recover: false,
        max_layers: 50,
        max_blocks: 50,
        include_system_blocks: false,
    })
    .unwrap();
    let layer0_count = insp
        .layers
        .iter()
        .find(|l| l.name == "0")
        .map(|l| l.entities)
        .unwrap_or(0);
    assert_eq!(layer0_count, 0, "expected zero entities on layer 0");
    let paper_insp = inspect::run(&inspect::InspectRequest {
        path: dxf_path.clone(),
        space: SpaceSelector::parse("layout:Prancha A0").unwrap(),
        audit: false,
        strict: false,
        recover: false,
        max_layers: 50,
        max_blocks: 50,
        include_system_blocks: false,
    })
    .unwrap();
    let pbounds = paper_insp.bounds.unwrap();
    assert!(pbounds.min[0] >= -1e-6 && pbounds.min[1] >= -1e-6);

    // 2. Vertical dimension with negative offset must sit to the left (x < 0)
    let dim_q = query::run(&query::QueryRequest {
        path: dxf_path.clone(),
        space: SpaceSelector::Model,
        filter: EntityFilter {
            layers: vec!["ARQ-COTA".to_string()],
            ..Default::default()
        },
        expand_blocks: false,
        include_geometry: true,
        target_unit: Some("m".to_string()),
        limit: 50,
        strict: false,
    })
    .unwrap();
    assert!(dim_q
        .items
        .iter()
        .any(|it| it.bbox.map(|b| b[0] < -0.5).unwrap_or(false)));

    // 3. Monochrome SVG rendering includes multi-line MTEXT (both SALA and 20.00 m²),
    // centered anchor, filled dimension arrowheads (<polygon), and no rainbow colors.
    let svg_prev = preview::run(&preview::PreviewRequest {
        path: dxf_path.clone(),
        output: None,
        format: Some(PreviewFormat::Svg),
        overwrite: false,
        inline_svg: true,
        space: SpaceSelector::parse("layout:Prancha A0").unwrap(),
        filter: EntityFilter::default(),
        region: None,
        width: 1600,
        height: 1132,
        background: "#ffffff".to_string(),
        show_grid: false,
        show_labels: true,
        include_hidden: false,
        monochrome: true,
        style: None,
        ctb: None,
        locale: None,
        strict: false,
    })
    .unwrap();
    let svg = svg_prev.svg.unwrap();
    assert!(svg.contains("SALA"));
    assert!(svg.contains("20.00"));
    assert!(svg.contains("text-anchor=\"middle\""));
    assert!(svg.contains("<polygon points="));
    assert!(!svg.contains("#ff4d4d"));
    assert!(!svg.contains("#008b8b"));
    assert!(!svg.contains("stroke-dasharray=\"4,2\""));

    // 4. Plot + Verify passes immediately on first try
    let plotted = plot::run(&plot::PlotRequest {
        path: dxf_path.clone(),
        output: pdf_path.clone(),
        png_output: None,
        paper: "auto".to_string(),
        orientation: "auto".to_string(),
        margin_mm: None,
        margins_mm: None,
        space: SpaceSelector::parse("layout:Prancha A0").unwrap(),
        filter: EntityFilter::default(),
        region: None,
        show_frame: false,
        show_labels: true,
        show_legend: false,
        layer_descriptions: BTreeMap::new(),
        include_hidden: false,
        monochrome: true,
        style: None,
        ctb: None,
        all_layouts: false,
        locale: None,
        title: None,
        overwrite: true,
        strict: false,
        inline_png: false,
        preview_width: 1200,
        preview_height: 850,
    })
    .unwrap();
    assert!(plotted.margin_ok);
    assert!((plotted.scale_mm_per_unit - 1.0).abs() < 1e-4);
    assert!(plotted.actual_margins_mm.left >= 24.9 && plotted.actual_margins_mm.left <= 25.1);
    assert!(plotted.actual_margins_mm.top >= 9.9 && plotted.actual_margins_mm.top <= 10.1);
    assert!(plotted.actual_margins_mm.right >= 9.9 && plotted.actual_margins_mm.right <= 10.1);
    assert!(plotted.actual_margins_mm.bottom >= 9.9 && plotted.actual_margins_mm.bottom <= 10.1);

    let ver = verify::run(&verify::VerifyRequest {
        path: dxf_path,
        space: SpaceSelector::All,
        paper: "auto".to_string(),
        orientation: "auto".to_string(),
        margin_mm: None,
        margins_mm: None,
        pdf_path: Some(pdf_path),
        gap_tolerance: 5.0,
        include_audit: true,
        strict: false,
    })
    .unwrap();
    assert!(ver.passed, "failed checks: {:?}", ver.failed_checks);
    assert!(ver.margin_ok);
    assert!(ver.actual_margins_mm.left >= 24.9 && ver.actual_margins_mm.left <= 25.1);
}

#[test]
fn nbr_6492_architectural_floor_plan_with_walls_openings_hatches_and_auto_a2_sheet() {
    use cadx::cad::arch::{OpeningInput, OpeningKind, WallSegmentInput};

    let dir = tempdir().unwrap();
    let dxf_path = dir.path().join("nbr6492.dxf");
    let pdf_path = dir.path().join("nbr6492.pdf");
    let png_path = dir.path().join("nbr6492.png");

    generate::run(&generate::GenerateRequest {
        output: dxf_path.clone(),
        units: Some("m".to_string()),
        version: Some("R2018".to_string()),
        binary_dxf: false,
        overwrite: false,
        require_layers: true,
        ops: vec![
            CadOp::CreateLayer {
                name: "ARQ-PISO".to_string(),
                color: Some(ColorInput::Index(8)),
                line_weight: Some(LineWeightInput::Mm(0.13)),
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::CreateLayer {
                name: "ARQ-VEGETACAO".to_string(),
                color: Some(ColorInput::Index(3)),
                line_weight: Some(LineWeightInput::Mm(0.13)),
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::CreateLayer {
                name: "ARQ-PISO-HACH".to_string(),
                color: Some(ColorInput::Index(9)),
                line_weight: Some(LineWeightInput::Mm(0.09)),
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::CreateLayer {
                name: "ARQ-VEGETACAO-HACH".to_string(),
                color: Some(ColorInput::Index(9)),
                line_weight: Some(LineWeightInput::Mm(0.09)),
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::CreateLayer {
                name: "ARQ-PROJECAO".to_string(),
                color: Some(ColorInput::Index(8)),
                line_weight: Some(LineWeightInput::Mm(0.20)),
                line_type: Some("DASHED".to_string()),
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::AddRect {
                layer: Some("ARQ-PISO".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                origin: PointInput::P2([0.0, 0.0]),
                width: 5.0,
                height: 4.0,
                rotation_deg: 0.0,
            },
            CadOp::AddRect {
                layer: Some("ARQ-PISO".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                origin: PointInput::P2([5.15, 0.0]),
                width: 3.5,
                height: 4.0,
                rotation_deg: 0.0,
            },
            CadOp::AddRect {
                layer: Some("ARQ-PISO".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                origin: PointInput::P2([-2.15, 0.0]),
                width: 2.0,
                height: 4.0,
                rotation_deg: 0.0,
            },
            CadOp::AddRect {
                layer: Some("ARQ-VEGETACAO".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                origin: PointInput::P2([0.15, 4.15]),
                width: 8.5,
                height: 3.0,
                rotation_deg: 0.0,
            },
            CadOp::AddHatch {
                layer: Some("ARQ-PISO-HACH".to_string()),
                color: None,
                transparency: None,
                space: None,
                points: vec![
                    PolyPointInput::P2([-2.15, 0.0]),
                    PolyPointInput::P2([-0.15, 0.0]),
                    PolyPointInput::P2([-0.15, 4.0]),
                    PolyPointInput::P2([-2.15, 4.0]),
                ],
                holes: vec![],
                pattern: Some("NET".to_string()),
                scale: 0.4,
                angle_deg: 0.0,
            },
            CadOp::AddHatch {
                layer: Some("ARQ-VEGETACAO-HACH".to_string()),
                color: None,
                transparency: None,
                space: None,
                points: vec![
                    PolyPointInput::P2([0.15, 4.15]),
                    PolyPointInput::P2([8.65, 4.15]),
                    PolyPointInput::P2([8.65, 7.15]),
                    PolyPointInput::P2([0.15, 7.15]),
                ],
                holes: vec![],
                pattern: Some("GRASS".to_string()),
                scale: 0.7,
                angle_deg: 0.0,
            },
            CadOp::AddWalls {
                segments: vec![
                    WallSegmentInput {
                        start: PointInput::P2([-0.075, -0.075]),
                        end: PointInput::P2([8.725, -0.075]),
                        thickness: None,
                    },
                    WallSegmentInput {
                        start: PointInput::P2([-0.075, 4.075]),
                        end: PointInput::P2([8.725, 4.075]),
                        thickness: None,
                    },
                    WallSegmentInput {
                        start: PointInput::P2([-0.075, -0.075]),
                        end: PointInput::P2([-0.075, 4.075]),
                        thickness: None,
                    },
                    WallSegmentInput {
                        start: PointInput::P2([8.725, -0.075]),
                        end: PointInput::P2([8.725, 4.075]),
                        thickness: None,
                    },
                    WallSegmentInput {
                        start: PointInput::P2([5.075, -0.075]),
                        end: PointInput::P2([5.075, 4.075]),
                        thickness: None,
                    },
                ],
                openings: vec![
                    OpeningInput {
                        kind: OpeningKind::Door,
                        center: PointInput::P2([1.25, -0.075]),
                        width: 0.90,
                        angle_deg: 0.0,
                        thickness: None,
                        swing_side: 1,
                        hinge_side: -1,
                        draw_threshold: true,
                        door_type: "hinged".to_string(),
                        tag: Some("P1".to_string()),
                        opening_height: Some(2.10),
                        sill_height: None,
                        show_label: true,
                    },
                    OpeningInput {
                        kind: OpeningKind::Window,
                        center: PointInput::P2([3.55, -0.075]),
                        width: 1.50,
                        angle_deg: 0.0,
                        thickness: None,
                        swing_side: 1,
                        hinge_side: -1,
                        draw_threshold: true,
                        door_type: "hinged".to_string(),
                        tag: Some("J1".to_string()),
                        opening_height: Some(1.20),
                        sill_height: Some(1.00),
                        show_label: true,
                    },
                    OpeningInput {
                        kind: OpeningKind::Door,
                        center: PointInput::P2([-0.075, 2.00]),
                        width: 1.20,
                        angle_deg: 90.0,
                        thickness: None,
                        swing_side: -1,
                        hinge_side: -1,
                        draw_threshold: true,
                        door_type: "hinged".to_string(),
                        tag: Some("P2".to_string()),
                        opening_height: Some(2.10),
                        sill_height: None,
                        show_label: true,
                    },
                    OpeningInput {
                        kind: OpeningKind::Door,
                        center: PointInput::P2([5.075, 1.10]),
                        width: 0.80,
                        angle_deg: 90.0,
                        thickness: None,
                        swing_side: -1,
                        hinge_side: -1,
                        draw_threshold: true,
                        door_type: "hinged".to_string(),
                        tag: Some("P3".to_string()),
                        opening_height: Some(2.10),
                        sill_height: None,
                        show_label: true,
                    },
                    OpeningInput {
                        kind: OpeningKind::Window,
                        center: PointInput::P2([6.90, -0.075]),
                        width: 1.20,
                        angle_deg: 0.0,
                        thickness: None,
                        swing_side: 1,
                        hinge_side: -1,
                        draw_threshold: true,
                        door_type: "hinged".to_string(),
                        tag: Some("J2".to_string()),
                        opening_height: Some(1.20),
                        sill_height: Some(1.00),
                        show_label: true,
                    },
                ],
                thickness: 0.15,
                wall_layer: "ARQ-PAREDE".to_string(),
                hatch_layer: "ARQ-ALVENARIA-HACH".to_string(),
                esquadria_layer: "ARQ-ESQUADRIA".to_string(),
                soleira_layer: "ARQ-SOLEIRA".to_string(),
                wall_style: "ansi31".to_string(),
                hatch_pattern: "ANSI31".to_string(),
                hatch_scale: 0.40,
                hatch_angle_deg: 45.0,
                locale: None,
                space: None,
            },
            CadOp::AddShrub {
                center: PointInput::P2([1.05, 6.25]),
                radius: 0.55,
                style: "architectural".to_string(),
                layer: "ARQ-PAISAGISMO".to_string(),
                space: None,
            },
            CadOp::AddLevelMark {
                position: PointInput::P2([3.80, 3.35]),
                elevation: "+0.15".to_string(),
                radius: 0.14,
                locale: None,
                layer: "ARQ-SIMBOLO".to_string(),
                space: None,
            },
            CadOp::AddAreaLabel {
                target_handle: None,
                target_layer: None,
                points: Some(vec![
                    PolyPointInput::P2([0.0, 0.0]),
                    PolyPointInput::P2([5.0, 0.0]),
                    PolyPointInput::P2([5.0, 4.0]),
                    PolyPointInput::P2([0.0, 4.0]),
                ]),
                exclude_layers: vec![],
                exclude_handles: vec![],
                prefix: Some("SALA".to_string()),
                unit: Some("m".to_string()),
                decimals: Some(2),
                include_perimeter: false,
                position: None,
                layer: Some("ARQ-TEXTO".to_string()),
                color: None,
                space: None,
                height: 0.22,
                rotation_deg: 0.0,
                attachment: Some("middle_center".to_string()),
                background_mask: true,
                text_frame: false,
                locale: None,
                avoid_furniture: true,
            },
            CadOp::AddAreaLabel {
                target_handle: None,
                target_layer: None,
                points: Some(vec![
                    PolyPointInput::P2([5.15, 0.0]),
                    PolyPointInput::P2([8.65, 0.0]),
                    PolyPointInput::P2([8.65, 4.0]),
                    PolyPointInput::P2([5.15, 4.0]),
                ]),
                exclude_layers: vec![],
                exclude_handles: vec![],
                prefix: Some("QUARTO".to_string()),
                unit: Some("m".to_string()),
                decimals: Some(2),
                include_perimeter: false,
                position: None,
                layer: Some("ARQ-TEXTO".to_string()),
                color: None,
                space: None,
                height: 0.22,
                rotation_deg: 0.0,
                attachment: Some("middle_center".to_string()),
                background_mask: true,
                text_frame: false,
                locale: None,
                avoid_furniture: true,
            },
            CadOp::AddAreaLabel {
                target_handle: None,
                target_layer: None,
                points: Some(vec![
                    PolyPointInput::P2([-2.15, 0.0]),
                    PolyPointInput::P2([-0.15, 0.0]),
                    PolyPointInput::P2([-0.15, 4.0]),
                    PolyPointInput::P2([-2.15, 4.0]),
                ]),
                exclude_layers: vec![],
                exclude_handles: vec![],
                prefix: Some("VARANDA\\PCOBERTA".to_string()),
                unit: Some("m".to_string()),
                decimals: Some(2),
                include_perimeter: false,
                position: None,
                layer: Some("ARQ-TEXTO".to_string()),
                color: None,
                space: None,
                height: 0.22,
                rotation_deg: 0.0,
                attachment: Some("middle_center".to_string()),
                background_mask: true,
                text_frame: false,
                locale: None,
                avoid_furniture: true,
            },
            CadOp::AddAreaLabel {
                target_handle: None,
                target_layer: Some("ARQ-VEGETACAO".to_string()),
                points: None,
                exclude_layers: vec![],
                exclude_handles: vec![],
                prefix: Some("VEGETACAO".to_string()),
                unit: Some("m".to_string()),
                decimals: Some(2),
                include_perimeter: false,
                position: None,
                layer: Some("ARQ-TEXTO".to_string()),
                color: None,
                space: None,
                height: 0.22,
                rotation_deg: 0.0,
                attachment: Some("middle_center".to_string()),
                background_mask: true,
                text_frame: false,
                locale: None,
                avoid_furniture: true,
            },
            CadOp::AddDimension {
                layer: Some("ARQ-COTA".to_string()),
                color: None,
                space: None,
                start: PointInput::P2([-2.15, -0.15]),
                end: PointInput::P2([8.80, -0.15]),
                offset: -1.55,
                kind: cadx::cad::ops::DimKind::Horizontal,
                text_override: None,
            },
            CadOp::AddNorthArrow {
                position: PointInput::P2([-1.25, 5.90]),
                radius: 0.55,
                rotation_deg: 0.0,
                style: "architectural".to_string(),
                layer: "ARQ-SIMBOLO".to_string(),
                space: None,
            },
            CadOp::AddEntryArrow {
                position: PointInput::P2([1.25, -0.28]),
                angle_deg: 90.0,
                size: 0.45,
                label: Some("ACESSO".to_string()),
                layer: "ARQ-SIMBOLO".to_string(),
                space: None,
            },
            CadOp::AddViewTitle {
                position: PointInput::P2([-2.15, -2.65]),
                title: "PLANTA BAIXA".to_string(),
                scale_label: "ESCALA 1:50".to_string(),
                number: "01".to_string(),
                subtitle: None,
                show_circle: true,
                layer: "ARQ-TEXTO".to_string(),
                height: 0.28,
                space: None,
            },
            CadOp::ConfigureLayout {
                layout_name: Some("Prancha A2".to_string()),
                paper: Some("auto".to_string()),
                orientation: Some("landscape".to_string()),
                margin_left_mm: Some(25.0),
                margin_top_mm: Some(10.0),
                margin_right_mm: Some(10.0),
                margin_bottom_mm: Some(10.0),
                scale: Some("1:50".to_string()),
                project: Some("Residencia Terrea".to_string()),
                title: Some("Planta Baixa NBR 6492".to_string()),
                author: Some("Eng. Teste".to_string()),
                sheet: Some("ARQ-01/01".to_string()),
                date: Some("2026-12-10".to_string()),
                client: Some("Cliente Teste".to_string()),
                address: Some("Lote 01".to_string()),
                registration: Some("CAU A00000-0".to_string()),
                discipline: Some("ARQ".to_string()),
                phase: Some("PROJETO EXECUTIVO".to_string()),
                revision: Some("R00".to_string()),
                office: None,
                area_table_layers: vec!["ARQ-PISO".to_string(), "ARQ-VEGETACAO".to_string()],
                area_table_title: Some("QUADRO DE AREAS".to_string()),
                sheet_template: "executive".to_string(),
                locale: None,
                include_legend_box: false,
                notes: vec![],
                revisions: vec![],
                draw_frame: true,
                draw_title_block: true,
                create_viewport: true,
            },
        ],
    })
    .unwrap();

    let insp = inspect::run(&inspect::InspectRequest {
        path: dxf_path.clone(),
        space: SpaceSelector::All,
        audit: true,
        strict: false,
        recover: false,
        max_layers: 50,
        max_blocks: 50,
        include_system_blocks: false,
    })
    .unwrap();
    let sheet = insp
        .layouts_detail
        .iter()
        .find(|l| l.name == "Prancha A2")
        .unwrap();
    assert_eq!(sheet.paper_width_mm, Some(594.0));
    assert_eq!(sheet.paper_height_mm, Some(420.0));

    let plotted = plot::run(&plot::PlotRequest {
        path: dxf_path.clone(),
        output: pdf_path.clone(),
        png_output: Some(png_path.clone()),
        paper: "auto".to_string(),
        orientation: "auto".to_string(),
        margin_mm: None,
        margins_mm: None,
        space: SpaceSelector::parse("layout:Prancha A2").unwrap(),
        filter: EntityFilter::default(),
        region: None,
        show_frame: false,
        show_labels: true,
        show_legend: false,
        layer_descriptions: BTreeMap::new(),
        include_hidden: false,
        monochrome: true,
        style: None,
        ctb: None,
        all_layouts: false,
        locale: None,
        title: None,
        overwrite: true,
        strict: false,
        inline_png: false,
        preview_width: 1600,
        preview_height: 1131,
    })
    .unwrap();
    assert_eq!(plotted.paper, "A2");
    assert!(plotted.margin_ok);
    assert!((plotted.scale_mm_per_unit - 1.0).abs() < 1e-4);
    assert!(png_path.exists());

    let ver = verify::run(&verify::VerifyRequest {
        path: dxf_path.clone(),
        space: SpaceSelector::All,
        paper: "auto".to_string(),
        orientation: "auto".to_string(),
        margin_mm: None,
        margins_mm: None,
        pdf_path: Some(pdf_path),
        gap_tolerance: 5.0,
        include_audit: true,
        strict: false,
    })
    .unwrap();
    assert!(ver.passed, "failed checks: {:?}", ver.failed_checks);
    assert!(ver.margin_ok);
    assert_eq!(ver.verified_area_labels, 4);
    assert!(cadx::mcp::CADX_MCP_INSTRUCTIONS.contains("PRE-PROJECT ARCHITECTURAL BRIEFING"));
    assert!(cadx::mcp::CADX_MCP_INSTRUCTIONS.contains("set_locale"));
    assert!(cadx::mcp::CADX_MCP_INSTRUCTIONS.contains("add_scale_bar"));

    let q_esq = query::run(&query::QueryRequest {
        path: dxf_path.clone(),
        space: SpaceSelector::Model,
        filter: EntityFilter {
            layers: vec!["ARQ-ESQUADRIA".to_string()],
            ..EntityFilter::default()
        },
        expand_blocks: false,
        target_unit: Some("m".to_string()),
        limit: 100,
        strict: false,
        include_geometry: false,
    })
    .unwrap();
    let esq_texts: Vec<&str> = q_esq
        .items
        .iter()
        .filter_map(|it| it.text.as_deref())
        .collect();
    assert!(esq_texts.iter().any(|t| t.contains("90x210")));
    assert!(esq_texts.iter().any(|t| t.contains("150x120/100")));

    let q_txt = query::run(&query::QueryRequest {
        path: dxf_path,
        space: SpaceSelector::parse("layout:Prancha A2").unwrap(),
        filter: EntityFilter {
            layers: vec!["PRANCHA-TEXTO".to_string()],
            ..EntityFilter::default()
        },
        expand_blocks: false,
        target_unit: Some("mm".to_string()),
        limit: 100,
        strict: false,
        include_geometry: false,
    })
    .unwrap();
    let table_texts: Vec<&str> = q_txt
        .items
        .iter()
        .filter_map(|it| it.text.as_deref())
        .collect();
    assert!(table_texts.iter().any(|t| *t == "SALA"));
    assert!(table_texts.iter().any(|t| *t == "QUARTO"));
    assert!(table_texts.iter().any(|t| *t == "VARANDA COBERTA"));
    assert!(table_texts.iter().any(|t| *t == "VEGETACAO"));
    assert!(!table_texts.iter().any(|t| t.contains("90x210")));
    assert!(!table_texts.iter().any(|t| *t == "+0.15"));
}

#[test]
fn en_ca_canadian_architectural_plan_with_furniture_sliding_door_and_compact_sheet() {
    use cadx::cad::arch::{OpeningInput, OpeningKind, RevisionEntry, WallSegmentInput};

    let dir = tempdir().unwrap();
    let dxf_path = dir.path().join("toronto_loft.dxf");
    let pdf_path = dir.path().join("toronto_loft.pdf");
    let png_path = dir.path().join("toronto_loft.png");

    generate::run(&generate::GenerateRequest {
        output: dxf_path.clone(),
        units: Some("m".to_string()),
        version: Some("R2018".to_string()),
        binary_dxf: false,
        overwrite: false,
        require_layers: true,
        ops: vec![
            CadOp::SetLocale {
                locale: "en-CA".to_string(),
            },
            CadOp::CreateLayer {
                name: "ARQ-PISO".to_string(),
                color: Some(ColorInput::Index(8)),
                line_weight: Some(LineWeightInput::Mm(0.13)),
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::AddRect {
                layer: Some("ARQ-PISO".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                origin: PointInput::P2([0.0, 0.0]),
                width: 6.0,
                height: 4.5,
                rotation_deg: 0.0,
            },
            CadOp::AddWalls {
                segments: vec![
                    WallSegmentInput {
                        start: PointInput::P2([-0.075, -0.075]),
                        end: PointInput::P2([6.075, -0.075]),
                        thickness: None,
                    },
                    WallSegmentInput {
                        start: PointInput::P2([-0.075, 4.575]),
                        end: PointInput::P2([6.075, 4.575]),
                        thickness: None,
                    },
                    WallSegmentInput {
                        start: PointInput::P2([-0.075, -0.075]),
                        end: PointInput::P2([-0.075, 4.575]),
                        thickness: None,
                    },
                    WallSegmentInput {
                        start: PointInput::P2([6.075, -0.075]),
                        end: PointInput::P2([6.075, 4.575]),
                        thickness: None,
                    },
                ],
                openings: vec![
                    OpeningInput {
                        kind: OpeningKind::Door,
                        center: PointInput::P2([1.20, -0.075]),
                        width: 0.90,
                        angle_deg: 0.0,
                        thickness: None,
                        swing_side: 1,
                        hinge_side: -1,
                        draw_threshold: true,
                        door_type: "sliding".to_string(),
                        tag: Some("D1".to_string()),
                        opening_height: Some(2.10),
                        sill_height: None,
                        show_label: true,
                    },
                    OpeningInput {
                        kind: OpeningKind::Window,
                        center: PointInput::P2([3.80, -0.075]),
                        width: 1.50,
                        angle_deg: 0.0,
                        thickness: None,
                        swing_side: 1,
                        hinge_side: -1,
                        draw_threshold: true,
                        door_type: "hinged".to_string(),
                        tag: Some("W1".to_string()),
                        opening_height: Some(1.20),
                        sill_height: Some(0.90),
                        show_label: true,
                    },
                ],
                thickness: 0.15,
                wall_layer: "ARQ-PAREDE".to_string(),
                hatch_layer: "ARQ-ALVENARIA-HACH".to_string(),
                esquadria_layer: "ARQ-ESQUADRIA".to_string(),
                soleira_layer: "ARQ-SOLEIRA".to_string(),
                wall_style: "solid".to_string(),
                hatch_pattern: "SOLID".to_string(),
                hatch_scale: 1.0,
                hatch_angle_deg: 0.0,
                locale: None,
                space: None,
            },
            CadOp::AddColumn {
                center: PointInput::P2([-0.075, 4.575]),
                width: 0.25,
                depth: 0.25,
                angle_deg: 0.0,
                shape: "rect".to_string(),
                layer: "ARQ-PILAR".to_string(),
                hatch_layer: "ARQ-ESTRUTURA-HACH".to_string(),
                space: None,
            },
            CadOp::AddFurniture {
                item: "sofa_3".to_string(),
                position: PointInput::P2([2.20, 2.80]),
                angle_deg: 0.0,
                facing: None,
                against_wall: None,
                anchor: None,
                width: None,
                depth: None,
                flip_x: false,
                label: None,
                layer: None,
                space: None,
            },
            CadOp::AddFurniture {
                item: "toilet".to_string(),
                position: PointInput::P2([5.20, 3.80]),
                angle_deg: 0.0,
                facing: None,
                against_wall: None,
                anchor: None,
                width: None,
                depth: None,
                flip_x: false,
                label: None,
                layer: None,
                space: None,
            },
            CadOp::AddSectionLine {
                start: PointInput::P2([-0.60, 2.25]),
                end: PointInput::P2([6.60, 2.25]),
                label: "A".to_string(),
                arrow_side: 1,
                marker_scale: 1.0,
                layer: "ARQ-CORTE".to_string(),
                space: None,
            },
            CadOp::AddProjection {
                points: vec![
                    PointInput::P2([-0.50, -0.50]),
                    PointInput::P2([6.50, -0.50]),
                    PointInput::P2([6.50, 5.00]),
                    PointInput::P2([-0.50, 5.00]),
                ],
                closed: true,
                label: Some("EAVE PROJECTION".to_string()),
                label_position: Some(PointInput::P2([3.0, 4.78])),
                text_height: 0.11,
                layer: "ARQ-PROJECAO".to_string(),
                space: None,
            },
            CadOp::AddStair {
                start: PointInput::P2([0.30, 3.40]),
                width: 1.0,
                tread_depth: 0.28,
                num_steps: 6,
                angle_deg: 0.0,
                break_step: Some(4),
                up_label: None,
                layer: "ARQ-ESCADA".to_string(),
                space: None,
            },
            CadOp::AddAreaLabel {
                target_handle: None,
                target_layer: Some("ARQ-PISO".to_string()),
                points: None,
                exclude_layers: vec![],
                exclude_handles: vec![],
                prefix: Some("STUDIO".to_string()),
                unit: Some("m".to_string()),
                decimals: Some(2),
                include_perimeter: false,
                position: Some(PointInput::P2([3.0, 1.4])),
                layer: Some("ARQ-TEXTO".to_string()),
                color: None,
                space: None,
                height: 0.24,
                rotation_deg: 0.0,
                attachment: Some("middle_center".to_string()),
                background_mask: true,
                text_frame: false,
                locale: None,
                avoid_furniture: true,
            },
            CadOp::AddDimension {
                layer: Some("ARQ-COTA".to_string()),
                color: None,
                space: None,
                start: PointInput::P2([0.0, 0.0]),
                end: PointInput::P2([6.0, 0.0]),
                offset: -0.9,
                kind: cadx::cad::ops::DimKind::Horizontal,
                text_override: None,
            },
            CadOp::AddViewTitle {
                position: PointInput::P2([0.0, -1.75]),
                title: "FLOOR PLAN".to_string(),
                scale_label: "SCALE 1:50".to_string(),
                number: "01".to_string(),
                subtitle: Some("LEVEL +0.00 m".to_string()),
                show_circle: false,
                layer: "ARQ-TEXTO".to_string(),
                height: 0.26,
                space: None,
            },
            CadOp::ConfigureLayout {
                layout_name: Some("Sheet A2".to_string()),
                paper: Some("A2".to_string()),
                orientation: Some("landscape".to_string()),
                margin_left_mm: Some(25.0),
                margin_top_mm: Some(10.0),
                margin_right_mm: Some(10.0),
                margin_bottom_mm: Some(10.0),
                scale: Some("1:50".to_string()),
                project: Some("Toronto Loft Renovation".to_string()),
                title: Some("Architectural Floor Plan".to_string()),
                author: Some("Jane Architect, OAA".to_string()),
                sheet: Some("A101".to_string()),
                date: Some("2026-12-10".to_string()),
                client: Some("Maple Holdings".to_string()),
                address: Some("100 Queen St W".to_string()),
                registration: Some("OAA 12345".to_string()),
                discipline: Some("ARC".to_string()),
                phase: Some("ISSUED FOR PERMIT".to_string()),
                revision: Some("R01".to_string()),
                office: Some("STUDIO".to_string()),
                area_table_layers: vec!["ARQ-PISO".to_string()],
                area_table_title: None,
                sheet_template: "compact".to_string(),
                locale: Some("en-CA".to_string()),
                include_legend_box: true,
                notes: vec!["All dimensions in metric; verify opening sizes on site.".to_string()],
                revisions: vec![RevisionEntry {
                    rev: "R01".to_string(),
                    date: "2026-12-10".to_string(),
                    description: "Permit submission".to_string(),
                }],
                draw_frame: true,
                draw_title_block: true,
                create_viewport: true,
            },
        ],
    })
    .unwrap();

    let svg_prev = preview::run(&preview::PreviewRequest {
        path: dxf_path.clone(),
        output: None,
        format: Some(PreviewFormat::Svg),
        overwrite: false,
        inline_svg: true,
        space: SpaceSelector::parse("layout:Sheet A2").unwrap(),
        filter: EntityFilter::default(),
        region: None,
        width: 1400,
        height: 990,
        background: "#ffffff".to_string(),
        show_grid: false,
        show_labels: true,
        include_hidden: false,
        monochrome: false,
        style: Some("architectural".to_string()),
        ctb: None,
        locale: Some("en-CA".to_string()),
        strict: false,
    })
    .unwrap();
    let svg = svg_prev.svg.unwrap();
    assert!(svg.contains("STUDIO"));
    assert!(svg.contains("27.00 m²"));
    assert!(svg.contains("AREA SCHEDULE"));
    assert!(svg.contains("GENERAL NOTES"));
    assert!(svg.contains("LEGEND"));
    assert!(svg.contains("900 x 2100"));
    assert!(svg.contains("1500 x 1200 / 900"));
    assert!(svg.contains("#cfd4da"));

    let generated_doc = DxfReader::from_file(&dxf_path).unwrap().read().unwrap();
    let furniture_curved_or_poly = generated_doc
        .model_space_entities()
        .filter(|e| {
            e.common().layer == "ARQ-MOBILIARIO"
                && matches!(
                    e,
                    acadrust::EntityType::Arc(_)
                        | acadrust::EntityType::LwPolyline(_)
                        | acadrust::EntityType::Circle(_)
                )
        })
        .count();
    assert!(
        furniture_curved_or_poly >= 3,
        "expected detailed embedded DXF curves/polylines in ARQ-MOBILIARIO, got {furniture_curved_or_poly}"
    );

    let plotted = plot::run(&plot::PlotRequest {
        path: dxf_path.clone(),
        output: pdf_path.clone(),
        png_output: Some(png_path.clone()),
        paper: "auto".to_string(),
        orientation: "auto".to_string(),
        margin_mm: None,
        margins_mm: None,
        space: SpaceSelector::parse("layout:Sheet A2").unwrap(),
        filter: EntityFilter::default(),
        region: None,
        show_frame: false,
        show_labels: true,
        show_legend: false,
        layer_descriptions: BTreeMap::new(),
        include_hidden: false,
        monochrome: false,
        style: Some("architectural".to_string()),
        ctb: None,
        all_layouts: false,
        locale: Some("en-CA".to_string()),
        title: None,
        overwrite: true,
        strict: false,
        inline_png: false,
        preview_width: 1400,
        preview_height: 990,
    })
    .unwrap();
    assert_eq!(plotted.paper, "A2");
    assert!(plotted.margin_ok);
    assert!(png_path.exists());

    let ver = verify::run(&verify::VerifyRequest {
        path: dxf_path,
        space: SpaceSelector::All,
        paper: "auto".to_string(),
        orientation: "auto".to_string(),
        margin_mm: None,
        margins_mm: None,
        pdf_path: Some(pdf_path),
        gap_tolerance: 5.0,
        include_audit: true,
        strict: false,
    })
    .unwrap();
    assert!(ver.passed, "failed checks: {:?}", ver.failed_checks);
}

#[test]
fn cad_control_codes_expanded_in_query_preview_and_plot() {
    let dir = tempdir().unwrap();
    let dxf_path = dir.path().join("codes.dxf");
    generate::run(&generate::GenerateRequest {
        output: dxf_path.clone(),
        version: Some("R2013".to_string()),
        units: Some("m".to_string()),
        binary_dxf: false,
        overwrite: true,
        require_layers: true,
        ops: vec![
            CadOp::CreateLayer {
                name: "TEXTO".to_string(),
                color: Some(ColorInput::Name("white".to_string())),
                line_weight: None,
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::AddText {
                layer: Some("TEXTO".to_string()),
                color: None,
                space: None,
                position: PointInput::P2([1.0, 2.0]),
                value: "%%c150mm 45%%d %%p0.5".to_string(),
                height: 0.4,
                rotation_deg: 0.0,
            },
        ],
    })
    .unwrap();

    let q = query::run(&query::QueryRequest {
        path: dxf_path.clone(),
        space: SpaceSelector::Model,
        filter: EntityFilter::default(),
        expand_blocks: false,
        include_geometry: false,
        target_unit: None,
        limit: 20,
        strict: false,
    })
    .unwrap();
    assert_eq!(
        q.items[0].text.as_deref(),
        Some("Ø150mm 45° ±0.5")
    );

    let prev = preview::run(&preview::PreviewRequest {
        path: dxf_path.clone(),
        output: None,
        format: Some(PreviewFormat::Svg),
        overwrite: false,
        inline_svg: true,
        space: SpaceSelector::Model,
        filter: EntityFilter::default(),
        region: None,
        width: 800,
        height: 600,
        background: "#ffffff".to_string(),
        show_grid: false,
        show_labels: true,
        include_hidden: false,
        monochrome: false,
        style: None,
        ctb: None,
        locale: None,
        strict: false,
    })
    .unwrap();
    assert!(prev.svg.unwrap().contains("Ø150mm 45° ±0.5"));

    let pdf_path = dir.path().join("codes.pdf");
    let plotted = plot::run(&plot::PlotRequest {
        path: dxf_path,
        output: pdf_path.clone(),
        png_output: None,
        paper: "A4".to_string(),
        orientation: "landscape".to_string(),
        margin_mm: Some(15.0),
        margins_mm: None,
        space: SpaceSelector::Model,
        filter: EntityFilter::default(),
        region: None,
        show_frame: false,
        show_labels: true,
        show_legend: false,
        layer_descriptions: BTreeMap::new(),
        include_hidden: false,
        monochrome: false,
        style: None,
        ctb: None,
        all_layouts: false,
        locale: None,
        title: None,
        overwrite: true,
        strict: false,
        inline_png: false,
        preview_width: 800,
        preview_height: 600,
    })
    .unwrap();
    assert!(plotted.bytes_written > 200);
    assert!(pdf_path.exists());
}

#[test]
fn ctb_presets_and_compressed_pia_file_in_plot_and_preview() {
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    let dir = tempdir().unwrap();
    let dxf_path = dir.path().join("ctb_test.dxf");
    generate::run(&generate::GenerateRequest {
        output: dxf_path.clone(),
        version: Some("R2013".to_string()),
        units: Some("m".to_string()),
        binary_dxf: false,
        overwrite: true,
        require_layers: true,
        ops: vec![
            CadOp::CreateLayer {
                name: "VERMELHO".to_string(),
                color: Some(ColorInput::Index(1)),
                line_weight: None,
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::AddLine {
                layer: Some("VERMELHO".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                start: PointInput::P2([0.0, 0.0]),
                end: PointInput::P2([10.0, 0.0]),
            },
        ],
    })
    .unwrap();

    // Create a compressed PIA .ctb mapping ACI 1 to custom hex #123456
    let pia_text = format!(
        "description=\"Custom\"\naci_table_available=TRUE\ncustom_lineweight_table{{\n 0=0.00\n 1=0.50\n}}\naci_table{{\n 0=\"Color_1\"\n}}\nplot_style{{\n 0{{\n  name=\"Color_1\"\n  color={}\n  screening=100\n  lineweight=1\n }}\n}}\n",
        0xC212_3456u32 as i32
    );
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(pia_text.as_bytes()).unwrap();
    let mut pia_bytes = b"PIAFILEVERSION_2.0,CTBVER1,compress\r\npmzlibcodec\x00\x00".to_vec();
    pia_bytes.extend_from_slice(&enc.finish().unwrap());
    let ctb_path = dir.path().join("office.ctb");
    fs::write(&ctb_path, pia_bytes).unwrap();

    let prev = preview::run(&preview::PreviewRequest {
        path: dxf_path.clone(),
        output: None,
        format: Some(PreviewFormat::Svg),
        overwrite: false,
        inline_svg: true,
        space: SpaceSelector::Model,
        filter: EntityFilter::default(),
        region: None,
        width: 800,
        height: 600,
        background: "#ffffff".to_string(),
        show_grid: false,
        show_labels: true,
        include_hidden: false,
        monochrome: false,
        style: None,
        ctb: Some(ctb_path.display().to_string()),
        locale: None,
        strict: false,
    })
    .unwrap();
    let svg = prev.svg.unwrap();
    assert!(svg.contains("#123456"), "expected custom CTB color #123456 in SVG: {svg}");

    let pdf_out = dir.path().join("ctb_mono.pdf");
    let plotted = plot::run(&plot::PlotRequest {
        path: dxf_path,
        output: pdf_out,
        png_output: None,
        paper: "A4".to_string(),
        orientation: "landscape".to_string(),
        margin_mm: Some(15.0),
        margins_mm: None,
        space: SpaceSelector::Model,
        filter: EntityFilter::default(),
        region: None,
        show_frame: true,
        show_labels: true,
        show_legend: true,
        layer_descriptions: BTreeMap::new(),
        include_hidden: false,
        monochrome: false,
        style: None,
        ctb: Some("monochrome".to_string()),
        all_layouts: false,
        locale: None,
        title: None,
        overwrite: true,
        strict: false,
        inline_png: false,
        preview_width: 800,
        preview_height: 600,
    })
    .unwrap();
    assert_eq!(plotted.legend[0].color_hex, "#000000");
}

#[test]
fn viewport_off_frozen_layers_polygonal_clip_and_twist_angle() {
    use acadrust::entities::{LwPolyline, LwVertex, Text, Viewport, ViewportStatusFlags};
    use acadrust::objects::ObjectType;
    use acadrust::tables::Layer;
    use acadrust::types::{Color, Vector3};
    use acadrust::EntityType;

    let dir = tempdir().unwrap();
    let dxf_path = dir.path().join("vp_fidelity.dxf");

    let mut doc = CadDocument::new();
    doc.version = acadrust::DxfVersion::AC1027;
    let mut layer_keep = Layer::new("KEEP");
    layer_keep.color = Color::Index(3);
    doc.layers.add(layer_keep).ok();
    let mut layer_freeze = Layer::new("FREEZE_ME");
    layer_freeze.color = Color::Index(1);
    doc.layers.add(layer_freeze).ok();
    let mut layer_vp = Layer::new("VIEWPORTS");
    layer_vp.color = Color::Index(7);
    doc.layers.add(layer_vp).ok();
    doc.assign_table_entry_handles();

    let freeze_handle = doc.layers.get("FREEZE_ME").unwrap().handle;

    let mut t_keep = Text::with_value("KEEP_TXT", Vector3::new(10.0, 10.0, 0.0));
    t_keep.height = 2.0;
    t_keep.common.layer = "KEEP".to_string();
    doc.add_entity(EntityType::Text(t_keep)).unwrap();

    let mut t_freeze = Text::with_value("FROZEN_TXT", Vector3::new(12.0, 12.0, 0.0));
    t_freeze.height = 2.0;
    t_freeze.common.layer = "FREEZE_ME".to_string();
    doc.add_entity(EntityType::Text(t_freeze)).unwrap();

    let mut t_off = Text::with_value("OFF_TXT", Vector3::new(50.0, 50.0, 0.0));
    t_off.height = 2.0;
    t_off.common.layer = "KEEP".to_string();
    doc.add_entity(EntityType::Text(t_off)).unwrap();

    // Non-rectangular polygonal boundary in Paper Space
    let mut clip_poly = LwPolyline::new();
    clip_poly.common.layer = "VIEWPORTS".to_string();
    clip_poly.is_closed = true;
    clip_poly.vertices = vec![
        LwVertex::from_coords(10.0, 10.0),
        LwVertex::from_coords(180.0, 10.0),
        LwVertex::from_coords(180.0, 140.0),
        LwVertex::from_coords(90.0, 170.0),
        LwVertex::from_coords(10.0, 140.0),
    ];
    let clip_h = doc
        .add_paper_space_entity(EntityType::LwPolyline(clip_poly))
        .unwrap();

    let mut vp_on = Viewport::new();
    vp_on.common.layer = "VIEWPORTS".to_string();
    vp_on.id = 2;
    vp_on.center = Vector3::new(95.0, 90.0, 0.0);
    vp_on.width = 170.0;
    vp_on.height = 160.0;
    vp_on.view_center = Vector3::new(10.0, 10.0, 0.0);
    vp_on.view_height = 40.0;
    vp_on.twist_angle = 0.25;
    vp_on.frozen_layers = vec![freeze_handle];
    vp_on.status = ViewportStatusFlags::default_on();
    vp_on.status.non_rectangular_clipping = true;
    vp_on.clip_boundary_handle = clip_h;
    doc.add_paper_space_entity(EntityType::Viewport(Box::new(vp_on)))
        .unwrap();

    // Turned-off viewport looking at (50,50)
    let mut vp_off = Viewport::new();
    vp_off.common.layer = "VIEWPORTS".to_string();
    vp_off.id = 3;
    vp_off.center = Vector3::new(220.0, 90.0, 0.0);
    vp_off.width = 50.0;
    vp_off.height = 50.0;
    vp_off.view_center = Vector3::new(50.0, 50.0, 0.0);
    vp_off.view_height = 10.0;
    vp_off.status.is_on = false;
    vp_off.status.is_off = true;
    doc.add_paper_space_entity(EntityType::Viewport(Box::new(vp_off)))
        .unwrap();

    if !doc
        .objects
        .values()
        .any(|o| matches!(o, ObjectType::Layout(l) if !l.name.eq_ignore_ascii_case("Model")))
    {
        doc.add_layout("Layout1").ok();
    }

    DxfWriter::new(&doc)
        .with_version(doc.version)
        .write_to_file(&dxf_path)
        .unwrap();

    let prev = preview::run(&preview::PreviewRequest {
        path: dxf_path.clone(),
        output: None,
        format: Some(PreviewFormat::Svg),
        overwrite: false,
        inline_svg: true,
        space: SpaceSelector::Paper,
        filter: EntityFilter::default(),
        region: None,
        width: 800,
        height: 600,
        background: "#ffffff".to_string(),
        show_grid: false,
        show_labels: true,
        include_hidden: false,
        monochrome: false,
        style: None,
        ctb: None,
        locale: None,
        strict: false,
    })
    .unwrap();
    let svg = prev.svg.unwrap();
    assert_eq!(svg.matches("<clipPath").count(), 1, "only active viewport should emit clipPath");
    assert!(svg.contains("KEEP_TXT"), "KEEP_TXT should render");
    assert!(!svg.contains("FROZEN_TXT"), "FROZEN_TXT must be filtered by vp frozen_layers");
    assert!(
        svg.contains(r#"<clipPath id="vp-clip-1"><polygon points="#),
        "polygonal clip boundary expected"
    );

    let pdf_vp = dir.path().join("vp_fidelity.pdf");
    let plotted_vp = plot::run(&plot::PlotRequest {
        path: dxf_path,
        output: pdf_vp.clone(),
        png_output: None,
        paper: "A4".to_string(),
        orientation: "landscape".to_string(),
        margin_mm: Some(15.0),
        margins_mm: None,
        space: SpaceSelector::Paper,
        filter: EntityFilter::default(),
        region: None,
        show_frame: true,
        show_labels: true,
        show_legend: false,
        layer_descriptions: BTreeMap::new(),
        include_hidden: false,
        monochrome: false,
        style: None,
        ctb: None,
        all_layouts: false,
        locale: None,
        title: None,
        overwrite: true,
        strict: false,
        inline_png: false,
        preview_width: 800,
        preview_height: 600,
    })
    .unwrap();
    assert!(plotted_vp.entities_rendered >= 1);
    assert!(pdf_vp.exists());

    // Dedicated DXF with only an off viewport -> model entities must not render
    let off_dxf = dir.path().join("vp_off_only.dxf");
    let mut doc_off = CadDocument::new();
    doc_off.version = acadrust::DxfVersion::AC1027;
    let mut t_only = Text::with_value("KEEP_TXT", Vector3::new(10.0, 10.0, 0.0));
    t_only.height = 2.0;
    doc_off.add_entity(EntityType::Text(t_only)).unwrap();
    let mut vp_only_off = Viewport::new();
    vp_only_off.id = 2;
    vp_only_off.center = Vector3::new(50.0, 50.0, 0.0);
    vp_only_off.width = 80.0;
    vp_only_off.height = 80.0;
    vp_only_off.view_center = Vector3::new(10.0, 10.0, 0.0);
    vp_only_off.view_height = 20.0;
    vp_only_off.status.is_on = false;
    vp_only_off.status.is_off = true;
    doc_off
        .add_paper_space_entity(EntityType::Viewport(Box::new(vp_only_off)))
        .unwrap();
    doc_off.add_layout("Layout1").ok();
    DxfWriter::new(&doc_off)
        .with_version(doc_off.version)
        .write_to_file(&off_dxf)
        .unwrap();
    let prev_off = preview::run(&preview::PreviewRequest {
        path: off_dxf,
        output: None,
        format: Some(PreviewFormat::Svg),
        overwrite: false,
        inline_svg: true,
        space: SpaceSelector::Paper,
        filter: EntityFilter::default(),
        region: None,
        width: 800,
        height: 600,
        background: "#ffffff".to_string(),
        show_grid: false,
        show_labels: true,
        include_hidden: false,
        monochrome: false,
        style: None,
        ctb: None,
        locale: None,
        strict: false,
    })
    .unwrap();
    assert!(!prev_off.svg.unwrap().contains("KEEP_TXT"));
}

#[test]
fn wipeout_and_explicit_hatch_pattern_lines_render_in_pdf_and_svg() {
    use acadrust::entities::{
        BoundaryEdge, BoundaryPath, Hatch, HatchPattern, HatchPatternLine, HatchPatternType,
        PolylineEdge, Wipeout,
    };
    use acadrust::tables::Layer;
    use acadrust::types::{Color, Vector2, Vector3};
    use acadrust::EntityType;

    let dir = tempdir().unwrap();
    let dxf_path = dir.path().join("wipeout_hatch.dxf");

    let mut doc = CadDocument::new();
    doc.version = acadrust::DxfVersion::AC1027;
    let mut layer = Layer::new("DETALHE");
    layer.color = Color::Index(5);
    doc.layers.add(layer).ok();
    doc.assign_table_entry_handles();

    let mut wipe = Wipeout::rectangular(Vector3::new(1.0, 1.0, 0.0), 4.0, 4.0);
    wipe.common.layer = "DETALHE".to_string();
    doc.add_entity(EntityType::Wipeout(wipe)).unwrap();

    let mut hatch = Hatch::new();
    hatch.common.layer = "DETALHE".to_string();
    hatch.is_solid = false;
    hatch.is_double = true;
    hatch.pattern_type = HatchPatternType::Predefined;
    let mut pat = HatchPattern::new("CUSTOM_DASH");
    pat.add_line(HatchPatternLine {
        angle: 0.0,
        base_point: Vector2::new(0.0, 0.0),
        offset: Vector2::new(0.0, 1.0),
        dash_lengths: vec![1.5, -0.5],
    });
    hatch.pattern = pat;
    let mut bp = BoundaryPath::new();
    bp.add_edge(BoundaryEdge::Polyline(PolylineEdge {
        vertices: vec![
            Vector3::new(0.0, 0.0, 0.0),
            Vector3::new(10.0, 0.0, 0.0),
            Vector3::new(10.0, 10.0, 0.0),
            Vector3::new(0.0, 10.0, 0.0),
        ],
        is_closed: true,
    }));
    hatch.add_path(bp);
    doc.add_entity(EntityType::Hatch(Box::new(hatch))).unwrap();

    DxfWriter::new(&doc)
        .with_version(doc.version)
        .write_to_file(&dxf_path)
        .unwrap();

    let prev = preview::run(&preview::PreviewRequest {
        path: dxf_path.clone(),
        output: None,
        format: Some(PreviewFormat::Svg),
        overwrite: false,
        inline_svg: true,
        space: SpaceSelector::Model,
        filter: EntityFilter::default(),
        region: None,
        width: 800,
        height: 600,
        background: "#ffffff".to_string(),
        show_grid: false,
        show_labels: true,
        include_hidden: false,
        monochrome: false,
        style: None,
        ctb: None,
        locale: None,
        strict: false,
    })
    .unwrap();
    let svg = prev.svg.unwrap();
    assert!(svg.contains(r##"fill="#ffffff""##), "wipeout mask polygon missing in SVG");
    assert!(svg.contains("<path d=\"M"), "hatch pattern lines missing in SVG");
    assert!(
        svg.matches(" L").count() >= 20,
        "expected dashed hatch pattern segments in SVG, got:\n{svg}"
    );

    let pdf_path = dir.path().join("wipeout_hatch.pdf");
    let plotted = plot::run(&plot::PlotRequest {
        path: dxf_path,
        output: pdf_path.clone(),
        png_output: None,
        paper: "A4".to_string(),
        orientation: "landscape".to_string(),
        margin_mm: Some(15.0),
        margins_mm: None,
        space: SpaceSelector::Model,
        filter: EntityFilter::default(),
        region: None,
        show_frame: true,
        show_labels: true,
        show_legend: false,
        layer_descriptions: BTreeMap::new(),
        include_hidden: false,
        monochrome: false,
        style: None,
        ctb: None,
        all_layouts: false,
        locale: None,
        title: None,
        overwrite: true,
        strict: false,
        inline_png: false,
        preview_width: 800,
        preview_height: 600,
    })
    .unwrap();
    assert!(plotted.entities_rendered >= 2);
    assert!(pdf_path.exists());
}

#[test]
fn plot_all_layouts_generates_multipage_pdf() {
    let dir = tempdir().unwrap();
    let dxf_path = dir.path().join("multipage.dxf");
    generate::run(&generate::GenerateRequest {
        output: dxf_path.clone(),
        version: Some("R2013".to_string()),
        units: Some("m".to_string()),
        binary_dxf: false,
        overwrite: true,
        require_layers: true,
        ops: vec![
            CadOp::CreateLayer {
                name: "PAREDES".to_string(),
                color: Some(ColorInput::Name("white".to_string())),
                line_weight: None,
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::AddRect {
                layer: Some("PAREDES".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                origin: PointInput::P2([0.0, 0.0]),
                width: 12.0,
                height: 8.0,
                rotation_deg: 0.0,
            },
            serde_json::from_value(json!({
                "op": "configure_layout",
                "layout_name": "Prancha 01",
                "paper": "A3",
                "orientation": "landscape",
                "scale": "1:50",
                "project": "Edificio Teste",
                "title": "Planta 01",
                "sheet": "01/02"
            })).unwrap(),
            serde_json::from_value(json!({
                "op": "configure_layout",
                "layout_name": "Prancha 02",
                "paper": "A4",
                "orientation": "portrait",
                "scale": "1:100",
                "project": "Edificio Teste",
                "title": "Planta 02",
                "sheet": "02/02"
            })).unwrap(),
        ],
    })
    .unwrap();

    let pdf_path = dir.path().join("all_sheets.pdf");
    let plotted = plot::run(&plot::PlotRequest {
        path: dxf_path,
        output: pdf_path.clone(),
        png_output: None,
        paper: "auto".to_string(),
        orientation: "auto".to_string(),
        margin_mm: None,
        margins_mm: None,
        space: SpaceSelector::Model,
        filter: EntityFilter::default(),
        region: None,
        show_frame: true,
        show_labels: true,
        show_legend: false,
        layer_descriptions: BTreeMap::new(),
        include_hidden: false,
        monochrome: false,
        style: None,
        ctb: None,
        all_layouts: true,
        locale: None,
        title: None,
        overwrite: true,
        strict: false,
        inline_png: false,
        preview_width: 800,
        preview_height: 600,
    })
    .unwrap();

    assert_eq!(plotted.pages_count, 2);
    assert_eq!(plotted.pages.len(), 2);
    let pdf_raw = fs::read(&pdf_path).unwrap();
    let pdf_str = String::from_utf8_lossy(&pdf_raw);
    assert!(pdf_str.contains("/Count 2"), "expected multi-page PDF /Count 2");
}

#[test]
fn geojson_export_and_convert_produce_valid_rfc7946() {
    let dir = tempdir().unwrap();
    let dxf_path = dir.path().join("parcel_geo.dxf");
    generate::run(&generate::GenerateRequest {
        output: dxf_path.clone(),
        version: Some("R2013".to_string()),
        units: Some("m".to_string()),
        binary_dxf: false,
        overwrite: true,
        require_layers: true,
        ops: vec![
            CadOp::CreateLayer {
                name: "LOTES".to_string(),
                color: Some(ColorInput::Name("green".to_string())),
                line_weight: None,
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::CreateLayer {
                name: "HACHURA".to_string(),
                color: Some(ColorInput::Name("cyan".to_string())),
                line_weight: None,
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::CreateLayer {
                name: "TEXTO".to_string(),
                color: Some(ColorInput::Name("white".to_string())),
                line_weight: None,
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::AddPolyline {
                layer: Some("LOTES".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                points: vec![
                    PolyPointInput::P2([0.0, 0.0]),
                    PolyPointInput::P2([20.0, 0.0]),
                    PolyPointInput::P2([20.0, 10.0]),
                    PolyPointInput::P2([0.0, 10.0]),
                ],
                closed: true,
            },
            CadOp::AddHatch {
                layer: Some("HACHURA".to_string()),
                color: None,
                transparency: None,
                space: None,
                points: vec![
                    PolyPointInput::P2([1.0, 1.0]),
                    PolyPointInput::P2([9.0, 1.0]),
                    PolyPointInput::P2([9.0, 9.0]),
                    PolyPointInput::P2([1.0, 9.0]),
                ],
                holes: vec![vec![
                    PolyPointInput::P2([3.0, 3.0]),
                    PolyPointInput::P2([6.0, 3.0]),
                    PolyPointInput::P2([6.0, 6.0]),
                    PolyPointInput::P2([3.0, 6.0]),
                ]],
                pattern: Some("SOLID".to_string()),
                scale: 1.0,
                angle_deg: 0.0,
            },
            CadOp::AddText {
                layer: Some("TEXTO".to_string()),
                color: None,
                space: None,
                position: PointInput::P2([10.0, 5.0]),
                value: "LOTE 01 %%c100".to_string(),
                height: 0.5,
                rotation_deg: 0.0,
            },
        ],
    })
    .unwrap();

    let geo_out = dir.path().join("out.geojson");
    let resp = geojson::run(&geojson::GeoJsonRequest {
        path: dxf_path.clone(),
        output: Some(geo_out.clone()),
        overwrite: false,
        inline: true,
        space: SpaceSelector::Model,
        filter: EntityFilter::default(),
        region: None,
        include_hidden: false,
        expand_blocks: true,
        include_text: true,
        curve_segments: 32,
        strict: false,
    })
    .unwrap();

    assert_eq!(resp.feature_count, 3);
    assert!(geo_out.exists());
    let fc = resp.geojson.unwrap();
    assert_eq!(fc["type"], "FeatureCollection");
    assert_eq!(fc["bbox"], json!([0.0, 0.0, 20.0, 10.0]));
    let features = fc["features"].as_array().unwrap();
    let hatch_feat = features
        .iter()
        .find(|f| f["properties"]["entity_type"] == "HATCH")
        .unwrap();
    assert_eq!(hatch_feat["geometry"]["type"], "Polygon");
    assert_eq!(
        hatch_feat["geometry"]["coordinates"].as_array().unwrap().len(),
        2,
        "hatch Polygon should include outer ring + 1 hole"
    );
    let txt_feat = features
        .iter()
        .find(|f| f["properties"]["entity_type"] == "TEXT")
        .unwrap();
    assert_eq!(txt_feat["properties"]["text"], "LOTE 01 Ø100");

    let conv_out = dir.path().join("conv.geojson");
    let conv = convert::run(&convert::ConvertRequest {
        input: dxf_path,
        output: conv_out.clone(),
        version: None,
        binary_dxf: false,
        overwrite: false,
        strict: false,
        recover: false,
    })
    .unwrap();
    assert_eq!(conv.target_format, "geojson");
    assert_eq!(conv.target_version, "RFC7946");
    assert_eq!(conv.entities, 3);
    assert!(conv_out.exists());
}

#[test]
fn lint_fix_repairs_polylines_duplicates_zero_length_and_purges() {
    let dir = tempdir().unwrap();
    let bad_dxf = dir.path().join("broken.dxf");
    let fixed_dxf = dir.path().join("fixed.dxf");

    generate::run(&generate::GenerateRequest {
        output: bad_dxf.clone(),
        version: Some("R2013".to_string()),
        units: Some("m".to_string()),
        binary_dxf: false,
        overwrite: true,
        require_layers: false,
        ops: vec![
            CadOp::CreateLayer {
                name: "PAREDES".to_string(),
                color: Some(ColorInput::Name("white".to_string())),
                line_weight: None,
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::CreateLayer {
                name: "UNUSED_LAYER".to_string(),
                color: Some(ColorInput::Name("red".to_string())),
                line_weight: None,
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::AddPolyline {
                layer: Some("PAREDES".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                points: vec![
                    PolyPointInput::P2([0.0, 0.0]),
                    PolyPointInput::P2([10.0, 0.0]),
                    PolyPointInput::P2([10.0, 10.0]),
                    PolyPointInput::P2([0.0, 0.05]),
                ],
                closed: false,
            },
            CadOp::AddLine {
                layer: Some("PAREDES".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                start: PointInput::P2([20.0, 0.0]),
                end: PointInput::P2([30.0, 0.0]),
            },
            CadOp::AddLine {
                layer: Some("PAREDES".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                start: PointInput::P2([30.0, 0.0]),
                end: PointInput::P2([20.0, 0.0]),
            },
            CadOp::AddLine {
                layer: Some("PAREDES".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                start: PointInput::P2([40.0, 40.0]),
                end: PointInput::P2([40.0, 40.0]),
            },
        ],
    })
    .unwrap();

    let res = lint::run(&lint::LintRequest {
        path: bad_dxf.clone(),
        space: SpaceSelector::Model,
        gap_tolerance: 5.0,
        dup_tolerance: 1e-3,
        max_samples: 20,
        include_audit: false,
        strict: false,
        fix: true,
        output: Some(fixed_dxf.clone()),
        overwrite: false,
        fix_purge: true,
    })
    .unwrap();

    let rep = res.repair.expect("repair summary expected");
    assert_eq!(rep.closed_polylines, 1);
    assert_eq!(rep.removed_zero_length, 1);
    assert_eq!(rep.removed_duplicate_lines, 1);
    assert!(rep.purged_layers >= 1);
    assert!(rep.issues_after < rep.issues_before);
    assert!(res.clean);
    assert!(fixed_dxf.exists());

    let orig_lint = lint::run(&lint::LintRequest {
        path: bad_dxf,
        space: SpaceSelector::Model,
        gap_tolerance: 5.0,
        dup_tolerance: 1e-3,
        max_samples: 20,
        include_audit: false,
        strict: false,
        fix: false,
        output: None,
        overwrite: false,
        fix_purge: true,
    })
    .unwrap();
    assert!(!orig_lint.clean);
}

#[test]
fn furniture_facing_and_flush_corner_anchor() {
    let dir = tempfile::tempdir().unwrap();
    let dxf = dir.path().join("furniture_anchors.dxf");

    generate::run(&generate::GenerateRequest {
        output: dxf.clone(),
        units: Some("m".to_string()),
        version: Some("R2018".to_string()),
        binary_dxf: false,
        overwrite: true,
        require_layers: true,
        ops: vec![
            CadOp::AddFurniture {
                item: "sofa_3".to_string(),
                position: PointInput::P2([3.0, 0.075]),
                angle_deg: 0.0,
                facing: None,
                against_wall: Some("south".to_string()),
                anchor: Some("bottom_center".to_string()),
                width: None,
                depth: None,
                flip_x: false,
                label: None,
                layer: Some("ARQ-SOFA".to_string()),
                space: None,
            },
            CadOp::AddFurniture {
                item: "wardrobe".to_string(),
                position: PointInput::P2([0.075, 4.00]),
                angle_deg: 0.0,
                facing: None,
                against_wall: Some("west".to_string()),
                anchor: Some("top_left".to_string()),
                width: Some(1.80),
                depth: Some(0.60),
                flip_x: false,
                label: None,
                layer: Some("ARQ-ARMARIO".to_string()),
                space: None,
            },
            CadOp::AddFurniture {
                item: "bed_double".to_string(),
                position: PointInput::P2([4.0, 4.0]),
                angle_deg: 0.0,
                facing: None,
                against_wall: Some("north".to_string()),
                anchor: Some("top_right".to_string()),
                width: None,
                depth: None,
                flip_x: false,
                label: None,
                layer: Some("ARQ-CAMA".to_string()),
                space: None,
            },
        ],
    })
    .unwrap();

    let doc = DxfReader::from_file(&dxf).unwrap().read().unwrap();
    let layer_bbox = |target: &str| {
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for e in doc.model_space_entities() {
            if e.common().layer == target {
                if let Some(b) = cadx::cad::geometry::entity_bounds(&doc, e) {
                    min_x = min_x.min(b.min[0]);
                    min_y = min_y.min(b.min[1]);
                    max_x = max_x.max(b.max[0]);
                    max_y = max_y.max(b.max[1]);
                }
            }
        }
        (min_x, min_y, max_x, max_y)
    };

    let (_, sofa_min_y, _, sofa_max_y) = layer_bbox("ARQ-SOFA");
    assert!(
        (sofa_min_y - 0.075).abs() < 2e-3,
        "sofa_3 should sit flush on south wall y=0.075, got min_y={sofa_min_y}"
    );
    assert!(sofa_max_y > 0.70);

    let (wr_min_x, wr_min_y, wr_max_x, wr_max_y) = layer_bbox("ARQ-ARMARIO");
    assert!((wr_min_x - 0.075).abs() < 1e-4, "wardrobe min_x={wr_min_x}");
    assert!((wr_max_x - 0.675).abs() < 1e-4, "wardrobe max_x={wr_max_x}");
    assert!((wr_min_y - 2.20).abs() < 1e-4, "wardrobe min_y={wr_min_y}");
    assert!((wr_max_y - 4.00).abs() < 1e-4, "wardrobe max_y={wr_max_y}");

    let (_, _, bed_max_x, bed_max_y) = layer_bbox("ARQ-CAMA");
    assert!(
        (bed_max_x - 4.0).abs() < 2e-3 && (bed_max_y - 4.0).abs() < 2e-3,
        "bed_double should sit flush at [4.0, 4.0], got max=({bed_max_x}, {bed_max_y})"
    );
}

#[test]
fn area_label_avoids_furniture_and_lint_catches_overlap() {
    let dir = tempfile::tempdir().unwrap();
    let clean_dxf = dir.path().join("room_clean.dxf");
    let bad_dxf = dir.path().join("room_overlap.dxf");

    let base_ops = vec![
        CadOp::SetLocale {
            locale: "pt-BR".to_string(),
        },
        CadOp::CreateLayer {
            name: "ARQ-PISO".to_string(),
            color: None,
            line_weight: None,
            line_type: None,
            transparency: None,
            frozen: false,
            locked: false,
            off: false,
            plottable: None,
        },
        CadOp::AddPolyline {
            layer: Some("ARQ-PISO".to_string()),
            color: None,
            line_weight: None,
            line_type: None,
            transparency: None,
            space: None,
            points: vec![
                PolyPointInput::P2([0.0, 0.0]),
                PolyPointInput::P2([4.0, 0.0]),
                PolyPointInput::P2([4.0, 3.0]),
                PolyPointInput::P2([0.0, 3.0]),
            ],
            closed: true,
        },
        CadOp::AddFurniture {
            item: "bed_double".to_string(),
            position: PointInput::P2([2.0, 1.5]),
            angle_deg: 0.0,
            facing: Some("south".to_string()),
            against_wall: None,
            anchor: Some("center".to_string()),
            width: None,
            depth: None,
            flip_x: false,
            label: None,
            layer: None,
            space: None,
        },
        CadOp::AddAreaLabel {
            target_handle: None,
            target_layer: Some("ARQ-PISO".to_string()),
            points: None,
            exclude_layers: vec![],
            exclude_handles: vec![],
            prefix: Some("QUARTO".to_string()),
            unit: Some("m".to_string()),
            decimals: Some(2),
            include_perimeter: false,
            position: None,
            layer: Some("ARQ-TEXTO".to_string()),
            color: None,
            space: None,
            height: 0.16,
            rotation_deg: 0.0,
            attachment: Some("middle_center".to_string()),
            background_mask: false,
            text_frame: false,
            locale: None,
            avoid_furniture: true,
        },
    ];

    generate::run(&generate::GenerateRequest {
        output: clean_dxf.clone(),
        units: Some("m".to_string()),
        version: Some("R2018".to_string()),
        binary_dxf: false,
        overwrite: true,
        require_layers: true,
        ops: base_ops.clone(),
    })
    .unwrap();

    let doc = DxfReader::from_file(&clean_dxf).unwrap().read().unwrap();
    let label_ent = doc
        .model_space_entities()
        .find(|e| e.common().layer == "ARQ-TEXTO")
        .expect("area label MText expected");
    let label_txt = cadx::cad::geometry::entity_plain_text(label_ent).unwrap_or_default();
    assert!(
        label_txt.contains("12,00 m²"),
        "furniture must not reduce measured room net area, got '{label_txt}'"
    );

    let clean_lint = lint::run(&lint::LintRequest {
        path: clean_dxf,
        space: SpaceSelector::Model,
        gap_tolerance: 5.0,
        dup_tolerance: 1e-3,
        max_samples: 20,
        include_audit: false,
        strict: false,
        fix: false,
        output: None,
        overwrite: false,
        fix_purge: true,
    })
    .unwrap();
    let tof_clean = clean_lint
        .checks
        .iter()
        .find(|c| c.rule == "text_overlaps_furniture")
        .map(|c| c.count)
        .unwrap_or(0);
    assert_eq!(tof_clean, 0, "auto-placed area label should not overlap furniture");

    let mut bad_ops = base_ops;
    bad_ops.push(CadOp::AddText {
        layer: Some("ARQ-TEXTO".to_string()),
        color: None,
        space: None,
        position: PointInput::P2([1.8, 1.4]),
        value: "TEXTO EM CIMA DA CAMA".to_string(),
        height: 0.20,
        rotation_deg: 0.0,
    });
    generate::run(&generate::GenerateRequest {
        output: bad_dxf.clone(),
        units: Some("m".to_string()),
        version: Some("R2018".to_string()),
        binary_dxf: false,
        overwrite: true,
        require_layers: true,
        ops: bad_ops,
    })
    .unwrap();

    let ver_bad = verify::run(&verify::VerifyRequest {
        path: bad_dxf,
        space: SpaceSelector::All,
        paper: "auto".to_string(),
        orientation: "auto".to_string(),
        margin_mm: None,
        margins_mm: None,
        pdf_path: None,
        gap_tolerance: 5.0,
        include_audit: false,
        strict: false,
    })
    .unwrap();
    assert!(!ver_bad.passed);
    assert!(ver_bad.failed_checks.contains(&"text_overlaps_furniture"));
}

#[test]
fn non_plottable_area_helper_layer_measured_but_not_plotted() {
    let dir = tempfile::tempdir().unwrap();
    let dxf = dir.path().join("noplot_area.dxf");
    let pdf = dir.path().join("noplot_area.pdf");

    generate::run(&generate::GenerateRequest {
        output: dxf.clone(),
        units: Some("m".to_string()),
        version: Some("R2018".to_string()),
        binary_dxf: false,
        overwrite: true,
        require_layers: true,
        ops: vec![
            CadOp::CreateLayer {
                name: "ARQ-AREA".to_string(),
                color: Some(ColorInput::Name("magenta".to_string())),
                line_weight: None,
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: None,
            },
            CadOp::CreateLayer {
                name: "CUSTOM-NOPLOT".to_string(),
                color: Some(ColorInput::Name("cyan".to_string())),
                line_weight: None,
                line_type: None,
                transparency: None,
                frozen: false,
                locked: false,
                off: false,
                plottable: Some(false),
            },
            CadOp::AddPolyline {
                layer: Some("ARQ-PAREDE".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                points: vec![
                    PolyPointInput::P2([0.0, 0.0]),
                    PolyPointInput::P2([5.0, 0.0]),
                    PolyPointInput::P2([5.0, 4.0]),
                    PolyPointInput::P2([0.0, 4.0]),
                ],
                closed: true,
            },
            CadOp::AddPolyline {
                layer: Some("ARQ-AREA".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                points: vec![
                    PolyPointInput::P2([0.0, 0.0]),
                    PolyPointInput::P2([5.0, 0.0]),
                    PolyPointInput::P2([5.0, 4.0]),
                    PolyPointInput::P2([0.0, 4.0]),
                ],
                closed: true,
            },
            CadOp::AddPolyline {
                layer: Some("CUSTOM-NOPLOT".to_string()),
                color: None,
                line_weight: None,
                line_type: None,
                transparency: None,
                space: None,
                points: vec![
                    PolyPointInput::P2([1.0, 1.0]),
                    PolyPointInput::P2([2.0, 1.0]),
                    PolyPointInput::P2([2.0, 2.0]),
                    PolyPointInput::P2([1.0, 2.0]),
                ],
                closed: true,
            },
            CadOp::AddAreaLabel {
                target_handle: None,
                target_layer: Some("ARQ-AREA".to_string()),
                points: None,
                exclude_layers: vec![],
                exclude_handles: vec![],
                prefix: Some("SALA".to_string()),
                unit: Some("m".to_string()),
                decimals: Some(2),
                include_perimeter: false,
                position: None,
                layer: Some("ARQ-TEXTO".to_string()),
                color: None,
                space: None,
                height: 0.22,
                rotation_deg: 0.0,
                attachment: Some("middle_center".to_string()),
                background_mask: false,
                text_frame: false,
                locale: None,
                avoid_furniture: true,
            },
        ],
    })
    .unwrap();

    let lint_res = lint::run(&lint::LintRequest {
        path: dxf.clone(),
        space: SpaceSelector::Model,
        gap_tolerance: 5.0,
        dup_tolerance: 1e-3,
        max_samples: 20,
        include_audit: false,
        strict: false,
        fix: false,
        output: None,
        overwrite: false,
        fix_purge: true,
    })
    .unwrap();
    assert_eq!(lint_res.verified_area_labels, 1);

    let prev_hidden_out = preview::run(&preview::PreviewRequest {
        path: dxf.clone(),
        output: None,
        format: Some(PreviewFormat::Svg),
        overwrite: false,
        inline_svg: true,
        space: SpaceSelector::Model,
        filter: EntityFilter::default(),
        region: None,
        width: 800,
        height: 600,
        background: "#ffffff".to_string(),
        show_grid: false,
        show_labels: true,
        include_hidden: false,
        monochrome: false,
        style: None,
        ctb: None,
        locale: None,
        strict: false,
    })
    .unwrap();
    assert_eq!(prev_hidden_out.entities_rendered, 2); // only ARQ-PAREDE polyline + ARQ-TEXTO MText

    let prev_with_hidden = preview::run(&preview::PreviewRequest {
        path: dxf.clone(),
        output: None,
        format: Some(PreviewFormat::Svg),
        overwrite: false,
        inline_svg: true,
        space: SpaceSelector::Model,
        filter: EntityFilter::default(),
        region: None,
        width: 800,
        height: 600,
        background: "#ffffff".to_string(),
        show_grid: false,
        show_labels: true,
        include_hidden: true,
        monochrome: false,
        style: None,
        ctb: None,
        locale: None,
        strict: false,
    })
    .unwrap();
    assert_eq!(prev_with_hidden.entities_rendered, 4);

    let plotted = plot::run(&plot::PlotRequest {
        path: dxf,
        output: pdf,
        png_output: None,
        paper: "A4".to_string(),
        orientation: "landscape".to_string(),
        margin_mm: Some(10.0),
        margins_mm: None,
        space: SpaceSelector::Model,
        filter: EntityFilter::default(),
        region: None,
        show_frame: true,
        show_labels: true,
        show_legend: true,
        layer_descriptions: BTreeMap::new(),
        include_hidden: false,
        monochrome: false,
        style: None,
        ctb: None,
        all_layouts: false,
        locale: None,
        title: None,
        overwrite: true,
        strict: false,
        inline_png: false,
        preview_width: 800,
        preview_height: 600,
    })
    .unwrap();
    assert_eq!(plotted.entities_rendered, 2);
}
