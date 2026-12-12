---
name: cadx
description: Inspect, query, edit, generate, subdivide parcels, plot ABNT vector PDFs/PNGs, extract reference PDFs, and verify AutoCAD DWG/DXF drawings headlessly in pure Rust using the cadx CLI and stdio MCP server (no AutoCAD or Python required).
---

# cadx — Headless AutoCAD DWG/DXF CLI & MCP Skill

`cadx` is a single-binary pure-Rust tool and 16-tool MCP server (`stdio`) for reading, querying, editing, generating, analyzing/subdividing parcels, plotting vector PDFs + PNG previews, exporting GeoJSON, extracting reference PDFs, and verifying AutoCAD `.dwg` and `.dxf` files headlessly with compact token-efficient JSON outputs.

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

Exposed MCP tools (16 tools):
- `cad_inspect` — Fast mmap + LRU-cached summary of version, units, space bounds, layers, blocks (including dynamic blocks), `standards` (`STYLE`, `DIMSTYLE`, `LTYPE`, title-block candidates, layout plot settings), layouts, SHA-256 hash, and optional audit.
- `cad_query` — Filter by space, layer, entity type, color, visibility, block, `ATTRIB`, cleaned `MTEXT`, polygon containment (`inside_handle`), proximity (`near`), and `include_geometry` (exact vertices, edge lengths, azimuths).
- `cad_edit` — Deterministic editing across 44 operations (including `set_locale`, `add_walls` with `solid`/`ansi31`/`drywall`, `add_door` `hinged`/`sliding`/`double`, `add_window`, `add_column`, `add_section_line`, `add_projection`, `add_stair`, `add_furniture` parametric CAD furniture & fixtures library, `add_shrub`, `add_view_title`, `add_north_arrow`, `add_entry_arrow`, `add_level_mark`, `add_scale_bar`, `add_area_table`, `configure_layout` with `executive`/`compact`/`minimal` sheet templates, `include_legend_box`, `notes`, `revisions` & `Viewport`) writing to a new output file (`overwrite: false`, `dry_run: true`).
- `cad_generate` — Create `.dwg`/`.dxf` from scratch with units, `--require-layers`, regional formatting (`set_locale`), and declarative architectural & CAD operations.
- `cad_convert` — Safe conversion between `.dwg`, `.dxf` (AutoCAD versions `R12`–`R2018`), and `.geojson`.
- `cad_diff` — Revision diff summarizing entity deltas, unit-converted lengths/areas, layers, blocks, and `modified_entities`.
- `cad_preview` — SVG or multimodal PNG preview (`image/png`) supporting Paper Space `Viewport`s (`frozen_layers`, polygonal clips, `twist_angle`), `WIPEOUT`, `.ctb`/`.stb` pen tables (`ctb`), `locale`, and `style` (`architectural` | `monochrome` | `color`).
- `cad_lint` — Geometric & CAD QA (`duplicates`, `open_area_boundaries`, `non_native_dimensions`, `layer_zero`, `exploded_stroke_text`, `unverified_area_labels` vs `verified_area_labels`, `hidden`, `broken_xrefs`, `overlapping_texts`, optional `audit`) plus safe auto-repair (`fix: true` + `output`).
- `cad_takeoff` — Bill-of-quantities export in Markdown, CSV, or JSON.
- `cad_plot` — Pure-Rust vector PDF plotter (follows existing DWG layout or defaults to ABNT A0 `1189x841 mm` with `25/10/10/10 mm` margins; supports `all_layouts: true` multi-page PDFs), `.ctb`/`.stb` plot styles (`ctb`), `style` (`architectural`, `monochrome`, `color`) + `locale`, `WIPEOUT` masking, explicit `HatchPatternLine` rendering, `Viewport`s (`frozen_layers`, polygonal clips, `twist_angle`) + `LEGENDA / LAYERS`, optional `png_output` raster preview, and automatic `actual_margins_mm`/`margin_ok` verification.
- `cad_export_geojson` — Export filtered CAD geometry, hatches with holes, expanded blocks, and cleaned text annotations to an RFC 7946 GeoJSON `FeatureCollection`.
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
cadx plot planta.dwg --output prancha_A0.pdf --png-output prancha_A0.png --style architectural --locale pt-BR
cadx plot planta.dwg --output caderno.pdf --all-layouts --ctb monochrome
cadx export-geojson terreno.dwg --output terreno.geojson
cadx lint planta.dwg --fix --output planta_corrigida.dwg
cadx parcel terreno.dwg --boundary-layer PERIMETRO --exclude-layer APP
cadx split terreno.dwg --output divisao.dwg --boundary-layer PERIMETRO --exclude-layer APP --frontage "Rua Principal" --ratios 46.15,53.85
cadx verify planta.dwg --pdf prancha_A0.pdf --pretty
cadx batch --action inspect ./projetos
```

## 2. Pre-Project Briefing & Regionality (Ask Before Generating New Drawings)

Before generating a brand-new architectural plan or technical sheet (`cad_generate`), if the user has **not** already provided these choices in their prompt, pause and ask concisely using structured multiple-choice questions (`ask_question` in Antigravity / `AskUserQuestion` in Claude Code):

1. **Idioma / Padrão Regional (`set_locale`)**: Adequar automaticamente ao país/norma do usuário:
   - `pt-BR`: vírgula decimal (`,`), vãos em **cm** (`90 x 210`), rótulos ABNT (`QUADRO DE AREAS`, `NOTAS GERAIS`, `ESCALA`).
   - `en-CA` / `en-GB`: ponto decimal (`.`), vãos em **mm** (`900 x 2100`), rótulos em inglês (`AREA SCHEDULE`, `GENERAL NOTES`, `SCALE`).
   - `fr-CA`: vírgula (`,`), vãos em **mm**, rótulos em francês (`TABLEAU DES SURFACES`).
   - `en-US`: ponto (`.`), vãos em **polegadas** (`in`).
   - `es`: vírgula (`,`), vãos em **cm**, rótulos em espanhol (`CUADRO DE AREAS`).
2. **Finalidade e Modelo de Prancha (`sheet_template`)**: Uso pessoal/faculdade (`minimal` 30 mm ou `compact` 48 mm) vs. projeto profissional/executivo (`executive` com bloco de folha destacado, coluna técnica com `notes`, `include_legend_box`, `revisions`, pilares `add_column` e mobiliário `add_furniture`).
3. **Dados do Projeto / Carimbo**: Nome do projeto/obra (`project`), cliente (`client`), responsável técnico (`author`, `registration`) e endereço (`address`).
4. **Estilo Gráfico e Quadro de Áreas**: Plotagem arquitetônica contemporânea (`style: "architectural"` + `wall_style: "solid"` `#cfd4da` + pilares `#3a3f47`) ou PB estrito (`monochrome`); incluir tabela automática no canto superior direito (`configure_layout.area_table_layers`)? (Sim / Não)
5. **Formato de Prancha e Escala**: Seleção automática (`"paper": "auto"` entre A3/A2/A1/A0 em `1:50` ou `1:100`) ou folha/escala fixa?
6. **Mobiliário e Elementos Extras**: Inserir blocos reais de mobiliário e louças (`add_furniture`: `sofa_3`, `sofa_l`, `dining_table_4`, `bed_double`, `nightstand`, `wardrobe`, `kitchen_counter`, `toilet`, `sink_vanity`, `shower`, `bathtub`, `outdoor_set` etc.), portas de correr/duplas (`door_type`), escadas (`add_stair`), árvores/arbustos reais (`add_shrub` com `scale >= 1.2` suave na grama), cotas de nível (`add_level_mark`) e projeções de cobertura (`add_projection`)? *(Regra estrita: **NUNCA** adicione `add_section_line` sem que o respectivo corte exista na prancha/arquivo, e **NUNCA** adicione `add_scale_bar` a menos que seja explicitamente pedido.)*

> Skip questions already answered by the user, or when executing targeted edits, conversions, or inspections on an existing file.

## 3. Mandatory CAD & Architectural Quality Rules (Zero AI-CAD Defects)

1. **Inspect existing DWG standards first**: Run `cad_inspect` (`cadx inspect`) before editing an existing drawing to preserve and inherit its layers, `standards.text_styles`, `standards.dim_styles`, title-block candidates, and layout paper/margins. Never overwrite original files.
2. **Keep Model Space at `1:1` with native entities & contemporary graphic hierarchy**:
   - Draw rooms, floors, setbacks, and perimeters as closed `LWPOLYLINE` (`closed: true`). Use `add_walls` with `wall_style: "solid"` (soft cool-gray `#cfd4da` infill + strong `0.50 mm` cut outline) or `"ansi31"` / `"drywall"`, plus `add_column` for `#3a3f47` concrete columns.
   - Use native `TEXT`/`MTEXT` and `DIMENSION`. Area labels support bold headers + smaller metrics via `add_area_label` + `locale`.
3. **Regional opening units & clean circulation**:
   - Let `set_locale` format ALL door/window dimensions according to the user's region (`cm` for `pt-BR`/`es`, `mm` for `en-CA`/`fr-CA`/`en-GB`, `in` for `en-US`), never meters, and NEVER place opaque text masks over door swing arcs.
   - Leave `10–20 cm` jamb offsets (*bonecas*) next to perpendicular walls; keep exterior partial dimension chains summing mathematically to the overall exterior span.
4. **Never invent areas, avoid phantom elements & keep the right-hand technical column organized**:
   - Always measure closed CAD geometry via `cad_query`, `cad_analyze_parcel`, or emit `add_area_label` directly from entity handles/layers.
   - Keep the main floor plan centered as the sheet hero. Dock `notes`, `include_legend_box`, `area_table_layers`, and `revisions` cleanly inside the **right-hand technical column** above the Carimbo via `configure_layout`, NEVER floating next to rooms in Model Space.
   - **No Phantom Section Lines / Scale Bars**: NEVER place `add_section_line` (`CORTE A-A`) unless the corresponding section view exists in the drawing/sheet or was explicitly requested; do NOT add `add_scale_bar` unless explicitly requested; keep landscaping/grass hatches light (`GRASS` `scale >= 1.2`, 1–3 delicate CAD trees/shrubs).
5. **Furniture orientation, flush corners, collision-free labels & non-plot area polygons**:
   - **Orientation**: Always pass `against_wall` (e.g., `"north"`, `"south"`, `"east"`, `"west"`) or `facing` on `add_furniture` (note `angle_deg: 0` has the back at `+Y` and front facing **South `-Y`**). Never place sofas, beds, desks, or toilets facing into a wall.
   - **Flush corners/walls**: Always pass `anchor` (`"top_left"`, `"top_right"`, `"bottom_left"`, `"bottom_right"`, `"back"`, etc.) at the exact interior wall corner/face coordinate so wardrobes, beds, counters, and sofas sit 100% flush with zero aspect-ratio gaps.
   - **Text vs. furniture**: Omit `position` in `add_area_label` (default `avoid_furniture: true`) so room labels automatically dodge furniture; `cad_verify` checks `text_overlaps_furniture`.
   - **Non-plottable area polygons**: Put calculation-only room polygons on `ARQ-AREA` (or any layer with `plottable: false`) so `add_area_label` and `area_table_layers` measure them while `cad_plot` / `cad_preview` omit them from the final PDF/PNG.
6. **Extract PDF references into semantic layers**: When given a reference PDF, run `cad_extract_pdf_ref` (`cadx pdf-ref`) first and place all geometry onto semantic layers (`ARQ-PISO`, `ARQ-PAREDE`, `ARQ-PILAR`, `ARQ-MOBILIARIO`, `ARQ-LOUCAS`, `ARQ-CORTE`, `ARQ-PROJECAO`, `ARQ-VEGETACAO`, `ARQ-PAISAGISMO`, `ARQ-COTA`, `ARQ-TEXTO`), avoiding layer `"0"` (`require_layers: true`).
7. **ABNT / Executive sheets & `architectural` plot style**: Use `configure_layout` with `"paper": "auto"`, `sheet_template: "executive"` | `"compact"` | `"minimal"`, margins **25 mm left, 10 mm top/right/bottom**, and scaled `Viewport` (`1:50` or `1:100`). Export with `--style architectural` (muted charcoal cuts, warm terracotta dimensions, soft olive landscaping) or `--monochrome`.
8. **Always run `cad_verify` + Visual QA Loop before finishing**: Before concluding any CAD task, execute `cad_verify` (`cadx verify <file> --pdf <output.pdf>`), export PDF + PNG (`cad_plot` with `png_output`), AND visually inspect the PNG to confirm `passed: true`, `margin_ok: true`, unbroken door arcs, zero furniture/text overlaps, and clean corner placement.
