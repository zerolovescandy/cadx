use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use acadrust::types::Color;
use acadrust::{CadDocument, EntityType};
use flate2::read::ZlibDecoder;

use crate::cad::geometry::effective_entity_layer;
use crate::error::CadxError;

/// Standard 24 discrete AutoCAD lineweights in hundredths of a millimeter.
pub const DWG_LINEWEIGHT_TABLE: [i16; 24] = [
    0, 5, 9, 13, 15, 18, 20, 25, 30, 35, 40, 50, 53, 60, 70, 80, 90, 100, 106, 120, 140, 158, 200,
    211,
];

/// Line end cap style specified by a `.ctb` / `.stb` plot style entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EndCapStyle {
    Butt,
    Square,
    Round,
    Diamond,
    #[default]
    UseObject,
}

/// Corner join style specified by a `.ctb` / `.stb` plot style entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JoinStyle {
    Miter,
    Bevel,
    Round,
    Diamond,
    #[default]
    UseObject,
}

/// Single pen configuration inside a `.ctb` or `.stb` plot style table.
#[derive(Debug, Clone, PartialEq)]
pub struct PlotStyleEntry {
    pub name: String,
    /// `None` means "Use object color".
    pub color: Option<[u8; 3]>,
    pub grayscale: bool,
    /// Screening percentage (`0..=100`). `100` = solid, `50` = 50% faded toward paper background.
    pub screening: u8,
    /// `None` means "Use object lineweight".
    pub lineweight_mm: Option<f64>,
    pub end_cap: EndCapStyle,
    pub join_style: JoinStyle,
}

impl Default for PlotStyleEntry {
    fn default() -> Self {
        Self {
            name: String::new(),
            color: None,
            grayscale: false,
            screening: 100,
            lineweight_mm: None,
            end_cap: EndCapStyle::Round,
            join_style: JoinStyle::Round,
        }
    }
}

/// Resolved pen appearance for rendering backends.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedPen {
    pub rgb: [u8; 3],
    pub rgb_f32: [f32; 3],
    pub hex: String,
    pub width_mm: f64,
    pub end_cap: EndCapStyle,
    pub join_style: JoinStyle,
}

impl ResolvedPen {
    fn from_parts(
        rgb: [u8; 3],
        width_mm: f64,
        end_cap: EndCapStyle,
        join_style: JoinStyle,
    ) -> Self {
        Self {
            rgb,
            rgb_f32: [
                rgb[0] as f32 / 255.0,
                rgb[1] as f32 / 255.0,
                rgb[2] as f32 / 255.0,
            ],
            hex: format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]),
            width_mm,
            end_cap,
            join_style,
        }
    }
}

/// Color-dependent (`.ctb`) or named (`.stb`) AutoCAD plot style table.
#[derive(Debug, Clone, PartialEq)]
pub struct PlotStyleTable {
    pub is_stb: bool,
    pub description: String,
    /// 255 entries indexed by `aci - 1` (`0..255` -> ACI `1..=255`).
    pub aci_table: Vec<PlotStyleEntry>,
    pub named_styles: HashMap<String, PlotStyleEntry>,
    pub custom_lineweights_mm: Vec<f64>,
}

impl Default for PlotStyleTable {
    fn default() -> Self {
        Self::acad()
    }
}

impl PlotStyleTable {
    fn empty(is_stb: bool, description: impl Into<String>) -> Self {
        let mut aci_table = Vec::with_capacity(255);
        for i in 1..=255 {
            aci_table.push(PlotStyleEntry {
                name: format!("Color_{i}"),
                ..Default::default()
            });
        }
        Self {
            is_stb,
            description: description.into(),
            aci_table,
            named_styles: HashMap::new(),
            custom_lineweights_mm: standard_ctb_lineweights(),
        }
    }

    /// Preset matching `acad.ctb` (full object colors and object lineweights).
    pub fn acad() -> Self {
        Self::empty(false, "Full color object-based plot style table")
    }

    /// Preset matching `monochrome.ctb` (all ACI colors mapped to black).
    pub fn monochrome() -> Self {
        let mut tbl = Self::empty(false, "Monochrome black plot style table");
        for entry in &mut tbl.aci_table {
            entry.color = Some([0, 0, 0]);
        }
        tbl
    }

    /// Preset matching `grayscale.ctb` (all colors converted to grayscale).
    pub fn grayscale() -> Self {
        let mut tbl = Self::empty(false, "Grayscale plot style table");
        for entry in &mut tbl.aci_table {
            entry.grayscale = true;
        }
        tbl
    }

    /// Preset matching `screening` (all colors faded by `pct` toward background).
    pub fn screening(pct: u8) -> Self {
        let pct = pct.clamp(5, 100);
        let mut tbl = Self::empty(false, format!("Screening {pct}% plot style table"));
        for entry in &mut tbl.aci_table {
            entry.screening = pct;
        }
        tbl
    }

    /// Load a `.ctb` / `.stb` table from a preset name or file path.
    pub fn from_spec(spec: &str) -> Result<Self, CadxError> {
        let trimmed = spec.trim();
        let lower = trimmed.to_ascii_lowercase();
        match lower.as_str() {
            "acad" | "acad.ctb" | "color" => return Ok(Self::acad()),
            "monochrome" | "monochrome.ctb" => return Ok(Self::monochrome()),
            "grayscale" | "grayscale.ctb" => return Ok(Self::grayscale()),
            "screening" | "screening50" | "screening50.ctb" => return Ok(Self::screening(50)),
            "screening25" | "screening25.ctb" => return Ok(Self::screening(25)),
            "screening75" | "screening75.ctb" => return Ok(Self::screening(75)),
            _ => {}
        }

        let path = Path::new(trimmed);
        if !path.exists() {
            return Err(CadxError::FileNotFound(format!(
                "Plot style table not found: {}",
                path.display()
            )));
        }
        let bytes = std::fs::read(path)?;
        let mut tbl = Self::from_bytes(&bytes)?;
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("stb"))
            && tbl.aci_table.iter().all(|e| e.color.is_none() && !e.grayscale && e.screening == 100 && e.lineweight_mm.is_none())
            && !tbl.named_styles.is_empty()
        {
            tbl.is_stb = true;
        }
        Ok(tbl)
    }

    /// Parse an AutoCAD binary compressed (PIA/zlib) or plain-text `.ctb` / `.stb` file.
    pub fn from_bytes(data: &[u8]) -> Result<Self, CadxError> {
        let text = decode_pia_bytes(data)?;
        parse_pia_text(&text)
    }

    /// Resolve final pen color, lineweight, cap, and join for a CAD entity.
    pub fn resolve_entity(
        &self,
        doc: &CadDocument,
        entity: &EntityType,
        parent_layer: Option<&str>,
        fallback_rgb: [u8; 3],
        entity_lw_mm: f64,
        bg_rgb: [u8; 3],
    ) -> ResolvedPen {
        let eff_layer = effective_entity_layer(entity, parent_layer);
        let layer_opt = doc.layers.get(eff_layer);

        let raw_color = match entity.common().color {
            Color::ByLayer | Color::None => layer_opt.map(|l| l.color).unwrap_or(Color::Index(7)),
            other => other,
        };

        let base_rgb = match raw_color {
            Color::Index(7) => contrast_color_for_bg(bg_rgb),
            Color::Rgb { r, g, b } => [r, g, b],
            Color::Index(idx) if idx > 0 => {
                let c = aci_to_rgb(idx);
                if c == [255, 255, 255] && is_light_bg(bg_rgb) {
                    [0, 0, 0]
                } else if c == [0, 0, 0] && !is_light_bg(bg_rgb) {
                    [255, 255, 255]
                } else {
                    c
                }
            }
            _ => fallback_rgb,
        };

        let plot_style_name = layer_opt
            .map(|l| l.plot_style.trim())
            .filter(|s| !s.is_empty());
        let entry = self.lookup_entry(base_rgb, Some(&raw_color), plot_style_name);

        let mut rgb = match raw_color {
            Color::Rgb { .. } => base_rgb,
            _ => entry.and_then(|e| e.color).unwrap_or(base_rgb),
        };

        // Keep monochrome crisp on dark SVG backgrounds.
        if !is_light_bg(bg_rgb) && rgb == [0, 0, 0] {
            rgb = [235, 240, 246];
        }

        if entry.is_some_and(|e| e.grayscale) {
            let luma = (0.299 * f64::from(rgb[0])
                + 0.587 * f64::from(rgb[1])
                + 0.114 * f64::from(rgb[2]))
            .round()
            .clamp(0.0, 255.0) as u8;
            rgb = [luma, luma, luma];
        }

        let screening = entry.map_or(100, |e| e.screening.min(100));
        if screening < 100 {
            let f = f64::from(screening) / 100.0;
            rgb = [
                lerp_u8(bg_rgb[0], rgb[0], f),
                lerp_u8(bg_rgb[1], rgb[1], f),
                lerp_u8(bg_rgb[2], rgb[2], f),
            ];
        }

        let width_mm = entry
            .and_then(|e| e.lineweight_mm)
            .unwrap_or(entity_lw_mm)
            .max(0.05);

        ResolvedPen::from_parts(
            rgb,
            width_mm,
            entry.map_or(EndCapStyle::Round, |e| e.end_cap),
            entry.map_or(JoinStyle::Round, |e| e.join_style),
        )
    }

    fn lookup_entry(
        &self,
        raw_rgb: [u8; 3],
        raw_color: Option<&Color>,
        plot_style_name: Option<&str>,
    ) -> Option<&PlotStyleEntry> {
        if self.is_stb {
            if let Some(name) = plot_style_name {
                if let Some(e) = self.named_styles.get(name) {
                    return Some(e);
                }
                let lower = name.to_ascii_lowercase();
                for (k, v) in &self.named_styles {
                    if k.to_ascii_lowercase() == lower {
                        return Some(v);
                    }
                }
            }
            return self
                .named_styles
                .get("Normal")
                .or_else(|| {
                    self.named_styles
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("normal"))
                        .map(|(_, v)| v)
                })
                .or_else(|| self.named_styles.values().next());
        }

        let aci = match raw_color {
            Some(Color::Index(i)) if (1..=255).contains(i) => *i as u8,
            _ => nearest_aci(raw_rgb[0], raw_rgb[1], raw_rgb[2]),
        };
        self.aci_table.get(usize::from(aci.saturating_sub(1)))
    }
}

/// Map an AutoCAD Color Index (`0..=255`) to standard RGB.
pub const fn aci_to_rgb(index: u8) -> [u8; 3] {
    match index {
        0 => [0, 0, 0],
        1 => [255, 0, 0],
        2 => [255, 255, 0],
        3 => [0, 255, 0],
        4 => [0, 255, 255],
        5 => [0, 0, 255],
        6 => [255, 0, 255],
        7 => [255, 255, 255],
        8 => [65, 65, 65],
        9 => [128, 128, 128],
        250 => [51, 51, 51],
        251 => [91, 91, 91],
        252 => [132, 132, 132],
        253 => [173, 173, 173],
        254 => [214, 214, 214],
        255 => [255, 255, 255],
        10..=249 => aci_wheel_rgb(index),
    }
}

const fn aci_wheel_rgb(index: u8) -> [u8; 3] {
    let offset = (index - 10) as u32;
    let hue = offset / 10;
    let variant = offset % 10;
    let level = (variant / 2) as usize;
    let is_pastel = (variant % 2) == 1;

    const HIGH_VALS: [u32; 5] = [255, 204, 153, 102, 76];
    let hi = HIGH_VALS[level];
    let lo = if is_pastel { hi / 2 } else { 0 };

    let sector = hue / 4;
    let frac = hue % 4;
    let rising = lo + ((hi - lo) * frac) / 4;
    let falling = lo + ((hi - lo) * (4 - frac)) / 4;

    let (r, g, b) = match sector {
        0 => (hi, rising, lo),
        1 => (falling, hi, lo),
        2 => (lo, hi, rising),
        3 => (lo, falling, hi),
        4 => (rising, lo, hi),
        _ => (hi, lo, falling),
    };
    [r as u8, g as u8, b as u8]
}

/// Find the closest standard ACI index (`1..=255`) by squared RGB distance.
pub fn nearest_aci(r: u8, g: u8, b: u8) -> u8 {
    let mut best_idx = 7u8;
    let mut best_dist = u32::MAX;
    for i in 1..=255u8 {
        let [pr, pg, pb] = aci_to_rgb(i);
        let dr = (r as i32) - (pr as i32);
        let dg = (g as i32) - (pg as i32);
        let db = (b as i32) - (pb as i32);
        let dist = (dr * dr + dg * dg + db * db) as u32;
        if dist < best_dist {
            best_dist = dist;
            best_idx = i;
            if dist == 0 {
                return best_idx;
            }
        }
    }
    best_idx
}

/// Parse a `#RRGGBB` / `#RGB` / `"white"` / `"black"` background color string to RGB.
pub fn parse_hex_rgb(bg: &str) -> [u8; 3] {
    let s = bg.trim();
    if s.eq_ignore_ascii_case("white") || s.eq_ignore_ascii_case("#fff") {
        return [255, 255, 255];
    }
    if s.eq_ignore_ascii_case("black") || s.eq_ignore_ascii_case("#000") {
        return [0, 0, 0];
    }
    if let Some(hex) = s.strip_prefix('#') {
        if hex.len() == 6 {
            if let (Ok(r), Ok(g), Ok(b)) = (
                u8::from_str_radix(&hex[0..2], 16),
                u8::from_str_radix(&hex[2..4], 16),
                u8::from_str_radix(&hex[4..6], 16),
            ) {
                return [r, g, b];
            }
        } else if hex.len() == 3 {
            if let (Ok(r), Ok(g), Ok(b)) = (
                u8::from_str_radix(&hex[0..1], 16),
                u8::from_str_radix(&hex[1..2], 16),
                u8::from_str_radix(&hex[2..3], 16),
            ) {
                return [r * 17, g * 17, b * 17];
            }
        }
    }
    [17, 22, 29]
}

fn standard_ctb_lineweights() -> Vec<f64> {
    let mut out = vec![0.0];
    for &w in &DWG_LINEWEIGHT_TABLE {
        out.push(f64::from(w) / 100.0);
    }
    out
}

fn is_light_bg(bg: [u8; 3]) -> bool {
    let luma = 0.299 * f64::from(bg[0]) + 0.587 * f64::from(bg[1]) + 0.114 * f64::from(bg[2]);
    luma >= 128.0
}

fn contrast_color_for_bg(bg: [u8; 3]) -> [u8; 3] {
    if is_light_bg(bg) {
        [0, 0, 0]
    } else {
        [255, 255, 255]
    }
}

fn lerp_u8(a: u8, b: u8, t: f64) -> u8 {
    (f64::from(a) + (f64::from(b) - f64::from(a)) * t)
        .round()
        .clamp(0.0, 255.0) as u8
}

fn decode_pia_bytes(data: &[u8]) -> Result<String, CadxError> {
    if !data.starts_with(b"PIAFILEVERSION") {
        if let Some(pos) = find_zlib_header(data, 0) {
            if let Ok(s) = inflate_zlib(&data[pos..]) {
                return Ok(s);
            }
        }
        return Ok(String::from_utf8_lossy(data).into_owned());
    }

    if let Some(marker) = find_subslice(data, b"pmzlibcodec") {
        let search_from = marker + b"pmzlibcodec".len();
        let mut cursor = search_from;
        while let Some(pos) = find_zlib_header(data, cursor) {
            if pos - search_from > 128 {
                break;
            }
            if let Ok(s) = inflate_zlib(&data[pos..]) {
                return Ok(s);
            }
            cursor = pos + 2;
        }
        return Err(CadxError::InvalidOperation(
            "compressed PIA plot style missing valid zlib payload".to_string(),
        ));
    }

    Ok(String::from_utf8_lossy(data).into_owned())
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn find_zlib_header(data: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    while i + 1 < data.len() {
        if data[i] == 0x78 && matches!(data[i + 1], 0x01 | 0x5E | 0x9C | 0xDA) {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn inflate_zlib(slice: &[u8]) -> Result<String, std::io::Error> {
    let mut dec = ZlibDecoder::new(slice);
    let mut buf = Vec::new();
    dec.read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn parse_pia_text(text: &str) -> Result<PlotStyleTable, CadxError> {
    let mut is_stb = false;
    let mut has_aci_table = false;
    let mut description = String::new();
    let mut custom_lws = standard_ctb_lineweights();
    let mut styles: Vec<(usize, PlotStyleEntry)> = Vec::new();

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Section {
        Root,
        CustomLwTable,
        PlotStyleList,
        PlotStyleItem(usize),
        AciTable,
        Other,
    }

    let mut stack: Vec<Section> = vec![Section::Root];
    let mut current_entry: Option<PlotStyleEntry> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        if line.ends_with('{') {
            let key = line.trim_end_matches('{').trim();
            let top = *stack.last().unwrap_or(&Section::Root);
            let next = match top {
                Section::Root => {
                    if key.eq_ignore_ascii_case("custom_lineweight_table") {
                        custom_lws.clear();
                        Section::CustomLwTable
                    } else if key.eq_ignore_ascii_case("plot_style") {
                        Section::PlotStyleList
                    } else if key.eq_ignore_ascii_case("aci_table") {
                        has_aci_table = true;
                        Section::AciTable
                    } else {
                        Section::Other
                    }
                }
                Section::PlotStyleList => {
                    if let Ok(idx) = key.parse::<usize>() {
                        current_entry = Some(PlotStyleEntry::default());
                        Section::PlotStyleItem(idx)
                    } else {
                        Section::Other
                    }
                }
                _ => Section::Other,
            };
            stack.push(next);
            continue;
        }

        if line == "}" {
            if let Some(Section::PlotStyleItem(idx)) = stack.pop() {
                if let Some(e) = current_entry.take() {
                    styles.push((idx, e));
                }
            }
            continue;
        }

        if let Some((k, v_raw)) = line.split_once('=') {
            let key = k.trim();
            let val = v_raw.trim().trim_matches('"');
            let top = *stack.last().unwrap_or(&Section::Root);
            match top {
                Section::Root => {
                    if key.eq_ignore_ascii_case("description") {
                        description = val.to_string();
                    } else if key.eq_ignore_ascii_case("aci_table_available") {
                        is_stb = val.eq_ignore_ascii_case("FALSE");
                    }
                }
                Section::CustomLwTable => {
                    if let (Ok(idx), Ok(mm)) = (key.parse::<usize>(), val.parse::<f64>()) {
                        if custom_lws.len() <= idx {
                            custom_lws.resize(idx + 1, 0.0);
                        }
                        custom_lws[idx] = mm;
                    }
                }
                Section::PlotStyleItem(_) => {
                    if let Some(e) = current_entry.as_mut() {
                        apply_pia_style_field(e, key, val, &custom_lws);
                    }
                }
                _ => {}
            }
        }
    }

    if styles.is_empty() && !text.contains("plot_style") {
        return Err(CadxError::InvalidOperation(
            "invalid CTB/STB plot style table: missing plot_style section".to_string(),
        ));
    }

    if !has_aci_table && !styles.is_empty() {
        is_stb = true;
    }

    let mut table = PlotStyleTable::empty(is_stb, description);
    table.custom_lineweights_mm = custom_lws;

    for (idx, entry) in styles {
        if !is_stb && idx < table.aci_table.len() {
            table.aci_table[idx] = entry.clone();
        }
        if !entry.name.is_empty() {
            table.named_styles.insert(entry.name.clone(), entry);
        }
    }

    Ok(table)
}

fn apply_pia_style_field(e: &mut PlotStyleEntry, key: &str, val: &str, custom_lws: &[f64]) {
    match key {
        "name" => e.name = val.to_string(),
        "localized_name" if e.name.is_empty() => e.name = val.to_string(),
        "color" | "mode_color" => {
            if let Ok(c) = val.parse::<i64>() {
                if c != -1 {
                    let u = c as u32;
                    let high = (u >> 24) as u8;
                    if high == 0xC3 && (1..=255).contains(&(u & 0xFF)) {
                        e.color = Some(aci_to_rgb((u & 0xFF) as u8));
                    } else if high == 0xC2 || high == 0 || (u & 0x00FF_FFFF) > 255 {
                        e.color = Some([
                            ((u >> 16) & 0xFF) as u8,
                            ((u >> 8) & 0xFF) as u8,
                            (u & 0xFF) as u8,
                        ]);
                    } else if (1..=255).contains(&(u & 0xFF)) {
                        e.color = Some(aci_to_rgb((u & 0xFF) as u8));
                    }
                }
            }
        }
        "color_policy" => {
            if let Ok(pol) = val.parse::<i32>() {
                if (pol & 2) != 0 {
                    e.grayscale = true;
                }
                if (pol & 4) != 0 {
                    e.color = None;
                }
            }
        }
        "screening" => {
            if let Ok(s) = val.parse::<i32>() {
                e.screening = s.clamp(0, 100) as u8;
            }
        }
        "lineweight" => {
            if let Ok(idx) = val.parse::<usize>() {
                if idx == 0 {
                    e.lineweight_mm = None;
                } else if let Some(&mm) = custom_lws.get(idx) {
                    if mm > 0.0 {
                        e.lineweight_mm = Some(mm);
                    }
                }
            }
        }
        "end_cap_style" | "end_style" => {
            if let Ok(v) = val.parse::<i32>() {
                e.end_cap = match v {
                    0 => EndCapStyle::Butt,
                    1 => EndCapStyle::Square,
                    2 => EndCapStyle::Round,
                    3 => EndCapStyle::Diamond,
                    _ => EndCapStyle::UseObject,
                };
            }
        }
        "join_style" => {
            if let Ok(v) = val.parse::<i32>() {
                e.join_style = match v {
                    0 => JoinStyle::Miter,
                    1 => JoinStyle::Bevel,
                    2 => JoinStyle::Round,
                    3 => JoinStyle::Diamond,
                    _ => JoinStyle::UseObject,
                };
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acadrust::entities::Line;
    use acadrust::tables::Layer;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    #[test]
    fn resolves_presets_monochrome_grayscale_and_screening() {
        let mut doc = CadDocument::new();
        let mut layer = Layer::new("PAREDES");
        layer.color = Color::Index(1); // Red
        doc.layers.add(layer).ok();

        let mut line = Line::from_coords(0.0, 0.0, 0.0, 10.0, 0.0, 0.0);
        line.common.layer = "PAREDES".to_string();
        let ent = EntityType::Line(line);

        let mono = PlotStyleTable::from_spec("monochrome").unwrap();
        let pen_m = mono.resolve_entity(&doc, &ent, None, [0, 0, 0], 0.25, [255, 255, 255]);
        assert_eq!(pen_m.rgb, [0, 0, 0]);

        let gray = PlotStyleTable::from_spec("grayscale").unwrap();
        let pen_g = gray.resolve_entity(&doc, &ent, None, [0, 0, 0], 0.25, [255, 255, 255]);
        assert_eq!(pen_g.rgb[0], pen_g.rgb[1]);
        assert_eq!(pen_g.rgb[1], pen_g.rgb[2]);
        assert!(pen_g.rgb[0] > 0 && pen_g.rgb[0] < 255);

        let screen = PlotStyleTable::from_spec("screening50").unwrap();
        let pen_s = screen.resolve_entity(&doc, &ent, None, [0, 0, 0], 0.25, [255, 255, 255]);
        // Red [255,0,0] screened 50% toward white [255,255,255] -> [255, 128, 128]
        assert_eq!(pen_s.rgb[0], 255);
        assert!((pen_s.rgb[1] as i32 - 128).abs() <= 1);
    }

    #[test]
    fn parses_compressed_pia_ctb_and_stb_tables() {
        let ctb_text = r#"
description="Office CTB"
aci_table_available=TRUE
custom_lineweight_table{
 0=0.00
 1=0.13
 2=0.50
}
aci_table{
 0="Color_1"
}
plot_style{
 0{
  name="Color_1"
  color=-1040187392
  screening=100
  lineweight=2
  end_style=0
  join_style=0
 }
 1{
  name="Color_2"
  color=-1
  color_policy=2
  screening=50
  lineweight=1
 }
}
"#;
        // 0xC200_0000u32 as i32 = -1073741824; -1040187392 = 0xC2000000 | 0x02000000 -> let's test explicit 0xC2112233
        let ctb_text = ctb_text.replace("-1040187392", &((0xC211_2233u32 as i32).to_string()));
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(ctb_text.as_bytes()).unwrap();
        let zbytes = enc.finish().unwrap();

        let mut pia = b"PIAFILEVERSION_2.0,CTBVER1,compress\r\npmzlibcodec\x01\x00\x00\x00".to_vec();
        pia.extend_from_slice(&zbytes);

        let tbl = PlotStyleTable::from_bytes(&pia).unwrap();
        assert!(!tbl.is_stb);
        assert_eq!(tbl.description, "Office CTB");
        assert_eq!(tbl.aci_table[0].color, Some([0x11, 0x22, 0x33]));
        assert_eq!(tbl.aci_table[0].lineweight_mm, Some(0.50));
        assert_eq!(tbl.aci_table[0].end_cap, EndCapStyle::Butt);
        assert_eq!(tbl.aci_table[0].join_style, JoinStyle::Miter);
        assert!(tbl.aci_table[1].grayscale);
        assert_eq!(tbl.aci_table[1].screening, 50);
        assert_eq!(tbl.aci_table[1].lineweight_mm, Some(0.13));

        let stb_text = r#"
description="Named STB"
aci_table_available=FALSE
custom_lineweight_table{
 0=0.00
 1=0.35
}
plot_style{
 0{
  name="Walls"
  color=-1073741824
  lineweight=1
 }
}
"#;
        let stb = PlotStyleTable::from_bytes(stb_text.as_bytes()).unwrap();
        assert!(stb.is_stb);
        let mut doc = CadDocument::new();
        let mut layer = Layer::new("ALV");
        layer.plot_style = "walls".to_string();
        doc.layers.add(layer).ok();
        let mut line = Line::from_coords(0.0, 0.0, 0.0, 5.0, 0.0, 0.0);
        line.common.layer = "ALV".to_string();
        let pen = stb.resolve_entity(&doc, &EntityType::Line(line), None, [0, 0, 0], 0.10, [255, 255, 255]);
        assert_eq!(pen.rgb, [0, 0, 0]);
        assert!((pen.width_mm - 0.35).abs() < 1e-6);
    }
}
