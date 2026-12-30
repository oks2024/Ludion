//! sRGB hex colours ↔ linear RGBA, the one decoder every text document shares.
//!
//! Documents spell a colour as `"#rrggbb"` or `"#rrggbbaa"` (sRGB bytes); the engine works in
//! linear light. Decoding goes through [`math::powf`](crate::math::powf), so the result is
//! bit-identical on every platform.

use crate::math::{f64::cbrt, powf};

/// Decodes one sRGB-encoded channel in `0..=1` to linear light.
///
/// # Example
///
/// ```
/// use ludion_core::color::srgb_to_linear;
/// assert_eq!(srgb_to_linear(0.0), 0.0);
/// assert_eq!(srgb_to_linear(1.0), 1.0);
/// ```
pub fn srgb_to_linear(encoded: f32) -> f32 {
    if encoded <= 0.04045 {
        encoded / 12.92
    } else {
        powf((encoded + 0.055) / 1.055, 2.4)
    }
}

/// Decodes `#rrggbb` or `#rrggbbaa` (case-insensitive) to linear RGBA; alpha is `byte / 255` and
/// `1.0` when absent. Anything else — `#rgb`, a missing `#`, a non-hex digit — is `None`.
///
/// # Example
///
/// ```
/// use ludion_core::color::parse_hex;
/// assert_eq!(parse_hex("#FFFFFF"), Some([1.0, 1.0, 1.0, 1.0]));
/// assert_eq!(parse_hex("#00000000"), Some([0.0, 0.0, 0.0, 0.0]));
/// assert!(parse_hex("#fff").is_none());
/// ```
pub fn parse_hex(text: &str) -> Option<[f32; 4]> {
    let digits = text.strip_prefix('#')?;
    if !matches!(digits.len(), 6 | 8) || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&digits[i * 2..i * 2 + 2], 16).ok();
    let linear = |i: usize| Some(srgb_to_linear(f32::from(byte(i)?) / 255.0));
    let alpha = if digits.len() == 8 {
        f32::from(byte(3)?) / 255.0
    } else {
        1.0
    };
    Some([linear(0)?, linear(1)?, linear(2)?, alpha])
}

/// The lowercase hex spelling of a linear colour, or `None` when some channel is not exactly what
/// [`parse_hex`] yields for a byte (compared bit for bit, so `-0.0` does not qualify). Alpha is
/// dropped when it is `ff`.
///
/// # Example
///
/// ```
/// use ludion_core::color::{hex_of_linear, parse_hex};
/// let c = parse_hex("#3A7BD580").unwrap().map(f64::from);
/// assert_eq!(hex_of_linear(c).as_deref(), Some("#3a7bd580"));
/// assert_eq!(hex_of_linear([0.5, 0.0, 0.0, 1.0]), None);
/// ```
pub fn hex_of_linear(rgba: [f64; 4]) -> Option<String> {
    let find = |value: f64, decode: fn(u8) -> f32| {
        (0..=255u8).find(|&b| f64::from(decode(b)).to_bits() == value.to_bits())
    };
    let rgb = |b: u8| srgb_to_linear(f32::from(b) / 255.0);
    let alpha = |b: u8| f32::from(b) / 255.0;
    let (r, g, b) = (
        find(rgba[0], rgb)?,
        find(rgba[1], rgb)?,
        find(rgba[2], rgb)?,
    );
    let a = find(rgba[3], alpha)?;
    Some(if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    })
}

/// The lowercase hex spelling closest to a linear colour: per channel, the byte whose decoded
/// value is nearest (out-of-range channels clamp). Alpha is dropped when it is `ff`.
///
/// # Example
///
/// ```
/// use ludion_core::color::nearest_hex;
/// assert_eq!(nearest_hex([0.6, 0.4, 0.2, 1.0]), "#cbaa7c");
/// assert_eq!(nearest_hex([2.0, -1.0, 0.0, 0.0]), "#ff000000");
/// ```
pub fn nearest_hex(rgba: [f64; 4]) -> String {
    let find = |value: f64, decode: fn(u8) -> f32| {
        (0..=255u8)
            .min_by(|&a, &b| {
                let distance = |byte| (f64::from(decode(byte)) - value).abs();
                distance(a).total_cmp(&distance(b))
            })
            .unwrap_or(0)
    };
    let rgb = |b: u8| srgb_to_linear(f32::from(b) / 255.0);
    let alpha = |b: u8| f32::from(b) / 255.0;
    let [r, g, b] = [0, 1, 2].map(|i| find(rgba[i], rgb));
    let a = find(rgba[3], alpha);
    if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

/// Moves a linear RGB colour in OKLab: `lightness` is added to `L`, `chroma` multiplies `a` and
/// `b`, and each channel of the result is clamped to `0..=1`. `(0, 1)` returns `rgb` unchanged, bit
/// for bit.
///
/// # Example
///
/// ```
/// use ludion_core::color::shift_lightness_chroma;
/// let brick = [0.3, 0.05, 0.02];
/// assert_eq!(shift_lightness_chroma(brick, 0.0, 1.0), brick);
/// assert!(shift_lightness_chroma(brick, 0.1, 1.0)[0] > brick[0]);
/// ```
pub fn shift_lightness_chroma(rgb: [f64; 3], lightness: f64, chroma: f64) -> [f64; 3] {
    if lightness == 0.0 && chroma == 1.0 {
        return rgb;
    }
    let [r, g, b] = rgb;
    let l = cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
    let m = cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
    let s = cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
    let big_l = 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s + lightness;
    let a = (1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s) * chroma;
    let b = (0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s) * chroma;
    let cube = |x: f64| x * x * x;
    let l = cube(big_l + 0.3963377774 * a + 0.2158037573 * b);
    let m = cube(big_l - 0.1055613458 * a - 0.0638541728 * b);
    let s = cube(big_l - 0.0894841775 * a - 1.2914855480 * b);
    [
        4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
    ]
    .map(|channel| channel.clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_decodes_to_linear() {
        assert_eq!(parse_hex("#000000"), Some([0.0, 0.0, 0.0, 1.0]));
        assert_eq!(parse_hex("#ffffff"), Some([1.0, 1.0, 1.0, 1.0]));
        let mid = parse_hex("#808080").unwrap()[0];
        assert!((mid - 0.2158605).abs() < 1e-5);
        let half = parse_hex("#ff000080").unwrap()[3];
        assert_eq!(half, 128.0 / 255.0);
    }

    #[test]
    fn hex_is_case_insensitive() {
        assert_eq!(parse_hex("#3A7BD5"), parse_hex("#3a7bd5"));
        assert_eq!(parse_hex("#3A7BD5FF"), parse_hex("#3a7bd5"));
    }

    #[test]
    fn malformed_hex_is_refused() {
        for bad in [
            "#fff", "#ffff", "ffffff", "#gggggg", "#fffffff", "", "#", "#ffffff0",
        ] {
            assert!(parse_hex(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn every_byte_round_trips() {
        for b in 0..=255u8 {
            let text = format!("#{b:02x}{b:02x}{b:02x}{b:02x}");
            let c = parse_hex(&text).unwrap().map(f64::from);
            let expected = if b == 255 {
                "#ffffff".to_string()
            } else {
                text
            };
            assert_eq!(hex_of_linear(c), Some(expected));
        }
    }

    #[test]
    fn nearest_hex_inverts_parse_hex_for_every_byte() {
        for b in 0..=255u8 {
            let text = format!("#{b:02x}{b:02x}{b:02x}{b:02x}");
            let c = parse_hex(&text).unwrap().map(f64::from);
            assert_eq!(Some(nearest_hex(c)), hex_of_linear(c));
        }
    }

    #[test]
    fn a_shifted_grey_color_stays_grey() {
        let [r, g, b] = shift_lightness_chroma([0.2; 3], 0.1, 2.0);
        assert!(r > 0.2 && (r - g).abs() < 1e-6 && (g - b).abs() < 1e-6);
    }

    #[test]
    fn lightness_lifts_a_black_color() {
        assert!(shift_lightness_chroma([0.0; 3], 0.2, 1.0)[0] > 0.0);
    }

    #[test]
    fn zero_chroma_makes_a_color_neutral() {
        let [r, g, b] = shift_lightness_chroma([0.6, 0.2, 0.05], 0.0, 0.0);
        assert!((r - g).abs() < 1e-6 && (g - b).abs() < 1e-6);
    }

    #[test]
    fn inexact_and_negative_zero_have_no_hex() {
        assert_eq!(hex_of_linear([0.5, 0.0, 0.0, 1.0]), None);
        assert_eq!(hex_of_linear([-0.0, 0.0, 0.0, 1.0]), None);
        assert_eq!(
            hex_of_linear([0.0, 0.0, 0.0, 1.0]).as_deref(),
            Some("#000000")
        );
    }
}
