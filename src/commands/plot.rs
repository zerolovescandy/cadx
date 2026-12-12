use std::collections::BTreeMap;
use std::path::PathBuf;

use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::cad::cache::open_cached;
use crate::cad::ctb::PlotStyleTable;
use crate::cad::geometry::{EntityFilter, RegionFilter};
use crate::cad::io::{atomic_write_bytes, ensure_safe_output_path, OpenMode, SpaceSelector};
use crate::cad::locale::CadLocale;
use crate::cad::plot::{
    plot_pdf, plot_pdf_all_layouts, MarginsMm, Orientation, PaperSelection, PlotLegendEntry,
    PlotOptions, PlotPageDigest, PlotStyle,
};
use crate::cad::render::{render_png_from_svg, render_svg, RenderOptions};
use crate::commands::inspect::BoundsDigest;
use crate::error::CadxError;

#[derive(Debug, Clone, Deserialize)]
pub struct PlotRequest {
    pub path: PathBuf,
    pub output: PathBuf,
    #[serde(default)]
    pub png_output: Option<PathBuf>,
    #[serde(default = "default_paper")]
    pub paper: String,
    #[serde(default = "default_orientation")]
    pub orientation: String,
    #[serde(default)]
    pub margin_mm: Option<f64>,
    #[serde(default)]
    pub margins_mm: Option<MarginsMm>,
    #[serde(default)]
    pub space: SpaceSelector,
    #[serde(default)]
    pub filter: EntityFilter,
    #[serde(default)]
    pub region: Option<RegionFilter>,
    #[serde(default = "default_true")]
    pub show_frame: bool,
    #[serde(default = "default_true")]
    pub show_labels: bool,
    #[serde(default = "default_true")]
    pub show_legend: bool,
    #[serde(default)]
    pub layer_descriptions: BTreeMap<String, String>,
    #[serde(default)]
    pub include_hidden: bool,
    #[serde(default)]
    pub monochrome: bool,
    #[serde(default)]
    pub style: Option<String>,
    #[serde(default)]
    pub ctb: Option<String>,
    #[serde(default)]
    pub all_layouts: bool,
    #[serde(default)]
    pub locale: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub strict: bool,
    #[serde(default)]
    pub inline_png: bool,
    #[serde(default = "default_preview_w")]
    pub preview_width: u32,
    #[serde(default = "default_preview_h")]
    pub preview_height: u32,
}

fn default_paper() -> String {
    "auto".to_string()
}
fn default_orientation() -> String {
    "auto".to_string()
}
fn default_true() -> bool {
    true
}
fn default_preview_w() -> u32 {
    1200
}
fn default_preview_h() -> u32 {
    850
}

#[derive(Debug, Serialize)]
pub struct PlotResponse {
    pub ok: bool,
    pub file: String,
    pub output: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub png_output: Option<String>,
    pub paper: String,
    pub paper_source: &'static str,
    pub orientation: String,
    pub page_size_mm: [f64; 2],
    pub requested_margins_mm: MarginsMm,
    pub actual_margins_mm: MarginsMm,
    pub margin_ok: bool,
    pub scale_mm_per_unit: f64,
    pub entities_rendered: usize,
    pub bytes_written: u64,
    pub pages_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<PlotPageDigest>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub legend: Vec<PlotLegendEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<BoundsDigest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub png_base64: Option<String>,
}

pub fn run(req: &PlotRequest) -> Result<PlotResponse, CadxError> {
    ensure_safe_output_path(Some(&req.path), &req.output, req.overwrite)?;
    if let Some(ref png_out) = req.png_output {
        ensure_safe_output_path(Some(&req.path), png_out, req.overwrite)?;
    }

    let paper = PaperSelection::parse(&req.paper)?;
    let orientation = Orientation::parse(&req.orientation)?;
    let margins = req
        .margins_mm
        .or_else(|| req.margin_mm.map(MarginsMm::uniform));

    let mode = if req.strict {
        OpenMode::Strict
    } else {
        OpenMode::Failsafe
    };
    let (loaded, _cache_hit) = open_cached(&req.path, mode)?;
    let doc = &loaded.document;

    let eff_style = PlotStyle::parse(req.style.as_deref(), req.monochrome)?;
    let plot_style_table = req.ctb.as_deref().map(PlotStyleTable::from_spec).transpose()?;
    let eff_locale = req
        .locale
        .as_deref()
        .map(|s| CadLocale::parse(Some(s)));
    let plot_opts = PlotOptions {
        space: req.space.clone(),
        filter: req.filter.clone(),
        region: req.region.clone(),
        paper,
        orientation,
        margins,
        show_frame: req.show_frame,
        show_labels: req.show_labels,
        show_legend: req.show_legend,
        layer_descriptions: req.layer_descriptions.clone(),
        include_hidden: req.include_hidden,
        monochrome: req.monochrome,
        style: eff_style,
        locale: eff_locale,
        title: req.title.clone(),
        plot_style_table: plot_style_table.clone(),
    };

    let plotted = if req.all_layouts {
        plot_pdf_all_layouts(doc, &plot_opts)?
    } else {
        plot_pdf(doc, &plot_opts)?
    };
    let bytes_written = atomic_write_bytes(&req.output, &plotted.pdf_bytes, req.overwrite)?;

    let (png_output, png_base64) = if req.png_output.is_some() || req.inline_png {
        let render_res = render_svg(
            doc,
            &RenderOptions {
                space: req.space.clone(),
                filter: req.filter.clone(),
                region: req.region.clone(),
                width: req.preview_width,
                height: req.preview_height,
                background: "#ffffff".to_string(),
                show_grid: false,
                show_labels: req.show_labels,
                include_hidden: req.include_hidden,
                monochrome: req.monochrome,
                style: eff_style,
                locale: eff_locale,
                plot_style_table,
            },
        )?;
        let png_bytes = render_png_from_svg(&render_res.svg)?;
        let written_path = if let Some(ref png_out) = req.png_output {
            atomic_write_bytes(png_out, &png_bytes, req.overwrite)?;
            Some(png_out.display().to_string())
        } else {
            None
        };
        let b64 = if req.inline_png {
            Some(base64::engine::general_purpose::STANDARD.encode(&png_bytes))
        } else {
            None
        };
        (written_path, b64)
    } else {
        (None, None)
    };

    Ok(PlotResponse {
        ok: true,
        file: req.path.display().to_string(),
        output: req.output.display().to_string(),
        png_output,
        paper: plotted.paper,
        paper_source: plotted.paper_source,
        orientation: plotted.orientation,
        page_size_mm: plotted.page_size_mm,
        requested_margins_mm: plotted.requested_margins_mm,
        actual_margins_mm: plotted.actual_margins_mm,
        margin_ok: plotted.margin_ok,
        scale_mm_per_unit: plotted.scale_mm_per_unit,
        entities_rendered: plotted.entities_rendered,
        bytes_written,
        pages_count: plotted.pages_count,
        pages: plotted.pages,
        legend: plotted.legend,
        bounds: plotted.bounds.as_ref().map(BoundsDigest::from_bounds),
        png_base64,
    })
}
