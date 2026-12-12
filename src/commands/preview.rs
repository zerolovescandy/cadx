use std::path::PathBuf;

use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::cad::cache::open_cached;
use crate::cad::ctb::PlotStyleTable;
use crate::cad::geometry::{EntityFilter, RegionFilter};
use crate::cad::io::{atomic_write_bytes, ensure_safe_output_path, OpenMode, SpaceSelector};
use crate::cad::locale::CadLocale;
use crate::cad::plot::PlotStyle;
use crate::cad::render::{render_png_from_svg, render_svg, RenderOptions};
use crate::cad::units::unit_from_code;
use crate::commands::inspect::BoundsDigest;
use crate::error::CadxError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewFormat {
    Svg,
    Png,
}

impl PreviewFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Svg => "svg",
            Self::Png => "png",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct PreviewRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub output: Option<PathBuf>,
    #[serde(default)]
    pub format: Option<PreviewFormat>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub inline_svg: bool,
    #[serde(default)]
    pub space: SpaceSelector,
    #[serde(default)]
    pub filter: EntityFilter,
    #[serde(default)]
    pub region: Option<RegionFilter>,
    #[serde(default = "default_width")]
    pub width: u32,
    #[serde(default = "default_height")]
    pub height: u32,
    #[serde(default = "default_bg")]
    pub background: String,
    #[serde(default = "default_true")]
    pub show_grid: bool,
    #[serde(default = "default_true")]
    pub show_labels: bool,
    #[serde(default)]
    pub include_hidden: bool,
    #[serde(default)]
    pub monochrome: bool,
    #[serde(default)]
    pub style: Option<String>,
    #[serde(default)]
    pub ctb: Option<String>,
    #[serde(default)]
    pub locale: Option<String>,
    #[serde(default)]
    pub strict: bool,
}

fn default_width() -> u32 {
    1000
}
fn default_height() -> u32 {
    700
}
fn default_bg() -> String {
    "#11161d".to_string()
}
fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize)]
pub struct PreviewResponse {
    pub ok: bool,
    pub file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    pub format: &'static str,
    pub space: String,
    pub units: &'static str,
    pub entities_rendered: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<BoundsDigest>,
    pub width: u32,
    pub height: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes_written: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub svg: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub png_base64: Option<String>,
}

pub fn run(req: &PreviewRequest) -> Result<PreviewResponse, CadxError> {
    if let Some(ref out) = req.output {
        ensure_safe_output_path(None, out, req.overwrite)?;
    }

    let format = req.format.unwrap_or_else(|| {
        match req
            .output
            .as_ref()
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref()
        {
            Some("png") => PreviewFormat::Png,
            _ => PreviewFormat::Svg,
        }
    });

    let mode = if req.strict {
        OpenMode::Strict
    } else {
        OpenMode::Failsafe
    };
    let (loaded, _) = open_cached(&req.path, mode)?;
    let doc = &loaded.document;

    let eff_style = PlotStyle::parse(req.style.as_deref(), req.monochrome)?;
    let plot_style_table = req.ctb.as_deref().map(PlotStyleTable::from_spec).transpose()?;
    let eff_locale = req
        .locale
        .as_deref()
        .map(|s| CadLocale::parse(Some(s)));
    let opts = RenderOptions {
        space: req.space.clone(),
        filter: req.filter.clone(),
        region: req.region.clone(),
        width: req.width.clamp(120, 4096),
        height: req.height.clamp(120, 4096),
        background: req.background.clone(),
        show_grid: req.show_grid,
        show_labels: req.show_labels,
        include_hidden: req.include_hidden,
        monochrome: req.monochrome,
        style: eff_style,
        locale: eff_locale,
        plot_style_table,
    };

    let result = render_svg(doc, &opts)?;
    let include_inline = req.inline_svg || req.output.is_none();
    let unit = unit_from_code(doc.header.insertion_units).symbol;

    let (bytes_written, svg_out, png_b64) = match format {
        PreviewFormat::Svg => {
            let bw = if let Some(ref out) = req.output {
                Some(atomic_write_bytes(
                    out,
                    result.svg.as_bytes(),
                    req.overwrite,
                )?)
            } else {
                None
            };
            (
                bw,
                if include_inline {
                    Some(result.svg)
                } else {
                    None
                },
                None,
            )
        }
        PreviewFormat::Png => {
            let png_bytes = render_png_from_svg(&result.svg)?;
            let bw = if let Some(ref out) = req.output {
                Some(atomic_write_bytes(out, &png_bytes, req.overwrite)?)
            } else {
                None
            };
            let b64 = if include_inline {
                Some(base64::engine::general_purpose::STANDARD.encode(&png_bytes))
            } else {
                None
            };
            (bw, None, b64)
        }
    };

    Ok(PreviewResponse {
        ok: true,
        file: req.path.display().to_string(),
        output: req.output.as_ref().map(|p| p.display().to_string()),
        format: format.as_str(),
        space: req.space.label(),
        units: unit,
        entities_rendered: result.entities_rendered,
        bounds: result.bounds.as_ref().map(BoundsDigest::from_bounds),
        width: opts.width,
        height: opts.height,
        bytes_written,
        svg: svg_out,
        png_base64: png_b64,
    })
}
