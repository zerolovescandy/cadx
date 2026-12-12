use std::fs;
use std::io;
use std::path::PathBuf;

use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use clap_complete::{generate as gen_completions, Shell};

use crate::cad::geometry::{EntityFilter, NearFilter, RegionFilter, RegionMode};
use crate::cad::io::SpaceSelector;
use crate::cad::ops::{CadOp, ColorInput};
use crate::cad::plot::MarginsMm;
use crate::commands::batch::BatchAction;
use crate::commands::preview::PreviewFormat;
use crate::commands::takeoff::TakeoffFormat;
use crate::commands::{
    batch, convert, diff, edit, generate, geojson, inspect, lint, parcel, pdf_ref, plot, preview,
    query, split, takeoff, verify,
};
use crate::error::CadxError;
use crate::mcp;
use crate::output::serialize_json;

#[derive(Debug, Parser)]
#[command(
    name = "cadx",
    version,
    about = "Ultra-lightweight headless CLI and MCP stdio server for AutoCAD DWG/DXF files"
)]
pub struct Cli {
    /// Pretty-print JSON output (default is compact single-line JSON for low LLM token usage)
    #[arg(long, global = true)]
    pub pretty: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Read a .dwg or .dxf file and return a compact summary (layers, counts, blocks, bounds, units)
    Inspect(InspectArgs),
    /// Filter entities and compute aggregated lengths, areas, and block counts
    Query(QueryArgs),
    /// Apply deterministic operations to a CAD file and write to a new output path (or simulate with --dry-run)
    Edit(EditArgs),
    /// Generate a new .dwg or .dxf drawing from a declarative list of operations
    Generate(GenerateArgs),
    /// Convert between .dwg and .dxf (or between AutoCAD versions) safely
    Convert(ConvertArgs),
    /// Compare two .dwg/.dxf revisions and summarize geometry, layer, block, and modified entity deltas
    Diff(DiffArgs),
    /// Render a 2D SVG or PNG preview of a drawing or filtered region/layer
    Render(RenderArgs),
    /// Run geometric and CAD QA lint checks (duplicates, gaps, broken refs, hidden entities)
    Lint(LintArgs),
    /// Export a bill-of-quantities takeoff table in Markdown, CSV, or JSON
    Takeoff(TakeoffArgs),
    /// Plot a CAD drawing directly to a native vector PDF with exact ISO paper size and mm margins
    Plot(PlotArgs),
    /// Analyze a closed parcel polygon (perimeter, gross/excluded/net area, edges, azimuths, street labels)
    Parcel(ParcelArgs),
    /// Subdivide a closed parcel boundary by exact frontage + net-area percentages (with optional flip)
    Split(SplitArgs),
    /// Run mandatory CAD verification gate (layer 0, closed area polylines, native text/dims, area labels, margins)
    Verify(VerifyArgs),
    /// Extract pages, vectors, texts, and semantic CAD layer suggestions from a reference PDF
    PdfRef(PdfRefArgs),
    /// Export filtered CAD entities to an RFC 7946 GeoJSON FeatureCollection
    ExportGeojson(ExportGeojsonArgs),
    /// Process multiple .dwg/.dxf files in parallel (inspect with duplicate SHA-256 detection, lint, plot, convert)
    Batch(BatchArgs),
    /// Generate shell autocompletion scripts (bash, zsh, fish, powershell, elvish)
    Completions(CompletionsArgs),
    /// Start the headless Model Context Protocol (MCP) JSON-RPC server over stdio
    Mcp,
}

#[derive(Debug, Args)]
pub struct InspectArgs {
    /// Path to input .dwg or .dxf file
    pub file: PathBuf,
    /// Target space: model, paper, all, or layout:<name>
    #[arg(long, default_value = "model")]
    pub space: String,
    /// Run structural consistency audit and report issue summary
    #[arg(long)]
    pub audit: bool,
    /// Fail immediately on any recoverable reader warning
    #[arg(long)]
    pub strict: bool,
    /// Enable conservative recovery repairs for damaged files
    #[arg(long)]
    pub recover: bool,
    /// Maximum layers to return in summary (default 50)
    #[arg(long, default_value_t = 50)]
    pub max_layers: usize,
    /// Maximum blocks to return in summary (default 50)
    #[arg(long, default_value_t = 50)]
    pub max_blocks: usize,
    /// Include *Model_Space and *Paper_Space* blocks in the blocks list
    #[arg(long)]
    pub include_system_blocks: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum BboxModeArg {
    Intersects,
    Inside,
}

#[derive(Debug, Args)]
pub struct QueryArgs {
    /// Path to input .dwg or .dxf file
    pub file: PathBuf,
    /// Target space: model, paper, all, or layout:<name>
    #[arg(long, default_value = "model")]
    pub space: String,
    /// Filter by layer name (supports * and ? wildcards; repeatable)
    #[arg(long = "layer")]
    pub layers: Vec<String>,
    /// Filter by entity type, e.g. LINE, LWPOLYLINE, CIRCLE, INSERT, TEXT, HATCH (repeatable)
    #[arg(long = "type")]
    pub types: Vec<String>,
    /// Filter INSERT entities by block name or dynamic block name (supports * and ?; repeatable)
    #[arg(long = "block")]
    pub blocks: Vec<String>,
    /// Filter by hex entity handle (repeatable)
    #[arg(long = "handle")]
    pub handles: Vec<String>,
    /// Filter by color name/index (red, 1, bylayer, #RRGGBB; repeatable)
    #[arg(long = "color")]
    pub colors: Vec<String>,
    /// Exclude invisible entities and OFF/FROZEN layers
    #[arg(long)]
    pub visible_only: bool,
    /// Filter TEXT/MTEXT/DIMENSION/ATTRIB containing substring (case-insensitive)
    #[arg(long)]
    pub text: Option<String>,
    /// 2D bounding box filter: min_x,min_y,max_x,max_y
    #[arg(long)]
    pub bbox: Option<String>,
    /// 2D bounding box matching mode (intersects or inside)
    #[arg(long, value_enum, default_value_t = BboxModeArg::Intersects)]
    pub bbox_mode: BboxModeArg,
    /// Filter entities whose center lies inside the closed boundary of this hex handle
    #[arg(long)]
    pub inside_handle: Option<String>,
    /// Proximity search: x,y,radius (results sorted nearest-first)
    #[arg(long)]
    pub near: Option<String>,
    /// Recursively expand INSERT/MINSERT blocks into scaled length/area metrics (default false)
    #[arg(long)]
    pub expand_blocks: bool,
    /// Convert output lengths and areas to target unit (mm, cm, m, in, ft)
    #[arg(long = "unit")]
    pub target_unit: Option<String>,
    /// Include exact vertex coordinates and edge lengths/azimuths on matched entities
    #[arg(long)]
    pub include_geometry: bool,
    /// Maximum entity digests to return (1..500; aggregates still cover all matches)
    #[arg(long, default_value_t = 50)]
    pub limit: usize,
    /// Fail immediately on any recoverable reader warning
    #[arg(long)]
    pub strict: bool,
}

#[derive(Debug, Args)]
pub struct EditArgs {
    /// Input .dwg or .dxf file
    pub input: PathBuf,
    /// Output .dwg or .dxf file (required unless --dry-run is passed; must not exist unless --overwrite)
    #[arg(short, long, required_unless_present = "dry_run")]
    pub output: Option<PathBuf>,
    /// Inline JSON array of operations
    #[arg(long, conflicts_with = "ops_file")]
    pub ops: Option<String>,
    /// Path to JSON file containing an array of operations (or {"ops":[...]})
    #[arg(long, conflicts_with = "ops")]
    pub ops_file: Option<PathBuf>,
    /// Simulate operations and report summary/bounds without writing any file
    #[arg(long)]
    pub dry_run: bool,
    /// Require every new entity to specify a semantic layer (reject layer '0')
    #[arg(long)]
    pub require_layers: bool,
    /// Allow overwriting an existing output file
    #[arg(long)]
    pub overwrite: bool,
    /// Override output AutoCAD version (e.g. R12, R2000, R2010, R2018)
    #[arg(long)]
    pub version: Option<String>,
    /// Write binary DXF when output ends in .dxf
    #[arg(long)]
    pub binary_dxf: bool,
    /// Fail immediately on any recoverable reader warning
    #[arg(long)]
    pub strict: bool,
}

#[derive(Debug, Args)]
pub struct GenerateArgs {
    /// Output .dwg or .dxf file (must not exist unless --overwrite is passed)
    #[arg(short, long)]
    pub output: PathBuf,
    /// Inline JSON array of operations
    #[arg(long, conflicts_with_all = ["ops_file", "spec", "spec_file"])]
    pub ops: Option<String>,
    /// Path to JSON file containing an array of operations (or {"ops":[...]})
    #[arg(long, conflicts_with_all = ["ops", "spec", "spec_file"])]
    pub ops_file: Option<PathBuf>,
    /// Inline JSON object matching GenerateRequest (without needing --output inside JSON)
    #[arg(long, conflicts_with_all = ["ops", "ops_file", "spec_file"])]
    pub spec: Option<String>,
    /// Path to JSON spec file containing {"units": ..., "version": ..., "ops": [...]}
    #[arg(long, conflicts_with_all = ["ops", "ops_file", "spec"])]
    pub spec_file: Option<PathBuf>,
    /// Drawing insertion units ($INSUNITS), e.g. mm, cm, m, in, ft (default mm)
    #[arg(long)]
    pub units: Option<String>,
    /// Output AutoCAD version, e.g. R12, R2000, R2013, R2018 (default R2018)
    #[arg(long)]
    pub version: Option<String>,
    /// Write binary DXF when output ends in .dxf
    #[arg(long)]
    pub binary_dxf: bool,
    /// Require every entity to specify a semantic layer (reject layer '0')
    #[arg(long)]
    pub require_layers: bool,
    /// Allow overwriting an existing output file
    #[arg(long)]
    pub overwrite: bool,
}

#[derive(Debug, Args)]
pub struct ConvertArgs {
    /// Input .dwg or .dxf file
    pub input: PathBuf,
    /// Output .dwg or .dxf file
    #[arg(short, long)]
    pub output: PathBuf,
    /// Target AutoCAD version (e.g. R12, R2000, R2010, R2018)
    #[arg(long)]
    pub version: Option<String>,
    /// Write binary DXF when output ends in .dxf
    #[arg(long)]
    pub binary_dxf: bool,
    /// Require every entity to specify a semantic layer (reject layer '0')
    #[arg(long)]
    pub require_layers: bool,
    /// Allow overwriting an existing output file
    #[arg(long)]
    pub overwrite: bool,
    /// Fail immediately on any recoverable reader warning
    #[arg(long)]
    pub strict: bool,
    /// Enable conservative recovery repairs before converting
    #[arg(long)]
    pub recover: bool,
}

#[derive(Debug, Args)]
pub struct DiffArgs {
    /// Baseline .dwg or .dxf file
    pub before: PathBuf,
    /// Revised .dwg or .dxf file
    pub after: PathBuf,
    /// Target space: model, paper, all, or layout:<name>
    #[arg(long, default_value = "model")]
    pub space: String,
    /// Expand INSERT/MINSERT blocks when comparing lengths and areas
    #[arg(long)]
    pub expand_blocks: bool,
    /// Convert lengths/areas to target unit (mm, cm, m, in, ft)
    #[arg(long = "unit")]
    pub target_unit: Option<String>,
    /// Maximum added/removed/modified handles to include (default 50)
    #[arg(long, default_value_t = 50)]
    pub max_changes: usize,
    /// Fail immediately on any recoverable reader warning
    #[arg(long)]
    pub strict: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum RenderFormatArg {
    Svg,
    Png,
}

#[derive(Debug, Args)]
pub struct RenderArgs {
    /// Input .dwg or .dxf file
    pub file: PathBuf,
    /// Output .svg or .png path (if omitted, output is returned inline in JSON)
    #[arg(short, long)]
    pub output: Option<PathBuf>,
    /// Output format (auto-detected from --output extension if omitted; defaults to svg)
    #[arg(long, value_enum)]
    pub format: Option<RenderFormatArg>,
    /// Include inline SVG or base64 PNG in JSON even when --output is set
    #[arg(long)]
    pub inline: bool,
    /// Target space: model, paper, all, or layout:<name>
    #[arg(long, default_value = "model")]
    pub space: String,
    /// Filter by layer name (repeatable)
    #[arg(long = "layer")]
    pub layers: Vec<String>,
    /// Filter by entity type (repeatable)
    #[arg(long = "type")]
    pub types: Vec<String>,
    /// Filter INSERT entities by block name (repeatable)
    #[arg(long = "block")]
    pub blocks: Vec<String>,
    /// 2D viewport crop box: min_x,min_y,max_x,max_y
    #[arg(long)]
    pub bbox: Option<String>,
    /// Output width in pixels
    #[arg(long, default_value_t = 1000)]
    pub width: u32,
    /// Output height in pixels
    #[arg(long, default_value_t = 700)]
    pub height: u32,
    /// Background color (hex or CSS color)
    #[arg(long, default_value = "#11161d")]
    pub bg: String,
    /// Disable coordinate grid and bounds HUD
    #[arg(long)]
    pub no_grid: bool,
    /// Disable TEXT/MTEXT/DIMENSION labels
    #[arg(long)]
    pub no_labels: bool,
    /// Disable automatic PDF Layer Legend panel
    #[arg(long)]
    pub no_legend: bool,
    /// Map a layer name to a legend description: LAYER=Description (repeatable)
    #[arg(long = "layer-desc")]
    pub layer_descs: Vec<String>,
    /// Include invisible entities and entities on OFF/FROZEN layers
    #[arg(long)]
    pub include_hidden: bool,
    /// Render vectors and text in dark monochrome ink
    #[arg(long)]
    pub monochrome: bool,
    /// Visual style: color, monochrome, or architectural (gray walls + terracotta dims)
    #[arg(long)]
    pub style: Option<String>,
    /// AutoCAD .ctb/.stb plot style table file or preset (acad, monochrome, grayscale, screening)
    #[arg(long)]
    pub ctb: Option<String>,
    /// Plot all non-empty Paper Space layouts into a single multi-page PDF
    #[arg(long)]
    pub all_layouts: bool,
    /// Regional typography locale (e.g. pt-BR, en-CA, fr-CA, en-US, es)
    #[arg(long)]
    pub locale: Option<String>,
    /// Allow overwriting an existing output file
    #[arg(long)]
    pub overwrite: bool,
    /// Fail immediately on any recoverable reader warning
    #[arg(long)]
    pub strict: bool,
}

#[derive(Debug, Args)]
pub struct LintArgs {
    /// Input .dwg or .dxf file
    pub file: PathBuf,
    /// Target space: model, paper, all, or layout:<name>
    #[arg(long, default_value = "model")]
    pub space: String,
    /// Max endpoint gap distance to flag nearly-closed polylines (default 5.0)
    #[arg(long, default_value_t = 5.0)]
    pub gap_tolerance: f64,
    /// Tolerance for coincident duplicate lines and stacked texts (default 0.001)
    #[arg(long, default_value_t = 1e-3)]
    pub dup_tolerance: f64,
    /// Maximum sample handles per check (default 20)
    #[arg(long, default_value_t = 20)]
    pub max_samples: usize,
    /// Include acadrust structural database audit
    #[arg(long)]
    pub audit: bool,
    /// Automatically fix safe issues (close nearly-closed polylines, remove zero-length and same-layer duplicate lines, purge unused) into --output
    #[arg(long)]
    pub fix: bool,
    /// Output .dwg/.dxf file when --fix is enabled
    #[arg(short, long)]
    pub output: Option<PathBuf>,
    /// Allow overwriting an existing --output file
    #[arg(long)]
    pub overwrite: bool,
    /// Skip purging unused layers and blocks when --fix is enabled
    #[arg(long)]
    pub no_purge: bool,
    /// Fail immediately on any recoverable reader warning
    #[arg(long)]
    pub strict: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum TakeoffFormatArg {
    Markdown,
    Csv,
    Json,
}

#[derive(Debug, Args)]
pub struct TakeoffArgs {
    /// Input .dwg or .dxf file
    pub file: PathBuf,
    /// Target space: model, paper, all, or layout:<name>
    #[arg(long, default_value = "model")]
    pub space: String,
    /// Filter by layer name (repeatable)
    #[arg(long = "layer")]
    pub layers: Vec<String>,
    /// Filter by entity type (repeatable)
    #[arg(long = "type")]
    pub types: Vec<String>,
    /// Filter INSERT entities by block name (repeatable)
    #[arg(long = "block")]
    pub blocks: Vec<String>,
    /// Exclude invisible entities and OFF/FROZEN layers
    #[arg(long)]
    pub visible_only: bool,
    /// Recursively expand INSERT/MINSERT blocks into scaled length/area metrics
    #[arg(long)]
    pub expand_blocks: bool,
    /// Convert lengths/areas to target unit (mm, cm, m, in, ft)
    #[arg(long = "unit")]
    pub target_unit: Option<String>,
    /// Output table format
    #[arg(long, value_enum, default_value_t = TakeoffFormatArg::Markdown)]
    pub format: TakeoffFormatArg,
    /// Optional output file (.md, .csv, .json)
    #[arg(short, long)]
    pub output: Option<PathBuf>,
    /// Allow overwriting an existing output file
    #[arg(long)]
    pub overwrite: bool,
    /// Fail immediately on any recoverable reader warning
    #[arg(long)]
    pub strict: bool,
}

#[derive(Debug, Args)]
pub struct PlotArgs {
    /// Input .dwg or .dxf file
    pub file: PathBuf,
    /// Output .pdf file path
    #[arg(short, long)]
    pub output: PathBuf,
    /// Optional .png raster preview output path rendered alongside the PDF
    #[arg(long)]
    pub png_output: Option<PathBuf>,
    /// Paper selection: auto (DWG layout standard or ABNT A0 default), A4/A3/A2/A1/A0, or WxH in mm
    #[arg(long, default_value = "auto")]
    pub paper: String,
    /// Orientation: auto, portrait, or landscape
    #[arg(long, default_value = "auto")]
    pub orientation: String,
    /// Uniform margin in millimeters on all 4 sides
    #[arg(long)]
    pub margin_mm: Option<f64>,
    /// Explicit margins in mm as top,right,bottom,left
    #[arg(long)]
    pub margins: Option<String>,
    /// Target space: model, paper, all, or layout:<name>
    #[arg(long, default_value = "model")]
    pub space: String,
    /// Filter by layer name (repeatable)
    #[arg(long = "layer")]
    pub layers: Vec<String>,
    /// Filter by entity type (repeatable)
    #[arg(long = "type")]
    pub types: Vec<String>,
    /// Filter INSERT entities by block name (repeatable)
    #[arg(long = "block")]
    pub blocks: Vec<String>,
    /// 2D plot window box: min_x,min_y,max_x,max_y
    #[arg(long)]
    pub bbox: Option<String>,
    /// Title text printed in the margin footer
    #[arg(long)]
    pub title: Option<String>,
    /// Plot all vectors and text in dark monochrome ink
    #[arg(long)]
    pub monochrome: bool,
    /// Plot style: color, monochrome, or architectural (gray walls + terracotta dims)
    #[arg(long)]
    pub style: Option<String>,
    /// AutoCAD .ctb/.stb plot style table file or preset (acad, monochrome, grayscale, screening)
    #[arg(long)]
    pub ctb: Option<String>,
    /// Plot all non-empty Paper Space layouts into a single multi-page PDF
    #[arg(long)]
    pub all_layouts: bool,
    /// Regional typography locale (e.g. pt-BR, en-CA, fr-CA, en-US, es)
    #[arg(long)]
    pub locale: Option<String>,
    /// Disable the paper margin frame and scale footer
    #[arg(long)]
    pub no_frame: bool,
    /// Disable TEXT/MTEXT/DIMENSION labels
    #[arg(long)]
    pub no_labels: bool,
    /// Disable automatic PDF Layer Legend panel
    #[arg(long)]
    pub no_legend: bool,
    /// Map a layer name to a legend description: LAYER=Description (repeatable)
    #[arg(long = "layer-desc")]
    pub layer_descs: Vec<String>,
    /// Include invisible entities and entities on OFF/FROZEN layers
    #[arg(long)]
    pub include_hidden: bool,
    /// Allow overwriting an existing output PDF
    #[arg(long)]
    pub overwrite: bool,
    /// Fail immediately on any recoverable reader warning
    #[arg(long)]
    pub strict: bool,
}

#[derive(Debug, Args)]
pub struct ParcelArgs {
    /// Input .dwg or .dxf file
    pub file: PathBuf,
    /// Target space: model, paper, all, or layout:<name>
    #[arg(long, default_value = "model")]
    pub space: String,
    /// Explicit handle of the outer parcel polyline/hatch
    #[arg(long)]
    pub boundary_handle: Option<String>,
    /// Layer containing the outer parcel boundary (defaults to largest closed polygon / PERIMETRO)
    #[arg(long)]
    pub boundary_layer: Option<String>,
    /// Exclusion layer(s) such as APP/setbacks (repeatable)
    #[arg(long = "exclude-layer")]
    pub exclude_layers: Vec<String>,
    /// Explicit handle(s) of exclusion polygons (repeatable)
    #[arg(long = "exclude-handle")]
    pub exclude_handles: Vec<String>,
    /// Fail immediately on any recoverable reader warning
    #[arg(long)]
    pub strict: bool,
}

#[derive(Debug, Args)]
pub struct SplitArgs {
    /// Input .dwg or .dxf file
    pub file: PathBuf,
    /// Output .dwg or .dxf path (required unless --dry-run)
    #[arg(short, long)]
    pub output: Option<PathBuf>,
    /// Target space: model, paper, all, or layout:<name>
    #[arg(long, default_value = "model")]
    pub space: String,
    /// Explicit handle of the outer parcel polyline
    #[arg(long)]
    pub boundary_handle: Option<String>,
    /// Layer containing the outer parcel boundary
    #[arg(long)]
    pub boundary_layer: Option<String>,
    /// Exclusion layer(s) such as APP/setbacks (repeatable)
    #[arg(long = "exclude-layer")]
    pub exclude_layers: Vec<String>,
    /// Explicit handle(s) of exclusion polygons (repeatable)
    #[arg(long = "exclude-handle")]
    pub exclude_handles: Vec<String>,
    /// 0-based edge index/indices forming the road frontage (repeatable)
    #[arg(long = "frontage-edge")]
    pub frontage_edges: Vec<usize>,
    /// Select frontage automatically by label substring or cardinal direction (north/south/east/west/norte/sul/leste/oeste/n/s/e/w)
    #[arg(long = "frontage")]
    pub frontage_selector: Option<String>,
    /// Target percentage or weight ratios (comma-separated or repeatable, e.g., 46.15,53.85)
    #[arg(long = "ratios", value_delimiter = ',', required = true)]
    pub ratios: Vec<f64>,
    /// Reverse order along the frontage (invert option A <-> option B)
    #[arg(long)]
    pub flip: bool,
    /// Subdivision solver mode: frontage_and_area (default) or parallel
    #[arg(long)]
    pub mode: Option<String>,
    /// Custom lot names (comma-separated or repeatable)
    #[arg(long = "lot-name", value_delimiter = ',')]
    pub lot_names: Vec<String>,
    /// Custom lot colors (comma-separated, e.g., cyan,green)
    #[arg(long = "lot-color", value_delimiter = ',')]
    pub lot_colors: Vec<String>,
    /// Layer for divider lines (default DIVISA_SUBDIVISAO)
    #[arg(long)]
    pub divider_layer: Option<String>,
    /// Layer prefix for lot boundaries and hatches (default LOTE)
    #[arg(long)]
    pub lot_layer_prefix: Option<String>,
    /// Layer for lot MTEXT labels (default TEXTO_SUBDIVISAO)
    #[arg(long)]
    pub label_layer: Option<String>,
    /// Hatch transparency in 0.0..=0.95 (default 0.65)
    #[arg(long)]
    pub hatch_transparency: Option<f64>,
    /// Text height override for generated MTEXT labels
    #[arg(long)]
    pub label_height: Option<f64>,
    /// Simulate the subdivision without writing the output CAD file
    #[arg(long)]
    pub dry_run: bool,
    /// Allow overwriting an existing output file
    #[arg(long)]
    pub overwrite: bool,
    /// Override output AutoCAD version (R2000..R2018)
    #[arg(long)]
    pub version: Option<String>,
    /// Write binary DXF when saving .dxf
    #[arg(long)]
    pub binary_dxf: bool,
    /// Fail immediately on any recoverable reader warning
    #[arg(long)]
    pub strict: bool,
}

#[derive(Debug, Args)]
pub struct ExportGeojsonArgs {
    /// Input .dwg or .dxf file
    pub file: PathBuf,
    /// Output .geojson path (if omitted, FeatureCollection is returned inline in JSON)
    #[arg(short, long)]
    pub output: Option<PathBuf>,
    /// Include inline GeoJSON FeatureCollection even when --output is set
    #[arg(long)]
    pub inline: bool,
    /// Target space: model, paper, all, or layout:<name>
    #[arg(long, default_value = "model")]
    pub space: String,
    /// Filter by layer name (repeatable)
    #[arg(long = "layer")]
    pub layers: Vec<String>,
    /// Filter by entity type (repeatable)
    #[arg(long = "type")]
    pub types: Vec<String>,
    /// Filter INSERT entities by block name (repeatable)
    #[arg(long = "block")]
    pub blocks: Vec<String>,
    /// 2D bounding box filter: min_x,min_y,max_x,max_y
    #[arg(long)]
    pub bbox: Option<String>,
    /// Include invisible entities and entities on OFF/FROZEN layers
    #[arg(long)]
    pub include_hidden: bool,
    /// Do not expand INSERT blocks (emit INSERT insertion points instead)
    #[arg(long)]
    pub no_expand_blocks: bool,
    /// Omit TEXT/MTEXT point features
    #[arg(long)]
    pub no_text: bool,
    /// Curve tessellation segments per full circle/ellipse (default 32)
    #[arg(long, default_value_t = 32)]
    pub curve_segments: usize,
    /// Allow overwriting an existing output file
    #[arg(long)]
    pub overwrite: bool,
    /// Fail immediately on any recoverable reader warning
    #[arg(long)]
    pub strict: bool,
}

#[derive(Debug, Args)]
pub struct VerifyArgs {
    /// Input .dwg or .dxf file to verify
    pub file: PathBuf,
    /// Target space: all, model, paper, or layout:<name>
    #[arg(long, default_value = "all")]
    pub space: String,
    /// Paper selection to check framing against: auto, A4..A0, or WxH mm
    #[arg(long, default_value = "auto")]
    pub paper: String,
    /// Orientation: auto, portrait, or landscape
    #[arg(long, default_value = "auto")]
    pub orientation: String,
    /// Uniform margin in millimeters on all 4 sides
    #[arg(long)]
    pub margin_mm: Option<f64>,
    /// Explicit margins in mm as top,right,bottom,left
    #[arg(long)]
    pub margins: Option<String>,
    /// Optional plotted .pdf path to verify sheet MediaBox and margins
    #[arg(long)]
    pub pdf: Option<PathBuf>,
    /// Gap tolerance for boundary closure / adjacency checks
    #[arg(long, default_value_t = 5.0)]
    pub gap_tolerance: f64,
    /// Skip structural audit check
    #[arg(long)]
    pub no_audit: bool,
    /// Fail immediately on any recoverable reader warning
    #[arg(long)]
    pub strict: bool,
}

#[derive(Debug, Args)]
pub struct PdfRefArgs {
    /// Input reference .pdf file
    pub file: PathBuf,
    /// Maximum extracted text items to include in compact JSON output
    #[arg(long, default_value_t = 200)]
    pub max_texts: usize,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum BatchActionArg {
    Inspect,
    Lint,
    Plot,
    Convert,
}

#[derive(Debug, Args)]
pub struct BatchArgs {
    /// Action to execute across matched files
    #[arg(long, value_enum)]
    pub action: BatchActionArg,
    /// Input files, directories, or glob patterns (repeatable)
    #[arg(required = true)]
    pub inputs: Vec<String>,
    /// Output directory (required for plot and convert actions)
    #[arg(long)]
    pub output_dir: Option<PathBuf>,
    /// ISO paper size for batch plot (A4..A0)
    #[arg(long)]
    pub paper: Option<String>,
    /// Orientation for batch plot (auto, portrait, landscape)
    #[arg(long)]
    pub orientation: Option<String>,
    /// Uniform margin in mm for batch plot
    #[arg(long)]
    pub margin_mm: Option<f64>,
    /// Monochrome ink for batch plot
    #[arg(long)]
    pub monochrome: bool,
    /// Disable frame/footer for batch plot
    #[arg(long)]
    pub no_frame: bool,
    /// Target extension for batch convert (dxf or dwg)
    #[arg(long)]
    pub target_ext: Option<String>,
    /// Target AutoCAD version for batch convert
    #[arg(long)]
    pub version: Option<String>,
    /// Allow overwriting existing files in output_dir
    #[arg(long)]
    pub overwrite: bool,
    /// Fail immediately on any recoverable reader warning
    #[arg(long)]
    pub strict: bool,
}

#[derive(Debug, Args)]
pub struct CompletionsArgs {
    /// Target shell (bash, zsh, fish, powershell, elvish)
    #[arg(value_enum)]
    pub shell: Shell,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum OpsPayload {
    Array(Vec<CadOp>),
    Wrapped {
        ops: Vec<CadOp>,
        #[serde(default)]
        units: Option<String>,
        #[serde(default)]
        version: Option<String>,
    },
}

fn parse_bbox(raw: &str, mode: BboxModeArg) -> Result<RegionFilter, CadxError> {
    let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
    if parts.len() != 4 {
        return Err(CadxError::InvalidFilter(format!(
            "bbox must have 4 comma-separated numbers min_x,min_y,max_x,max_y, got '{raw}'"
        )));
    }
    let parse_num = |s: &str| -> Result<f64, CadxError> {
        s.parse::<f64>().map_err(|_| {
            CadxError::InvalidFilter(format!("invalid number '{s}' in bbox '{raw}'"))
        })
    };
    let region = RegionFilter {
        min_x: parse_num(parts[0])?,
        min_y: parse_num(parts[1])?,
        max_x: parse_num(parts[2])?,
        max_y: parse_num(parts[3])?,
        mode: match mode {
            BboxModeArg::Intersects => RegionMode::Intersects,
            BboxModeArg::Inside => RegionMode::Inside,
        },
    };
    region.validate()?;
    Ok(region)
}

fn parse_near(raw: &str) -> Result<NearFilter, CadxError> {
    let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
    if parts.len() != 3 {
        return Err(CadxError::InvalidFilter(format!(
            "near must have 3 comma-separated numbers x,y,radius, got '{raw}'"
        )));
    }
    let parse_num = |s: &str| -> Result<f64, CadxError> {
        s.parse::<f64>().map_err(|_| {
            CadxError::InvalidFilter(format!("invalid number '{s}' in near '{raw}'"))
        })
    };
    let near = NearFilter {
        x: parse_num(parts[0])?,
        y: parse_num(parts[1])?,
        radius: parse_num(parts[2])?,
    };
    near.validate()?;
    Ok(near)
}

fn parse_margins_csv(raw: &str) -> Result<MarginsMm, CadxError> {
    let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
    if parts.len() != 4 {
        return Err(CadxError::InvalidOperation(format!(
            "margins '{raw}' must have 4 comma-separated mm values: top,right,bottom,left"
        )));
    }
    let p = |s: &str| -> Result<f64, CadxError> {
        s.parse::<f64>().map_err(|_| {
            CadxError::InvalidOperation(format!("invalid number '{s}' in margins '{raw}'"))
        })
    };
    Ok(MarginsMm {
        top: p(parts[0])?,
        right: p(parts[1])?,
        bottom: p(parts[2])?,
        left: p(parts[3])?,
    })
}

fn parse_layer_descs(items: Vec<String>) -> Result<std::collections::BTreeMap<String, String>, CadxError> {
    let mut map = std::collections::BTreeMap::new();
    for raw in items {
        let Some((k, v)) = raw.split_once('=') else {
            return Err(CadxError::InvalidOperation(format!(
                "layer-desc '{raw}' must use LAYER=Description format"
            )));
        };
        let layer = k.trim();
        if layer.is_empty() {
            return Err(CadxError::InvalidOperation(format!(
                "empty layer name in layer-desc '{raw}'"
            )));
        }
        map.insert(layer.to_string(), v.trim().to_string());
    }
    Ok(map)
}

fn load_ops_payload(inline: Option<String>, file: Option<PathBuf>) -> Result<OpsPayload, CadxError> {
    let raw = match (inline, file) {
        (Some(s), None) => s,
        (None, Some(path)) => fs::read_to_string(&path).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                CadxError::FileNotFound(path.display().to_string())
            } else {
                CadxError::IoError(e.to_string())
            }
        })?,
        (None, None) => {
            return Err(CadxError::InvalidOperation(
                "provide either --ops <json> or --ops-file <path>".to_string(),
            ))
        }
        (Some(_), Some(_)) => unreachable!("clap conflicts_with prevents both"),
    };
    serde_json::from_str::<OpsPayload>(&raw)
        .map_err(|e| CadxError::InvalidOperation(format!("invalid operations JSON: {e}")))
}

pub fn execute(cli: Cli) -> Result<Option<String>, CadxError> {
    let pretty = cli.pretty;
    match cli.command {
        Command::Inspect(args) => {
            let req = inspect::InspectRequest {
                path: args.file,
                space: SpaceSelector::parse(&args.space)?,
                audit: args.audit,
                strict: args.strict,
                recover: args.recover,
                max_layers: args.max_layers,
                max_blocks: args.max_blocks,
                include_system_blocks: args.include_system_blocks,
            };
            let resp = inspect::run(&req)?;
            Ok(Some(serialize_json(&resp, pretty)?))
        }
        Command::Query(args) => {
            let region = args
                .bbox
                .as_deref()
                .map(|raw| parse_bbox(raw, args.bbox_mode))
                .transpose()?;
            let near = args.near.as_deref().map(parse_near).transpose()?;
            let req = query::QueryRequest {
                path: args.file,
                space: SpaceSelector::parse(&args.space)?,
                filter: EntityFilter {
                    layers: args.layers,
                    types: args.types,
                    blocks: args.blocks,
                    handles: args.handles,
                    colors: args.colors,
                    visible_only: args.visible_only,
                    text_contains: args.text,
                    region,
                    inside_polygon: None,
                    inside_handle: args.inside_handle,
                    near,
                },
                expand_blocks: args.expand_blocks,
                target_unit: args.target_unit,
                include_geometry: args.include_geometry,
                limit: args.limit,
                strict: args.strict,
            };
            let resp = query::run(&req)?;
            Ok(Some(serialize_json(&resp, pretty)?))
        }
        Command::Edit(args) => {
            let ops = match load_ops_payload(args.ops, args.ops_file)? {
                OpsPayload::Array(ops) => ops,
                OpsPayload::Wrapped { ops, .. } => ops,
            };
            let req = edit::EditRequest {
                input: args.input,
                output: args.output,
                ops,
                overwrite: args.overwrite,
                dry_run: args.dry_run,
                require_layers: args.require_layers,
                version: args.version,
                binary_dxf: args.binary_dxf,
                strict: args.strict,
            };
            let resp = edit::run(&req)?;
            Ok(Some(serialize_json(&resp, pretty)?))
        }
        Command::Generate(args) => {
            let (ops, spec_units, spec_version) = if args.spec.is_some() || args.spec_file.is_some()
            {
                match load_ops_payload(args.spec, args.spec_file)? {
                    OpsPayload::Array(ops) => (ops, None, None),
                    OpsPayload::Wrapped {
                        ops,
                        units,
                        version,
                    } => (ops, units, version),
                }
            } else {
                match load_ops_payload(args.ops, args.ops_file)? {
                    OpsPayload::Array(ops) => (ops, None, None),
                    OpsPayload::Wrapped {
                        ops,
                        units,
                        version,
                    } => (ops, units, version),
                }
            };
            let req = generate::GenerateRequest {
                output: args.output,
                version: args.version.or(spec_version),
                units: args.units.or(spec_units),
                binary_dxf: args.binary_dxf,
                overwrite: args.overwrite,
                require_layers: args.require_layers,
                ops,
            };
            let resp = generate::run(&req)?;
            Ok(Some(serialize_json(&resp, pretty)?))
        }
        Command::Convert(args) => {
            let req = convert::ConvertRequest {
                input: args.input,
                output: args.output,
                version: args.version,
                binary_dxf: args.binary_dxf,
                overwrite: args.overwrite,
                strict: args.strict,
                recover: args.recover,
            };
            let resp = convert::run(&req)?;
            Ok(Some(serialize_json(&resp, pretty)?))
        }
        Command::Diff(args) => {
            let req = diff::DiffRequest {
                before: args.before,
                after: args.after,
                space: SpaceSelector::parse(&args.space)?,
                expand_blocks: args.expand_blocks,
                target_unit: args.target_unit,
                max_changes: args.max_changes,
                strict: args.strict,
            };
            let resp = diff::run(&req)?;
            Ok(Some(serialize_json(&resp, pretty)?))
        }
        Command::Render(args) => {
            let region = args
                .bbox
                .as_deref()
                .map(|raw| parse_bbox(raw, BboxModeArg::Intersects))
                .transpose()?;
            let format = args.format.map(|f| match f {
                RenderFormatArg::Svg => PreviewFormat::Svg,
                RenderFormatArg::Png => PreviewFormat::Png,
            });
            let req = preview::PreviewRequest {
                path: args.file,
                output: args.output,
                format,
                overwrite: args.overwrite,
                inline_svg: args.inline,
                space: SpaceSelector::parse(&args.space)?,
                filter: EntityFilter {
                    layers: args.layers,
                    types: args.types,
                    blocks: args.blocks,
                    ..Default::default()
                },
                region,
                width: args.width,
                height: args.height,
                background: args.bg,
                show_grid: !args.no_grid,
                show_labels: !args.no_labels,
                include_hidden: args.include_hidden,
                monochrome: args.monochrome,
                style: args.style,
                ctb: args.ctb,
                locale: args.locale,
                strict: args.strict,
            };
            let resp = preview::run(&req)?;
            Ok(Some(serialize_json(&resp, pretty)?))
        }
        Command::Lint(args) => {
            let req = lint::LintRequest {
                path: args.file,
                space: SpaceSelector::parse(&args.space)?,
                gap_tolerance: args.gap_tolerance,
                dup_tolerance: args.dup_tolerance,
                max_samples: args.max_samples,
                include_audit: args.audit,
                strict: args.strict,
                fix: args.fix,
                output: args.output,
                overwrite: args.overwrite,
                fix_purge: !args.no_purge,
            };
            let resp = lint::run(&req)?;
            Ok(Some(serialize_json(&resp, pretty)?))
        }
        Command::Takeoff(args) => {
            let format = match args.format {
                TakeoffFormatArg::Markdown => TakeoffFormat::Markdown,
                TakeoffFormatArg::Csv => TakeoffFormat::Csv,
                TakeoffFormatArg::Json => TakeoffFormat::Json,
            };
            let req = takeoff::TakeoffRequest {
                path: args.file,
                space: SpaceSelector::parse(&args.space)?,
                filter: EntityFilter {
                    layers: args.layers,
                    types: args.types,
                    blocks: args.blocks,
                    visible_only: args.visible_only,
                    ..Default::default()
                },
                expand_blocks: args.expand_blocks,
                target_unit: args.target_unit,
                format,
                output: args.output,
                overwrite: args.overwrite,
                strict: args.strict,
            };
            let resp = takeoff::run(&req)?;
            Ok(Some(serialize_json(&resp, pretty)?))
        }
        Command::Plot(args) => {
            let region = args
                .bbox
                .as_deref()
                .map(|raw| parse_bbox(raw, BboxModeArg::Intersects))
                .transpose()?;
            let margins_mm = args.margins.as_deref().map(parse_margins_csv).transpose()?;
            let req = plot::PlotRequest {
                path: args.file,
                output: args.output,
                png_output: args.png_output,
                paper: args.paper,
                orientation: args.orientation,
                margin_mm: args.margin_mm,
                margins_mm,
                space: SpaceSelector::parse(&args.space)?,
                filter: EntityFilter {
                    layers: args.layers,
                    types: args.types,
                    blocks: args.blocks,
                    visible_only: !args.include_hidden,
                    ..Default::default()
                },
                region,
                show_frame: !args.no_frame,
                show_labels: !args.no_labels,
                show_legend: !args.no_legend,
                layer_descriptions: parse_layer_descs(args.layer_descs)?,
                include_hidden: args.include_hidden,
                monochrome: args.monochrome,
                style: args.style,
                ctb: args.ctb,
                all_layouts: args.all_layouts,
                locale: args.locale,
                title: args.title,
                overwrite: args.overwrite,
                strict: args.strict,
                inline_png: false,
                preview_width: 1200,
                preview_height: 850,
            };
            let resp = plot::run(&req)?;
            Ok(Some(serialize_json(&resp, pretty)?))
        }
        Command::Parcel(args) => {
            let req = parcel::ParcelRequest {
                path: args.file,
                space: SpaceSelector::parse(&args.space)?,
                boundary_handle: args.boundary_handle,
                boundary_layer: args.boundary_layer,
                exclude_layers: args.exclude_layers,
                exclude_handles: args.exclude_handles,
                strict: args.strict,
            };
            let resp = parcel::run(&req)?;
            Ok(Some(serialize_json(&resp, pretty)?))
        }
        Command::Split(args) => {
            let lot_colors = args
                .lot_colors
                .into_iter()
                .map(ColorInput::Name)
                .collect();
            let req = split::SplitRequest {
                input: args.file,
                output: args.output,
                space: SpaceSelector::parse(&args.space)?,
                boundary_handle: args.boundary_handle,
                boundary_layer: args.boundary_layer,
                exclude_layers: args.exclude_layers,
                exclude_handles: args.exclude_handles,
                frontage_edges: args.frontage_edges,
                frontage_selector: args.frontage_selector,
                ratios: args.ratios,
                flip: args.flip,
                mode: args.mode,
                lot_names: args.lot_names,
                lot_colors,
                divider_layer: args.divider_layer,
                lot_layer_prefix: args.lot_layer_prefix,
                label_layer: args.label_layer,
                hatch_transparency: args.hatch_transparency,
                label_height: args.label_height,
                overwrite: args.overwrite,
                dry_run: args.dry_run,
                version: args.version,
                binary_dxf: args.binary_dxf,
                strict: args.strict,
            };
            let resp = split::run(&req)?;
            Ok(Some(serialize_json(&resp, pretty)?))
        }
        Command::Batch(args) => {
            let action = match args.action {
                BatchActionArg::Inspect => BatchAction::Inspect,
                BatchActionArg::Lint => BatchAction::Lint,
                BatchActionArg::Plot => BatchAction::Plot,
                BatchActionArg::Convert => BatchAction::Convert,
            };
            let req = batch::BatchRequest {
                inputs: args.inputs,
                action,
                output_dir: args.output_dir,
                paper: args.paper,
                orientation: args.orientation,
                margin_mm: args.margin_mm,
                monochrome: args.monochrome,
                show_frame: !args.no_frame,
                target_ext: args.target_ext,
                version: args.version,
                overwrite: args.overwrite,
                strict: args.strict,
            };
            let resp = batch::run(&req)?;
            Ok(Some(serialize_json(&resp, pretty)?))
        }
        Command::Verify(args) => {
            let margins_mm = args.margins.as_deref().map(parse_margins_csv).transpose()?;
            let req = verify::VerifyRequest {
                path: args.file,
                space: SpaceSelector::parse(&args.space)?,
                paper: args.paper,
                orientation: args.orientation,
                margin_mm: args.margin_mm,
                margins_mm,
                pdf_path: args.pdf,
                gap_tolerance: args.gap_tolerance,
                include_audit: !args.no_audit,
                strict: args.strict,
            };
            let resp = verify::run(&req)?;
            Ok(Some(serialize_json(&resp, pretty)?))
        }
        Command::PdfRef(args) => {
            let req = pdf_ref::PdfRefRequest {
                path: args.file,
                max_texts: args.max_texts,
            };
            let resp = pdf_ref::run(&req)?;
            Ok(Some(serialize_json(&resp, pretty)?))
        }
        Command::ExportGeojson(args) => {
            let region = args
                .bbox
                .as_deref()
                .map(|raw| parse_bbox(raw, BboxModeArg::Intersects))
                .transpose()?;
            let req = geojson::GeoJsonRequest {
                path: args.file,
                output: args.output,
                overwrite: args.overwrite,
                inline: args.inline,
                space: SpaceSelector::parse(&args.space)?,
                filter: EntityFilter {
                    layers: args.layers,
                    types: args.types,
                    blocks: args.blocks,
                    ..Default::default()
                },
                region,
                include_hidden: args.include_hidden,
                expand_blocks: !args.no_expand_blocks,
                include_text: !args.no_text,
                curve_segments: args.curve_segments,
                strict: args.strict,
            };
            let resp = geojson::run(&req)?;
            Ok(Some(serialize_json(&resp, pretty)?))
        }
        Command::Completions(args) => {
            let mut cmd = Cli::command();
            gen_completions(args.shell, &mut cmd, "cadx", &mut io::stdout());
            Ok(None)
        }
        Command::Mcp => {
            mcp::serve_stdio()?;
            Ok(None)
        }
    }
}
