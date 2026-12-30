//! The colour field every document with authored colours shares: an sRGB hex string or four linear
//! floats, parsed and written the same way.

use ludion_core::diagnostics::Diagnostic;
use serde_json::Value;

use crate::scalar::format_float;
use crate::yaml::{Node, NodeValue};

/// A parsed colour and how it was spelled.
pub(crate) struct ParsedColour {
    /// Linear RGBA.
    pub rgba: [f64; 4],
    /// Authored as a hex string.
    pub hex: bool,
}

fn bad_hex_colour(
    text: &str,
    line: usize,
    pointer: &str,
    code: ludion_core::diagnostics::DiagnosticCode,
) -> Diagnostic {
    let short = text
        .strip_prefix('#')
        .filter(|d| matches!(d.len(), 3 | 4) && d.bytes().all(|b| b.is_ascii_hexdigit()));
    let help = match short {
        Some(digits) => {
            let expanded: String = digits.chars().flat_map(|c| [c, c]).collect();
            format!("write all digits out: `\"#{expanded}\"` for `{text}`")
        }
        None => "write the colour as `\"#rrggbb\"` or `\"#rrggbbaa\"`, e.g. `\"#ff8800\"`".into(),
    };
    Diagnostic::new(
        code,
        format!(
            "a colour is \"#rrggbb\" or \"#rrggbbaa\" (sRGB hex), found `{text}` (line {line})"
        ),
    )
    .with_path(pointer.to_string())
    .with_help(help)
}

/// Parses a colour: an sRGB hex string (`"#rrggbb"` / `"#rrggbbaa"`) or the legacy sequence of four
/// linear RGBA numbers.
pub(crate) fn parse_color(
    node: &Node,
    pointer: &str,
    structure_code: ludion_core::diagnostics::DiagnosticCode,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<ParsedColour> {
    if let NodeValue::Scalar(Value::String(text)) = &node.value {
        let parsed = ludion_core::color::parse_hex(text);
        if parsed.is_none() {
            diagnostics.push(bad_hex_colour(text, node.line, pointer, structure_code));
        }
        return parsed.map(|c| ParsedColour {
            rgba: c.map(f64::from),
            hex: true,
        });
    }
    let NodeValue::Sequence(items) = &node.value else {
        let help = if matches!(node.value, NodeValue::Scalar(Value::Null)) {
            "a `#` starts a YAML comment, so an unquoted hex colour reads as empty — quote it: \
             `color: \"#ff0000\"`"
        } else {
            "write the colour as a quoted hex string, e.g. `color: \"#ff8800\"` (\"#rrggbbaa\" adds alpha)"
        };
        diagnostics.push(
            Diagnostic::new(
                structure_code,
                format!(
                    "a color must be a hex string such as \"#ff8800\", found {} (line {})",
                    node.value.type_phrase(),
                    node.line
                ),
            )
            .with_path(pointer.to_string())
            .with_help(help),
        );
        return None;
    };
    if items.len() != 4 {
        diagnostics.push(
            Diagnostic::new(
                structure_code,
                format!(
                    "a color must have exactly 4 components (red, green, blue, alpha), found {}",
                    items.len()
                ),
            )
            .with_path(pointer.to_string())
            .with_help("supply exactly four numbers"),
        );
        return None;
    }
    let mut out = [0.0f64; 4];
    let mut ok = true;
    for (index, item) in items.iter().enumerate() {
        match &item.value {
            NodeValue::Scalar(Value::Number(n)) => out[index] = crate::fields::number(n),
            other => {
                diagnostics.push(
                    Diagnostic::new(
                        structure_code,
                        format!(
                            "color component {index} must be a number, found {} (line {})",
                            other.type_phrase(),
                            item.line
                        ),
                    )
                    .with_path(format!("{pointer}/{index}")),
                );
                ok = false;
            }
        }
    }
    ok.then_some(ParsedColour {
        rgba: out,
        hex: false,
    })
}

/// Writes one colour field: the quoted lowercase hex when `hex` is set and the colour is
/// hex-exact, else the four-float sequence (so the writer never quantizes).
pub(crate) fn emit_color_value(
    out: &mut String,
    indent: &str,
    key: &str,
    color: [f64; 4],
    hex: bool,
) {
    out.push_str(indent);
    out.push_str(key);
    if let Some(hex) = hex
        .then(|| ludion_core::color::hex_of_linear(color))
        .flatten()
    {
        out.push_str(": \"");
        out.push_str(&hex);
        out.push_str("\"\n");
        return;
    }
    out.push_str(":\n");
    for component in color {
        out.push_str(indent);
        out.push_str("  - ");
        out.push_str(&format_float(component));
        out.push('\n');
    }
}
