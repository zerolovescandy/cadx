use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::cad::pdf_ref::{
    extract_pdf_reference, PdfLayerSuggestion, PdfPageBox, PdfTextItem,
};
use crate::error::CadxError;

#[derive(Debug, Clone, Deserialize)]
pub struct PdfRefRequest {
    pub path: PathBuf,
    #[serde(default = "default_max_texts")]
    pub max_texts: usize,
}

fn default_max_texts() -> usize {
    200
}

#[derive(Debug, Serialize)]
pub struct PdfRefResponse {
    pub ok: bool,
    pub file: String,
    pub bytes: u64,
    pub page_count: usize,
    pub pages: Vec<PdfPageBox>,
    pub total_vector_paths: usize,
    pub lines: usize,
    pub rects: usize,
    pub filled_paths: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub colors: Vec<String>,
    pub total_text_items: usize,
    pub suggested_layers: Vec<PdfLayerSuggestion>,
    pub text_items: Vec<PdfTextItem>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

pub fn run(req: &PdfRefRequest) -> Result<PdfRefResponse, CadxError> {
    let mut ext = extract_pdf_reference(&req.path)?;
    let limit = req.max_texts.clamp(1, 2000);
    let truncated = ext.text_items.len() > limit;
    ext.text_items.truncate(limit);

    Ok(PdfRefResponse {
        ok: true,
        file: req.path.display().to_string(),
        bytes: ext.bytes,
        page_count: ext.page_count,
        pages: ext.pages,
        total_vector_paths: ext.total_vector_paths,
        lines: ext.lines,
        rects: ext.rects,
        filled_paths: ext.filled_paths,
        colors: ext.colors,
        total_text_items: ext.total_text_items,
        suggested_layers: ext.suggested_layers,
        text_items: ext.text_items,
        truncated,
    })
}
