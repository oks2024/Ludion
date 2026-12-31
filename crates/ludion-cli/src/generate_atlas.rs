//! Implementation of `ludion generate-atlas <source.{atlas,font}-source.yaml>... [--out-dir <dir>]
//! [--check]`.
//!
//! A build-time compiler (like `ludion generate-map`), no engine process. It bakes two source
//! kinds to the same committed-pair shape (`<stem>.png` beside a derived document): a
//! `kind: font-source` is read with its TTF/OTF (resolved beside the source) and baked by
//! [`ludion_font::bake::bake`] into `<stem>.font.yaml`; a `kind: atlas-source` document is the
//! sprite path below.
//!
//! The atlas path reads a `kind: atlas-source` document, resolves each `inputs:` entry (a path, or a
//! `{ path, name?, palette? }` variant that renames its regions and recolours glyphs) **relative to
//! the source file's directory**, bakes every sprite document and decodes every loose PNG, hands them to the pure,
//! IO-free [`ludion_sprite::pack`], and writes the committed pair — `<stem>.png` beside
//! `<stem>.atlas.yaml`. Deterministic: the same inputs write byte-identical files, which is the
//! property the drift gate (`scripts/atlas-drift.mjs`) leans on.
//!
//! **Why the self-check re-`check_atlas`es its own output:** an atlas document is derived and
//! write-only for authors, so nothing downstream would ever catch a non-canonical emit — the drift
//! gate would just fail forever on a file no edit could fix. Re-parsing and re-emitting before the
//! write proves the pair is canonical and re-readable, and refuses to write when it is not.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use ludion_assets::Image;
use ludion_core::atomic::write_all_atomic;
use ludion_core::codes::code;
use ludion_core::diagnostics::{Diagnostic, DiagnosticCode};
use ludion_core::ownership::{foreign_output, generated_from, same_file, without_missing_dots};
use ludion_scene::{AtlasSourceDocument, AtlasSourceInput, FontMode};
use ludion_sprite::{AtlasInput, AtlasInputFrame, FrameImage};

use crate::diagnostic;
use crate::generate_map::{Standing, standing, unreadable};

/// One baked source: the exact bytes of both committed files, where they go, and the one-line
/// description `generate` prints.
struct Baked {
    yaml: String,
    png: Vec<u8>,
    yaml_path: PathBuf,
    png_path: PathBuf,
    summary: String,
    /// The code a drifted file is reported under.
    drift_code: DiagnosticCode,
}

/// Runs `ludion generate-atlas <sources>... [--out-dir dir] [--check]`: bake each source in turn,
/// aggregating the exit code (non-zero if any input fails). Unlike `generate-map`'s `--out`, the
/// destination is a *directory*, so it stays meaningful with several inputs.
pub fn run(sources: &[PathBuf], out_dir: Option<&Path>, check: bool) -> ExitCode {
    let out_dir = out_dir.map(without_missing_dots);
    let out_dir = out_dir.as_deref();
    if let Some(code) = refuse_shared_outputs(sources, out_dir) {
        return code;
    }
    let mut failed = false;
    for source in sources {
        let code = if check {
            check_one(source, out_dir)
        } else {
            generate_one(source, out_dir)
        };
        if code == ExitCode::FAILURE {
            failed = true;
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// Refuses a run in which two sources would write the same file (a shared `name:`, or a
/// `foo.font-source.yaml` beside a `foo.atlas-source.yaml`), before anything is written or compared.
/// A source that cannot be read or validated is left to its own bake to report.
fn refuse_shared_outputs(sources: &[PathBuf], out_dir: Option<&Path>) -> Option<ExitCode> {
    let mut claimed: Vec<(PathBuf, &Path)> = Vec::new();
    let mut refusals = Vec::new();
    for source in sources {
        for output in planned_outputs(source, out_dir) {
            if let Some((_, first)) = claimed.iter().find(|(path, _)| same_file(path, &output)) {
                refusals.push((
                    source.as_path(),
                    Diagnostic::new(
                        code::SPRITE_DOCUMENT_STRUCTURE,
                        format!(
                            "`{}` and `{}` would both write `{}`; neither source was baked",
                            first.display(),
                            source.display(),
                            output.display()
                        ),
                    )
                    .with_path("/name")
                    .with_help("give one source a distinct `name:`, or bake them separately"),
                ));
                continue;
            }
            claimed.push((output, source.as_path()));
        }
    }
    let mut code = None;
    for (source, diagnostic) in refusals {
        code = Some(diagnostic::report(source, &[diagnostic]));
    }
    code
}

/// The files `source` would write, or none when it cannot be read or does not validate.
fn planned_outputs(source_path: &Path, out_dir: Option<&Path>) -> Vec<PathBuf> {
    let Ok(text) = ludion_assets::read_typed(source_path) else {
        return Vec::new();
    };
    let source_dir = source_path.parent().unwrap_or_else(|| Path::new("."));
    let dir = out_dir.map_or_else(|| source_dir.to_path_buf(), Path::to_path_buf);
    match ludion_scene::peek_kind(&text).as_deref() {
        Some("atlas-source") => match ludion_scene::check_atlas_source(&text) {
            Ok(doc) => match atlas_stem(&doc, source_path) {
                Ok(stem) => vec![
                    dir.join(format!("{stem}.png")),
                    dir.join(format!("{stem}.atlas.yaml")),
                ],
                Err(_) => Vec::new(),
            },
            Err(_) => Vec::new(),
        },
        Some("font-source") => match ludion_scene::check_font_source(&text) {
            Ok(doc) => {
                let stem = font_stem(&doc, source_path);
                vec![
                    dir.join(format!("{stem}.png")),
                    dir.join(format!("{stem}.font.yaml")),
                ]
            }
            Err(_) => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// Bakes one source and writes both committed files.
fn generate_one(source_path: &Path, out_dir: Option<&Path>) -> ExitCode {
    let baked = match bake_source(source_path, out_dir) {
        Ok(baked) => baked,
        Err(code) => return code,
    };
    if let Some(refusal) = foreign_pair(&baked) {
        return diagnostic::report(source_path, &[refusal]);
    }

    // The document that names the image goes last, so a kill never leaves it naming a missing file.
    if let Err(error) = write_all_atomic(&[
        (&baked.png_path, baked.png.as_slice()),
        (&baked.yaml_path, baked.yaml.as_bytes()),
    ]) {
        eprintln!(
            "{}",
            Diagnostic::new(
                code::OUTPUT_IO,
                format!(
                    "could not write `{}` and `{}`: {error}",
                    baked.png_path.display(),
                    baked.yaml_path.display()
                ),
            )
            .with_help("check the destination is writable")
        );
        return ExitCode::FAILURE;
    }

    println!(
        "{}: wrote {} + {} ({})",
        source_path.display(),
        baked.yaml_path.display(),
        baked.png_path.display(),
        baked.summary,
    );
    ExitCode::SUCCESS
}

/// The refusal of a target holding a file this source did not make. The document names its source;
/// the PNG cannot, so it is ours when the document beside it is, or when it already holds the bytes
/// about to be written (a bake killed before its document).
fn foreign_pair(baked: &Baked) -> Option<Diagnostic> {
    let ours = generated_from(&baked.yaml).unwrap_or_default();
    let (path, reason) = match standing(&baked.yaml_path, |owner| owner, ours) {
        Standing::Foreign(reason) => (&baked.yaml_path, reason),
        Standing::Owned => (&baked.png_path, unreadable(&baked.png_path)?),
        Standing::Free => {
            let png = (baked.png_path.as_path(), baked.png.as_slice());
            let reason = match foreign_output([png]) {
                Ok(None) => return None,
                Ok(Some(_)) => "exists and no document beside it names this source".to_string(),
                Err(error) => format!("could not be read ({error})"),
            };
            (&baked.png_path, reason)
        }
    };
    Some(
        Diagnostic::new(
            code::OUTPUT_IO,
            format!("`{}` {reason}; neither file was written", path.display()),
        )
        .with_help(
            "give the source another `name:` (or pass --out-dir), or move that file aside first; \
             keep it if anyone made or edited it by hand",
        ),
    )
}

/// Re-bakes one source in memory and byte-compares **both** committed files against it — the
/// mid-loop form of the CI drift gate. Writes nothing; exits non-zero if either file drifted or is
/// missing.
fn check_one(source_path: &Path, out_dir: Option<&Path>) -> ExitCode {
    let baked = match bake_source(source_path, out_dir) {
        Ok(baked) => baked,
        Err(code) => return code,
    };

    let mut drifted = Vec::new();
    for (path, bytes) in [
        (&baked.yaml_path, baked.yaml.as_bytes()),
        (&baked.png_path, baked.png.as_slice()),
    ] {
        match std::fs::read(path) {
            Ok(existing) if existing == bytes => {}
            Ok(_) => drifted.push(drift(
                baked.drift_code,
                path,
                "the committed file differs from what this source now bakes",
            )),
            Err(error) => drifted.push(drift(
                baked.drift_code,
                path,
                &format!("could not read the committed file to compare: {error}"),
            )),
        }
    }

    if drifted.is_empty() {
        println!(
            "{}: up to date -> {}, {}",
            source_path.display(),
            baked.yaml_path.display(),
            baked.png_path.display(),
        );
        return ExitCode::SUCCESS;
    }
    diagnostic::report(source_path, &drifted)
}

/// The `DRIFT <path>` diagnostic, one per differing or unreadable committed file. Reuses the baked
/// format's own structure code so `ludion explain` answers for the gate that raised it.
fn drift(code: DiagnosticCode, path: &Path, reason: &str) -> Diagnostic {
    Diagnostic::new(code, format!("DRIFT {}: {reason}", path.display()))
        .with_help("run `ludion generate-atlas` (without --check) to regenerate it")
}

/// Refuses a pair that a link takes out of the project, before either file is looked at.
fn check_pair(source_path: &Path, pair: [&Path; 2]) -> Result<(), ExitCode> {
    for path in pair {
        crate::diagnostic::check_output(path, ", or pass an `--out-dir` outside the project")
            .map_err(|refused| diagnostic::report(source_path, &[*refused]))?;
    }
    Ok(())
}

/// Reads a source, dispatches on its `kind:` and bakes it. Shared by `generate_one` (which writes
/// the pair) and `check_one` (which compares it).
fn bake_source(source_path: &Path, out_dir: Option<&Path>) -> Result<Baked, ExitCode> {
    let text = match ludion_assets::read_typed(source_path) {
        Ok(text) => text,
        Err(error) => {
            eprintln!(
                "{}",
                Diagnostic::new(
                    code::SCENE_IO,
                    format!("could not read `{}`: {error}", source_path.display()),
                )
                .with_help(ludion_assets::link_help(
                    &error,
                    "check the path (relative to the current directory) and permissions",
                ))
            );
            return Err(ExitCode::FAILURE);
        }
    };
    match ludion_scene::peek_kind(&text).as_deref() {
        Some("atlas-source") => bake_atlas_source(&text, source_path, out_dir),
        Some("font-source") => bake_font_source(&text, source_path, out_dir),
        other => {
            let found = other.map_or_else(
                || "a document with no `kind:`".to_string(),
                |kind| format!("`kind: {kind}`"),
            );
            let diagnostic = Diagnostic::new(
                code::DOC_ENVELOPE_INVALID,
                format!(
                    "generate-atlas bakes `kind: atlas-source` or `kind: font-source`; this \
                     document is {found}"
                ),
            )
            .with_path("/kind")
            .with_help("point `generate-atlas` at a `*.atlas-source.yaml` or `*.font-source.yaml`");
            Err(diagnostic::report(source_path, &[diagnostic]))
        }
    }
}

/// Loads an atlas source and everything it references, packs it, and canonically emits the atlas
/// document, running the parse→emit idempotence self-check.
fn bake_atlas_source(
    text: &str,
    source_path: &Path,
    out_dir: Option<&Path>,
) -> Result<Baked, ExitCode> {
    let doc = ludion_scene::check_atlas_source(text)
        .map_err(|diagnostics| diagnostic::report(source_path, &diagnostics))?;

    let source_dir = source_path.parent().unwrap_or_else(|| Path::new("."));
    let dir = out_dir.map_or_else(|| source_dir.to_path_buf(), Path::to_path_buf);
    let stem = atlas_stem(&doc, source_path)
        .map_err(|diagnostic| diagnostic::report(source_path, &[diagnostic]))?;
    let png_path = dir.join(format!("{stem}.png"));
    let yaml_path = dir.join(format!("{stem}.atlas.yaml"));
    check_pair(source_path, [&png_path, &yaml_path])?;
    // A refused input is left out, unopened: `load_inputs` reports it.
    let inputs = doc.inputs.iter().enumerate().filter_map(|(index, entry)| {
        Some((
            Some(format!("/inputs/{index}")),
            format!("the atlas input `{}`", entry.path),
            input_path(source_dir, &entry.path).ok()?,
        ))
    });
    refuse_input_overwrite(
        code::SPRITE_DOCUMENT_STRUCTURE,
        source_path,
        inputs,
        &[&png_path, &yaml_path],
    )
    .map_err(|diagnostics| diagnostic::report(source_path, &diagnostics))?;
    let generated_from = ludion_import::relative_to(&dir, source_path, code::OUTPUT_IO)
        .map_err(|diagnostic| diagnostic::report(source_path, &[diagnostic]))?;

    let inputs = load_inputs(&doc, source_dir)
        .map_err(|diagnostics| diagnostic::report(source_path, &diagnostics))?;
    let bake = ludion_sprite::pack(&doc, &generated_from, &stem, &inputs)
        .map_err(|diagnostics| diagnostic::report(source_path, &diagnostics))?;

    let yaml = ludion_scene::emit_atlas(&bake.doc);
    if let Err(diagnostics) = self_check_idempotent(&yaml) {
        return Err(diagnostic::report(source_path, &diagnostics));
    }

    Ok(Baked {
        yaml_path,
        // `pack` names the colour map `<stem>.png` from this same stem, so writing the PNG anywhere
        // else would commit a document naming a file that is not there.
        png_path,
        summary: format!(
            "{}x{}, {} regions",
            bake.image.width,
            bake.image.height,
            bake.doc.regions.len()
        ),
        png: bake.png,
        yaml,
        drift_code: code::SPRITE_DOCUMENT_STRUCTURE,
    })
}

/// Bakes a font source: reads its face beside the source, runs the pure bake, emits the font
/// document and self-checks it like the atlas path.
fn bake_font_source(
    text: &str,
    source_path: &Path,
    out_dir: Option<&Path>,
) -> Result<Baked, ExitCode> {
    let doc = ludion_scene::check_font_source(text)
        .map_err(|diagnostics| diagnostic::report(source_path, &diagnostics))?;

    let source_dir = source_path.parent().unwrap_or_else(|| Path::new("."));
    let dir = out_dir.map_or_else(|| source_dir.to_path_buf(), Path::to_path_buf);
    let stem = font_stem(&doc, source_path);
    let generated_from = ludion_import::relative_to(&dir, source_path, code::OUTPUT_IO)
        .map_err(|diagnostic| diagnostic::report(source_path, &[diagnostic]))?;

    let face_path = source_dir.join(&doc.file);
    let png_path = dir.join(format!("{stem}.png"));
    let yaml_path = dir.join(format!("{stem}.font.yaml"));
    let face = (
        Some("/file".to_string()),
        format!("the font file `{}`", doc.file),
        face_path.clone(),
    );
    check_pair(source_path, [&png_path, &yaml_path])?;
    refuse_input_overwrite(
        code::FONT_DOCUMENT_STRUCTURE,
        source_path,
        [face],
        &[&png_path, &yaml_path],
    )
    .map_err(|diagnostics| diagnostic::report(source_path, &diagnostics))?;
    let bytes = ludion_assets::read(source_dir, &face_path).map_err(|error| {
        let diagnostic = Diagnostic::new(
            code::FONT_FILE,
            format!(
                "could not read the font file `{}`: {error}",
                face_path.display()
            ),
        )
        .with_path("/file")
        .with_help(ludion_assets::link_help(
            &error,
            "the TTF/OTF is resolved beside the font source",
        ));
        diagnostic::report(source_path, &[diagnostic])
    })?;

    let bake = ludion_font::bake::bake(&doc, &bytes, &generated_from, &stem)
        .map_err(|diagnostics| diagnostic::report(source_path, &diagnostics))?;
    let yaml = ludion_scene::emit_font(&bake.doc);
    if let Err(diagnostics) = self_check_font_idempotent(&yaml) {
        return Err(diagnostic::report(source_path, &diagnostics));
    }

    let mode = match bake.doc.mode {
        FontMode::Sdf => "sdf",
        FontMode::Bitmap => "bitmap",
    };
    Ok(Baked {
        yaml_path,
        png_path,
        summary: format!(
            "{}x{} {mode}, {} glyphs, {} kern pairs, {} missing",
            bake.image.width,
            bake.image.height,
            bake.doc.glyphs.len(),
            bake.doc.kerning.len(),
            bake.doc.missing.len(),
        ),
        png: bake.png,
        yaml,
        drift_code: code::FONT_DOCUMENT_STRUCTURE,
    })
}

/// [`self_check_idempotent`] for a font document.
fn self_check_font_idempotent(yaml: &str) -> Result<(), Vec<Diagnostic>> {
    let reparsed = ludion_scene::check_font(yaml)?;
    if ludion_scene::emit_font(&reparsed) != yaml {
        return Err(vec![
            Diagnostic::new(
                code::FONT_DOCUMENT_STRUCTURE,
                "the generated font document did not survive a parse→emit round-trip (an internal \
                 bake invariant failed); neither file was written",
            )
            .with_help("this is a bug in the font bake — please report it"),
        ]);
    }
    Ok(())
}

/// Re-parses the emitted atlas document and asserts it re-emits byte-for-byte, proving the packer
/// produced canonical, re-readable output. Defensive: on a mismatch (or an unparseable emit) it
/// returns a diagnostic rather than writing a file the drift gate would then reject forever.
fn self_check_idempotent(yaml: &str) -> Result<(), Vec<Diagnostic>> {
    let reparsed = ludion_scene::check_atlas(yaml)?;
    if ludion_scene::emit_atlas(&reparsed) != yaml {
        return Err(vec![
            Diagnostic::new(
                code::SPRITE_DOCUMENT_STRUCTURE,
                "the generated atlas document did not survive a parse→emit round-trip (an internal \
                 packer invariant failed); neither file was written",
            )
            .with_help("this is a bug in the atlas packer — please report it"),
        ]);
    }
    Ok(())
}

/// Resolves every `inputs:` entry against the source file's directory and turns it into packer
/// input: a `.yaml`/`.yml` sprite document contributes one frame per baked frame, a `.png`
/// contributes its whole image as one frame pivoted at its centre.
///
/// Every defect is collected, not just the first — one run names every broken input.
fn load_inputs(
    doc: &AtlasSourceDocument,
    source_dir: &Path,
) -> Result<Vec<AtlasInput>, Vec<Diagnostic>> {
    let mut inputs = Vec::with_capacity(doc.inputs.len());
    let mut diagnostics = Vec::new();

    for (index, entry) in doc.inputs.iter().enumerate() {
        let pointer = format!("/inputs/{index}");
        let path = match input_path(source_dir, &entry.path) {
            Ok(path) => path,
            Err(diagnostic) => {
                diagnostics.push(diagnostic.with_path(format!("{pointer}/path")));
                continue;
            }
        };
        let extension = path
            .extension()
            .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();

        let loaded = match extension.as_str() {
            "yaml" | "yml" => load_sprite(&path, entry, &pointer),
            "png" => load_png(&path, entry, &pointer),
            _ => Err(vec![unsupported_input(&path, &pointer)]),
        };
        match loaded {
            Ok(input) => inputs.push(input),
            Err(mut errors) => diagnostics.append(&mut errors),
        }
    }

    if diagnostics.is_empty() {
        Ok(inputs)
    } else {
        Err(diagnostics)
    }
}

/// The file to read for the input `written` of a source in `source_dir`.
fn input_path(source_dir: &Path, written: &str) -> Result<PathBuf, Diagnostic> {
    ludion_assets::named_file(
        code::SPRITE_DOCUMENT_STRUCTURE,
        source_dir,
        "the atlas input",
        written,
    )
}

/// Bakes one `kind: sprite` input. Its diagnostics point into the *sprite* document, not the atlas
/// source, so each message is prefixed with the input file that raised it — otherwise a pointer
/// like `/frames/idle` would read as a pointer into the source being compiled.
fn load_sprite(
    path: &Path,
    input: &AtlasSourceInput,
    pointer: &str,
) -> Result<AtlasInput, Vec<Diagnostic>> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| vec![missing_input(path, pointer, &error)])?;
    let doc =
        ludion_scene::check_sprite(&text).map_err(|diagnostics| from_input(path, diagnostics))?;
    // A `palette: { from }` include is resolved into a concrete inline palette before the bake sees
    // it — so an included and an equivalent inline sprite bake to byte-identical frames, and the bake
    // stays unaware includes exist. The resolved document faces `bake`'s own full re-validation next.
    let mut doc = ludion_engine::resolve_sprite_palette(path, doc)
        .map_err(|diagnostics| from_input(path, diagnostics))?;
    // A variant recolours the resolved palette. The rows are fixed, so a glyph the palette lacks is a
    // typo; the include merge would add it silently, so it is refused first.
    let mut dead = dead_glyphs(&doc, input, path, pointer);
    dead.extend(dropped_emissive(&doc, input, pointer));
    if !dead.is_empty() {
        return Err(dead);
    }
    ludion_scene::apply_sprite_palette_overrides(&mut doc.palette, &input.palette);
    let frames = ludion_sprite::bake(&doc).map_err(|diagnostics| from_input(path, diagnostics))?;

    let base = input.name.clone().unwrap_or_else(|| {
        doc.name
            .as_deref()
            .filter(|name| !name.is_empty())
            .map_or_else(|| document_stem(path, ".sprite"), str::to_string)
    });
    Ok(AtlasInput {
        base,
        frames: frames
            .into_iter()
            .map(|frame| AtlasInputFrame {
                name: Some(frame.name),
                image: frame.image,
                pivot: frame.pivot,
            })
            .collect(),
    })
}

/// One `L1153` per `input.palette` glyph the sprite's resolved palette does not define, pointing at the
/// override in the atlas source (not prefixed by `from_input`: the pointer is into the source).
fn dead_glyphs(
    doc: &ludion_scene::SpriteDocument,
    input: &AtlasSourceInput,
    path: &Path,
    pointer: &str,
) -> Vec<Diagnostic> {
    let have: Vec<&str> = doc
        .palette
        .iter()
        .map(|entry| entry.glyph.as_str())
        .collect();
    input
        .palette
        .iter()
        .filter(|over| !have.contains(&over.glyph.as_str()))
        .map(|over| {
            let glyphs = have
                .iter()
                .map(|glyph| format!("`{glyph}`"))
                .collect::<Vec<_>>()
                .join(", ");
            let nearest = ludion_core::suggest::nearest(&over.glyph, have.iter().copied())
                .map_or_else(String::new, |glyph| format!("did you mean `{glyph}`? "));
            Diagnostic::new(
                code::SPRITE_DOCUMENT_STRUCTURE,
                format!(
                    "the variant recolours `{}`, but `{}`'s palette has no `{}`",
                    over.glyph,
                    path.display(),
                    over.glyph
                ),
            )
            .with_path(format!(
                "{pointer}/palette/{}",
                ludion_core::diagnostics::pointer_token(&over.glyph)
            ))
            .with_help(format!(
                "{nearest}the sprite's palette has the glyphs {glyphs}; a variant recolours \
                 existing glyphs, it cannot add one"
            ))
        })
        .collect()
}

/// One `L1153` per override that replaces an emissive glyph without repeating its `emissive`: the
/// override swaps the whole entry, so the glyph would silently stop being a light source.
fn dropped_emissive(
    doc: &ludion_scene::SpriteDocument,
    input: &AtlasSourceInput,
    pointer: &str,
) -> Vec<Diagnostic> {
    input
        .palette
        .iter()
        .filter(|over| over.emissive.is_none())
        .filter_map(|over| {
            let base = doc.palette.iter().find(|entry| entry.glyph == over.glyph)?;
            let value = base.emissive.filter(|value| *value > 0.0)?;
            Some(
                Diagnostic::new(
                    code::SPRITE_DOCUMENT_STRUCTURE,
                    format!(
                        "the variant recolours `{glyph}` without `emissive`, which drops the \
                         sprite's `emissive: {value}`; that changes the sprite's light sources \
                         and render glow",
                        glyph = over.glyph
                    ),
                )
                .with_path(format!(
                    "{pointer}/palette/{}",
                    ludion_core::diagnostics::pointer_token(&over.glyph)
                ))
                .with_help(format!(
                    "repeat `emissive: {value}` to keep it, or write `emissive: 0` to drop it on \
                     purpose"
                )),
            )
        })
        .collect()
}

/// Decodes one loose-PNG input: its whole image is a single region named by the file stem, pivoted
/// at its centre (the packer's default anchor — a PNG carries no authored pivot).
fn load_png(
    path: &Path,
    input: &AtlasSourceInput,
    pointer: &str,
) -> Result<AtlasInput, Vec<Diagnostic>> {
    let bytes = std::fs::read(path).map_err(|error| vec![missing_input(path, pointer, &error)])?;
    let label = path.display().to_string();
    let (width, height, rgba) =
        ludion_assets::decode_png(&bytes, &label).map_err(|error| vec![error])?;
    let image = Image {
        width,
        height,
        rgba,
        hash: ludion_assets::content_hash(&bytes),
    };
    Ok(AtlasInput {
        base: input.name.clone().unwrap_or_else(|| {
            path.file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default()
        }),
        frames: vec![AtlasInputFrame {
            name: None,
            pivot: [f64::from(width) / 2.0, f64::from(height) / 2.0],
            image: FrameImage::from_srgb8_straight(&image),
        }],
    })
}

/// Re-messages a referenced document's diagnostics with the file that raised them, keeping code,
/// severity, pointer and help intact.
fn from_input(path: &Path, diagnostics: Vec<Diagnostic>) -> Vec<Diagnostic> {
    diagnostics
        .into_iter()
        .map(|mut diagnostic| {
            diagnostic.message = format!("{}: {}", path.display(), diagnostic.message);
            diagnostic
        })
        .collect()
}

fn missing_input(path: &Path, pointer: &str, error: &std::io::Error) -> Diagnostic {
    Diagnostic::new(
        code::SPRITE_DOCUMENT_STRUCTURE,
        format!(
            "could not read the atlas input `{}`: {error}",
            path.display()
        ),
    )
    .with_path(pointer)
    .with_help("`inputs:` entries resolve relative to the atlas source's own directory")
}

fn unsupported_input(path: &Path, pointer: &str) -> Diagnostic {
    Diagnostic::new(
        code::SPRITE_DOCUMENT_STRUCTURE,
        format!(
            "the atlas input `{}` is neither a sprite document nor an image",
            path.display()
        ),
    )
    .with_path(pointer)
    .with_help("an `inputs:` entry is a `kind: sprite` document (`.yaml`/`.yml`) or a loose `.png`")
}

/// The output stem both written files share: the source's `name:`, else its own file name with
/// `.yaml`/`.yml` and then a trailing `.atlas-source` dropped
/// (`ship.atlas-source.yaml` → `ship`). An empty `name:` would write `.png`, so it is refused.
fn atlas_stem(doc: &AtlasSourceDocument, source_path: &Path) -> Result<String, Diagnostic> {
    match doc.name.as_deref() {
        Some("") => Err(Diagnostic::new(
            code::SPRITE_DOCUMENT_STRUCTURE,
            "the atlas `name` is empty, so the output files would have no name",
        )
        .with_path("/name")
        .with_help("give `name:` a value, or remove it to use the source file's own stem")),
        Some(name) => Ok(name.to_string()),
        None => Ok(document_stem(source_path, ".atlas-source")),
    }
}

/// The font bake's output stem: the source's `name:`, else its own file name minus `.font-source`.
fn font_stem(doc: &ludion_scene::FontSourceDocument, source_path: &Path) -> String {
    match doc.name.as_deref() {
        Some(name) => name.to_string(),
        None => document_stem(source_path, ".font-source"),
    }
}

/// Refuses a bake whose PNG or document is a file it reads: the source document itself, or one of
/// `inputs` (the pointer into the source, what it is, where it is).
fn refuse_input_overwrite(
    code: DiagnosticCode,
    source_path: &Path,
    inputs: impl IntoIterator<Item = (Option<String>, String, PathBuf)>,
    outputs: &[&Path],
) -> Result<(), Vec<Diagnostic>> {
    let source = (
        None,
        "the source document".to_string(),
        source_path.to_path_buf(),
    );
    let diagnostics: Vec<Diagnostic> = std::iter::once(source)
        .chain(inputs)
        .filter(|(_, _, input)| outputs.iter().any(|output| same_file(input, output)))
        .map(|(pointer, what, _)| {
            let mut diagnostic = Diagnostic::new(
                code,
                format!("{what} is a file this bake writes; baking would overwrite it"),
            )
            .with_help(
                "set `name:` on the source (or `--out-dir`) so the baked files land beside the \
                 inputs, not over them",
            );
            if let Some(pointer) = pointer {
                diagnostic = diagnostic.with_path(pointer);
            }
            diagnostic
        })
        .collect();
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics)
    }
}

/// A referenced document's stem: its file name with `.yaml`/`.yml` and then `suffix` dropped.
fn document_stem(path: &Path, suffix: &str) -> String {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = name
        .strip_suffix(".yaml")
        .or_else(|| name.strip_suffix(".yml"))
        .unwrap_or(&name);
    stem.strip_suffix(suffix).unwrap_or(stem).to_string()
}
