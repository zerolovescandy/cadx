pub mod protocol;
pub mod tools;

use std::io::{self, BufRead, BufReader, BufWriter, Write};

use serde_json::{json, Value};

use crate::error::CadxError;
use crate::mcp::protocol::{JsonRpcRequest, JsonRpcResponse, DEFAULT_PROTOCOL_VERSION};
use crate::mcp::tools::{call_tool, list_tools};

/// Start the synchronous MCP JSON-RPC 2.0 server over process `stdin`/`stdout`.
pub fn serve_stdio() -> Result<(), CadxError> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let reader = BufReader::new(stdin.lock());
    let writer = BufWriter::new(stdout.lock());
    serve_io(reader, writer)
}

/// Serve MCP JSON-RPC 2.0 line-delimited messages over arbitrary `BufRead` and `Write` streams.
pub fn serve_io<R: BufRead, W: Write>(mut reader: R, mut writer: W) -> Result<(), CadxError> {
    let mut line = String::new();
    loop {
        line.clear();
        let bytes = reader.read_line(&mut line)?;
        if bytes == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let response_opt = handle_line(trimmed);
        if let Some(resp) = response_opt {
            let encoded = serde_json::to_string(&resp)
                .map_err(|e| CadxError::IoError(format!("failed to encode JSON-RPC response: {e}")))?;
            writeln!(writer, "{encoded}")?;
            writer.flush()?;
        }
    }
    Ok(())
}

pub const CADX_MCP_INSTRUCTIONS: &str = "\
CAD Engineering & Drawing Rules for cadx:\n\
0. PRE-PROJECT ARCHITECTURAL BRIEFING & REGIONALITY (ASK BEFORE DRAWING): Whenever the user asks to create a new CAD floor plan, architectural drawing, or technical sheet and has NOT already specified these preferences in their prompt, pause and ask concisely using structured questions (`ask_question` in Antigravity / `AskUserQuestion` in Claude Code) before calling `cad_generate`:\n\
   - Region / Locale (`set_locale`): Match user language & local standards (`pt-BR` = `,` decimal + openings in `cm` + ABNT Carimbo; `en-CA` / `en-GB` = `.` decimal + openings in `mm` + English Area Schedule; `fr-CA` = `,` decimal + `mm` + French schedule; `en-US` = `.` + `in`; `es` = `,` + `cm`).\n\
   - Purpose & sheet template (`sheet_template`): Personal / study (`minimal` 30mm or `compact` 48mm title block) vs. Professional / executive (`executive` with giant sheet badge, right-hand technical column with `notes`, `include_legend_box`, `revisions`, structural columns `add_column`, and real CAD furniture `add_furniture`).\n\
   - Project & Title Block metadata: Project name (`project`), client/owner (`client`), and (if professional) technical author (`author`), CAU/CREA (`registration`), and site address (`address`).\n\
   - Graphic style & Area schedule: Contemporary architectural rendering (`cad_plot` / `cad_preview` `style: \"architectural\"` paired with `wall_style: \"solid\"`) vs strict black-and-white (`monochrome`); include top-right corner Area Schedule (`configure_layout.area_table_layers`)? (Yes / No).\n\
   - Sheet format & scale: Auto sheet (`\"paper\": \"auto\"` selecting A3/A2/A1/A0) at `1:50`/`1:100` or a specific fixed sheet size/scale.\n\
   - Extra architectural elements: Real CAD furniture/fixtures (`add_furniture`: `sofa_3`, `bed_double`, `dining_table_4`, `kitchen_counter`, `toilet`, `sink_vanity`, `shower`, `bathtub`, `outdoor_set`, etc.), doors (`hinged`/`sliding`/`double`), stairs (`add_stair`), roof projections (`add_projection`), CAD trees/shrubs (`add_shrub` in `ARQ-PAISAGISMO`), floor-level marks (`add_level_mark`), or (only if explicitly requested) section lines (`add_section_line`) or graphical scale bar.\n\
   Skip any item already provided in the prompt, or when performing targeted edits/tests on an existing drawing.\n\
1. NATIVE GEOMETRY & ANNOTATIONS: Always draw rooms, floors, and perimeters as closed `LWPOLYLINE` (`closed: true`), never loose line loops. Use native `TEXT`/`MTEXT` (`add_text`, `add_mtext`, rich bold+scale formatting `{\\b1;ROOM}\\P{\\H0.82x;A: 20,00 m²}`) and `DIMENSION` (`add_dimension`) — never draw characters or arrows with lines.\n\
2. 1:1 MODEL SPACE & PAPER SPACE VIEWPORTS: Keep all Model Space geometry at real `1:1` scale (respecting file units). Apply plot scales (`1:50`, `1:100`, etc.) only on Paper Space Viewports via `configure_layout`.\n\
3. REGIONAL OPENING UNITS, ARCHITECTURAL ERGONOMICS & CLOSED DIM CHAINS: Always format door & window tags according to active locale (`cm` in `pt-BR`/`es` e.g. `P1` + `90 x 210`; `mm` in `en-CA`/`fr-CA`/`en-GB` e.g. `D1` + `900 x 2100`; `in` in `en-US`), never meters, and NEVER place opaque text masks over door swing arcs. Leave `10–20 cm` jamb offsets (bonecas) from perpendicular walls so doors fold flat cleanly without colliding; ensure exterior partial dimension chains sum mathematically to the overall exterior dimension.\n\
4. CAD-MEASURED AREAS ONLY & NO PHANTOM ELEMENTS: Never invent, estimate, or hardcode areas — measure closed CAD entities via `cad_query` / `cad_analyze_parcel` or place `add_area_label` linked to handles. Keep the main plan centered as the hero and dock `notes`, `include_legend_box`, `area_table_layers`, and `revisions` inside the right-hand technical column above the Carimbo (`configure_layout`), NEVER floating next to rooms. STRICT NO-PHANTOM RULE: NEVER draw `add_section_line` (`CORTE A-A`) unless a corresponding section drawing actually exists in the file/sheet or was explicitly requested; NEVER add `add_scale_bar` unless explicitly requested.\n\
5. INHERIT STANDARDS & CONTEMPORARY ARCHITECTURAL GRAPHICS: Always run `cad_inspect` on existing DWG/DXF files first to preserve layers, `STYLE`, `DIMSTYLE`, title blocks, and layouts (never overwrite originals). For new architecture/engineering sheets, prefer `wall_style: \"solid\"` (`#cfd4da` soft gray infill + `0.50 mm` cut contour), `add_column` (`#3a3f47` concrete infill), `add_projection`, architectural/compass `add_north_arrow` (`style: \"architectural\"` | `\"compass\"` | `\"chevron\"`), subtle `GRASS` hatch (`scale >= 1.2`) with 1–3 CAD trees/shrubs (`add_shrub`), `add_view_title`, and `configure_layout` (`\"paper\": \"auto\"`, margins `25/10/10/10 mm`), plotting with `style: \"architectural\"` (or `\"monochrome\"` when B&W is required).\n\
6. FURNITURE ORIENTATION, FLUSH CORNERS, COLLISION-FREE LABELS & NON-PLOT AREA POLYGONS: (a) ALWAYS pass `against_wall` (or `facing`) on `add_furniture` (note `angle_deg=0` has back at `+Y` and front facing South/`-Y`; never let sofas, beds, desks, or toilets face into a wall). (b) ALWAYS pass `anchor` (`\"top_left\"`, `\"top_right\"`, `\"bottom_left\"`, `\"bottom_right\"`, `\"back\"`) at the exact interior wall face/corner coordinate so wardrobes, beds, counters, and sofas sit 100% flush with zero awkward corner gaps. (c) Omit `position` in `add_area_label` (default `avoid_furniture: true`) so room labels automatically dodge furniture; `cad_verify` enforces zero `text_overlaps_furniture`. (d) Place area-calculation-only room polygons on `ARQ-AREA` (or any layer with `plottable: false`) so `add_area_label` and `area_table_layers` measure them cleanly while `cad_plot`/`cad_preview` hide them from the final sheet.\n\
7. PDF REFERENCES & SEMANTIC LAYERS: When given a reference PDF, run `cad_extract_pdf_ref` to extract vectors, texts, and classify every element onto semantic layers (`ARQ-PISO`, `ARQ-PAREDE`, `ARQ-PILAR`, `ARQ-MOBILIARIO`, `ARQ-LOUCAS`, `ARQ-CORTE`, `ARQ-PROJECAO`, `ARQ-VEGETACAO`, `ARQ-PAISAGISMO`, `ARQ-COTA`, `ARQ-TEXTO`). Never leave project geometry on layer `0` (`require_layers: true`).\n\
8. MANDATORY VERIFICATION & VISUAL QA LOOP: Always run `cad_verify`, export vector PDF + PNG (`cad_plot` with `png_output`), AND visually inspect the rendered PNG before finishing to catch overlapping texts, broken door arcs, colliding furniture, unclosed chains, or clipped tables.";

fn handle_line(raw: &str) -> Option<JsonRpcResponse> {
    let req: JsonRpcRequest = match serde_json::from_str(raw) {
        Ok(r) => r,
        Err(e) => {
            return Some(JsonRpcResponse::err(
                None,
                -32700,
                format!("parse error: {e}"),
            ));
        }
    };

    // Notifications (no `id`) must not produce a JSON-RPC response.
    let is_notification = req.id.is_none();

    if req.jsonrpc.as_deref() != Some("2.0") {
        if is_notification {
            return None;
        }
        return Some(JsonRpcResponse::err(
            req.id,
            -32600,
            "invalid request: jsonrpc must be \"2.0\"",
        ));
    }

    match req.method.as_str() {
        "notifications/initialized" | "notifications/cancelled" => None,
        "initialize" => {
            if is_notification {
                return None;
            }
            let client_version = req
                .params
                .as_ref()
                .and_then(|p| p.get("protocolVersion"))
                .and_then(|v| v.as_str())
                .unwrap_or(DEFAULT_PROTOCOL_VERSION);

            let negotiated = match client_version {
                "2025-03-26" | "2024-11-05" => client_version,
                _ => DEFAULT_PROTOCOL_VERSION,
            };

            Some(JsonRpcResponse::ok(
                req.id,
                json!({
                    "protocolVersion": negotiated,
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "cadx",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": CADX_MCP_INSTRUCTIONS
                }),
            ))
        }
        "ping" => {
            if is_notification {
                None
            } else {
                Some(JsonRpcResponse::ok(req.id, json!({})))
            }
        }
        "tools/list" => {
            if is_notification {
                return None;
            }
            Some(JsonRpcResponse::ok(
                req.id,
                json!({ "tools": list_tools() }),
            ))
        }
        "tools/call" => {
            if is_notification {
                return None;
            }
            let Some(params) = req.params else {
                return Some(JsonRpcResponse::err(
                    req.id,
                    -32602,
                    "invalid params: expected object with 'name'",
                ));
            };
            let Some(name) = params.get("name").and_then(|v| v.as_str()) else {
                return Some(JsonRpcResponse::err(
                    req.id,
                    -32602,
                    "invalid params: missing tool 'name'",
                ));
            };
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| Value::Object(Default::default()));
            let result = call_tool(name, arguments);
            let value = serde_json::to_value(result).unwrap_or_else(|e| {
                json!({
                    "content": [{ "type": "text", "text": format!("serialization error: {e}") }],
                    "isError": true
                })
            });
            Some(JsonRpcResponse::ok(req.id, value))
        }
        other => {
            if is_notification {
                None
            } else {
                Some(JsonRpcResponse::err(
                    req.id,
                    -32601,
                    format!("method not found: {other}"),
                ))
            }
        }
    }
}
