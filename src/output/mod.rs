use serde::Serialize;

use crate::error::CadxError;

/// Round a floating-point value to 4 decimal places and normalize -0.0 -> 0.0.
pub fn round4(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    let rounded = (v * 10_000.0).round() / 10_000.0;
    if rounded == 0.0 {
        0.0
    } else {
        rounded
    }
}

/// Round a 2D point to 4 decimal places.
pub fn round_pt2(pt: [f64; 2]) -> [f64; 2] {
    [round4(pt[0]), round4(pt[1])]
}

/// Round a 3D point to 4 decimal places.
pub fn round_pt3(pt: [f64; 3]) -> [f64; 3] {
    [round4(pt[0]), round4(pt[1]), round4(pt[2])]
}

/// Serialize a response payload as compact JSON (default) or pretty JSON.
pub fn serialize_json<T: Serialize>(value: &T, pretty: bool) -> Result<String, CadxError> {
    if pretty {
        serde_json::to_string_pretty(value)
    } else {
        serde_json::to_string(value)
    }
    .map_err(|e| CadxError::IoError(format!("JSON serialization failed: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_and_normalizes_negative_zero() {
        assert_eq!(round4(-0.00001), 0.0);
        assert!(round4(-0.00001).is_sign_positive());
        assert_eq!(round4(12.34567), 12.3457);
        assert_eq!(round4(f64::NAN), 0.0);
        assert_eq!(round4(f64::INFINITY), 0.0);
    }
}
