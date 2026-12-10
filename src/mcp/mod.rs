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

const CADX_MCP_INSTRUCTIONS: &str = "\
CAD Engineering & Drawing Rules for cadx:\n\
1. NATIVE GEOMETRY & ANNOTATIONS: Always draw rooms, floors, and perimeters as closed `LWPOLYLINE` (`closed: true`), never loose line loops. Use native `TEXT`/`MTEXT` (`add_text`, `add_mtext`) and `DIMENSION` (`add_dimension`) — never draw characters or arrows with lines.\n\
2. 1:1 MODEL SPACE & PAPER SPACE VIEWPORTS: Keep all Model Space geometry at real `1:1` scale (respecting file units). Apply plot scales (`1:50`, `1:100`, etc.) only on Paper Space Viewports via `configure_layout`.\n\
3. CAD-MEASURED AREAS ONLY: Never invent, estimate, or hardcode areas. Always measure closed CAD entities via `cad_query` / `cad_analyze_parcel` or place `add_area_label` linked directly to entity handles.\n\
4. INHERIT STANDARDS & ABNT A0 DEFAULT: Always run `cad_inspect` on existing DWG/DXF files first to inherit layers, `STYLE`, `DIMSTYLE`, title blocks, and layouts. For new architecture/engineering sheets, configure Paper Space in ABNT **A0** (`1189x841 mm`, margins left `25 mm`, top/right/bottom `10 mm`) with carimbo via `configure_layout`, adjusting to A1/A2/A3 only if scale demands. Export vector PDF (and optional PNG via `png_output`) with `cad_plot`.\n\
5. PDF REFERENCES & SEMANTIC LAYERS: When given a reference PDF, run `cad_extract_pdf_ref` to extract vectors, texts, and classify every element onto semantic layers (`ARQ-PISO`, `ARQ-PAREDE`, `ARQ-VEGETACAO`, `ARQ-COTA`, `ARQ-TEXTO`). Never leave project geometry on layer `0`.\n\
6. MANDATORY VERIFICATION GATE (`cad_verify`): Always run `cad_verify` before finishing any CAD task to confirm: zero geometry on layer `0`, closed area boundaries, native annotations, measured area accuracy, and proper sheet margin framing.";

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
