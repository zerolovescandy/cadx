use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;

use flate2::read::ZlibDecoder;
use serde::Serialize;

use crate::error::CadxError;
use crate::output::round4;

const MM_TO_PT: f64 = 72.0 / 25.4;

#[derive(Debug, Clone, Serialize)]
pub struct PdfPageBox {
    pub page: usize,
    pub width_pt: f64,
    pub height_pt: f64,
    pub width_mm: f64,
    pub height_mm: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PdfTextItem {
    pub text: String,
    pub x_mm: f64,
    pub y_mm: f64,
    pub suggested_layer: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct PdfLayerSuggestion {
    pub layer: &'static str,
    pub count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sample_labels: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PdfRefExtraction {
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
}

pub fn classify_semantic_layer(text: &str) -> &'static str {
    let lower = text.to_ascii_lowercase();
    if [
        "app",
        "preservacao",
        "preservação",
        "reserva",
        "ambiental",
        "faixa nao edificavel",
        "recuo",
    ]
    .iter()
    .any(|kw| has_word_or_sub(&lower, kw))
    {
        return "AMB-APP";
    }
    if [
        "perimetro",
        "perímetro",
        "terreno",
        "lote",
        "gleba",
        "divisa",
        "confront",
        "rua ",
        "avenida",
        "testada",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        return "TOP-PERIMETRO";
    }
    if [
        "piso",
        "porcelanato",
        "ceram",
        "paviment",
        "contrapiso",
        "calcada",
        "calçada",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        return "ARQ-PISO";
    }
    if ["parede", "alvenaria", "muro", "divisoria", "divisória", "drywall", "wall"]
        .iter()
        .any(|kw| lower.contains(kw))
    {
        return "ARQ-PAREDE";
    }
    if [
        "vegeta",
        "jardim",
        "grama",
        "arvore",
        "árvore",
        "paisag",
        "area verde",
        "área verde",
        "canteiro",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        return "ARQ-VEGETACAO";
    }
    if ["porta", "portao", "portão", "door"]
        .iter()
        .any(|kw| lower.contains(kw))
    {
        return "ARQ-PORTA";
    }
    if ["janela", "esquadria", "vidro", "window"]
        .iter()
        .any(|kw| lower.contains(kw))
    {
        return "ARQ-JANELA";
    }
    if ["cota", "dimens", "escala", "nivel", "nível"]
        .iter()
        .any(|kw| lower.contains(kw))
    {
        return "ARQ-COTA";
    }
    if [
        "mobil",
        "cama",
        "mesa",
        "sofa",
        "sofá",
        "cadeira",
        "bancada",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        return "ARQ-MOBILIARIO";
    }
    if ["pilar", "viga", "laje", "fundacao", "fundação", "estrutur"]
        .iter()
        .any(|kw| lower.contains(kw))
    {
        return "EST-ESTRUTURA";
    }
    if ["hidr", "esgoto", "agua", "água", "dreno", "pluvial"]
        .iter()
        .any(|kw| lower.contains(kw))
    {
        return "HID-REDE";
    }
    if ["eletr", "elétr", "tomada", "ilumin", "quadro", "circuito"]
        .iter()
        .any(|kw| lower.contains(kw))
    {
        return "ELE-REDE";
    }
    if [
        "legenda",
        "carimbo",
        "prancha",
        "folha",
        "projeto:",
        "responsavel",
        "responsável",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        return "PRANCHA-CARIMBO";
    }
    "ARQ-TEXTO"
}

fn has_word_or_sub(haystack: &str, needle: &str) -> bool {
    if needle == "app" {
        haystack
            .split(|c: char| !c.is_alphanumeric())
            .any(|tok| tok == "app")
    } else {
        haystack.contains(needle)
    }
}

pub fn extract_pdf_reference(path: &Path) -> Result<PdfRefExtraction, CadxError> {
    if !path.exists() {
        return Err(CadxError::FileNotFound(path.display().to_string()));
    }
    let bytes = std::fs::read(path)
        .map_err(|e| CadxError::IoError(format!("failed to read PDF '{}': {e}", path.display())))?;
    let total_bytes = bytes.len() as u64;

    if !bytes.iter().take(64).copied().collect::<Vec<u8>>().windows(5).any(|w| w == b"%PDF-") {
        return Err(CadxError::UnsupportedFormat(format!(
            "'{}' is not a valid PDF (%PDF- header missing)",
            path.display()
        )));
    }

    let pages = parse_mediaboxes(&bytes);
    let page_count = pages.len().max(1);

    let mut lines = 0usize;
    let mut rects = 0usize;
    let mut filled_paths = 0usize;
    let mut colors: BTreeSet<String> = BTreeSet::new();
    let mut text_items: Vec<PdfTextItem> = Vec::new();

    for (header_ctx, raw_stream) in extract_streams(&bytes) {
        let is_flate = header_ctx.contains("/FlateDecode");
        let decoded_buf;
        let stream = if is_flate {
            let mut decoder = ZlibDecoder::new(raw_stream);
            let mut buf = Vec::new();
            if decoder.read_to_end(&mut buf).is_ok() {
                decoded_buf = buf;
                decoded_buf.as_slice()
            } else {
                raw_stream
            }
        } else {
            raw_stream
        };

        parse_content_stream(
            stream,
            &mut lines,
            &mut rects,
            &mut filled_paths,
            &mut colors,
            &mut text_items,
        );
    }

    // Deduplicate identical (text, x_mm, y_mm) items preserving order
    let mut seen_texts: BTreeSet<(String, i64, i64)> = BTreeSet::new();
    text_items.retain(|t| {
        seen_texts.insert((
            t.text.clone(),
            (t.x_mm * 100.0).round() as i64,
            (t.y_mm * 100.0).round() as i64,
        ))
    });

    let mut layer_acc: BTreeMap<&'static str, (usize, Vec<String>)> = BTreeMap::new();
    for item in &text_items {
        let entry = layer_acc
            .entry(item.suggested_layer)
            .or_insert_with(|| (0, Vec::new()));
        entry.0 += 1;
        if entry.1.len() < 5 && !entry.1.contains(&item.text) {
            entry.1.push(item.text.clone());
        }
    }
    let mut suggested_layers: Vec<PdfLayerSuggestion> = layer_acc
        .into_iter()
        .map(|(layer, (count, sample_labels))| PdfLayerSuggestion {
            layer,
            count,
            sample_labels,
        })
        .collect();
    suggested_layers.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.layer.cmp(b.layer)));

    let total_text_items = text_items.len();
    let total_vector_paths = lines + rects + filled_paths;

    Ok(PdfRefExtraction {
        bytes: total_bytes,
        page_count,
        pages,
        total_vector_paths,
        lines,
        rects,
        filled_paths,
        colors: colors.into_iter().collect(),
        total_text_items,
        suggested_layers,
        text_items,
    })
}

pub fn parse_mediaboxes(bytes: &[u8]) -> Vec<PdfPageBox> {
    let text = String::from_utf8_lossy(bytes);
    let mut out = Vec::new();
    let mut idx = 0usize;
    let needle = "/MediaBox";
    while let Some(pos) = text[idx..].find(needle) {
        let abs = idx + pos + needle.len();
        if let Some(open) = text[abs..].find('[') {
            let start = abs + open + 1;
            if let Some(close) = text[start..].find(']') {
                let inner = &text[start..start + close];
                let nums: Vec<f64> = inner
                    .split_whitespace()
                    .filter_map(|s| s.parse::<f64>().ok())
                    .collect();
                if nums.len() == 4 {
                    let w_pt = (nums[2] - nums[0]).abs();
                    let h_pt = (nums[3] - nums[1]).abs();
                    out.push(PdfPageBox {
                        page: out.len() + 1,
                        width_pt: round4(w_pt),
                        height_pt: round4(h_pt),
                        width_mm: round4(w_pt / MM_TO_PT),
                        height_mm: round4(h_pt / MM_TO_PT),
                    });
                }
                idx = start + close + 1;
                continue;
            }
        }
        idx = abs;
    }
    out
}

fn extract_streams(bytes: &[u8]) -> Vec<(String, &[u8])> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 6 < bytes.len() {
        let Some(rel) = find_subslice(&bytes[pos..], b"stream") else {
            break;
        };
        let s_idx = pos + rel;
        // Skip "stream" inside other words like "endstream"
        if s_idx > 0 && bytes[s_idx - 1].is_ascii_alphabetic() {
            pos = s_idx + 6;
            continue;
        }
        let mut data_start = s_idx + 6;
        if bytes.get(data_start) == Some(&b'\r') && bytes.get(data_start + 1) == Some(&b'\n') {
            data_start += 2;
        } else if bytes.get(data_start) == Some(&b'\n') {
            data_start += 1;
        } else {
            pos = s_idx + 6;
            continue;
        }
        let Some(end_rel) = find_subslice(&bytes[data_start..], b"endstream") else {
            break;
        };
        let mut data_end = data_start + end_rel;
        while data_end > data_start
            && matches!(bytes[data_end - 1], b'\n' | b'\r')
        {
            data_end -= 1;
        }
        let ctx_start = s_idx.saturating_sub(512);
        let ctx = String::from_utf8_lossy(&bytes[ctx_start..s_idx]).into_owned();
        out.push((ctx, &bytes[data_start..data_end]));
        pos = data_start + end_rel + 9;
    }
    out
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn parse_content_stream(
    data: &[u8],
    lines: &mut usize,
    rects: &mut usize,
    filled_paths: &mut usize,
    colors: &mut BTreeSet<String>,
    text_items: &mut Vec<PdfTextItem>,
) {
    let mut stack: Vec<String> = Vec::new();
    let mut tm_x = 0.0_f64;
    let mut tm_y = 0.0_f64;
    let mut pending_texts: Vec<String> = Vec::new();

    let mut i = 0usize;
    let n = data.len();
    while i < n {
        let b = data[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'%' {
            while i < n && data[i] != b'\n' && data[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        if b == b'(' {
            let (s, next_i) = read_pdf_string(data, i);
            i = next_i;
            pending_texts.push(s);
            stack.push("__STR__".to_string());
            continue;
        }
        if b == b'[' {
            let (parts, next_i) = read_pdf_array_strings(data, i);
            i = next_i;
            pending_texts.push(parts);
            stack.push("__ARR__".to_string());
            continue;
        }
        if b == b'/' {
            let start = i;
            i += 1;
            while i < n && !data[i].is_ascii_whitespace() && !is_pdf_delim(data[i]) {
                i += 1;
            }
            stack.push(String::from_utf8_lossy(&data[start..i]).into_owned());
            continue;
        }
        if b == b'<' || b == b'>' {
            i += 1;
            continue;
        }

        let start = i;
        while i < n && !data[i].is_ascii_whitespace() && !is_pdf_delim(data[i]) {
            i += 1;
        }
        let tok = String::from_utf8_lossy(&data[start..i]).into_owned();
        if tok.is_empty() {
            i += 1;
            continue;
        }

        // Check numeric operand vs PDF operator
        if tok.parse::<f64>().is_ok() {
            stack.push(tok);
            if stack.len() > 64 {
                stack.drain(0..32);
            }
            continue;
        }

        match tok.as_str() {
            "BT" | "ET" => {
                tm_x = 0.0;
                tm_y = 0.0;
                pending_texts.clear();
                stack.clear();
            }
            "Tm" => {
                if stack.len() >= 6 {
                    let len = stack.len();
                    if let (Ok(e), Ok(f)) = (stack[len - 2].parse::<f64>(), stack[len - 1].parse::<f64>()) {
                        tm_x = e;
                        tm_y = f;
                    }
                }
                stack.clear();
            }
            "Td" | "TD" => {
                if stack.len() >= 2 {
                    let len = stack.len();
                    if let (Ok(tx), Ok(ty)) =
                        (stack[len - 2].parse::<f64>(), stack[len - 1].parse::<f64>())
                    {
                        tm_x += tx;
                        tm_y += ty;
                    }
                }
                stack.clear();
            }
            "Tj" | "TJ" | "'" | "\"" => {
                if let Some(txt) = pending_texts.pop() {
                    let trimmed = txt.trim();
                    if !trimmed.is_empty() {
                        let layer = classify_semantic_layer(trimmed);
                        text_items.push(PdfTextItem {
                            text: trimmed.to_string(),
                            x_mm: round4(tm_x / MM_TO_PT),
                            y_mm: round4(tm_y / MM_TO_PT),
                            suggested_layer: layer,
                        });
                    }
                }
                pending_texts.clear();
                stack.clear();
            }
            "rg" | "RG" => {
                if stack.len() >= 3 {
                    let len = stack.len();
                    if let (Ok(r), Ok(g), Ok(bv)) = (
                        stack[len - 3].parse::<f64>(),
                        stack[len - 2].parse::<f64>(),
                        stack[len - 1].parse::<f64>(),
                    ) {
                        let ri = (r.clamp(0.0, 1.0) * 255.0).round() as u8;
                        let gi = (g.clamp(0.0, 1.0) * 255.0).round() as u8;
                        let bi = (bv.clamp(0.0, 1.0) * 255.0).round() as u8;
                        colors.insert(format!("#{ri:02x}{gi:02x}{bi:02x}"));
                    }
                }
                stack.clear();
            }
            "l" => {
                *lines += 1;
                stack.clear();
            }
            "re" => {
                *rects += 1;
                stack.clear();
            }
            "f" | "f*" | "B" | "B*" | "b" | "b*" => {
                *filled_paths += 1;
                stack.clear();
            }
            _ => {
                stack.clear();
            }
        }
    }
}

fn is_pdf_delim(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

fn read_pdf_string(data: &[u8], start: usize) -> (String, usize) {
    let mut i = start + 1;
    let n = data.len();
    let mut depth = 1usize;
    let mut raw_bytes: Vec<u8> = Vec::new();
    while i < n && depth > 0 {
        match data[i] {
            b'\\' => {
                i += 1;
                if i >= n {
                    break;
                }
                match data[i] {
                    b'n' => raw_bytes.push(b'\n'),
                    b'r' => raw_bytes.push(b'\r'),
                    b't' => raw_bytes.push(b'\t'),
                    b'(' => raw_bytes.push(b'('),
                    b')' => raw_bytes.push(b')'),
                    b'\\' => raw_bytes.push(b'\\'),
                    c if c.is_ascii_digit() => {
                        let mut oct = c - b'0';
                        for _ in 0..2 {
                            if i + 1 < n && data[i + 1].is_ascii_digit() {
                                i += 1;
                                oct = oct.saturating_mul(8).saturating_add(data[i] - b'0');
                            } else {
                                break;
                            }
                        }
                        raw_bytes.push(oct);
                    }
                    other => raw_bytes.push(other),
                }
                i += 1;
            }
            b'(' => {
                depth += 1;
                raw_bytes.push(b'(');
                i += 1;
            }
            b')' => {
                depth -= 1;
                if depth > 0 {
                    raw_bytes.push(b')');
                }
                i += 1;
            }
            other => {
                raw_bytes.push(other);
                i += 1;
            }
        }
    }
    (winansi_to_utf8(&raw_bytes), i)
}

fn read_pdf_array_strings(data: &[u8], start: usize) -> (String, usize) {
    let mut i = start + 1;
    let n = data.len();
    let mut acc = String::new();
    while i < n {
        match data[i] {
            b']' => {
                i += 1;
                break;
            }
            b'(' => {
                let (s, next_i) = read_pdf_string(data, i);
                acc.push_str(&s);
                i = next_i;
            }
            _ => i += 1,
        }
    }
    (acc, i)
}

fn winansi_to_utf8(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        match b {
            0x20..=0x7E => out.push(b as char),
            0x80 => out.push('€'),
            0x91 => out.push('‘'),
            0x92 => out.push('’'),
            0x93 => out.push('“'),
            0x94 => out.push('”'),
            0x95 => out.push('•'),
            0x96 => out.push('–'),
            0x97 => out.push('—'),
            0xA0..=0xFF => out.push(char::from(b)),
            _ => out.push(' '),
        }
    }
    out
}
