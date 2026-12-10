---
name: cadx
description: Inspect, query, edit, generate, subdivide parcels, plot ABNT vector PDFs/PNGs, extract reference PDFs, and verify AutoCAD DWG/DXF drawings headlessly in pure Rust using the cadx CLI and stdio MCP server (no AutoCAD or Python required).
---

# cadx — Headless AutoCAD DWG/DXF CLI & MCP Skill

`cadx` is a single-binary pure-Rust tool and 15-tool MCP server (`stdio`) for reading, querying, editing, generating, analyzing/subdividing parcels, plotting vector PDFs + PNG previews, extracting reference PDFs, and verifying AutoCAD `.dwg` and `.dxf` files headlessly with compact token-efficient JSON outputs.

## 1. Choose Your Interface

### Option A — MCP Server (preferred for interactive AI workflows)
```json
{
  "mcpServers": {
    "cadx": {
      "command": "C:\\Users\\Pichau\\AppData\\Local\\cadx\\cadx.exe",
      "args": ["mcp"]
    }
  }
}
```

Exposed MCP tools (15 tools):
- `cad_inspect` — Fast mmap + LRU-cached summary of version, units, space bounds, layers, blocks (including dynamic blocks), `standards` (`STYLE`, `DIMSTYLE`, `LTYPE`, title-block candidates, layout plot settings), layouts, SHA-256 hash, and optional audit.
- `cad_query` — Filter by space, layer, entity type, color, visibility, block, `ATTRIB`, cleaned `MTEXT`, polygon containment (`inside_handle`), proximity (`near`), and `include_geometry` (exact vertices, edge lengths, azimuths).
- `cad_edit` — Deterministic editing across 29 operations (including `configure_layout` ABNT A0 + `Viewport`, `line_weight`, `line_type`, `transparency`, `MTEXT` mask) writing to a new output file (`overwrite: false`, `dry_run: true`).
- `cad_generate` — Create `.dwg`/`.dxf` from scratch with units, `--require-layers`, and declarative operations.
- `cad_convert` — Safe conversion between `.dwg` and `.dxf` and AutoCAD versions (`R12`–`R2018`).
- `cad_diff` — Revision diff summarizing entity deltas, unit-converted lengths/areas, layers, blocks, and `modified_entities`.
- `cad_preview` — SVG or multimodal PNG preview (`image/png`) supporting Paper Space `Viewport`s and styles.
- `cad_lint` — Geometric & CAD QA (`duplicates`, `open_area_boundaries`, `non_native_dimensions`, `layer_zero`, `exploded_stroke_text`, `unverified_area_labels` vs `verified_area_labels`, `hidden`, `broken_xrefs`, `overlapping_texts`).
- `cad_takeoff` — Bill-of-quantities export in Markdown, CSV, or JSON.
- `cad_plot` — Pure-Rust vector PDF plotter (follows existing DWG layout or defaults to ABNT A0 `1189x841 mm` with `25/10/10/10 mm` margins), renders `Viewport`s + `LEGENDA / LAYERS`, optional `png_output` raster preview, and automatic `actual_margins_mm`/`margin_ok` verification.
- `cad_extract_pdf_ref` — Pure-Rust reference PDF parser (`flate2`) extracting MediaBox sizes, vectors, RGB colors, texts with coordinates, and semantic layer classifications (`ARQ-PISO`, `ARQ-PAREDE`, `ARQ-VEGETACAO`, `ARQ-COTA`, `ARQ-TEXTO`, `AMB-APP`, `TOP-PERIMETRO`).
- `cad_analyze_parcel` — Extract vertices, edge lengths, azimuths, cardinal bearings, nearest street labels, gross/excluded (`APP`)/net areas, and interior label placement.
- `cad_split_area` — Boolean subdivision by exact frontage + net-area percentages (e.g., `46.15 / 53.85`, with `flip`).
- `cad_batch` — Parallel batch processing (`inspect` with duplicate SHA-256 detection, `lint`, `plot`, `convert`).
- `cad_verify` — Mandatory final QA gate verifying zero project geometry on layer `"0"`, closed area `LWPOLYLINE`s, native `TEXT`/`MTEXT`/`DIMENSION`, verified area annotations, and proper sheet margin framing (+ optional plotted PDF verification).

### Option B — CLI Quick Reference
```bash
cadx inspect planta.dwg --audit
cadx query planta.dwg --layer ARQ-PISO --visible-only --unit m
cadx pdf-ref referencia.pdf --pretty
cadx generate planta.dwg --units m --require-layers --ops '[
  {"op":"add_rect","layer":"ARQ-PISO","origin":[0,0],"width":10,"height":5},
  {"op":"add_dimension","layer":"ARQ-COTA","kind":"aligned","start":[0,0],"end":[10,0],"offset":1.5},
  {"op":"add_area_label","target_layer":"ARQ-PISO","prefix":"SALA","layer":"ARQ-TEXTO","height":0.5,"include_perimeter":true},
  {"op":"configure_layout","layout_name":"Prancha A0","paper":"A0","scale":"1:50","project":"Projeto","title":"Planta Baixa"}
]'
cadx plot planta.dwg --output prancha_A0.pdf --png-output prancha_A0.png
cadx parcel terreno.dwg --boundary-layer PERIMETRO --exclude-layer APP
cadx split terreno.dwg --output divisao.dwg --boundary-layer PERIMETRO --exclude-layer APP --frontage "Rua Principal" --ratios 46.15,53.85
cadx verify planta.dwg --pdf prancha_A0.pdf --pretty
cadx batch --action inspect ./projetos
```

## 2. Mandatory CAD Engineering Workflow

1. **Inspect existing DWG standards first**: Run `cad_inspect` (`cadx inspect`) before editing an existing drawing to preserve and inherit its layers, `standards.text_styles`, `standards.dim_styles`, title-block candidates, and layout paper/margins.
2. **Keep Model Space at `1:1` with native entities**:
   - Always draw rooms, floors, setbacks, and parcel perimeters as closed `LWPOLYLINE` (`closed: true`), never loose line loops.
   - Always use native `TEXT`/`MTEXT` (`add_text`, `add_mtext`) and `DIMENSION` (`add_dimension`), never stroke-drawn characters or manual dimension lines.
3. **Never invent areas**: Always measure closed CAD geometry via `cad_query`, `cad_analyze_parcel`, or emit `add_area_label` directly from entity handles.
4. **Extract PDF references into semantic layers**: When given a reference PDF, run `cad_extract_pdf_ref` (`cadx pdf-ref`) first and place all geometry onto semantic layers (`ARQ-PISO`, `ARQ-PAREDE`, `ARQ-VEGETACAO`, `ARQ-COTA`, `ARQ-TEXTO`), avoiding layer `"0"` (`require_layers: true`).
5. **ABNT A0 sheet & Viewports**: For new architecture/engineering sheets, use `configure_layout` (defaults to ABNT **A0 `1189x841 mm`** with margins **25 mm left, 10 mm top/right/bottom**, structured title block, and scaled `Viewport` such as `1:50` or `1:100`), adjusting to A1/A2/A3 only when project scale requires. Export PDF + `--png-output` (`png_output`) for visual inspection.
6. **Always run `cad_verify` before finishing**: Before concluding any CAD task, execute `cad_verify` (`cadx verify <file> --pdf <output.pdf>`) and ensure `passed: true` and `margin_ok: true`.
