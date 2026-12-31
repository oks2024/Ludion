//! `ludion render --scratch`: the options it takes and the one file it writes.

use std::path::{Path, PathBuf};

use clap::parser::ValueSource;
use ludion_core::codes::code;
use ludion_core::diagnostics::{Diagnostic, one_line};
use ludion_core::time::TickRate;
use ludion_engine::SheetLimit;

use crate::cook::{Walked, walk_links};

/// The `render` options that pass beside `--scratch`. Each only reads, or shapes the one picture.
pub(crate) const SCRATCH_OPTIONS: &[&str] = &[
    "scratch",
    "scene",
    "model",
    "views",
    "swatch",
    "rig",
    "sprite",
    "atlas",
    "font",
    "paired",
    "width",
    "height",
    "set",
    "sweep",
    "steps",
    "frame",
    "frames",
    "locale",
    "debug_draw",
    "debug_view",
    "view",
    "views_sheet",
    "sequence",
    "bind",
    "at",
    "look_at",
    "azimuth",
    "pitch",
    "focus",
    "distance",
    "fov",
    "true_size",
    "clip",
    "time",
    "strip",
    "crossfade",
    "blend",
    "layer",
    "look",
    "ik",
    "root_motion",
    "hold",
    "channel",
    "onion",
    "scale",
    "aa",
    "threads",
    "quality",
    "render_size",
];

/// The most ticks `--frames`, `--at` and `--time` may ask for beside `--scratch`: one minute.
pub(crate) const SCRATCH_TICKS: u64 = 3600;

/// The most a picture may hold beside `--scratch`. A sheet divided from `--width`/`--height` is
/// never larger than they ask; `--true-size` makes its own cells and asks with this.
pub(crate) const SCRATCH_SHEET: SheetLimit = SheetLimit {
    area: 8192 * 8192,
    help: "lower `--width`/`--height`, draw fewer cells, or run without `--scratch`",
};

/// Why `--scratch` does not draw a request of this size or length.
pub(crate) fn over_limit(
    width: u32,
    height: u32,
    frames: &[u64],
    at: u64,
    time: Option<f64>,
) -> Option<String> {
    if u64::from(width) * u64::from(height) > SCRATCH_SHEET.area {
        let side = SCRATCH_SHEET.area.isqrt();
        return Some(format!(
            "a picture of {width}x{height} px is over the {side}x{side} px of area '--scratch' \
             draws: lower --width/--height, or run without '--scratch'"
        ));
    }
    let ticks = |value: u64, option: &str| {
        format!(
            "the value '{value}' for '{option}' is over the {SCRATCH_TICKS} ticks '--scratch' \
             runs: lower it, or run without '--scratch'"
        )
    };
    if let Some(&frame) = frames.iter().find(|&&frame| frame > SCRATCH_TICKS) {
        return Some(ticks(frame, "--frames"));
    }
    if at > SCRATCH_TICKS {
        return Some(ticks(at, "--at"));
    }
    // A negative or non-finite time is left to the mode that reads it.
    let seconds = SCRATCH_TICKS / u64::from(TickRate::DEFAULT.hz());
    time.filter(|time| time.is_finite() && *time > seconds as f64)
        .map(|time| {
            format!(
                "the value '{time}' for '--time' is over the {seconds} seconds '--scratch' runs: \
                 lower it, or run without '--scratch'"
            )
        })
}

/// The first option of the built `render` command that was given and is not in
/// [`SCRATCH_OPTIONS`]. A new option is refused until it is listed.
pub(crate) fn refused_option(command: &clap::Command, given: &clap::ArgMatches) -> Option<String> {
    command
        .get_arguments()
        .map(|arg| (arg, arg.get_id().as_str()))
        .find(|(_, id)| {
            !SCRATCH_OPTIONS.contains(id)
                && given.value_source(id) == Some(ValueSource::CommandLine)
        })
        .map(|(arg, id)| format!("--{}", arg.get_long().unwrap_or(id)))
}

fn shown_path(path: &Path) -> String {
    one_line(&path.display().to_string()).to_string()
}

/// Where the picture of `doc` goes: `.ludion/scratch/render/` of its project, then the document's
/// path there with `.png` for its last extension. The project must be at, above or below the
/// working directory, and no part of the way may be a link.
pub(crate) fn destination(doc: &Path) -> Result<PathBuf, Diagnostic> {
    let real = ludion_assets::check_typed(doc)
        .and_then(|()| doc.canonicalize())
        .map_err(|error| {
            Diagnostic::new(
                code::SCENE_IO,
                format!("could not read `{}`: {error}", shown_path(doc)),
            )
            .with_help(ludion_assets::link_help(
                &error,
                "check the path (relative to the current directory) and permissions",
            ))
        })?;
    let no_picture = |why: String, help: &str| {
        Diagnostic::new(
            code::OUTPUT_IO,
            format!("the picture of `{}` is not written: {why}", shown_path(doc)),
        )
        .with_help(help.to_string())
    };
    let Some((found, _)) = real.parent().and_then(ludion_assets::project_root) else {
        return Err(no_picture(
            "no `ludion.toml` is at or above it".to_string(),
            "add a `ludion.toml`, or use `--out`",
        ));
    };
    // Both canonical: `found` has lost the Windows verbatim prefix, which `strip_prefix` compares.
    let canonical = |path: &Path| {
        path.canonicalize().map_err(|error| {
            no_picture(
                format!("`{}` cannot be read: {error}", shown_path(path)),
                "check the permissions, or use `--out`",
            )
        })
    };
    let (root, cwd) = (canonical(&found)?, canonical(Path::new("."))?);
    if !root.starts_with(&cwd) && !cwd.starts_with(&root) {
        return Err(no_picture(
            format!(
                "it is in another project, `{}`, neither above nor below the working directory",
                shown_path(&found)
            ),
            "run from inside that project, or use `--out`",
        ));
    }
    let below_root = Path::new(".ludion")
        .join("scratch")
        .join("render")
        .join(real.strip_prefix(&root).unwrap_or(&real))
        .with_extension("png");
    // Component by component: a verbatim Windows path takes no `/`.
    let target = below_root
        .components()
        .fold(root.clone(), |path, part| path.join(part));
    let shown = match root.strip_prefix(&cwd) {
        Ok(folder) => folder.join(&below_root),
        Err(_) => found.join(&below_root),
    };
    let refuse = |why: String, help: &str| {
        Diagnostic::new(
            code::OUTPUT_IO,
            format!("`{}` is not written: {why}", shown_path(&shown)),
        )
        .with_help(help.to_string())
    };
    match walk_links(&root, &target) {
        Ok(Walked::Link(link)) => Err(refuse(
            format!(
                "`{}` is a link",
                shown_path(link.strip_prefix(&root).unwrap_or(&link))
            ),
            "replace the link with a real folder or file, or use `--out`",
        )),
        Ok(Walked::Present(meta)) if meta.is_dir() => Err(refuse(
            "it is a folder".to_string(),
            "move the folder away, or use `--out`",
        )),
        Ok(_) => Ok(shown),
        Err((part, error)) => Err(refuse(
            format!("`{}` cannot be read: {error}", shown_path(&part)),
            "check the permissions, or use `--out`",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_and_size_are_capped() {
        let ticks = |frames: &[u64], at, time| over_limit(64, 64, frames, at, time);
        assert_eq!(ticks(&[0, 3600], 3600, Some(60.0)), None);
        assert_eq!(ticks(&[], 0, Some(-1.0)), None);
        assert_eq!(ticks(&[], 0, Some(f64::INFINITY)), None);
        for (refused, said) in [
            (ticks(&[3601], 0, None), "'3601' for '--frames'"),
            (ticks(&[0, 4000], 0, None), "'4000' for '--frames'"),
            (ticks(&[], 3601, None), "'3601' for '--at'"),
            (ticks(&[], 0, Some(60.5)), "over the 60 seconds"),
            (
                over_limit(20000, 20000, &[], 0, None),
                "a picture of 20000x20000 px is over the 8192x8192 px of area",
            ),
            (over_limit(u32::MAX, u32::MAX, &[], 0, None), "of area"),
        ] {
            let refused = refused.expect(said);
            assert!(refused.contains(said), "{refused}");
        }
        assert_eq!(over_limit(8192, 8192, &[], 0, None), None);
        assert_eq!(over_limit(12000, 2000, &[], 0, None), None);
    }

    #[test]
    fn every_listed_option_exists_on_render() {
        let mut cli = <crate::Cli as clap::CommandFactory>::command();
        cli.build();
        let render = cli.find_subcommand("render").expect("render");
        for listed in SCRATCH_OPTIONS {
            assert!(
                render.get_arguments().any(|arg| arg.get_id() == listed),
                "`{listed}` is not an option of `render`"
            );
        }
    }
}
