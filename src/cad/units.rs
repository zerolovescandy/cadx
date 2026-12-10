use serde::Serialize;

/// Metadata for AutoCAD `$INSUNITS` drawing insertion units.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct UnitInfo {
    pub code: i16,
    pub name: &'static str,
    pub symbol: &'static str,
    pub system: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_meters: Option<f64>,
}

const UNITS: &[UnitInfo] = &[
    UnitInfo { code: 0, name: "unitless", symbol: "unitless", system: "unitless", to_meters: None },
    UnitInfo { code: 1, name: "inches", symbol: "in", system: "imperial", to_meters: Some(0.0254) },
    UnitInfo { code: 2, name: "feet", symbol: "ft", system: "imperial", to_meters: Some(0.3048) },
    UnitInfo { code: 3, name: "miles", symbol: "mi", system: "imperial", to_meters: Some(1609.344) },
    UnitInfo { code: 4, name: "millimeters", symbol: "mm", system: "metric", to_meters: Some(0.001) },
    UnitInfo { code: 5, name: "centimeters", symbol: "cm", system: "metric", to_meters: Some(0.01) },
    UnitInfo { code: 6, name: "meters", symbol: "m", system: "metric", to_meters: Some(1.0) },
    UnitInfo { code: 7, name: "kilometers", symbol: "km", system: "metric", to_meters: Some(1000.0) },
    UnitInfo { code: 8, name: "microinches", symbol: "uin", system: "imperial", to_meters: Some(2.54e-8) },
    UnitInfo { code: 9, name: "mils", symbol: "mil", system: "imperial", to_meters: Some(2.54e-5) },
    UnitInfo { code: 10, name: "yards", symbol: "yd", system: "imperial", to_meters: Some(0.9144) },
    UnitInfo { code: 11, name: "angstroms", symbol: "A", system: "metric", to_meters: Some(1e-10) },
    UnitInfo { code: 12, name: "nanometers", symbol: "nm", system: "metric", to_meters: Some(1e-9) },
    UnitInfo { code: 13, name: "microns", symbol: "um", system: "metric", to_meters: Some(1e-6) },
    UnitInfo { code: 14, name: "decimeters", symbol: "dm", system: "metric", to_meters: Some(0.1) },
    UnitInfo { code: 15, name: "decameters", symbol: "dam", system: "metric", to_meters: Some(10.0) },
    UnitInfo { code: 16, name: "hectometers", symbol: "hm", system: "metric", to_meters: Some(100.0) },
    UnitInfo { code: 17, name: "gigameters", symbol: "Gm", system: "metric", to_meters: Some(1e9) },
    UnitInfo { code: 18, name: "astronomical_units", symbol: "au", system: "other", to_meters: Some(149_597_870_700.0) },
    UnitInfo { code: 19, name: "light_years", symbol: "ly", system: "other", to_meters: Some(9_460_730_472_580_800.0) },
    UnitInfo { code: 20, name: "parsecs", symbol: "pc", system: "other", to_meters: Some(3.085_677_581_491_367e16) },
];

/// Look up unit info by AutoCAD `$INSUNITS` code.
pub fn unit_from_code(code: i16) -> UnitInfo {
    UNITS
        .iter()
        .find(|u| u.code == code)
        .copied()
        .unwrap_or(UnitInfo {
            code,
            name: "unknown",
            symbol: "?",
            system: "unknown",
            to_meters: None,
        })
}

/// Parse a unit name, symbol, or numeric `$INSUNITS` code.
pub fn parse_unit(input: &str) -> Option<UnitInfo> {
    let norm = input.trim().to_ascii_lowercase();
    if let Ok(code) = norm.parse::<i16>() {
        return UNITS.iter().find(|u| u.code == code).copied();
    }
    match norm.as_str() {
        "unitless" | "none" | "unassigned" => Some(unit_from_code(0)),
        "in" | "inch" | "inches" => Some(unit_from_code(1)),
        "ft" | "foot" | "feet" => Some(unit_from_code(2)),
        "mi" | "mile" | "miles" => Some(unit_from_code(3)),
        "mm" | "millimeter" | "millimeters" | "milimetro" | "milimetros" => Some(unit_from_code(4)),
        "cm" | "centimeter" | "centimeters" | "centimetro" | "centimetros" => Some(unit_from_code(5)),
        "m" | "meter" | "meters" | "metro" | "metros" => Some(unit_from_code(6)),
        "km" | "kilometer" | "kilometers" | "quilometro" | "quilometros" => Some(unit_from_code(7)),
        "uin" | "microinch" | "microinches" => Some(unit_from_code(8)),
        "mil" | "mils" => Some(unit_from_code(9)),
        "yd" | "yard" | "yards" => Some(unit_from_code(10)),
        "angstrom" | "angstroms" => Some(unit_from_code(11)),
        "nm" | "nanometer" | "nanometers" => Some(unit_from_code(12)),
        "um" | "micron" | "microns" | "micrometer" | "micrometers" => Some(unit_from_code(13)),
        "dm" | "decimeter" | "decimeters" => Some(unit_from_code(14)),
        "dam" | "decameter" | "decameters" => Some(unit_from_code(15)),
        "hm" | "hectometer" | "hectometers" => Some(unit_from_code(16)),
        "gm" | "gigameter" | "gigameters" => Some(unit_from_code(17)),
        "au" | "astronomical_unit" | "astronomical_units" => Some(unit_from_code(18)),
        "ly" | "light_year" | "light_years" => Some(unit_from_code(19)),
        "pc" | "parsec" | "parsecs" => Some(unit_from_code(20)),
        _ => None,
    }
}

/// Convert a linear measurement between two `$INSUNITS` codes.
pub fn convert_length(value: f64, from_code: i16, to_code: i16) -> Option<f64> {
    if from_code == to_code {
        return Some(value);
    }
    let from = unit_from_code(from_code).to_meters?;
    let to = unit_from_code(to_code).to_meters?;
    Some(value * (from / to))
}

/// Convert an area measurement between two `$INSUNITS` codes.
pub fn convert_area(value: f64, from_code: i16, to_code: i16) -> Option<f64> {
    if from_code == to_code {
        return Some(value);
    }
    let from = unit_from_code(from_code).to_meters?;
    let to = unit_from_code(to_code).to_meters?;
    let factor = from / to;
    Some(value * factor * factor)
}

/// Human-readable `$MEASUREMENT` system label (`0 = imperial`, `1 = metric`).
pub fn measurement_label(measurement: i16) -> &'static str {
    match measurement {
        0 => "imperial",
        1 => "metric",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_parsing_and_conversion() {
        assert_eq!(parse_unit("mm").unwrap().code, 4);
        assert_eq!(parse_unit("Meters").unwrap().code, 6);
        assert_eq!(parse_unit("2").unwrap().symbol, "ft");
        assert!(parse_unit("banana").is_none());

        let meters = convert_length(2500.0, 4, 6).unwrap();
        assert!((meters - 2.5).abs() < 1e-12);

        let sq_meters = convert_area(1_000_000.0, 4, 6).unwrap();
        assert!((sq_meters - 1.0).abs() < 1e-12);

        assert!(convert_length(10.0, 0, 6).is_none());
    }
}
