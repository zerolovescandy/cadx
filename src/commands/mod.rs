pub mod batch;
pub mod convert;
pub mod diff;
pub mod edit;
pub mod generate;
pub mod geojson;
pub mod inspect;
pub mod lint;
pub mod parcel;
pub mod pdf_ref;
pub mod plot;
pub mod preview;
pub mod query;
pub mod split;
pub mod takeoff;
pub mod verify;

use acadrust::types::Color;

/// Format an AutoCAD `Color` into a compact human- and LLM-friendly token.
pub fn format_color(color: &Color) -> String {
    match color {
        Color::ByLayer => "bylayer".to_string(),
        Color::ByBlock => "byblock".to_string(),
        Color::None => "none".to_string(),
        Color::Index(1) => "red(1)".to_string(),
        Color::Index(2) => "yellow(2)".to_string(),
        Color::Index(3) => "green(3)".to_string(),
        Color::Index(4) => "cyan(4)".to_string(),
        Color::Index(5) => "blue(5)".to_string(),
        Color::Index(6) => "magenta(6)".to_string(),
        Color::Index(7) => "white(7)".to_string(),
        Color::Index(n) => format!("aci({n})"),
        Color::Rgb { r, g, b } => format!("#{r:02X}{g:02X}{b:02X}"),
    }
}
