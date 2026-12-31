//! Palette documents: `*.palette.yaml`, a standalone glyph palette that sprites, voxel models and
//! assemblies can reference instead of inlining one.
//!
//! A palette document is `format: 1`, `kind: palette`, an optional `name`, and a `palette:` map of
//! single-glyph keys to voxel palette entries ([`crate::PaletteEntry`]: `color`, `emissive?`,
//! `metallic?`, `porosity?`, `roughness?`). A sprite references it with
//! `palette: { from: <path>, overrides? }`, and [`resolve`] merges the two into the concrete inline
//! palette the bake consumes, dropping the three scalars a sprite has no use for.
//!
//! [`parse`] checks structure/shape, [`validate`] checks semantics, and [`emit`] writes canonical
//! text, all under `L1147`. The entry parse, checks and writer are [`crate::voxel`]'s, so the palette
//! families cannot disagree about what a glyph or a colour is. A shared colour lies in `0..=1`, and
//! the writer spells every hex-exact colour as hex.

use ludion_core::codes::code;
use ludion_core::diagnostics::{Diagnostic, DiagnosticCode};

use crate::envelope;
use crate::scalar::scalar_string;
use crate::sprite::{SpriteDocument, SpritePaletteEntry, emit_ramps, parse_ramps, validate_ramps};
use crate::voxel::{self, PaletteEntry};
use crate::yaml::{self, MapEntry, NodeValue, pointer_token};

/// The palette document format version this crate reads and writes.
pub const PALETTE_FORMAT_VERSION: u64 = 1;

const PALETTE_KEYS: [&str; 5] = ["format", "kind", "name", "palette", "ramps"];

/// A parsed `kind: palette` document: a name and the palette entries, sorted by glyph.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct PaletteDocument {
    /// Optional human-readable palette name.
    pub name: Option<String>,
    /// The palette, sorted by glyph: the same entry shape a voxel model's inline palette uses.
    pub palette: Vec<PaletteEntry>,
    /// Dark-to-light glyph strings a sprite including this palette inherits unless it authors its own.
    pub ramps: Vec<String>,
}

// --- The include of a voxel model or an assembly ------------------------------------------------

/// A voxel model's or assembly's reference to a shared palette: `palette: { from, overrides? }`.
///
/// A document holds either an inline `palette` or this include, never both. [`crate::load_voxel`] and
/// [`crate::load_assembly`] merge the referenced file in and clear it.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct PaletteInclude {
    /// The `kind: palette` document, relative to the including document's own folder.
    pub from: String,
    /// Entries applied on top of the file's, sorted by glyph: each replaces the whole entry of a
    /// glyph the file defines, or adds one.
    pub overrides: Vec<PaletteEntry>,
}

const INCLUDE_KEYS: [&str; 2] = ["from", "overrides"];

/// Parses the `palette:` key of a voxel model or an assembly: an inline map of glyphs, reported under
/// `code`, or an include, told apart by a `from` key (a glyph is one character) and reported under
/// `L1147`.
pub(crate) fn parse_palette_field(
    entry: &MapEntry,
    code: DiagnosticCode,
    diagnostics: &mut Vec<Diagnostic>,
) -> (Vec<PaletteEntry>, Option<PaletteInclude>) {
    match &entry.node.value {
        NodeValue::Mapping(entries) if entries.iter().any(|sub| sub.key == "from") => {
            (Vec::new(), parse_include(entries, diagnostics))
        }
        _ => (voxel::parse_palette(entry, code, diagnostics), None),
    }
}

fn parse_include(
    entries: &[MapEntry],
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<PaletteInclude> {
    let mut from = None;
    let mut overrides = Vec::new();
    for sub in entries {
        match sub.key.as_str() {
            "from" => {
                from = envelope::expect_string(
                    &sub.node,
                    "/palette/from",
                    "a palette include's `from`",
                    code::SPRITE_PALETTE_STRUCTURE,
                    diagnostics,
                );
                // An empty one is `check_include`'s to report.
                if let Some(from) = from.as_ref().filter(|from| !from.is_empty()) {
                    envelope::check_path_spelling(
                        from,
                        "/palette/from",
                        "a palette include's `from`",
                        code::SPRITE_PALETTE_STRUCTURE,
                        diagnostics,
                    );
                }
            }
            "overrides" => {
                let NodeValue::Mapping(over_entries) = &sub.node.value else {
                    diagnostics.push(
                        Diagnostic::new(
                            code::SPRITE_PALETTE_STRUCTURE,
                            format!(
                                "`palette.overrides` must be a mapping of glyphs to colors, found {} \
                                 (line {})",
                                sub.node.value.type_phrase(),
                                sub.node.line
                            ),
                        )
                        .with_path("/palette/overrides")
                        .with_help(
                            "write `overrides` as glyph keys, each mapping to a `color`, exactly like \
                             an inline palette",
                        ),
                    );
                    continue;
                };
                overrides = voxel::parse_palette_entries(
                    over_entries,
                    "/palette/overrides",
                    code::SPRITE_PALETTE_STRUCTURE,
                    diagnostics,
                );
            }
            unknown => diagnostics.push(envelope::unknown_key(
                unknown,
                sub,
                "/palette",
                "a palette include",
                INCLUDE_KEYS,
                code::SPRITE_PALETTE_STRUCTURE,
            )),
        }
    }
    Some(PaletteInclude {
        from: from?,
        overrides,
    })
}

/// Writes the `palette:` key: the include when there is one, the inline entries otherwise.
pub(crate) fn emit_palette_field(
    out: &mut String,
    palette: &[PaletteEntry],
    include: Option<&PaletteInclude>,
) {
    let Some(include) = include else {
        voxel::emit_palette(out, palette);
        return;
    };
    out.push_str("palette:\n  from: ");
    out.push_str(&scalar_string(&include.from));
    out.push('\n');
    if !include.overrides.is_empty() {
        out.push_str("  overrides:\n");
        voxel::emit_palette_entries(out, &include.overrides, "    ");
    }
}

/// What [`crate::check_voxel`], [`crate::validate_voxel`] and their assembly twins report for a
/// document whose include nobody has resolved: its palette is not there to check or to draw.
pub(crate) fn unresolved(from: &str) -> Diagnostic {
    Diagnostic::new(
        code::SPRITE_PALETTE_STRUCTURE,
        format!(
            "this model's palette comes from `{from}`, a separate file this command does not read"
        ),
    )
    .with_path("/palette/from")
    .with_help(
        "`ludion voxel` (except `from-json --validate`), `render --model`, a scene render and \
         `ludion check-scene <file>` read `palette.from`; otherwise write the palette inline",
    )
}

/// Reads the palette file an include names, given its `from` as authored. The caller owns the IO and
/// the folder the path is relative to.
pub type PaletteReader<'r> = dyn FnMut(&str) -> Result<String, Vec<Diagnostic>> + 'r;

/// Merges the include of a voxel model or an assembly into its `palette` and `ramps`, and clears it.
/// A document without one is left alone and `read` is not called.
///
/// Every defect is `L1147` in the including document: the include's own, at `/palette/from` or
/// `/palette/overrides/...`, and the palette file's, re-pointed to `/palette/from`. A `read` failure
/// is the reader's to word.
pub(crate) fn merge_include(
    palette: &mut Vec<PaletteEntry>,
    ramps: &mut Vec<String>,
    include: &mut Option<PaletteInclude>,
    read: &mut PaletteReader<'_>,
) -> Result<(), Vec<Diagnostic>> {
    let Some(wanted) = include.as_ref() else {
        return Ok(());
    };
    let diagnostics = check_include(wanted);
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    let source = read(&wanted.from)?;
    let shared = crate::check_palette(&source).map_err(|diagnostics| {
        diagnostics
            .into_iter()
            .map(|diagnostic| file_defect(&wanted.from, diagnostic))
            .collect::<Vec<_>>()
    })?;

    let mut merged = shared.palette;
    for over in &wanted.overrides {
        match merged.iter_mut().find(|entry| entry.glyph == over.glyph) {
            Some(entry) => *entry = over.clone(),
            None => merged.push(over.clone()),
        }
    }
    merged.sort_by(|a, b| a.glyph.cmp(&b.glyph));
    *palette = merged;
    if ramps.is_empty() {
        *ramps = shared.ramps;
    }
    *include = None;
    Ok(())
}

/// What an include can get wrong on its own, before the file it names is read.
fn check_include(include: &PaletteInclude) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    if include.from.trim().is_empty() {
        diagnostics.push(
            Diagnostic::new(
                code::SPRITE_PALETTE_STRUCTURE,
                "`palette.from` is empty; it must name a `kind: palette` document",
            )
            .with_path("/palette/from")
            .with_help("point `from` at a palette document, relative to this document's folder"),
        );
    }
    voxel::validate_palette(
        &include.overrides,
        "/palette/overrides",
        code::SPRITE_PALETTE_STRUCTURE,
        "palette",
        &mut diagnostics,
    );
    diagnostics
}

/// Re-points a defect of the palette file at the include that named it: the report is headed with the
/// including document, which has no key at the palette's own pointer.
fn file_defect(from: &str, mut diagnostic: Diagnostic) -> Diagnostic {
    let at = match diagnostic.path.take() {
        Some(pointer) if !pointer.is_empty() => format!(" at `{pointer}`"),
        _ => String::new(),
    };
    diagnostic.message = format!("the shared palette `{from}`{at}: {}", diagnostic.message);
    diagnostic.code = code::SPRITE_PALETTE_STRUCTURE;
    diagnostic.path = Some("/palette/from".to_string());
    diagnostic
}

// --- Parse --------------------------------------------------------------------------------------

/// Parses strict-subset YAML into a [`PaletteDocument`], checking structure/shape only (`L1147`).
pub(crate) fn parse(source: &str) -> Result<PaletteDocument, Vec<Diagnostic>> {
    let root = yaml::parse_document(source).map_err(|diagnostic| vec![diagnostic])?;
    let Some(root) = root else {
        return Err(vec![
            Diagnostic::new(
                code::SPRITE_PALETTE_STRUCTURE,
                "the palette document is empty; a palette needs at least `format: 1`, \
                 `kind: palette`, and `palette`",
            )
            .with_path("")
            .with_help(
                "a minimal palette is:\n  format: 1\n  kind: palette\n  palette:\n    A:\n      \
                 color:\n        - 1.0\n        - 1.0\n        - 1.0\n        - 1.0",
            ),
        ]);
    };
    let NodeValue::Mapping(entries) = root.value else {
        return Err(vec![
            Diagnostic::new(
                code::SPRITE_PALETTE_STRUCTURE,
                format!(
                    "the palette document root must be a mapping, found {} (line {})",
                    root.value.type_phrase(),
                    root.line
                ),
            )
            .with_path("")
            .with_help("start the file with the top-level keys `format:` and `kind: palette`"),
        ]);
    };

    let mut diagnostics = Vec::new();
    let mut doc = PaletteDocument::default();
    let mut format_seen = false;
    let mut kind_seen = false;
    let mut palette_seen = false;

    for entry in &entries {
        match entry.key.as_str() {
            "format" => {
                format_seen = true;
                envelope::check_envelope(
                    entry,
                    code::SPRITE_PALETTE_STRUCTURE,
                    code::SPRITE_PALETTE_STRUCTURE,
                    PALETTE_FORMAT_VERSION,
                    "the palette document",
                    "palette",
                    "palette",
                    &mut diagnostics,
                );
            }
            "kind" => {
                kind_seen = true;
                envelope::check_kind(
                    entry,
                    code::SPRITE_PALETTE_STRUCTURE,
                    "palette",
                    "a palette document",
                    &mut diagnostics,
                );
            }
            "name" => {
                doc.name = envelope::expect_string(
                    &entry.node,
                    "/name",
                    "the palette name",
                    code::SPRITE_PALETTE_STRUCTURE,
                    &mut diagnostics,
                );
            }
            "palette" => {
                palette_seen = true;
                doc.palette = parse_palette_map(entry, &mut diagnostics);
            }
            "ramps" => {
                doc.ramps = parse_ramps(
                    &entry.node,
                    "/ramps",
                    code::SPRITE_PALETTE_STRUCTURE,
                    &mut diagnostics,
                );
            }
            unknown => diagnostics.push(envelope::unknown_key(
                unknown,
                entry,
                "",
                "a palette document",
                PALETTE_KEYS,
                code::SPRITE_PALETTE_STRUCTURE,
            )),
        }
    }

    if !format_seen {
        diagnostics.push(missing_key("format", "add `format: 1` as the first line"));
    }
    if !kind_seen {
        diagnostics.push(missing_key("kind", "add `kind: palette`"));
    }
    if !palette_seen {
        diagnostics.push(missing_key(
            "palette",
            "add a `palette` mapping each glyph to a `color`",
        ));
    }

    if diagnostics.is_empty() {
        Ok(doc)
    } else {
        Err(diagnostics)
    }
}

fn missing_key(key: &str, help: &str) -> Diagnostic {
    envelope::missing_key(
        key,
        help,
        code::SPRITE_PALETTE_STRUCTURE,
        "palette document",
    )
}

/// Parses the `palette:` mapping into entries under this family's own `L1147`.
fn parse_palette_map(entry: &MapEntry, diagnostics: &mut Vec<Diagnostic>) -> Vec<PaletteEntry> {
    let NodeValue::Mapping(entries) = &entry.node.value else {
        diagnostics.push(
            Diagnostic::new(
                code::SPRITE_PALETTE_STRUCTURE,
                format!(
                    "`palette` must be a mapping of glyphs to colors, found {} (line {})",
                    entry.node.value.type_phrase(),
                    entry.node.line
                ),
            )
            .with_path("/palette")
            .with_help(
                "write `palette` as glyph keys, each mapping to a `color`:\n  palette:\n    \"#\":\n\
                 \x20     color:\n        - 1.0\n        - 0.0\n        - 0.0\n        - 1.0",
            ),
        );
        return Vec::new();
    };
    let mut palette = voxel::parse_palette_entries(
        entries,
        "/palette",
        code::SPRITE_PALETTE_STRUCTURE,
        diagnostics,
    );
    spell_as_hex(&mut palette);
    palette
}

fn spell_as_hex(palette: &mut [PaletteEntry]) {
    for entry in palette {
        entry.hex = true;
    }
}

// --- Validate -----------------------------------------------------------------------------------

/// Validates semantic invariants of a [`PaletteDocument`] (`L1147`): a non-empty palette whose keys
/// are single printable-ASCII glyphs with colors in `0..=1` and material scalars in range.
pub(crate) fn validate(doc: &PaletteDocument) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    if doc.palette.is_empty() {
        diagnostics.push(
            Diagnostic::new(
                code::SPRITE_PALETTE_STRUCTURE,
                "the palette is empty; a palette document must name at least one color",
            )
            .with_path("/palette")
            .with_help(
                "add one glyph with a `color`; `.` is always transparent and never a palette entry",
            ),
        );
    }
    let known = voxel::validate_palette(
        &doc.palette,
        "/palette",
        code::SPRITE_PALETTE_STRUCTURE,
        "palette",
        &mut diagnostics,
    );
    check_colour_range(&doc.palette, "/palette", &mut diagnostics);
    validate_ramps(
        &doc.ramps,
        Some(&known),
        code::SPRITE_PALETTE_STRUCTURE,
        &mut diagnostics,
    );
    diagnostics
}

/// A shared colour lies in `0..=1`. Non-finite components are [`voxel::validate_palette`]'s report.
fn check_colour_range(palette: &[PaletteEntry], base: &str, diagnostics: &mut Vec<Diagnostic>) {
    for entry in palette {
        for (index, &component) in entry.color.iter().enumerate() {
            if component.is_finite() && !(0.0..=1.0).contains(&component) {
                diagnostics.push(
                    Diagnostic::new(
                        code::SPRITE_PALETTE_STRUCTURE,
                        format!(
                            "palette glyph `{}` has a color component `{component}` at index \
                             {index}, outside the valid range [0, 1]",
                            entry.glyph
                        ),
                    )
                    .with_path(format!(
                        "{base}/{}/color/{index}",
                        pointer_token(&entry.glyph)
                    ))
                    .with_help(
                        "shared colours are linear RGBA in 0..=1; HDR brightness belongs in \
                         `emissive`, which is unbounded above",
                    ),
                );
            }
        }
    }
}

// --- Resolve ------------------------------------------------------------------------------------

/// Merges `overrides` into `palette`: a glyph the palette defines is replaced, one it does not is
/// added, and the result is sorted by glyph. The one merge behind a sprite's `palette: { from,
/// overrides }` include and an atlas source's per-input `palette`.
pub(crate) fn apply_overrides(
    palette: &mut Vec<SpritePaletteEntry>,
    overrides: &[SpritePaletteEntry],
) {
    for over in overrides {
        match palette.iter_mut().find(|entry| entry.glyph == over.glyph) {
            Some(entry) => *entry = over.clone(),
            None => palette.push(over.clone()),
        }
    }
    palette.sort_by(|a, b| a.glyph.cmp(&b.glyph));
}

/// Resolves a sprite document's shared-palette include against the palette document `palette_source`:
/// the referenced palette with the sprite's local `overrides` applied on top (a glyph the referenced
/// palette defines is replaced, one it does not is added), producing an ordinary inline sprite
/// document the bake consumes unchanged.
///
/// A sprite with no include is returned as-is — callers may call this unconditionally. The result is
/// **not** re-validated here: the caller runs [`crate::validate_sprite`] (or the bake) on it, which is
/// where a glyph a frame uses but the merged palette still lacks surfaces as the ordinary `L1153`.
///
/// # Errors
/// `L1147` if `palette_source` is not a well-formed `kind: palette` document.
pub(crate) fn resolve(
    doc: &SpriteDocument,
    palette_source: &str,
) -> Result<SpriteDocument, Vec<Diagnostic>> {
    let Some(include) = &doc.palette_include else {
        return Ok(doc.clone());
    };
    let palette_doc = parse(palette_source)?;
    let diagnostics = validate(&palette_doc);
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }

    let mut merged: Vec<SpritePaletteEntry> = palette_doc
        .palette
        .into_iter()
        .map(|entry| SpritePaletteEntry {
            glyph: entry.glyph,
            color: entry.color,
            emissive: entry.emissive,
        })
        .collect();
    apply_overrides(&mut merged, &include.overrides);

    let mut resolved = doc.clone();
    resolved.palette = merged;
    resolved.palette_include = None;
    if resolved.ramps.is_empty() {
        resolved.ramps = palette_doc.ramps;
    }
    Ok(resolved)
}

// --- Emit ---------------------------------------------------------------------------------------

/// Writes `doc` in canonical form: `format`, `kind`, `name` (optional), `palette` (sorted by glyph),
/// ryu shortest-round-trip floats, LF endings. Byte-idempotent on any document and a fixed point on
/// canonical input.
pub(crate) fn emit(doc: &PaletteDocument) -> String {
    let mut out = String::new();
    out.push_str("format: 1\nkind: palette\n");
    if let Some(name) = &doc.name {
        out.push_str("name: ");
        out.push_str(&scalar_string(name));
        out.push('\n');
    }
    let mut palette = doc.palette.clone();
    spell_as_hex(&mut palette);
    voxel::emit_palette(&mut out, &palette);
    emit_ramps(&mut out, &doc.ramps);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "\
format: 1
kind: palette
name: world
palette:
  \"#\":
    color:
      - 0.35
      - 0.4
      - 0.5
      - 1.0
  o:
    color:
      - 0.3
      - 0.85
      - 1.0
      - 1.0
    emissive: 2.5
";

    fn check(source: &str) -> Result<PaletteDocument, Vec<Diagnostic>> {
        let doc = parse(source)?;
        let diagnostics = validate(&doc);
        if diagnostics.is_empty() {
            Ok(doc)
        } else {
            Err(diagnostics)
        }
    }

    fn errors(source: &str) -> Vec<Diagnostic> {
        match check(source) {
            Ok(_) => panic!("expected the palette to be rejected"),
            Err(diagnostics) => diagnostics,
        }
    }

    #[test]
    fn the_good_palette_round_trips_byte_identically() {
        let doc = check(GOOD).expect("the palette is valid");
        assert_eq!(doc.name.as_deref(), Some("world"));
        assert_eq!(doc.palette.len(), 2);
        assert_eq!(emit(&doc), GOOD);
    }

    #[test]
    fn a_missing_palette_is_reported() {
        let diagnostics = errors("format: 1\nkind: palette\n");
        assert!(diagnostics.iter().any(|d| d.code.as_str() == "L1147"));
        assert!(diagnostics.iter().any(|d| d.message.contains("palette")));
    }

    #[test]
    fn the_wrong_kind_is_reported() {
        let diagnostics = errors(&GOOD.replace("kind: palette", "kind: sprite"));
        let diagnostic = diagnostics
            .iter()
            .find(|d| d.path.as_deref() == Some("/kind"))
            .expect("a /kind diagnostic");
        assert_eq!(diagnostic.code.as_str(), "L1147");
    }

    #[test]
    fn an_out_of_range_color_is_reported() {
        let diagnostics = errors(&GOOD.replace("      - 0.35", "      - 1.5"));
        assert_eq!(
            diagnostics
                .iter()
                .find(|d| d.path.as_deref() == Some("/palette/#/color/0"))
                .expect("a colour diagnostic")
                .code
                .as_str(),
            "L1147"
        );
    }

    #[test]
    fn an_unknown_top_level_key_suggests_the_nearest() {
        let diagnostics = errors(&GOOD.replace("palette:", "palettes:\n  A: {}\npalette:"));
        let diagnostic = diagnostics
            .iter()
            .find(|d| d.path.as_deref() == Some("/palettes"))
            .expect("a /palettes diagnostic");
        assert_eq!(
            diagnostic.help.as_deref(),
            Some("nearest match is `palette`")
        );
    }

    #[test]
    fn ramps_round_trip_after_the_palette() {
        let source = format!("{GOOD}ramps:\n  - \"#o\"\n");
        let doc = check(&source).expect("the palette is valid");
        assert_eq!(doc.ramps, vec!["#o".to_string()]);
        assert_eq!(emit(&doc), source);
    }

    #[test]
    fn a_ramp_glyph_the_palette_lacks_is_l1147() {
        let diagnostics = errors(&format!("{GOOD}ramps:\n  - \"#z\"\n"));
        let found = diagnostics
            .iter()
            .find(|d| d.path.as_deref() == Some("/ramps/0"))
            .expect("a /ramps/0 diagnostic");
        assert_eq!(found.code.as_str(), "L1147");
    }

    #[test]
    fn the_committed_palettes_keep_their_canonical_text() {
        for (source, expected) in [
            (
                include_str!("../../../examples/gallery/sprites/emblem.palette.yaml"),
                "\
format: 1\n\
kind: palette\n\
name: emblem\n\
palette:\n\
\x20 \"#\":\n\
\x20   color: \"#6c7381\"\n\
\x20 O:\n\
\x20   color: \"#cbe1f9\"\n\
\x20 o:\n\
\x20   color: \"#a0bcda\"\n\
",
            ),
            (
                include_str!("../../../examples/gallery/sprites/ramps.palette.yaml"),
                "\
format: 1\n\
kind: palette\n\
name: ramps\n\
palette:\n\
\x20 \"#\":\n\
\x20   color: \"#a0aabc\"\n\
\x20 \"*\":\n\
\x20   color: \"#ffb359\"\n\
\x20   emissive: 3.0\n\
\x20 \"=\":\n\
\x20   color: \"#4d576a\"\n\
\x20 B:\n\
\x20   color: \"#1f5f78\"\n\
\x20 Q:\n\
\x20   color: \"#5a2430\"\n\
\x20 R:\n\
\x20   color: \"#8e3236\"\n\
\x20 b:\n\
\x20   color: \"#3fa3c4\"\n\
\x20 c:\n\
\x20   color: \"#9ee6f5\"\n\
\x20 d:\n\
\x20   color: \"#39435a\"\n\
\x20 h:\n\
\x20   color: \"#d5dce8\"\n\
\x20 o:\n\
\x20   color: \"#95edff\"\n\
\x20   emissive: 2.5\n\
\x20 p:\n\
\x20   color: \"#f08a6a\"\n\
\x20 r:\n\
\x20   color: \"#c04a3a\"\n\
ramps:\n\
\x20 - \"d=#h\"\n\
\x20 - QRrp\n\
\x20 - Bbc\n\
",
            ),
            (
                include_str!("../../../examples/gallery/sprites/ship.palette.yaml"),
                "\
format: 1\n\
kind: palette\n\
name: ship\n\
palette:\n\
\x20 \"#\":\n\
\x20   color: \"#a0aabc\"\n\
\x20 \"*\":\n\
\x20   color: \"#ffb359\"\n\
\x20   emissive: 3.0\n\
\x20 \"=\":\n\
\x20   color: \"#4d576a\"\n\
\x20 o:\n\
\x20   color: \"#95edff\"\n\
\x20   emissive: 2.5\n\
",
            ),
            (
                include_str!(
                    "../../../crates/ludion-cli/tests/fixtures/sprite/shared.palette.yaml"
                ),
                "\
format: 1\n\
kind: palette\n\
name: shared\n\
palette:\n\
\x20 A:\n\
\x20   color: \"#ff0000\"\n\
\x20 B:\n\
\x20   color: \"#00ff00\"\n\
",
            ),
        ] {
            let doc = check(source).expect("the palette is valid");
            assert_eq!(emit(&doc), expected);
        }
    }
}
