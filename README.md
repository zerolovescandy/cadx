# cadx

CLI e servidor MCP (`stdio`) ultra-leve, rápido e *headless* em **Rust** para inspeção, consulta espacial/quantitativa, subdivisão de glebas/terrenos (`parcel` / `split`), plotagem vetorial PDF nativa com margens em mm (`plot`), processamento em lote paralelo (`batch`), auditoria QA (`lint`), comparação de revisões (`diff`), renderização **SVG/PNG multimodal**, conversão e edição determinística de arquivos AutoCAD **DWG** e **DXF** (R12–R2018+).

Projetado com a mesma filosofia de ferramentas como `sculta` e `fastsh`:
- **Binário único nativo** sem AutoCAD (`accoreconsole`), `ODAFileConverter`, Python (`ezdxf`/`pymupdf`), Node ou runtimes assíncronos pesados.
- **Baixo consumo de tokens**: saídas em JSON compacto de linha única (`--pretty` opcional), texto MTEXT higienizado e coordenadas arredondadas para 4 casas decimais.
- **Visão multimodal para agentes MCP**: `cad_preview` (`format="png"`) e `cad_plot` (`inline_png: true`) rasterizam em memória via `resvg` + `tiny-skia` e devolvem `image/png` diretamente no MCP.
- **Leitura veloz com `mmap` + cache LRU**: leituras DWG por *memory-map*, hash `sha256` em `inspect` para detectar duplicatas idênticas e cache em memória invalidado em gravações.
- **Segurança por padrão**: gravação atômica via arquivo temporário + troca atômica e proteção contra sobrescrita (`OUTPUT_EXISTS`) sem `--overwrite`, além de `--dry-run`.
- **Semântica CAD fiel**: respeita layers `OFF`/`FROZEN`, herança de layer `"0"` em blocos, conversão automática por `BlockRecord.units`, `INSERT`/`MINSERT`, `ATTRIB`, blocos dinâmicos (`*U...`), espaços (`model`, `paper`, `layout:<nome>`, `all`), estilos (`line_weight`, `line_type`, `transparency`, máscara e alinhamento em `MTEXT`), áreas de `HATCH` (com furos), `SOLID` e polilinhas com `bulge`.

---

## Estrutura do Projeto

```text
.
├── Cargo.toml
├── LICENSE
├── README.md
├── install.ps1
├── skills/
│   └── cadx/SKILL.md         # Skill do Antigravity (MCP + CLI + regras normativas)
├── src/
│   ├── main.rs               # Entrypoint CLI + tratamento estruturado de erros
│   ├── lib.rs                # Exporta módulos para binário e testes de integração
│   ├── error.rs              # CadxError + ErrorEnvelope JSON estruturado
│   ├── output/
│   │   └── mod.rs            # Normalização numérica e serialização JSON compacta
│   ├── cad/
│   │   ├── mod.rs
│   │   ├── cache.rs          # Cache LRU em memória invalidado em gravações
│   │   ├── ctb.rs            # Parser .ctb/.stb (PIA/zlib e texto) + presets (monochrome, grayscale, screening)
│   │   ├── geojson.rs        # Exportador RFC 7946 GeoJSON (polilinhas, polígonos, hachuras com furos, blocos)
│   │   ├── text.rs           # Limpeza de MTEXT + códigos clássicos %%c/%%d/%%p/%%u/%%o/%%nnn
│   │   ├── units.rs          # Tabela $INSUNITS, $MEASUREMENT e conversões lineares/área
│   │   ├── io.rs             # Leitura mmap/failsafe/recover, sha256, gravação atômica e espaços/layouts
│   │   ├── geometry.rs       # Métricas, estilos, vértices/arestas exatos, polígono/proximidade
│   │   ├── ops.rs            # 29 operações determinísticas (incl. configure_layout ABNT A0 + Viewport)
│   │   ├── parcel.rs         # Motor booleano 2D (i_overlay), APP/setbacks, biseção de testada + área
│   │   ├── pdf_ref.rs        # Extrator puro-Rust de PDFs de referência + mapeamento semântico de layers
│   │   ├── plot.rs           # Plotter PDF vetorial puro-Rust (pdf-writer): ABNT A0, margens e Viewports
│   │   └── render.rs         # Renderizador SVG 2D + rasterizador PNG (resvg/tiny-skia) com Viewports
│   ├── commands/
│   │   ├── mod.rs
│   │   ├── inspect.rs        # Resumo + padrões existentes (STYLE/DIMSTYLE/carimbo/layout) + sha256
│   │   ├── query.rs          # Filtros espaciais/atributos + include_geometry + quantitativos
│   │   ├── edit.rs           # Edição segura para novo arquivo (ou --dry-run)
│   │   ├── generate.rs       # Geração determinística de DWG/DXF
│   │   ├── geojson.rs        # Exportação RFC 7946 GeoJSON (CLI export-geojson / MCP cad_export_geojson)
│   │   ├── convert.rs        # Conversão DWG <-> DXF, versões e .geojson
│   │   ├── diff.rs           # Deltas agregados e entidades modificadas (moved/layer/text/geom)
│   │   ├── preview.rs        # Preview SVG ou PNG (inline base64 / arquivo)
│   │   ├── plot.rs           # Plotagem PDF vetorial + PNG opcional (--png-output) + auditoria de margens
│   │   ├── pdf_ref.rs        # Extração de referências PDF e classificação de layers semânticos
│   │   ├── parcel.rs         # Análise de gleba/terreno (áreas bruta/APP/útil, arestas, confronto)
│   │   ├── split.rs          # Subdivisão exata por % de testada + área útil (com --flip)
│   │   ├── verify.rs         # Gate obrigatório de auditoria final (layer 0, polígonos fechados, cotas, margens)
│   │   ├── batch.rs          # Execução paralela via rayon (inspect/lint/plot/convert + duplicatas)
│   │   ├── lint.rs           # QA geométrico (duplicatas, segmentos abertos/soltos, layer 0, cotas falsas, textos)
│   │   └── takeoff.rs        # Planilha de quantitativos em Markdown, CSV ou JSON
│   ├── cli/
│   │   └── mod.rs            # Adaptador CLI (clap + clap_complete)
│   └── mcp/
│       ├── mod.rs            # Loop JSON-RPC 2.0 síncrono sobre stdin/stdout
│       ├── protocol.rs       # Tipos JSON-RPC / MCP (text + image multimodal)
│       └── tools.rs          # Schemas detalhados (oneOf ops) e dispatcher das 15 tools MCP
└── tests/
    └── integration_tests.rs  # Testes roundtrip DWG/DXF, espacial, QA, PNG e MCP stdio
```

---

## Compilação

```bash
# Build rápido de release
cargo build --release

# Build compacto para distribuição (opt-level="s", thin LTO)
cargo build --profile dist
```

Para rodar os testes:

```bash
cargo test
```

### Instalação rápida (Windows)

```powershell
# Compila o binário enxuto (--profile dist), instala em %LOCALAPPDATA%\cadx e ~/.cargo/bin,
# adiciona ao PATH do usuário, registra no mcp_config.json e instala a skill cadx no Antigravity
powershell -ExecutionPolicy Bypass -File .\install.ps1

# Ou instalar apenas o CLI diretamente via Cargo:
cargo install --path .
```

---

## Uso via CLI

### 1. Inspeção, consulta espacial e quantitativos (`inspect` / `query` / `takeoff`)

```bash
cadx inspect planta.dwg --audit
cadx query planta.dwg --layer WALLS --visible-only --unit m
cadx query planta.dwg --inside-handle 1A4 --type INSERT --expand-blocks
cadx query planta.dwg --near 2500,3000,1500 --limit 10
cadx takeoff planta.dwg --visible-only --expand-blocks --unit m --format csv --output orcamento.csv
```

### 2. Auditoria de QA geométrica (`lint`)

```bash
cadx lint planta.dwg --gap-tolerance 5.0 --audit --pretty
cadx lint planta.dwg --fix --output planta_corrigida.dwg --pretty
```

### 3. Gerar, editar e comparar revisões (`generate` / `edit` / `diff`)

```bash
cadx edit planta.dwg --dry-run --ops '[{"op":"purge"}]'
cadx edit planta.dwg --output planta_rev2.dwg --ops '[
  {"op":"rename_layer","from":"WALLS","to":"PAREDES"},
  {"op":"edit_layer","name":"AUX","off":true}
]'
cadx diff planta.dwg planta_rev2.dwg --expand-blocks --unit m
```

### 4. Análise e subdivisão de glebas/terrenos (`parcel` / `split`)

```bash
# Medir área bruta, APP excluída, área útil, arestas com azimute e rótulos de rua próximos
cadx parcel terreno.dwg --boundary-layer PERIMETRO --exclude-layer APP

# Subdividir em 46,15% / 53,85% equilibrando testada na rua e área útil (excluindo APP)
cadx split terreno.dwg --output divisao_opt1.dwg --boundary-layer PERIMETRO --exclude-layer APP \
  --frontage "Rua Carlos Chagas" --ratios 46.15,53.85

# Opção invertida (--flip)
cadx split terreno.dwg --output divisao_opt2.dwg --boundary-layer PERIMETRO --exclude-layer APP \
  --frontage "Rua Carlos Chagas" --ratios 46.15,53.85 --flip
```

### 5. Plotagem PDF vetorial, processamento em lote e autocompletar (`plot` / `batch` / `convert` / `render` / `completions`)

```bash
# Plotagem automática: segue o layout do DWG ou usa ABNT A0 (1189x841 mm, margens 25/10/10/10 mm) + PNG visual opcional
cadx plot arquitetura.dwg --output prancha_A0.pdf --png-output prancha_A0.png --ctb monochrome --layer-desc "ARQ-PISO=Piso Ceramico" --layer-desc "ARQ-VEGETACAO=Area Verde"

# Plotagem multi-página com todos os layouts do Paper Space no mesmo PDF
cadx plot arquitetura.dwg --output caderno_completo.pdf --all-layouts --ctb grayscale

# Exportar desenho ou gleba para GeoJSON (RFC 7946)
cadx export-geojson terreno.dwg --output terreno.geojson
cadx convert terreno.dwg --output terreno.geojson

# Configurar Paper Space ABNT A0 + carimbo + Viewport 1:50 mantendo Model Space em escala real 1:1
cadx generate planta.dwg --units m --require-layers --ops '[
  {"op":"add_rect","layer":"ARQ-PISO","origin":[0,0],"width":10,"height":5},
  {"op":"add_dimension","layer":"ARQ-COTA","kind":"aligned","start":[0,0],"end":[10,0],"offset":1.5},
  {"op":"add_area_label","target_layer":"ARQ-PISO","prefix":"SALA","layer":"ARQ-TEXTO","height":0.5,"include_perimeter":true},
  {"op":"configure_layout","layout_name":"Prancha A0","paper":"A0","scale":"1:50","project":"Projeto Residencial","title":"Planta Baixa"}
]'

# Extrair elementos, vetores, textos e layers semânticos sugeridos de um PDF de referência
cadx pdf-ref referencia_cliente.pdf --pretty

# Gate obrigatório de auditoria final antes de concluir a tarefa (também confere PDF plotado)
cadx verify planta.dwg --pdf prancha_A0.pdf --pretty

# Inspecionar uma pasta em paralelo (detecta arquivos duplicados via SHA-256)
cadx batch --action inspect ./projetos

# Plotar todos os .dwg em paralelo (padrão A0/DWG ou explícito)
cadx batch --action plot "./projetos/*.dwg" --output-dir ./projetos/A1 --paper A1 --margin-mm 40

cadx query terreno.dwg --layer PERIMETRO --include-geometry
cadx convert planta.dwg --output planta.dxf --version R2013
cadx render planta.dwg --output preview.png --width 1200 --height 800
cadx completions powershell > cadx.ps1
```

### Padrões de Engenharia e Boas Práticas Nativas

O servidor MCP (`initialize.instructions`), o validador QA (`lint`) e o gate obrigatório (`verify`) reforçam os padrões normativos:
1. **Geometria e anotações nativas (`1:1` no Model Space):** ambientes, pisos e perímetros são desenhados como `LWPOLYLINE` fechada (nunca segmentos soltos); textos e cotas usam exclusivamente entidades nativas `TEXT`/`MTEXT`/`DIMENSION`. O desenho fica em escala real `1:1` no Model Space e escalas (`1:50`, `1:100`) ficam nas `Viewport`s do Paper Space (`configure_layout`).
2. **Herdar padrão DWG e default ABNT A0 (`1189x841 mm`, margens `25/10/10/10 mm`):** `cad_inspect.standards` expõe `STYLE`, `DIMSTYLE`, `LTYPE`, carimbos e configurações de layout existentes. Em pranchas novas, `configure_layout` e `cad_plot` adotam ABNT A0 por padrão com margens `25 mm` esquerda / `10 mm` demais e carimbo estruturado, exportando PDF vetorial e PNG (`--png-output`).
3. **Mapeamento de PDFs de referência (`pdf-ref`):** extrai textos, coordenadas, vetores e cores de PDFs em Rust puro (`flate2`) e classifica cada componente em layers semânticas (`ARQ-PISO`, `ARQ-PAREDE`, `ARQ-VEGETACAO`, `ARQ-COTA`, `ARQ-TEXTO`), evitando geometria na layer `"0"`.
4. **Áreas sempre medidas no CAD, layers não-plotáveis e auditoria `verify`:** `add_area_label` mede polígonos/exclusões diretamente da geometria, desviando automaticamente de mobiliário (`avoid_furniture: true`). Polígonos auxiliares de cálculo de área devem ficar em `ARQ-AREA` (ou `plottable: false`) para serem medidos sem aparecer na plotagem final. `add_furniture` aceita `facing`, `against_wall` (`0°` = frente Sul/`-Y`) e `anchor` (`top_left`, `bottom_right`, `back`, etc.) para encosto rente a paredes e cantos. `verify` / `cad_verify` valida layer `"0"` vazia, polilinhas fechadas, cotas/textos nativos, ausência de texto sobre mobiliário (`text_overlaps_furniture`), compatibilidade das áreas anotadas e enquadramento nas margens.

---

## Uso como Servidor MCP (`stdio`)

```json
{
  "mcpServers": {
    "cadx": {
      "command": "C:/caminho/para/cadx.exe",
      "args": ["mcp"]
    }
  }
}
```

#### Ferramentas MCP expostas (16 tools)
- `cad_inspect` — Leitura rápida em cache + resumo de layers, blocos (com blocos dinâmicos), `standards` (`STYLE`/`DIMSTYLE`/`LTYPE`/carimbos), layouts, unidades, hash `sha256`, limites e auditoria.
- `cad_query` — Filtros por espaço, layer, tipo, cor, visibilidade, bloco, `ATTRIB`, `MTEXT` limpo (com expansão `%%c`/`%%d`/`%%p`), polígono/handle (`inside_handle`), proximidade (`near`) e `include_geometry` (vértices, arestas e azimutes exatos).
- `cad_edit` — Aplicação determinística de operações CAD (com `line_weight`, `line_type`, `transparency` e máscara/alinhamento em `MTEXT`) em um novo arquivo (`overwrite: false` e `dry_run: true`).
- `cad_generate` — Criação de `.dwg` ou `.dxf` do zero com unidades e schema `oneOf` completo das operações.
- `cad_convert` — Conversão segura entre `.dwg`, `.dxf` (versões R12–R2018+) e `.geojson`.
- `cad_diff` — Comparação entre revisões com deltas de metragem, área, layers, blocos e `modified_entities` por handle.
- `cad_preview` — Preview SVG ou PNG multimodal (`image/png` direto para agentes visuais), respeitando estilos, tabelas `.ctb`/`.stb`, `WIPEOUT`, `Viewport`s (com `frozen_layers`, recorte poligonal e `twist_angle`), layers ocultos e unidades de bloco.
- `cad_plot` — Plotagem PDF vetorial nativa (A4–A0 ou `WxH mm`, incluindo `--all-layouts` multi-página) com margens exatas em mm, tabelas `.ctb`/`.stb`, `WIPEOUT`, `Viewport`s completos, hachuras com padrão explícito, texto WinAnsi pesquisável e conferência automática `actual_margins_mm`/`margin_ok` (PNG inline opcional).
- `cad_export_geojson` — Exporta entidades filtradas (polilinhas, polígonos, hachuras com furos, blocos expandidos e textos) para GeoJSON RFC 7946 em arquivo ou inline.
- `cad_analyze_parcel` — Extrai vértices, arestas, comprimentos, azimutes, direções cardeais, confrontantes próximos, área bruta, exclusões (`APP`), área útil e ponto interior de rótulo (*pole of inaccessibility*).
- `cad_split_area` — Subdivisão booleana exata por % (ex.: `46.15 / 53.85`) na testada + área útil (com `flip`), gerando polígonos, hachuras transparentes, divisa tracejada e `MTEXT` com máscara.
- `cad_batch` — Execução paralela via `rayon` (`inspect` com detecção de duplicatas `sha256`, `lint`, `plot`, `convert`) sobre arquivos, diretórios ou wildcards.
- `cad_lint` — QA geométrico (linhas duplicadas, polilinhas quase fechadas, layer `"0"`, texto explodido em linhas, rótulos de área divergentes do CAD, entidades ocultas, XREFs quebrados, textos sobrepostos) com reparo automático seguro (`fix: true` + `output`).
- `cad_extract_pdf_ref` — Leitor puro-Rust de PDFs de referência que extrai páginas, vetores, cores RGB, textos com coordenadas e sugestões automáticas de layers semânticos (`ARQ-PISO`, `ARQ-PAREDE`, `ARQ-VEGETACAO`, `ARQ-COTA`, `ARQ-TEXTO`, etc.).
- `cad_verify` — Gate obrigatório de auditoria final antes de concluir qualquer entrega CAD (valida layer `"0"` vazia, polilinhas de área fechadas, anotações nativas, compatibilidade de áreas medidas e enquadramento nas margens da prancha/PDF).
- `cad_takeoff` — Exportação de quantitativos em Markdown, CSV ou JSON.
