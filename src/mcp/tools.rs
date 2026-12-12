use serde_json::{json, Value};

use crate::commands::{
    batch, convert, diff, edit, generate, geojson, inspect, lint, parcel, pdf_ref, plot, preview,
    query, split, takeoff, verify,
};
use crate::error::CadxError;
use crate::mcp::protocol::{McpToolContent, McpToolResult, McpToolSpec};
use crate::output::serialize_json;

fn filter_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "layers": { "type": "array", "items": { "type": "string" }, "description": "Layer name patterns (supports * and ?)" },
            "types": { "type": "array", "items": { "type": "string" }, "description": "Entity types: LINE, LWPOLYLINE, CIRCLE, ARC, ELLIPSE, SPLINE, HATCH, SOLID, DIMENSION, INSERT, TEXT, MTEXT" },
            "blocks": { "type": "array", "items": { "type": "string" }, "description": "Block name or dynamic block name patterns for INSERT entities" },
            "handles": { "type": "array", "items": { "type": "string" }, "description": "Hex entity handles" },
            "colors": { "type": "array", "items": { "type": "string" }, "description": "Color names/indices (red, 1, bylayer, #RRGGBB)" },
            "visible_only": { "type": "boolean", "default": false, "description": "Exclude invisible entities and OFF/FROZEN layers" },
            "text_contains": { "type": "string", "description": "Case-insensitive substring in TEXT, MTEXT, DIMENSION, or INSERT ATTRIBs" },
            "region": {
                "type": "object",
                "required": ["min_x", "min_y", "max_x", "max_y"],
                "properties": {
                    "min_x": { "type": "number" },
                    "min_y": { "type": "number" },
                    "max_x": { "type": "number" },
                    "max_y": { "type": "number" },
                    "mode": { "type": "string", "enum": ["intersects", "inside"], "default": "intersects" }
                }
            },
            "inside_polygon": {
                "type": "array",
                "minItems": 3,
                "items": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 },
                "description": "2D polygon [[x,y], ...] boundary for spatial containment"
            },
            "inside_handle": { "type": "string", "description": "Hex handle of a closed polyline/circle/hatch boundary" },
            "near": {
                "type": "object",
                "required": ["x", "y", "radius"],
                "properties": {
                    "x": { "type": "number" },
                    "y": { "type": "number" },
                    "radius": { "type": "number", "minimum": 0 }
                }
            }
        }
    })
}

fn point_schema() -> Value {
    json!({
        "type": "array",
        "items": { "type": "number" },
        "minItems": 2,
        "maxItems": 3
    })
}

fn ops_item_schema() -> Value {
    let pt = point_schema();
    let flt = filter_schema();
    let mut variants = match json!([
            {
                "properties": {
                    "op": { "const": "create_layer" },
                    "name": { "type": "string" },
                    "color": {},
                    "line_weight": { "description": "Lineweight in mm (0.0..=2.11) or bylayer/byblock/default" },
                    "line_type": { "type": "string", "description": "CONTINUOUS, DASHED, HIDDEN, CENTER, DOTTED, or BYLAYER" },
                    "transparency": { "type": "number", "minimum": 0.0, "maximum": 95.0, "description": "0.0..=0.95 (or 0..95 percent)" },
                    "frozen": { "type": "boolean" },
                    "locked": { "type": "boolean" },
                    "off": { "type": "boolean" },
                    "plottable": { "type": "boolean", "description": "Whether the layer prints in PDF/preview (default true; automatically false for DEFPOINTS, NOPLOT, ARQ-AREA, CALC-AREA, AUX-AREA)" }
                },
                "required": ["op", "name"]
            },
            {
                "properties": {
                    "op": { "const": "edit_layer" },
                    "name": { "type": "string" },
                    "color": {},
                    "line_weight": {},
                    "line_type": { "type": "string" },
                    "transparency": { "type": "number" },
                    "frozen": { "type": "boolean" },
                    "locked": { "type": "boolean" },
                    "off": { "type": "boolean" },
                    "plottable": { "type": "boolean", "description": "Whether the layer prints in PDF/preview" }
                },
                "required": ["op", "name"]
            },
            {
                "properties": {
                    "op": { "const": "rename_layer" },
                    "from": { "type": "string" },
                    "to": { "type": "string" }
                },
                "required": ["op", "from", "to"]
            },
            {
                "properties": {
                    "op": { "const": "rename_block" },
                    "from": { "type": "string" },
                    "to": { "type": "string" }
                },
                "required": ["op", "from", "to"]
            },
            {
                "properties": {
                    "op": { "const": "add_layout" },
                    "name": { "type": "string" }
                },
                "required": ["op", "name"]
            },
            {
                "properties": {
                    "op": { "const": "create_block" },
                    "name": { "type": "string" },
                    "base_point": pt,
                    "entities": { "type": "array", "items": { "type": "object", "required": ["op"] } }
                },
                "required": ["op", "name", "entities"]
            },
            {
                "properties": {
                    "op": { "const": "add_line" },
                    "layer": { "type": "string" },
                    "color": {},
                    "line_weight": {},
                    "line_type": { "type": "string" },
                    "transparency": { "type": "number" },
                    "space": { "type": "string" },
                    "start": pt,
                    "end": pt
                },
                "required": ["op", "start", "end"]
            },
            {
                "properties": {
                    "op": { "const": "add_polyline" },
                    "layer": { "type": "string" },
                    "color": {},
                    "line_weight": {},
                    "line_type": { "type": "string" },
                    "transparency": { "type": "number" },
                    "space": { "type": "string" },
                    "points": { "type": "array", "items": pt, "minItems": 2 },
                    "closed": { "type": "boolean" }
                },
                "required": ["op", "points"]
            },
            {
                "properties": {
                    "op": { "const": "add_rect" },
                    "layer": { "type": "string" },
                    "color": {},
                    "line_weight": {},
                    "line_type": { "type": "string" },
                    "transparency": { "type": "number" },
                    "space": { "type": "string" },
                    "origin": pt,
                    "width": { "type": "number" },
                    "height": { "type": "number" },
                    "rotation_deg": { "type": "number" }
                },
                "required": ["op", "origin", "width", "height"]
            },
            {
                "properties": {
                    "op": { "const": "add_circle" },
                    "layer": { "type": "string" },
                    "color": {},
                    "line_weight": {},
                    "line_type": { "type": "string" },
                    "transparency": { "type": "number" },
                    "space": { "type": "string" },
                    "center": pt,
                    "radius": { "type": "number" }
                },
                "required": ["op", "center", "radius"]
            },
            {
                "properties": {
                    "op": { "const": "add_arc" },
                    "layer": { "type": "string" },
                    "color": {},
                    "line_weight": {},
                    "line_type": { "type": "string" },
                    "transparency": { "type": "number" },
                    "space": { "type": "string" },
                    "center": pt,
                    "radius": { "type": "number" },
                    "start_deg": { "type": "number" },
                    "end_deg": { "type": "number" }
                },
                "required": ["op", "center", "radius", "start_deg", "end_deg"]
            },
            {
                "properties": {
                    "op": { "const": "add_spline" },
                    "layer": { "type": "string" },
                    "color": {},
                    "line_weight": {},
                    "line_type": { "type": "string" },
                    "transparency": { "type": "number" },
                    "space": { "type": "string" },
                    "control_points": { "type": "array", "items": pt, "minItems": 2 },
                    "degree": { "type": "integer", "minimum": 1 },
                    "closed": { "type": "boolean" }
                },
                "required": ["op", "control_points"]
            },
            {
                "properties": {
                    "op": { "const": "add_ellipse" },
                    "layer": { "type": "string" },
                    "color": {},
                    "line_weight": {},
                    "line_type": { "type": "string" },
                    "transparency": { "type": "number" },
                    "space": { "type": "string" },
                    "center": pt,
                    "major_axis": pt,
                    "minor_ratio": { "type": "number" },
                    "start_deg": { "type": "number" },
                    "end_deg": { "type": "number" }
                },
                "required": ["op", "center", "major_axis", "minor_ratio"]
            },
            {
                "properties": {
                    "op": { "const": "add_text" },
                    "layer": { "type": "string" },
                    "color": {},
                    "space": { "type": "string" },
                    "position": pt,
                    "value": { "type": "string" },
                    "height": { "type": "number" },
                    "rotation_deg": { "type": "number" }
                },
                "required": ["op", "position", "value", "height"]
            },
            {
                "properties": {
                    "op": { "const": "add_mtext" },
                    "layer": { "type": "string" },
                    "color": {},
                    "space": { "type": "string" },
                    "position": pt,
                    "value": { "type": "string" },
                    "height": { "type": "number" },
                    "width": { "type": "number" },
                    "rotation_deg": { "type": "number" },
                    "attachment": { "type": "string", "description": "top_left, top_center, top_right, middle_left, middle_center, middle_right, bottom_left, bottom_center, bottom_right" },
                    "background_mask": { "type": "boolean" },
                    "background_color": {},
                    "background_scale": { "type": "number", "minimum": 1.0 },
                    "text_frame": { "type": "boolean" }
                },
                "required": ["op", "position", "value", "height"]
            },
            {
                "properties": {
                    "op": { "const": "add_area_label" },
                    "target_handle": { "type": "string" },
                    "target_layer": { "type": "string" },
                    "points": { "type": "array", "items": pt, "minItems": 3 },
                    "exclude_layers": { "type": "array", "items": { "type": "string" } },
                    "exclude_handles": { "type": "array", "items": { "type": "string" } },
                    "prefix": { "type": "string" },
                    "unit": { "type": "string" },
                    "decimals": { "type": "integer", "minimum": 0, "maximum": 6 },
                    "include_perimeter": { "type": "boolean" },
                    "position": pt,
                    "layer": { "type": "string" },
                    "color": {},
                    "space": { "type": "string" },
                    "height": { "type": "number" },
                    "rotation_deg": { "type": "number" },
                    "attachment": { "type": "string" },
                    "background_mask": { "type": "boolean" },
                    "text_frame": { "type": "boolean" },
                    "locale": { "type": "string", "description": "Optional regional locale (pt-BR, en-CA, fr-CA, en-US, en-GB, es) overriding set_locale" },
                    "avoid_furniture": { "type": "boolean", "default": true, "description": "When position is omitted, automatically avoid overlapping furniture/fixture bounding boxes while keeping room net area unchanged" }
                },
                "required": ["op", "height"]
            }
    ]) {
        Value::Array(arr) => arr,
        _ => unreachable!(),
    };
    let part2 = match json!([
            {
                "properties": {
                    "op": { "const": "add_hatch" },
                    "layer": { "type": "string" },
                    "color": {},
                    "transparency": { "type": "number" },
                    "space": { "type": "string" },
                    "points": { "type": "array", "items": pt, "minItems": 3 },
                    "holes": { "type": "array", "items": { "type": "array", "items": pt, "minItems": 3 } },
                    "pattern": { "type": "string" },
                    "scale": { "type": "number" },
                    "angle_deg": { "type": "number" }
                },
                "required": ["op", "points"]
            },
            {
                "properties": {
                    "op": { "const": "add_dimension" },
                    "layer": { "type": "string" },
                    "color": {},
                    "space": { "type": "string" },
                    "start": pt,
                    "end": pt,
                    "offset": { "type": "number" },
                    "kind": { "type": "string", "enum": ["aligned", "horizontal", "vertical"] },
                    "text_override": { "type": "string" }
                },
                "required": ["op", "start", "end"]
            },
            {
                "properties": {
                    "op": { "const": "insert_block" },
                    "layer": { "type": "string" },
                    "color": {},
                    "space": { "type": "string" },
                    "block": { "type": "string" },
                    "position": pt,
                    "scale": {},
                    "rotation_deg": { "type": "number" }
                },
                "required": ["op", "block", "position"]
            },
            {
                "properties": {
                    "op": { "const": "transform" },
                    "target": flt,
                    "space": { "type": "string" },
                    "translate": pt,
                    "rotate_deg": { "type": "object", "required": ["angle"] },
                    "scale": { "type": "object", "required": ["factor"] },
                    "mirror": { "type": "string", "enum": ["x", "y", "z"] }
                },
                "required": ["op", "target"]
            },
            {
                "properties": {
                    "op": { "const": "copy" },
                    "target": flt,
                    "space": { "type": "string" },
                    "translate": pt,
                    "rotate_deg": { "type": "object", "required": ["angle"] },
                    "scale": { "type": "object", "required": ["factor"] },
                    "mirror": { "type": "string", "enum": ["x", "y", "z"] },
                    "layer": { "type": "string" }
                },
                "required": ["op", "target"]
            },
            {
                "properties": {
                    "op": { "const": "array" },
                    "target": flt,
                    "space": { "type": "string" },
                    "kind": { "type": "object", "required": ["mode"] }
                },
                "required": ["op", "target", "kind"]
            },
            {
                "properties": {
                    "op": { "const": "explode" },
                    "target": flt,
                    "space": { "type": "string" },
                    "keep_original": { "type": "boolean" }
                },
                "required": ["op", "target"]
            },
            {
                "properties": {
                    "op": { "const": "edit_text" },
                    "target": flt,
                    "space": { "type": "string" },
                    "value": { "type": "string" },
                    "find": { "type": "string" },
                    "replace": { "type": "string" }
                },
                "required": ["op", "target"]
            },
            {
                "properties": {
                    "op": { "const": "set_attrib" },
                    "target": flt,
                    "space": { "type": "string" },
                    "tag": { "type": "string" },
                    "value": { "type": "string" },
                    "create_if_missing": { "type": "boolean" }
                },
                "required": ["op", "target", "tag", "value"]
            },
            {
                "properties": {
                    "op": { "const": "set_layer" },
                    "target": flt,
                    "space": { "type": "string" },
                    "layer": { "type": "string" },
                    "create_if_missing": { "type": "boolean" }
                },
                "required": ["op", "target", "layer"]
            },
            {
                "properties": {
                    "op": { "const": "delete" },
                    "target": flt,
                    "space": { "type": "string" }
                },
                "required": ["op", "target"]
            },
            {
                "properties": {
                    "op": { "const": "purge" },
                    "layers": { "type": "boolean" },
                    "blocks": { "type": "boolean" }
                },
                "required": ["op"]
            },
            {
                "properties": {
                    "op": { "const": "set_units" },
                    "units": { "type": "string" }
                },
                "required": ["op", "units"]
            }
    ]) {
        Value::Array(arr) => arr,
        _ => unreachable!(),
    };
    variants.extend(part2);
    variants.push(json!({
        "properties": {
            "op": { "const": "configure_layout" },
            "layout_name": { "type": "string", "default": "Prancha A0" },
            "paper": { "type": "string", "default": "A0", "description": "ABNT/ISO sheet size: 'auto' (picks A3/A2/A1/A0 fitting scale), A0 (default), A1, A2, A3, A4, or WxH in mm" },
            "orientation": { "type": "string", "enum": ["auto", "portrait", "landscape"], "default": "landscape" },
            "margin_left_mm": { "type": "number", "default": 25.0 },
            "margin_top_mm": { "type": "number", "default": 10.0 },
            "margin_right_mm": { "type": "number", "default": 10.0 },
            "margin_bottom_mm": { "type": "number", "default": 10.0 },
            "scale": { "type": "string", "description": "Optional Viewport representation scale e.g. '1:50' or '1:100' (auto-fits printable frame if omitted)" },
            "project": { "type": "string" },
            "title": { "type": "string" },
            "author": { "type": "string" },
            "sheet": { "type": "string" },
            "date": { "type": "string" },
            "client": { "type": "string" },
            "address": { "type": "string" },
            "registration": { "type": "string" },
            "discipline": { "type": "string" },
            "phase": { "type": "string" },
            "revision": { "type": "string" },
            "office": { "type": "string" },
            "area_table_layers": { "type": "array", "items": { "type": "string" }, "description": "Optional Model-Space polygon layers (e.g. ['ARQ-PISO','ARQ-VEGETACAO']) to tabulate cleanly in the right-hand technical column above the Carimbo" },
            "area_table_title": { "type": "string", "default": "QUADRO DE AREAS" },
            "sheet_template": { "type": "string", "enum": ["executive", "compact", "minimal"], "default": "executive", "description": "Title block preset: executive (full ABNT/Baggio-inspired with giant sheet badge), compact (48mm), minimal (30mm)" },
            "locale": { "type": "string", "description": "Optional regional locale (pt-BR, en-CA, fr-CA, en-US, en-GB, es)" },
            "include_legend_box": { "type": "boolean", "default": false, "description": "Auto-generate Graphic Swatch Legend (walls, columns, projections, sections, permeable area) in the right technical column" },
            "notes": { "type": "array", "items": { "type": "string" }, "description": "Concise architectural general notes rendered at top-right of the technical column" },
            "revisions": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["rev", "date", "description"],
                    "properties": {
                        "rev": { "type": "string" },
                        "date": { "type": "string" },
                        "description": { "type": "string" }
                    }
                },
                "description": "Revision control rows docked directly above the Carimbo"
            },
            "draw_frame": { "type": "boolean", "default": true },
            "draw_title_block": { "type": "boolean", "default": true },
            "create_viewport": { "type": "boolean", "default": true }
        },
        "required": ["op"]
    }));
    variants.push(json!({
        "properties": {
            "op": { "const": "set_locale" },
            "locale": { "type": "string", "description": "Regional formatting & language preset: pt-BR (cm, comma), en-CA/en-GB (mm, dot), fr-CA (mm, comma), en-US (in, dot), es (cm, comma)" }
        },
        "required": ["op", "locale"]
    }));
    variants.push(json!({
        "properties": {
            "op": { "const": "add_walls" },
            "segments": { "type": "array", "minItems": 1, "items": { "type": "object", "required": ["start", "end"] } },
            "openings": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["kind", "center", "width"],
                    "properties": {
                        "kind": { "type": "string", "enum": ["door", "window", "opening"] },
                        "center": pt,
                        "width": { "type": "number" },
                        "angle_deg": { "type": "number", "default": 0.0 },
                        "thickness": { "type": "number" },
                        "swing_side": { "type": "integer", "default": 1 },
                        "hinge_side": { "type": "integer", "default": -1 },
                        "draw_threshold": { "type": "boolean", "default": true },
                        "door_type": { "type": "string", "enum": ["hinged", "sliding", "double"], "default": "hinged" },
                        "tag": { "type": "string" },
                        "opening_height": { "type": "number" },
                        "sill_height": { "type": "number" },
                        "show_label": { "type": "boolean", "default": true }
                    }
                }
            },
            "thickness": { "type": "number", "default": 0.15 },
            "wall_layer": { "type": "string", "default": "ARQ-PAREDE" },
            "hatch_layer": { "type": "string", "default": "ARQ-ALVENARIA-HACH" },
            "esquadria_layer": { "type": "string", "default": "ARQ-ESQUADRIA" },
            "soleira_layer": { "type": "string", "default": "ARQ-SOLEIRA" },
            "wall_style": { "type": "string", "enum": ["ansi31", "solid", "drywall"], "default": "ansi31", "description": "Wall fill style: solid (contemporary #cfd4da infill + 0.50mm cut line), ansi31 (classic diagonal masonry hatch), drywall (0.30mm cut + spaced hatch)" },
            "hatch_pattern": { "type": "string", "default": "ANSI31" },
            "hatch_scale": { "type": "number", "default": 0.40 },
            "hatch_angle_deg": { "type": "number", "default": 45.0 },
            "locale": { "type": "string" },
            "space": { "type": "string" }
        },
        "required": ["op", "segments"]
    }));
    variants.push(json!({
        "properties": {
            "op": { "const": "add_door" },
            "center": pt,
            "width": { "type": "number" },
            "thickness": { "type": "number", "default": 0.15 },
            "angle_deg": { "type": "number", "default": 0.0 },
            "swing_side": { "type": "integer", "default": 1 },
            "hinge_side": { "type": "integer", "default": -1 },
            "draw_threshold": { "type": "boolean", "default": true },
            "door_type": { "type": "string", "enum": ["hinged", "sliding", "double"], "default": "hinged" },
            "tag": { "type": "string" },
            "opening_height": { "type": "number" },
            "show_label": { "type": "boolean", "default": true },
            "locale": { "type": "string" },
            "layer": { "type": "string", "default": "ARQ-ESQUADRIA" },
            "soleira_layer": { "type": "string", "default": "ARQ-SOLEIRA" },
            "space": { "type": "string" }
        },
        "required": ["op", "center", "width"]
    }));
    variants.push(json!({
        "properties": {
            "op": { "const": "add_window" },
            "center": pt,
            "width": { "type": "number" },
            "thickness": { "type": "number", "default": 0.15 },
            "angle_deg": { "type": "number", "default": 0.0 },
            "swing_side": { "type": "integer", "default": 1 },
            "tag": { "type": "string" },
            "opening_height": { "type": "number" },
            "sill_height": { "type": "number" },
            "show_label": { "type": "boolean", "default": true },
            "locale": { "type": "string" },
            "layer": { "type": "string", "default": "ARQ-ESQUADRIA" },
            "soleira_layer": { "type": "string", "default": "ARQ-SOLEIRA" },
            "space": { "type": "string" }
        },
        "required": ["op", "center", "width"]
    }));
    variants.push(json!({
        "properties": {
            "op": { "const": "add_shrub" },
            "center": pt,
            "radius": { "type": "number" },
            "style": { "type": "string", "enum": ["architectural", "canopy", "deciduous", "bush", "bush_dense", "palm"], "default": "architectural" },
            "layer": { "type": "string", "default": "ARQ-PAISAGISMO" },
            "space": { "type": "string" }
        },
        "required": ["op", "center", "radius"]
    }));
    variants.push(json!({
        "properties": {
            "op": { "const": "add_level_mark" },
            "position": pt,
            "elevation": { "type": "string" },
            "radius": { "type": "number", "default": 0.14 },
            "locale": { "type": "string" },
            "layer": { "type": "string", "default": "ARQ-SIMBOLO" },
            "space": { "type": "string" }
        },
        "required": ["op", "position", "elevation"]
    }));
    variants.push(json!({
        "description": "Only add a graphical scale bar when explicitly requested by the user",
        "properties": {
            "op": { "const": "add_scale_bar" },
            "position": pt,
            "total_length": { "type": "number", "default": 5.0 },
            "divisions": { "type": "integer", "default": 5 },
            "bar_height": { "type": "number", "default": 0.16 },
            "unit_label": { "type": "string", "default": "m" },
            "layer": { "type": "string", "default": "ARQ-SIMBOLO" },
            "space": { "type": "string" }
        },
        "required": ["op", "position"]
    }));
    variants.push(json!({
        "properties": {
            "op": { "const": "add_view_title" },
            "position": pt,
            "title": { "type": "string" },
            "scale_label": { "type": "string" },
            "number": { "type": "string", "default": "01" },
            "subtitle": { "type": "string", "description": "Optional subtitle appended after scale (e.g. 'NIVEL +0,15 m')" },
            "show_circle": { "type": "boolean", "default": true, "description": "Set false for clean editorial underline title without callout circle" },
            "layer": { "type": "string", "default": "ARQ-TEXTO" },
            "height": { "type": "number", "default": 0.28 },
            "space": { "type": "string" }
        },
        "required": ["op", "position", "title", "scale_label"]
    }));
    variants.push(json!({
        "properties": {
            "op": { "const": "add_north_arrow" },
            "position": pt,
            "radius": { "type": "number", "default": 0.45 },
            "rotation_deg": { "type": "number", "default": 0.0 },
            "style": { "type": "string", "enum": ["architectural", "chevron", "compass"], "default": "architectural" },
            "layer": { "type": "string", "default": "ARQ-SIMBOLO" },
            "space": { "type": "string" }
        },
        "required": ["op", "position"]
    }));
    variants.push(json!({
        "properties": {
            "op": { "const": "add_entry_arrow" },
            "position": pt,
            "angle_deg": { "type": "number", "default": 90.0 },
            "size": { "type": "number", "default": 0.50 },
            "label": { "type": "string" },
            "layer": { "type": "string", "default": "ARQ-SIMBOLO" },
            "space": { "type": "string" }
        },
        "required": ["op", "position"]
    }));
    variants.push(json!({
        "properties": {
            "op": { "const": "add_area_table" },
            "position": pt,
            "layers": { "type": "array", "items": { "type": "string" } },
            "title": { "type": "string", "default": "QUADRO DE AREAS" },
            "locale": { "type": "string" },
            "layer": { "type": "string", "default": "ARQ-TABELA" },
            "text_layer": { "type": "string", "default": "ARQ-TEXTO" },
            "width": { "type": "number", "default": 5.20 },
            "row_height": { "type": "number", "default": 0.55 },
            "space": { "type": "string" }
        },
        "required": ["op", "position"]
    }));
    variants.push(json!({
        "description": "Insert an embedded vector CAD furniture block or sanitary fixture in plan (native angle_deg=0 has back at +Y and front facing SOUTH/-Y; prefer facing/against_wall and anchor for flush corner/wall placement)",
        "properties": {
            "op": { "const": "add_furniture" },
            "item": { "type": "string", "description": "Supported items: sofa_3, sofa_2, sofa_l, armchair, coffee_table, tv_rack, dining_table_4, dining_table_6, bed_double, bed_single, nightstand, wardrobe, desk, kitchen_counter, stove_4, fridge, washer, toilet, sink_vanity, shower, bathtub, outdoor_set, lounger (plus PT-BR aliases)" },
            "position": pt,
            "angle_deg": { "type": "number", "default": 0.0, "description": "CCW rotation in degrees (0=faces South/-Y, 90=East/+X, 180=North/+Y, 270=West/-X)" },
            "facing": { "type": "string", "description": "Semantic facing direction: north, south, east, west (or norte, sul, leste, oeste)" },
            "against_wall": { "type": "string", "description": "Wall the back rests against (north, south, east, west / norte, sul, leste, oeste); automatically faces opposite direction into the room" },
            "anchor": { "type": "string", "default": "center", "description": "Reference point on the rotated footprint placed at position: center, bottom_left, bottom_right, top_left, top_right, top_center, bottom_center, left_center, right_center, back" },
            "width": { "type": "number" },
            "depth": { "type": "number" },
            "flip_x": { "type": "boolean", "default": false },
            "label": { "type": "string" },
            "layer": { "type": "string" },
            "space": { "type": "string" }
        },
        "required": ["op", "item", "position"]
    }));
    variants.push(json!({
        "description": "Insert a reinforced concrete structural column/pillar with dark graphite solid hatch",
        "properties": {
            "op": { "const": "add_column" },
            "center": pt,
            "width": { "type": "number", "default": 0.20 },
            "depth": { "type": "number", "default": 0.20 },
            "angle_deg": { "type": "number", "default": 0.0 },
            "shape": { "type": "string", "enum": ["rect", "circle"], "default": "rect" },
            "layer": { "type": "string", "default": "ARQ-PILAR" },
            "hatch_layer": { "type": "string", "default": "ARQ-ESTRUTURA-HACH" },
            "space": { "type": "string" }
        },
        "required": ["op", "center"]
    }));
    variants.push(json!({
        "description": "Draw an architectural section cut line ONLY when the corresponding section view (e.g. Corte A-A) actually exists in the drawing/sheet or was explicitly requested — never place phantom section cut lines",
        "properties": {
            "op": { "const": "add_section_line" },
            "start": pt,
            "end": pt,
            "label": { "type": "string", "default": "A" },
            "arrow_side": { "type": "integer", "default": 1 },
            "marker_scale": { "type": "number", "default": 1.0 },
            "layer": { "type": "string", "default": "ARQ-CORTE" },
            "space": { "type": "string" }
        },
        "required": ["op", "start", "end"]
    }));
    variants.push(json!({
        "description": "Draw a dashed architectural overhead projection polygon/polyline with optional centered tag",
        "properties": {
            "op": { "const": "add_projection" },
            "points": { "type": "array", "items": pt, "minItems": 2 },
            "closed": { "type": "boolean", "default": true },
            "label": { "type": "string" },
            "label_position": pt,
            "text_height": { "type": "number", "default": 0.11 },
            "layer": { "type": "string", "default": "ARQ-PROJECAO" },
            "space": { "type": "string" }
        },
        "required": ["op", "points"]
    }));
    variants.push(json!({
        "description": "Draw an architectural staircase in plan with treads, zigzag break line, walking line, and direction label",
        "properties": {
            "op": { "const": "add_stair" },
            "start": pt,
            "width": { "type": "number", "default": 1.10 },
            "tread_depth": { "type": "number", "default": 0.28 },
            "num_steps": { "type": "integer", "default": 12 },
            "angle_deg": { "type": "number", "default": 0.0 },
            "break_step": { "type": "integer" },
            "up_label": { "type": "string" },
            "layer": { "type": "string", "default": "ARQ-ESCADA" },
            "space": { "type": "string" }
        },
        "required": ["op", "start"]
    }));
    json!({
        "type": "object",
        "required": ["op"],
        "oneOf": variants
    })
}

pub fn list_tools() -> Vec<McpToolSpec> {
    let ops_schema = ops_item_schema();
    let flt_schema = filter_schema();

    vec![
        McpToolSpec {
            name: "cad_inspect",
            description: "Inspect a .dwg or .dxf file (cached via mmap) and return compact JSON metadata: version, units, space bounds, layers, entity types, blocks (resolving dynamic blocks), layouts, and optional audit.",
            input_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string" },
                    "space": { "type": "string", "default": "model", "description": "model, paper, all, or layout:<name>" },
                    "audit": { "type": "boolean", "default": false },
                    "strict": { "type": "boolean", "default": false },
                    "recover": { "type": "boolean", "default": false },
                    "max_layers": { "type": "integer", "default": 50, "minimum": 1 },
                    "max_blocks": { "type": "integer", "default": 50, "minimum": 1 },
                    "include_system_blocks": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "cad_query",
            description: "Filter entities in a drawing space by layer, type, color, visibility, block/dynamic-block, handle, text/ATTRIB, polygon/handle containment, or proximity (near) and aggregate lengths, areas (incl. HATCH/SOLID), and block counts.",
            input_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string" },
                    "space": { "type": "string", "default": "model" },
                    "filter": flt_schema,
                    "expand_blocks": { "type": "boolean", "default": false },
                    "target_unit": { "type": "string", "description": "Convert lengths/areas (mm, cm, m, in, ft)" },
                    "include_geometry": { "type": "boolean", "default": false, "description": "Include exact vertex coordinates, edges, lengths, and azimuths on matched entities" },
                    "limit": { "type": "integer", "default": 50, "minimum": 1, "maximum": 500 },
                    "strict": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "cad_edit",
            description: "Apply deterministic CAD operations to a .dwg/.dxf and save atomically to a NEW output file (overwrite=false by default), or simulate with dry_run=true without writing. Use real TEXT/MTEXT (never line strokes), CAD-measured add_area_label, and semantic layers (e.g. PISO, VEGETACAO, PAREDES).",
            input_schema: json!({
                "type": "object",
                "required": ["input", "ops"],
                "properties": {
                    "input": { "type": "string" },
                    "output": { "type": "string", "description": "Required unless dry_run=true" },
                    "ops": { "type": "array", "items": ops_schema },
                    "dry_run": { "type": "boolean", "default": false },
                    "require_layers": { "type": "boolean", "default": false, "description": "Reject entities placed on layer '0'; enforce semantic layers (e.g. PISO, VEGETACAO, PAREDES)" },
                    "overwrite": { "type": "boolean", "default": false },
                    "version": { "type": "string" },
                    "binary_dxf": { "type": "boolean", "default": false },
                    "strict": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "cad_generate",
            description: "Create a new .dwg or .dxf drawing from deterministic CAD operations with explicit units (default mm) and version (default R2018). When starting a new architectural/engineering project with unspecified preferences, ask the user first via structured questions (purpose: personal/study vs professional, project/client/author names, Quadro de Areas inclusion, sheet format/scale, doors/windows/levels/trees). Always draw on semantic layers, use real TEXT/MTEXT, and use add_area_label for area callouts. Never overwrites existing files unless overwrite=true.",
            input_schema: json!({
                "type": "object",
                "required": ["output", "ops"],
                "properties": {
                    "output": { "type": "string" },
                    "ops": { "type": "array", "items": ops_schema },
                    "units": { "type": "string", "default": "mm" },
                    "version": { "type": "string", "default": "R2018" },
                    "binary_dxf": { "type": "boolean", "default": false },
                    "require_layers": { "type": "boolean", "default": false, "description": "Reject entities placed on layer '0'; enforce semantic layers (e.g. PISO, VEGETACAO, PAREDES)" },
                    "overwrite": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "cad_convert",
            description: "Convert between .dwg and .dxf (ASCII/binary) or between AutoCAD versions (R12..R2018) safely without overwriting existing files by default.",
            input_schema: json!({
                "type": "object",
                "required": ["input", "output"],
                "properties": {
                    "input": { "type": "string" },
                    "output": { "type": "string" },
                    "version": { "type": "string" },
                    "binary_dxf": { "type": "boolean", "default": false },
                    "overwrite": { "type": "boolean", "default": false },
                    "strict": { "type": "boolean", "default": false },
                    "recover": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "cad_diff",
            description: "Compare two .dwg/.dxf revisions and return compact JSON deltas for entity counts, total length/area, layers, types, blocks, modified entities (moved/layer/text/geometry), and added/removed handles.",
            input_schema: json!({
                "type": "object",
                "required": ["before", "after"],
                "properties": {
                    "before": { "type": "string" },
                    "after": { "type": "string" },
                    "space": { "type": "string", "default": "model" },
                    "expand_blocks": { "type": "boolean", "default": false },
                    "target_unit": { "type": "string" },
                    "max_changes": { "type": "integer", "default": 50, "minimum": 1, "maximum": 500 },
                    "strict": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "cad_preview",
            description: "Render a 2D preview of a drawing as SVG or PNG (format='png' returns multimodal image/png directly for visual inspection, respecting OFF/FROZEN layers and block units).",
            input_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string" },
                    "output": { "type": "string" },
                    "format": { "type": "string", "enum": ["svg", "png"], "default": "svg" },
                    "overwrite": { "type": "boolean", "default": false },
                    "inline_svg": { "type": "boolean", "default": false },
                    "space": { "type": "string", "default": "model" },
                    "filter": filter_schema(),
                    "width": { "type": "integer", "default": 1000, "minimum": 120, "maximum": 4096 },
                    "height": { "type": "integer", "default": 700, "minimum": 120, "maximum": 4096 },
                    "background": { "type": "string", "default": "#11161d" },
                    "show_grid": { "type": "boolean", "default": true },
                    "show_labels": { "type": "boolean", "default": true },
                    "include_hidden": { "type": "boolean", "default": false },
                    "monochrome": { "type": "boolean", "default": false },
                    "style": { "type": "string", "enum": ["color", "monochrome", "architectural"], "description": "Visual style: 'architectural' (gray filled walls, terracotta dimensions, muted furniture/trees) or 'monochrome'" },
                    "ctb": { "type": "string", "description": "Path to AutoCAD .ctb/.stb plot style file or preset ('acad', 'monochrome', 'grayscale', 'screening', 'screening25', 'screening75')" },
                    "locale": { "type": "string", "description": "Regional decimal/typography locale: 'pt-BR', 'en-CA', 'fr-CA', 'en-US', 'en-GB', 'es'" },
                    "strict": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "cad_lint",
            description: "Run geometric and CAD QA checks (duplicate lines, nearly-closed polylines, zero-length entities, layer '0' usage, exploded stroke text, unverified area labels, hidden entities, broken blocks/XREFs, overlapping texts, and optional audit).",
            input_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string" },
                    "space": { "type": "string", "default": "model" },
                    "gap_tolerance": { "type": "number", "default": 5.0 },
                    "dup_tolerance": { "type": "number", "default": 0.001 },
                    "max_samples": { "type": "integer", "default": 20, "minimum": 1, "maximum": 200 },
                    "include_audit": { "type": "boolean", "default": false },
                    "fix": { "type": "boolean", "default": false, "description": "Safely auto-repair nearly-closed polylines, zero-length entities, same-layer duplicate lines, and unused layers/blocks into 'output'" },
                    "output": { "type": "string", "description": "Required output .dwg/.dxf path when fix=true" },
                    "overwrite": { "type": "boolean", "default": false },
                    "fix_purge": { "type": "boolean", "default": true, "description": "Purge unused layers and blocks during fix=true" },
                    "strict": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "cad_takeoff",
            description: "Export a clean bill-of-quantities takeoff table (Markdown, CSV, or JSON) grouped by layer and block with unit conversion and optional file export.",
            input_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string" },
                    "space": { "type": "string", "default": "model" },
                    "filter": filter_schema(),
                    "expand_blocks": { "type": "boolean", "default": false },
                    "target_unit": { "type": "string" },
                    "format": { "type": "string", "enum": ["markdown", "csv", "json"], "default": "markdown" },
                    "output": { "type": "string" },
                    "overwrite": { "type": "boolean", "default": false },
                    "strict": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "cad_plot",
            description: "Plot a .dwg/.dxf drawing natively in pure Rust to a vector PDF with exact mm margins. When paper='auto' (default), follows any paper size/margins configured in the DWG/DXF layout or defaults to ISO A0 (adjusted as needed). Automatically includes a Layer Legend ('LEGENDA / LAYERS') identifying drawing elements, searchable WinAnsi text, lineweights, dashes, and built-in margin auditing.",
            input_schema: json!({
                "type": "object",
                "required": ["path", "output"],
                "properties": {
                    "path": { "type": "string" },
                    "output": { "type": "string" },
                    "paper": { "type": "string", "default": "auto", "description": "'auto' (use DWG layout standard or ABNT A0 default), or explicit A4/A3/A2/A1/A0 or WxH mm" },
                    "orientation": { "type": "string", "enum": ["auto", "portrait", "landscape"], "default": "auto" },
                    "margin_mm": { "type": "number", "description": "Uniform margin in mm on all 4 sides (defaults: DWG layout margins, ABNT A0 25/10/10/10mm, A1=40mm, A3=20mm)" },
                    "margins_mm": {
                        "type": "object",
                        "properties": {
                            "top": { "type": "number" },
                            "right": { "type": "number" },
                            "bottom": { "type": "number" },
                            "left": { "type": "number" }
                        },
                        "required": ["top", "right", "bottom", "left"]
                    },
                    "png_output": { "type": "string", "description": "Optional .png file path to also export rendered raster preview for visual inspection" },
                    "space": { "type": "string", "default": "model" },
                    "filter": flt_schema,
                    "region": {
                        "type": "object",
                        "properties": {
                            "min_x": { "type": "number" },
                            "min_y": { "type": "number" },
                            "max_x": { "type": "number" },
                            "max_y": { "type": "number" }
                        },
                        "required": ["min_x", "min_y", "max_x", "max_y"]
                    },
                    "show_frame": { "type": "boolean", "default": true },
                    "show_labels": { "type": "boolean", "default": true },
                    "show_legend": { "type": "boolean", "default": true, "description": "Render automatic Layer Legend ('LEGENDA / LAYERS') identifying layers/elements in the PDF" },
                    "layer_descriptions": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Optional human-readable descriptions per layer name shown in the PDF legend (e.g. {\"PISO\":\"Piso Cerâmico\"})" },
                    "include_hidden": { "type": "boolean", "default": false },
                    "monochrome": { "type": "boolean", "default": false },
                    "style": { "type": "string", "enum": ["color", "monochrome", "architectural"], "description": "Plot style: 'architectural' (soft gray solid walls, terracotta dims, crisp hierarchy) or 'monochrome' (pure ABNT black/gray)" },
                    "ctb": { "type": "string", "description": "Path to AutoCAD .ctb/.stb plot style file or preset ('acad', 'monochrome', 'grayscale', 'screening', 'screening25', 'screening75')" },
                    "all_layouts": { "type": "boolean", "default": false, "description": "Plot all non-empty Paper Space layouts ordered by tab_order into a single multi-page PDF" },
                    "locale": { "type": "string", "description": "Regional decimal/typography locale: 'pt-BR', 'en-CA', 'fr-CA', 'en-US', 'en-GB', 'es'" },
                    "title": { "type": "string" },
                    "overwrite": { "type": "boolean", "default": false },
                    "strict": { "type": "boolean", "default": false },
                    "inline_png": { "type": "boolean", "default": false, "description": "Also return a white-paper PNG image alongside PDF plot metrics" },
                    "preview_width": { "type": "integer", "default": 1200 },
                    "preview_height": { "type": "integer", "default": 850 }
                }
            }),
        },
        McpToolSpec {
            name: "cad_analyze_parcel",
            description: "Analyze a closed land parcel polygon in pure Rust: extract vertices, edge lengths, azimuths, cardinal directions, nearest street/confrontante labels, gross/excluded(APP)/net areas, and pole-of-inaccessibility interior label point.",
            input_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string" },
                    "space": { "type": "string", "default": "model" },
                    "boundary_handle": { "type": "string" },
                    "boundary_layer": { "type": "string", "description": "Layer of outer boundary (auto-picks PERIMETRO or largest polygon if omitted)" },
                    "exclude_layers": { "type": "array", "items": { "type": "string" }, "description": "Layers to subtract (e.g., APP, setbacks)" },
                    "exclude_handles": { "type": "array", "items": { "type": "string" } },
                    "strict": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "cad_split_area",
            description: "Subdivide a parcel boundary in pure Rust by exact target ratios (e.g., [46.15, 53.85]) balancing frontage along selected street edge(s) and net usable area (excluding APP/setbacks) via bisection, generating lot polylines, hatches, dashed divider, and masked MTEXT labels.",
            input_schema: json!({
                "type": "object",
                "required": ["input", "ratios"],
                "properties": {
                    "input": { "type": "string" },
                    "output": { "type": "string", "description": "Required unless dry_run=true" },
                    "space": { "type": "string", "default": "model" },
                    "boundary_handle": { "type": "string" },
                    "boundary_layer": { "type": "string" },
                    "exclude_layers": { "type": "array", "items": { "type": "string" } },
                    "exclude_handles": { "type": "array", "items": { "type": "string" } },
                    "frontage_edges": { "type": "array", "items": { "type": "integer", "minimum": 0 } },
                    "frontage_selector": { "type": "string", "description": "Street label substring or cardinal direction (north/south/east/west/norte/sul/leste/oeste)" },
                    "ratios": { "type": "array", "items": { "type": "number" }, "minItems": 2 },
                    "flip": { "type": "boolean", "default": false, "description": "Swap lot order along the frontage" },
                    "mode": { "type": "string", "enum": ["frontage_and_area", "parallel"], "default": "frontage_and_area" },
                    "lot_names": { "type": "array", "items": { "type": "string" } },
                    "lot_colors": { "type": "array", "items": {} },
                    "divider_layer": { "type": "string" },
                    "lot_layer_prefix": { "type": "string" },
                    "label_layer": { "type": "string" },
                    "hatch_transparency": { "type": "number" },
                    "label_height": { "type": "number" },
                    "overwrite": { "type": "boolean", "default": false },
                    "dry_run": { "type": "boolean", "default": false },
                    "version": { "type": "string" },
                    "binary_dxf": { "type": "boolean", "default": false },
                    "strict": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "cad_batch",
            description: "Run inspect (with duplicate SHA-256 detection), lint, vector PDF plot, or convert across multiple .dwg/.dxf files, directories, or glob patterns in parallel.",
            input_schema: json!({
                "type": "object",
                "required": ["inputs", "action"],
                "properties": {
                    "inputs": { "type": "array", "items": { "type": "string" }, "minItems": 1 },
                    "action": { "type": "string", "enum": ["inspect", "lint", "plot", "convert"] },
                    "output_dir": { "type": "string", "description": "Required for plot and convert actions" },
                    "paper": { "type": "string", "default": "A3" },
                    "orientation": { "type": "string", "default": "auto" },
                    "margin_mm": { "type": "number" },
                    "monochrome": { "type": "boolean", "default": false },
                    "show_frame": { "type": "boolean", "default": true },
                    "target_ext": { "type": "string", "default": "dxf" },
                    "version": { "type": "string" },
                    "overwrite": { "type": "boolean", "default": false },
                    "strict": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "cad_verify",
            description: "Mandatory final CAD QA gate: validates zero project geometry on layer 0, closed area LWPOLYLINEs, native TEXT/MTEXT/DIMENSION usage, verified area annotations matching measured CAD geometry, and proper sheet margin framing (plus optional plotted PDF verification).",
            input_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string" },
                    "space": { "type": "string", "default": "all", "description": "Space to verify: all (default), model, paper, or layout:<name>" },
                    "paper": { "type": "string", "default": "auto" },
                    "orientation": { "type": "string", "enum": ["auto", "portrait", "landscape"], "default": "auto" },
                    "margin_mm": { "type": "number" },
                    "margins_mm": {
                        "type": "object",
                        "properties": {
                            "top": { "type": "number" },
                            "right": { "type": "number" },
                            "bottom": { "type": "number" },
                            "left": { "type": "number" }
                        },
                        "required": ["top", "right", "bottom", "left"]
                    },
                    "pdf_path": { "type": "string", "description": "Optional plotted PDF path to also check MediaBox dimensions and margins" },
                    "gap_tolerance": { "type": "number", "default": 5.0 },
                    "include_audit": { "type": "boolean", "default": true },
                    "strict": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "cad_extract_pdf_ref",
            description: "Extract pages (MediaBox in pt/mm), vector path counts, RGB colors, texts with coordinates, and semantic layer classifications (ARQ-PISO, ARQ-PAREDE, ARQ-VEGETACAO, ARQ-COTA, ARQ-TEXTO, etc.) from a reference PDF in pure Rust.",
            input_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string" },
                    "max_texts": { "type": "integer", "default": 200, "minimum": 1, "maximum": 2000 }
                }
            }),
        },
        McpToolSpec {
            name: "cad_export_geojson",
            description: "Export CAD entities (polylines, polygons, hatches with holes, circles, arcs, blocks, and text annotations) to an RFC 7946 GeoJSON FeatureCollection file or inline JSON.",
            input_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string" },
                    "output": { "type": "string", "description": "Optional .geojson output path (omit to return FeatureCollection inline)" },
                    "overwrite": { "type": "boolean", "default": false },
                    "inline": { "type": "boolean", "default": false },
                    "space": { "type": "string", "default": "model" },
                    "filter": filter_schema(),
                    "include_hidden": { "type": "boolean", "default": false },
                    "expand_blocks": { "type": "boolean", "default": true },
                    "include_text": { "type": "boolean", "default": true },
                    "curve_segments": { "type": "integer", "default": 32, "minimum": 8, "maximum": 256 },
                    "strict": { "type": "boolean", "default": false }
                }
            }),
        },
    ]
}

pub fn call_tool(name: &str, args: Value) -> McpToolResult {
    if name == "cad_preview" {
        return handle_preview(args);
    }
    if name == "cad_plot" {
        return handle_plot(args);
    }

    let outcome = match name {
        "cad_inspect" => serde_json::from_value::<inspect::InspectRequest>(args)
            .map_err(|e| CadxError::InvalidOperation(format!("invalid cad_inspect arguments: {e}")))
            .and_then(|req| inspect::run(&req))
            .and_then(|resp| serialize_json(&resp, false)),
        "cad_query" => serde_json::from_value::<query::QueryRequest>(args)
            .map_err(|e| CadxError::InvalidOperation(format!("invalid cad_query arguments: {e}")))
            .and_then(|req| query::run(&req))
            .and_then(|resp| serialize_json(&resp, false)),
        "cad_edit" => serde_json::from_value::<edit::EditRequest>(args)
            .map_err(|e| CadxError::InvalidOperation(format!("invalid cad_edit arguments: {e}")))
            .and_then(|req| edit::run(&req))
            .and_then(|resp| serialize_json(&resp, false)),
        "cad_generate" => serde_json::from_value::<generate::GenerateRequest>(args)
            .map_err(|e| {
                CadxError::InvalidOperation(format!("invalid cad_generate arguments: {e}"))
            })
            .and_then(|req| generate::run(&req))
            .and_then(|resp| serialize_json(&resp, false)),
        "cad_convert" => serde_json::from_value::<convert::ConvertRequest>(args)
            .map_err(|e| CadxError::InvalidOperation(format!("invalid cad_convert arguments: {e}")))
            .and_then(|req| convert::run(&req))
            .and_then(|resp| serialize_json(&resp, false)),
        "cad_diff" => serde_json::from_value::<diff::DiffRequest>(args)
            .map_err(|e| CadxError::InvalidOperation(format!("invalid cad_diff arguments: {e}")))
            .and_then(|req| diff::run(&req))
            .and_then(|resp| serialize_json(&resp, false)),
        "cad_lint" => serde_json::from_value::<lint::LintRequest>(args)
            .map_err(|e| CadxError::InvalidOperation(format!("invalid cad_lint arguments: {e}")))
            .and_then(|req| lint::run(&req))
            .and_then(|resp| serialize_json(&resp, false)),
        "cad_takeoff" => serde_json::from_value::<takeoff::TakeoffRequest>(args)
            .map_err(|e| {
                CadxError::InvalidOperation(format!("invalid cad_takeoff arguments: {e}"))
            })
            .and_then(|req| takeoff::run(&req))
            .and_then(|resp| serialize_json(&resp, false)),
        "cad_analyze_parcel" => serde_json::from_value::<parcel::ParcelRequest>(args)
            .map_err(|e| {
                CadxError::InvalidOperation(format!("invalid cad_analyze_parcel arguments: {e}"))
            })
            .and_then(|req| parcel::run(&req))
            .and_then(|resp| serialize_json(&resp, false)),
        "cad_split_area" => serde_json::from_value::<split::SplitRequest>(args)
            .map_err(|e| {
                CadxError::InvalidOperation(format!("invalid cad_split_area arguments: {e}"))
            })
            .and_then(|req| split::run(&req))
            .and_then(|resp| serialize_json(&resp, false)),
        "cad_batch" => serde_json::from_value::<batch::BatchRequest>(args)
            .map_err(|e| {
                CadxError::InvalidOperation(format!("invalid cad_batch arguments: {e}"))
            })
            .and_then(|req| batch::run(&req))
            .and_then(|resp| serialize_json(&resp, false)),
        "cad_verify" => serde_json::from_value::<verify::VerifyRequest>(args)
            .map_err(|e| {
                CadxError::InvalidOperation(format!("invalid cad_verify arguments: {e}"))
            })
            .and_then(|req| verify::run(&req))
            .and_then(|resp| serialize_json(&resp, false)),
        "cad_extract_pdf_ref" => serde_json::from_value::<pdf_ref::PdfRefRequest>(args)
            .map_err(|e| {
                CadxError::InvalidOperation(format!("invalid cad_extract_pdf_ref arguments: {e}"))
            })
            .and_then(|req| pdf_ref::run(&req))
            .and_then(|resp| serialize_json(&resp, false)),
        "cad_export_geojson" => serde_json::from_value::<geojson::GeoJsonRequest>(args)
            .map_err(|e| {
                CadxError::InvalidOperation(format!("invalid cad_export_geojson arguments: {e}"))
            })
            .and_then(|req| geojson::run(&req))
            .and_then(|resp| serialize_json(&resp, false)),
        _ => Err(CadxError::InvalidOperation(format!(
            "unknown tool '{name}'"
        ))),
    };

    wrap_text_outcome(outcome)
}

fn handle_preview(args: Value) -> McpToolResult {
    let parsed = serde_json::from_value::<preview::PreviewRequest>(args)
        .map_err(|e| CadxError::InvalidOperation(format!("invalid cad_preview arguments: {e}")))
        .and_then(|req| preview::run(&req));

    match parsed {
        Ok(mut resp) => {
            let png_b64 = resp.png_base64.take();
            let text = match serialize_json(&resp, false) {
                Ok(t) => t,
                Err(err) => return wrap_text_outcome(Err(err)),
            };
            let mut content = vec![McpToolContent::Text { text }];
            if let Some(data) = png_b64 {
                content.push(McpToolContent::Image {
                    data,
                    mime_type: "image/png".to_string(),
                });
            }
            McpToolResult {
                content,
                is_error: false,
            }
        }
        Err(err) => wrap_text_outcome(Err(err)),
    }
}

fn handle_plot(args: Value) -> McpToolResult {
    let parsed = serde_json::from_value::<plot::PlotRequest>(args)
        .map_err(|e| CadxError::InvalidOperation(format!("invalid cad_plot arguments: {e}")))
        .and_then(|req| plot::run(&req));

    match parsed {
        Ok(mut resp) => {
            let png_b64 = resp.png_base64.take();
            let text = match serialize_json(&resp, false) {
                Ok(t) => t,
                Err(err) => return wrap_text_outcome(Err(err)),
            };
            let mut content = vec![McpToolContent::Text { text }];
            if let Some(data) = png_b64 {
                content.push(McpToolContent::Image {
                    data,
                    mime_type: "image/png".to_string(),
                });
            }
            McpToolResult {
                content,
                is_error: false,
            }
        }
        Err(err) => wrap_text_outcome(Err(err)),
    }
}

fn wrap_text_outcome(outcome: Result<String, CadxError>) -> McpToolResult {
    match outcome {
        Ok(text) => McpToolResult {
            content: vec![McpToolContent::Text { text }],
            is_error: false,
        },
        Err(err) => {
            let text = serialize_json(&err.to_envelope(), false).unwrap_or_else(|_| {
                format!(
                    r#"{{"ok":false,"error":{{"code":"{}","message":"{}"}}}}"#,
                    err.code(),
                    err
                )
            });
            McpToolResult {
                content: vec![McpToolContent::Text { text }],
                is_error: true,
            }
        }
    }
}
