//! Implementation of `ludion export --target ios|ios-sim|windows`. The `windows` lane is
//! [`windows`]; it shares the `--out` rules, the content selection, the marker and the probe bake
//! with iOS.
//!
//! For iOS it emits a self-contained Xcode project folder for a Ludion game: the embedded template
//! (`templates/ios/`) with its placeholders substituted, the game built as a static library, and the
//! default scene's directory and every `[[import]]` tree (at its project-relative path, synced
//! first) as bundle content. Plain Rust shelling out to `cargo` and `xcrun` — platform knowledge
//! lives in the template's Objective-C, plist and pbxproj, never in the engine.
//!
//! The cheap refusals (flag combinations, manifest, output folder, toolchain) all run before the
//! build. `--run` then builds the project with `xcodebuild` and installs and launches it in the
//! simulator with `xcrun simctl`, every step's output streaming through.
//!
//! Reflection probes are baked against the written bundle, not the project: only `cooked/ios` is in
//! the bundle, so the cooked maps' identities (which fold the cook target) key the probes as the
//! device computes them. The bake assumes a GPU with ASTC, as every Apple-silicon Mac has.

use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use clap::ValueEnum;
use ludion_assets::cooked::CookTarget;
use ludion_core::codes::code::{
    EXPORT_FAILED, EXPORT_FLAGS_INVALID, EXPORT_TOOLCHAIN_UNAVAILABLE, OUTPUT_IO,
    REFLECTION_PROBE_NOT_BUNDLED, SCENE_IO, TERRAIN_FILE,
};
use ludion_core::diagnostics::Diagnostic;
use ludion_core::paths::starts_with_ignore_case;

use content::Content;
use ludion_engine::manifest::{self, Manifest};
use ludion_engine::{ProbeBake, ProbeBakeReport, ProbeOutcome};

mod content;
mod icon;
mod named;
mod windows;
mod zip;

/// Marks a folder as ours, so a later export may overwrite it. Written before anything else.
/// Lists the files the export's target owns, one relative path per line.
const MARKER: &str = ".ludion-export";

/// The default profile folder under the project root, which for the default scene is its directory.
const SAVE_DIR: &str = "save";

/// A platform `ludion export` can target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ExportTarget {
    /// An iPhone or iPad.
    Ios,
    /// The iOS simulator on an Apple-silicon Mac.
    IosSim,
    /// A Windows player beside its content.
    Windows,
}

impl ExportTarget {
    /// The iOS half, `None` for a desktop target.
    fn ios(self) -> Option<IosTarget> {
        match self {
            Self::Ios => Some(IosTarget::Ios),
            Self::IosSim => Some(IosTarget::IosSim),
            Self::Windows => None,
        }
    }
}

/// The iOS targets, which share the Xcode lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IosTarget {
    Ios,
    IosSim,
}

impl IosTarget {
    /// The Rust target triple.
    fn triple(self) -> &'static str {
        match self {
            Self::Ios => "aarch64-apple-ios",
            Self::IosSim => "aarch64-apple-ios-sim",
        }
    }

    /// The Xcode SDK the target builds against.
    fn sdk(self) -> &'static str {
        match self {
            Self::Ios => "iphoneos",
            Self::IosSim => "iphonesimulator",
        }
    }
}

/// One generated file: its path relative to the export folder and its template body.
struct TemplateFile {
    rel_path: &'static str,
    body: &'static str,
}

/// The embedded template, with its [`Substitutions`] made on write. The pbxproj is
/// stored with a `.tpl` suffix for the same reason `new`'s `Cargo.toml.tpl` is.
const TEMPLATES: &[TemplateFile] = &[
    TemplateFile {
        rel_path: "{{name}}.xcodeproj/project.pbxproj",
        body: include_str!("../templates/ios/project.pbxproj.tpl"),
    },
    TemplateFile {
        rel_path: "Host/Info.plist",
        body: include_str!("../templates/ios/Info.plist"),
    },
    TemplateFile {
        rel_path: "Host/ludion.h",
        body: include_str!("../templates/ios/ludion.h"),
    },
    TemplateFile {
        rel_path: "Host/main.m",
        body: include_str!("../templates/ios/main.m"),
    },
    TemplateFile {
        rel_path: "Host/LudionViewController.h",
        body: include_str!("../templates/ios/LudionViewController.h"),
    },
    TemplateFile {
        rel_path: "Host/LudionViewController.m",
        body: include_str!("../templates/ios/LudionViewController.m"),
    },
];

/// The flags of `ludion export` past the target and the two folders.
pub struct Options<'a> {
    /// Build the game with its `wire` feature.
    pub debug: bool,
    /// Files copied into the bundle's content root, by file name.
    pub replays: &'a [PathBuf],
    /// Build, install and launch in the simulator after exporting.
    pub run: bool,
    /// Arguments the launched app receives.
    pub app_args: &'a [String],
    /// Also write the exported folder as `<out>.zip` (Windows only).
    pub zip: bool,
}

/// Runs `ludion export`.
///
/// Returns a non-zero exit for a flag combination, manifest or output folder it refuses, a missing
/// toolchain (`L0022`), a failed build or simulator step, or a filesystem error.
pub fn run(target: ExportTarget, out: &Path, project: &Path, options: &Options) -> ExitCode {
    match export(target, out, project, options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            failure.report();
            ExitCode::FAILURE
        }
    }
}

/// Why an export stopped.
#[derive(Debug)]
enum Failure {
    Diagnostic(Diagnostic),
    /// Several diagnostics from one step (the derived-import sync), each printed on its own.
    Diagnostics(Vec<Diagnostic>),
}

impl Failure {
    fn report(&self) {
        match self {
            Self::Diagnostic(diagnostic) => crate::diagnostic::print(diagnostic),
            Self::Diagnostics(diagnostics) => {
                for diagnostic in diagnostics {
                    crate::diagnostic::print(diagnostic);
                }
            }
        }
    }
}

/// A failed write, create or copy into the export folder.
fn output_io(message: String) -> Diagnostic {
    Diagnostic::new(OUTPUT_IO, message)
        .with_help("check that the export folder is writable and the disk has space")
}

/// A step of the export that is not about flags, the manifest or the toolchain.
fn export_failed(message: impl Into<String>, help: &str) -> Diagnostic {
    Diagnostic::new(EXPORT_FAILED, message).with_help(help.to_string())
}

impl From<Diagnostic> for Failure {
    fn from(diagnostic: Diagnostic) -> Self {
        Self::Diagnostic(diagnostic)
    }
}

/// The flag combinations that make no sense, before anything is read or built.
fn check_flags(target: ExportTarget, options: &Options) -> Result<(), Diagnostic> {
    let refuse = |message: String, help: &str| {
        Err(Diagnostic::new(EXPORT_FLAGS_INVALID, message).with_help(help.to_string()))
    };
    if target == ExportTarget::Windows {
        let flags = [
            (options.debug, "`--debug`"),
            (options.run, "`--run`"),
            (!options.replays.is_empty(), "`--replay`"),
            (!options.app_args.is_empty(), "arguments after `--`"),
        ];
        return match flags.iter().find(|(given, _)| *given) {
            Some((_, flag)) => refuse(
                format!("`--target windows` ships the player only: it does not take {flag}"),
                "`--debug`/`--run` are iOS-only; drop the flag",
            ),
            None => Ok(()),
        };
    }
    if options.zip {
        return refuse(
            "`--zip` is for `--target windows` only: an iOS export is an Xcode project".into(),
            "drop `--zip`",
        );
    }
    if options.run && target == ExportTarget::Ios {
        return refuse(
            "`--run` supports `ios-sim` only".into(),
            "use `--target ios-sim --run`; for a device, open the exported project in Xcode",
        );
    }
    if !options.replays.is_empty() && !options.debug {
        return refuse(
            "`--replay` needs `--debug`: only a build with `wire` reads app arguments".into(),
            "add `--debug`",
        );
    }
    let runnable = options.run && options.debug;
    if !options.app_args.is_empty() && !runnable {
        return refuse(
            "arguments after `--` need `--run` and `--debug`: only a debug build reads them".into(),
            "add `--run --debug`, or drop the arguments",
        );
    }
    for replay in options.replays {
        if !replay.is_file() {
            return refuse(
                format!("`--replay {}` is not a file", replay.display()),
                "name a recorded `.lrp` file",
            );
        }
    }
    for (index, replay) in options.replays.iter().enumerate() {
        let name = replay.file_name().expect("checked to be a file");
        if options.replays[..index].iter().any(|other| {
            other
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
        }) {
            return refuse(
                format!(
                    "two `--replay` files are named `{}`",
                    name.to_string_lossy()
                ),
                "rename one: replays are copied into the bundle by file name",
            );
        }
    }
    Ok(())
}

fn export(
    target: ExportTarget,
    out: &Path,
    project: &Path,
    options: &Options,
) -> Result<(), Failure> {
    check_flags(target, options)?;
    match target.ios() {
        Some(ios) => export_ios(ios, out, project, options),
        None => windows::export(out, project, options.zip),
    }
}

/// `--project` as the absolute, symlink-free path [`resolve_out`] compares against.
fn canonical_project(project: &Path) -> Result<PathBuf, Diagnostic> {
    project.canonicalize().map_err(|err| {
        Diagnostic::new(
            SCENE_IO,
            format!("could not read `{}`: {err}", project.display()),
        )
        .with_help("check the project path (relative to the current directory) and permissions")
    })
}

fn export_ios(
    target: IosTarget,
    out: &Path,
    project: &Path,
    options: &Options,
) -> Result<(), Failure> {
    let debug = options.debug;
    let project = canonical_project(project)?;
    let manifest = manifest::load(&project)?;
    let substitutions = Substitutions::from_manifest(&manifest)?;
    let out = resolve_out(out, &project)?;
    toolchain(target)?;
    let cook = crate::cook::CookRequest {
        enabled: true,
        extra_targets: vec![CookTarget::Ios],
    };
    crate::sync::ensure_fresh(&project, &cook).map_err(Failure::Diagnostics)?;
    check_boot_scene(&project)?;
    check_content(&project, &manifest)?;

    let archive = build_staticlib(&project, target, debug)?;
    let shipped = write_ios_export(
        &out,
        &project,
        &manifest,
        &substitutions,
        &archive,
        options.replays,
    )?;
    let quality = bake_quality(&manifest)?;
    let probes = bake_bundle_probes(&project, &manifest, &out.join("content"), quality.arg())?;

    println!("{}", shipped_line(&shipped, &probes, CookTarget::Ios));
    println!(
        "exported `{}` for {} to {}",
        manifest.name,
        target.triple(),
        out.display()
    );
    if options.run {
        return simulator_lane(
            &out,
            &manifest.name,
            substitutions.bundle_id,
            options.app_args,
        )
        .map_err(Failure::from);
    }
    println!();
    println!("next: build it with Xcode's command line —");
    println!(
        "  xcodebuild {}",
        xcodebuild_args(&out, &manifest.name, target).join(" ")
    );
    Ok(())
}

/// Makes `out` absolute and checks it: apart from the project (the checkout and `target/` stay out
/// of the bundle), and empty or a previous export.
fn resolve_out(out: &Path, project: &Path) -> Result<PathBuf, Diagnostic> {
    const HELP: &str = "choose an empty or new folder outside the project";
    let out = absolute_through_symlinks(out).map_err(|message| export_failed(message, HELP))?;
    if out.starts_with(project) || project.starts_with(&out) {
        return Err(export_failed(
            format!(
                "`{}` overlaps the project `{}` — export to a folder outside it",
                out.display(),
                project.display()
            ),
            HELP,
        ));
    }
    if out.exists() {
        if !out.is_dir() {
            return Err(export_failed(
                format!("`{}` is not a folder", out.display()),
                HELP,
            ));
        }
        let mut entries = std::fs::read_dir(&out).map_err(|err| {
            Diagnostic::new(
                SCENE_IO,
                format!("could not read `{}`: {err}", out.display()),
            )
            .with_help("check the folder's permissions")
        })?;
        if entries.next().is_some() && !out.join(MARKER).exists() {
            return Err(export_failed(
                format!(
                    "`{}` is not empty and is not a previous export (no `{MARKER}`)",
                    out.display()
                ),
                HELP,
            ));
        }
    }
    Ok(out)
}

/// Absolute and lexically clean, with the deepest existing ancestor resolved through symlinks (the
/// folder itself need not exist yet).
fn absolute_through_symlinks(path: &Path) -> Result<PathBuf, String> {
    let absolute =
        std::path::absolute(path).map_err(|err| format!("`{}`: {err}", path.display()))?;
    let mut clean = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::ParentDir => {
                clean.pop();
            }
            Component::CurDir => {}
            other => clean.push(other),
        }
    }
    let mut tail = Vec::new();
    let mut head = clean.as_path();
    while !head.exists() {
        let (Some(parent), Some(name)) = (head.parent(), head.file_name()) else {
            break;
        };
        tail.push(name.to_os_string());
        head = parent;
    }
    let mut resolved = head
        .canonicalize()
        .map_err(|err| format!("`{}`: {err}", head.display()))?;
    resolved.extend(tail.iter().rev());
    Ok(resolved)
}

/// Checks Xcode's SDK for the target and the rustup target exist.
fn toolchain(target: IosTarget) -> Result<(), Diagnostic> {
    toolchain_with(target, "xcrun", "rustup")
}

/// [`toolchain`] with the two programs named, so a test can point at ones that do not exist. A
/// missing `rustup` skips its half (a toolchain not managed by it) and lets cargo fail instead.
fn toolchain_with(target: IosTarget, xcrun: &str, rustup: &str) -> Result<(), Diagnostic> {
    let sdk = target.sdk();
    let sdk_path = Command::new(xcrun)
        .args(["--sdk", sdk, "--show-sdk-path"])
        .stderr(Stdio::null())
        .output();
    let sdk_found =
        matches!(&sdk_path, Ok(o) if o.status.success() && !o.stdout.trim_ascii().is_empty());
    if !sdk_found {
        return Err(Diagnostic::new(
            EXPORT_TOOLCHAIN_UNAVAILABLE,
            format!(
                "`{xcrun} --sdk {sdk} --show-sdk-path` found no SDK — an iOS export needs Xcode"
            ),
        )
        .with_help(XCODE_HELP));
    }
    if let Ok(installed) = Command::new(rustup)
        .args(["target", "list", "--installed"])
        .stderr(Stdio::null())
        .output()
    {
        let installed = String::from_utf8_lossy(&installed.stdout);
        let triple = target.triple();
        if !installed.lines().any(|line| line.trim() == triple) {
            return Err(Diagnostic::new(
                EXPORT_TOOLCHAIN_UNAVAILABLE,
                format!("the rustup target `{triple}` is not installed"),
            )
            .with_help(format!("run `rustup target add {triple}`")));
        }
    }
    Ok(())
}

/// Builds the game's library as a static archive for `target` and returns its path.
fn build_staticlib(project: &Path, target: IosTarget, debug: bool) -> Result<PathBuf, Diagnostic> {
    const HELP: &str = "cargo printed its own errors above; fix the game's build and rerun";
    let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    command
        .args(["rustc", "--manifest-path"])
        .arg(project.join("Cargo.toml"))
        .args([
            "--lib",
            "--crate-type",
            "staticlib",
            "--target",
            target.triple(),
        ])
        .args(["--release", "--no-default-features"])
        .env("IPHONEOS_DEPLOYMENT_TARGET", "16.0");
    if debug {
        command.args(["--features", "wire"]);
    }
    command
        .arg("--message-format=json-render-diagnostics")
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    let output = command.output().map_err(|err| {
        export_failed(
            format!("could not run cargo: {err}"),
            "check that `cargo` is on PATH (`cargo --version`)",
        )
    })?;
    if !output.status.success() {
        return Err(export_failed(
            format!("the staticlib build failed ({})", output.status),
            HELP,
        ));
    }
    archive_from_messages(&String::from_utf8_lossy(&output.stdout)).ok_or_else(|| {
        export_failed(
            "cargo reported no static archive for the game's library",
            "the game's library must build as a `staticlib`",
        )
    })
}

/// The last `compiler-artifact` message's `.a` file: the final crate built, the game's.
fn archive_from_messages(stdout: &str) -> Option<PathBuf> {
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|message| message["reason"] == "compiler-artifact")
        .filter_map(|message| {
            message["filenames"]
                .as_array()?
                .iter()
                .filter_map(|name| name.as_str())
                .find(|name| name.ends_with(".a"))
                .map(PathBuf::from)
        })
        .next_back()
}

/// The probe entries the bundle's store holds after the bake.
#[derive(Debug, Default, PartialEq, Eq)]
struct ProbesShipped {
    cubes: usize,
    bytes: u64,
}

/// A probe as the user knows it: its `Name`, else its entity.
fn probe_label(probe: &ProbeBake) -> String {
    let label = probe
        .name
        .clone()
        .unwrap_or_else(|| format!("entity {}", probe.entity.index()));
    match &probe.world {
        Some(world) => format!("{label} in {world}"),
        None => label,
    }
}

/// Checks each baked probe has its entry in the bundle's store. Reports the first missing one, the
/// rest as `related`: the bake drops a failed write silently, so this is the only catch.
fn check_probe_entries(
    content_root: &Path,
    baked: &[(PathBuf, ProbeBakeReport)],
) -> Result<ProbesShipped, Diagnostic> {
    let store = content_root.join(".ludion/cooked/probes");
    let mut shipped = ProbesShipped::default();
    let mut missing = Vec::new();
    for (scene, report) in baked {
        let scene = scene
            .strip_prefix(content_root)
            .unwrap_or(scene)
            .to_string_lossy()
            .replace('\\', "/");
        for probe in &report.probes {
            let entry = store.join(ludion_assets::cooked::cooked_file_name(probe.key));
            match std::fs::metadata(&entry) {
                Ok(meta) => {
                    shipped.cubes += 1;
                    shipped.bytes += meta.len();
                }
                Err(_) => missing.push(format!(
                    "reflection probe `{}` of `{scene}` has no entry in the bundle's probe store",
                    probe_label(probe)
                )),
            }
        }
    }
    let mut missing = missing.into_iter();
    let Some(first) = missing.next() else {
        return Ok(shipped);
    };
    let mut diagnostic = Diagnostic::new(REFLECTION_PROBE_NOT_BUNDLED, first).with_help(
        "rerun `ludion export`; the bake could not write the entry (disk full or permissions?)",
    );
    for message in missing {
        diagnostic =
            diagnostic.with_related(Diagnostic::new(REFLECTION_PROBE_NOT_BUNDLED, message));
    }
    Err(diagnostic)
}

/// The override file the iOS export passes to the bake's `--quality`, removed on drop.
struct BakeQuality {
    path: PathBuf,
    arg: String,
}

impl BakeQuality {
    fn arg(&self) -> &str {
        &self.arg
    }
}

impl Drop for BakeQuality {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The quality the app resolves: its preset with each effect the manifest does not take turned
/// off, as the engine's iOS defaults leave it. The probe keys hash it.
fn bake_quality(manifest: &manifest::Manifest) -> Result<BakeQuality, Diagnostic> {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let preset = manifest.ios_quality()?.unwrap_or("full");
    let mut body = format!("preset = \"{preset}\"\n[effects]\n");
    if !manifest.ios_cloud_slab() {
        body.push_str("cloud_slab = false\n");
    }
    if !manifest.ios_atmosphere() {
        body.push_str("atmosphere = false\n");
    }
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "ludion-export-quality-{}-{n}.toml",
        std::process::id()
    ));
    write_file(&path, &body)?;
    let arg = path.to_string_lossy().into_owned();
    Ok(BakeQuality { path, arg })
}

/// Bakes every probe of the bundle's scenes into the bundle's store through the game binary
/// (`--bake-probes`, at the quality the device resolves) and checks the entries landed. A project
/// without probes bakes nothing.
fn bake_bundle_probes(
    project: &Path,
    manifest: &Manifest,
    content_root: &Path,
    quality: &str,
) -> Result<ProbesShipped, Failure> {
    let scene_dir = manifest
        .default_scene
        .parent()
        .expect("manifest::load guarantees a parent directory");
    let scenes = crate::bake_probes::probe_scenes(&content_root.join(scene_dir));
    if scenes.is_empty() {
        return Ok(ProbesShipped::default());
    }
    // `quality` is passed even when it is the default, so a developer's `LUDION_QUALITY` cannot
    // leak in: the flag beats the environment.
    let bin = build_host_bin(project)?;
    let mut baked = Vec::new();
    for scene in scenes {
        let rel = scene.strip_prefix(content_root).unwrap_or(&scene);
        let failed = |detail: String| {
            export_failed(
                format!("baking the probes of `{}` failed: {detail}", rel.display()),
                "the game's own output is above; fix it and rerun",
            )
        };
        let output = Command::new(&bin)
            .arg("--scene")
            .arg(&scene)
            .args(["--bake-probes", "--quality", quality])
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .output()
            .map_err(|err| failed(format!("could not run `{}`: {err}", bin.display())))?;
        let report = parse_bake_report(&String::from_utf8_lossy(&output.stdout));
        let ok = report.as_ref().is_some_and(|(ok, _, _)| *ok);
        if !output.status.success() || !ok {
            let detail = report
                .map(|(_, _, diagnostics)| diagnostics)
                .filter(|diagnostics| !diagnostics.is_empty())
                .unwrap_or_else(|| format!("{}", output.status));
            return Err(failed(detail).into());
        }
        let (_, report, _) = report.expect("ok implies a parsed report");
        baked.push((scene, report));
    }
    Ok(check_probe_entries(content_root, &baked)?)
}

/// `(ok, report, diagnostic messages)` from the JSON a game's `--bake-probes` prints
/// ([`ProbeBakeReport::to_json`]'s shape).
fn parse_bake_report(stdout: &str) -> Option<(bool, ProbeBakeReport, String)> {
    let json: serde_json::Value = serde_json::from_str(stdout.trim()).ok()?;
    let probes = json["probes"]
        .as_array()?
        .iter()
        .map(|probe| {
            Some(ProbeBake {
                entity: serde_json::from_value(probe["entity"].clone()).ok()?,
                name: probe["name"].as_str().map(str::to_string),
                key: u64::from_str_radix(probe["key"].as_str()?, 16).ok()?,
                outcome: serde_json::from_value::<ProbeOutcome>(probe["outcome"].clone()).ok()?,
                world: probe["world"].as_str().map(str::to_string),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let diagnostics = json["diagnostics"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|d| d["message"].as_str())
                .collect::<Vec<_>>()
                .join("; ")
        })
        .unwrap_or_default();
    Some((
        json["ok"].as_bool()?,
        ProbeBakeReport {
            store: json["store"].as_str().unwrap_or_default().into(),
            probes,
        },
        diagnostics,
    ))
}

/// Runs the game's own `--check-scene` with no `--scene`, from the project directory: the builder's
/// default scene is compiled Rust, so the host binary is the only reader of it. A scene that differs
/// from the manifest's (`L0038`), is missing or does not validate is refused here, on the desktop,
/// instead of as a black screen on the device. GPU-free.
fn check_boot_scene(project: &Path) -> Result<(), Diagnostic> {
    let bin = build_host_bin(project)?;
    let status = Command::new(&bin)
        .arg("--check-scene")
        .current_dir(project)
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .map_err(|err| {
            export_failed(
                format!("could not run `{}`: {err}", bin.display()),
                "the host binary built but did not start",
            )
        })?;
    if status.success() {
        return Ok(());
    }
    Err(export_failed(
        "the game's default scene did not pass its own check",
        "its diagnostic is above: fix it and rerun",
    ))
}

/// Builds the project's host binary (default features: `--bake-probes` and `--check-scene` live
/// behind `wire`) and returns its path. Debug is enough: neither run needs a fast build.
fn build_host_bin(project: &Path) -> Result<PathBuf, Diagnostic> {
    let output = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args(["build", "--manifest-path"])
        .arg(project.join("Cargo.toml"))
        .args(["--bins", "--message-format=json-render-diagnostics"])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|err| {
            export_failed(
                format!("could not run cargo: {err}"),
                "check that `cargo` is on PATH (`cargo --version`)",
            )
        })?;
    if !output.status.success() {
        return Err(export_failed(
            format!(
                "the host binary build, needed to check the default scene and bake reflection probes, \
                 failed ({})",
                output.status
            ),
            "cargo printed its own errors above; fix the game's build and rerun",
        ));
    }
    executable_from_messages(&String::from_utf8_lossy(&output.stdout)).ok_or_else(|| {
        export_failed(
            "cargo reported no executable for the game",
            "the game needs a `[[bin]]` target: export runs it to check the default scene and bake \
             its probes",
        )
    })
}

/// The last `compiler-artifact` message's `executable`: the final crate built, the game's.
fn executable_from_messages(stdout: &str) -> Option<PathBuf> {
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|message| message["reason"] == "compiler-artifact")
        .filter_map(|message| message["executable"].as_str().map(PathBuf::from))
        .next_back()
}

/// The export's closing summary of the maps and probes the content took.
fn shipped_line(shipped: &Shipped, probes: &ProbesShipped, cook: CookTarget) -> String {
    let mut line = format!(
        "shipped {} cooked {} maps ({:.1} MB)",
        shipped.maps,
        cook.name(),
        shipped.bytes as f64 / 1e6
    );
    if probes.cubes > 0 {
        line.push_str(&format!(
            "; shipped {} probe cubes ({:.1} MB)",
            probes.cubes,
            probes.bytes as f64 / 1e6
        ));
    }
    if shipped.terrains > 0 {
        line.push_str(&format!("; baked {} terrains", shipped.terrains));
    }
    if shipped.uncooked > 0 {
        line.push_str(&format!(
            "; {} referenced maps not cooked load their PNG",
            shipped.uncooked
        ));
    }
    if shipped.unscanned > 0 {
        line.push_str(&format!(
            "; {} meshes could not be scanned, so their maps may be missing from the store",
            shipped.unscanned
        ));
    }
    line
}

/// The iOS export folder: the substituted template and the archive, beside the shared content.
fn write_ios_export(
    out: &Path,
    project: &Path,
    manifest: &Manifest,
    substitutions: &Substitutions,
    archive: &Path,
    replays: &[PathBuf],
) -> Result<Shipped, Failure> {
    let owned: Vec<String> = TEMPLATES
        .iter()
        .map(|t| substitutions.apply(t.rel_path))
        .collect();
    let write_owned = |out: &Path| {
        for template in TEMPLATES {
            write_file(
                &out.join(substitutions.apply(template.rel_path)),
                &substitutions.apply(template.body),
            )?;
        }
        let archive_dst = out.join("Ludion/libgame.a");
        create_parent(&archive_dst)?;
        ludion_core::atomic::copy_atomic(archive, &archive_dst)
            .map(|_| ())
            .map_err(|err| output_io(format!("could not copy `{}`: {err}", archive.display())))
    };
    write_export(
        out,
        project,
        manifest,
        &owned,
        write_owned,
        CookTarget::Ios,
        replays,
    )
}

/// Lays an export folder down: the target's own files (`owned`, written by `write_owned`), the
/// content with its `cook` maps, and the marker.
fn write_export(
    out: &Path,
    project: &Path,
    manifest: &Manifest,
    owned: &[String],
    write_owned: impl FnOnce(&Path) -> Result<(), Diagnostic>,
    cook: CookTarget,
    replays: &[PathBuf],
) -> Result<Shipped, Failure> {
    // The locks are held until the copy is done.
    let (locks, mut content) = listed_content(project, manifest)?;
    for replay in replays {
        let name = replay.file_name().expect("check_flags made it a file");
        let taken = |path: &Path| {
            path.components()
                .next()
                .is_some_and(|first| first.as_os_str().eq_ignore_ascii_case(name))
        };
        if content.files.values().any(|file| taken(&file.dest))
            || content.dirs.iter().any(|dir| taken(dir))
        {
            return Err(export_failed(
                format!(
                    "--replay `{}` would overwrite `{}` in the bundle's content",
                    replay.display(),
                    name.to_string_lossy()
                ),
                "rename the file: replays are copied into the bundle by file name",
            )
            .into());
        }
        content.add(replay.clone(), PathBuf::from(name));
    }

    let terrains = bake_terrains(project, &content)?;

    let previous = read_marker(out)?;
    // A failure from here on leaves every file an earlier export wrote still listed.
    let mut listed = owned.to_vec();
    listed.extend(
        previous
            .iter()
            .map(|path| path.to_string_lossy().replace('\\', "/")),
    );
    listed.sort();
    listed.dedup();
    write_marker(out, &listed)?;

    write_owned(out)?;

    let content_root = out.join("content");
    match std::fs::remove_dir_all(&content_root) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(output_io(format!(
                "could not clear `{}`: {err}",
                content_root.display()
            ))
            .into());
        }
    }
    let scene_dir = manifest
        .default_scene
        .parent()
        .expect("manifest::load guarantees a parent directory");
    if project.join(scene_dir).join(SAVE_DIR).is_dir() {
        eprintln!(
            "note: left `{}/{SAVE_DIR}/` out of the bundle: it is the desktop player profile's folder",
            scene_dir.display()
        );
    }
    copy_content(&content, &content_root)?;
    let mut shipped = ship_cooked(project, manifest, &content_root, cook)?;
    shipped.terrains = store_terrains(&terrains, &content_root)?;
    drop(locks);

    remove_stale(out, &previous, owned);
    write_marker(out, owned)?;
    Ok(shipped)
}

/// The content as [`list_content`] gives it, under the sync locks its trees need, which the
/// caller holds until it has copied them.
fn listed_content(
    project: &Path,
    manifest: &Manifest,
) -> Result<(Vec<std::fs::File>, Content), Failure> {
    let scene_dir = manifest
        .default_scene
        .parent()
        .expect("manifest::load guarantees a parent directory");
    let content_src = project.join(scene_dir);
    if !content_src.is_dir() {
        return Err(export_failed(
            format!(
                "the default scene's directory `{}` does not exist",
                content_src.display()
            ),
            "check `default_scene` in `ludion.toml`",
        )
        .into());
    }

    for import in &manifest.imports {
        let derived = project.join(&import.to);
        if !derived.is_dir() {
            return Err(export_failed(
                format!(
                    "the `[[import]]` tree `{}` does not exist",
                    derived.display()
                ),
                "run `ludion sync`",
            )
            .into());
        }
    }
    for root in manifest.cook_roots() {
        if !project.join(root).is_dir() {
            return Err(export_failed(
                format!(
                    "the `[cook] roots` directory `{}` does not exist",
                    root.display()
                ),
                "run the import that writes it, or drop the root from `[cook] roots`",
            )
            .into());
        }
    }
    // Taking a lock makes a file, so the way to each one is looked at first.
    for lock in crate::sync::lock_files(project, manifest) {
        let real = ludion_assets::real_path_within(project, &lock)
            .map_err(|err| output_io(format!("could not look at `{}`: {err}", lock.display())))?;
        if real.is_none() {
            let folder = lock.parent().unwrap_or(&lock);
            return Err(export_failed(
                format!(
                    "the way to `{}` leads outside the project, or to nothing",
                    ludion_core::paths::slash(folder.strip_prefix(project).unwrap_or(folder))
                ),
                "replace the link with a real folder inside the project",
            )
            .into());
        }
    }
    // A sync may be mid-swap on these trees (`ludion dev`, the editor's game slot): wait for it.
    let mut locks = crate::sync::lock_imports(project, &manifest.imports)?;
    locks.extend(crate::sync::lock_cook_store(project, manifest)?);
    let content = list_content(project, manifest)?;
    Ok((locks, content))
}

/// Refuses content an export would refuse, writing nothing, so it is told before the long build.
fn check_content(project: &Path, manifest: &Manifest) -> Result<(), Failure> {
    listed_content(project, manifest).map(drop)
}

/// The files an earlier export recorded; a missing marker lists none. A line that is
/// absolute or leaves the folder is ignored, so an edited marker cannot reach outside it.
fn read_marker(out: &Path) -> Result<Vec<PathBuf>, Diagnostic> {
    let text = match std::fs::read_to_string(out.join(MARKER)) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(output_io(format!(
                "could not read `{}`: {err}",
                out.join(MARKER).display()
            )));
        }
    };
    Ok(text
        .lines()
        .map(PathBuf::from)
        .filter(|path| {
            path.components().next().is_some()
                && path
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
        })
        .collect())
}

fn write_marker(out: &Path, owned: &[String]) -> Result<(), Diagnostic> {
    let body: String = owned.iter().map(|line| format!("{line}\n")).collect();
    write_file(&out.join(MARKER), &body)
}

/// Removes the files an earlier export wrote that this one does not, then their empty folders.
/// A leftover that cannot be removed is a note, not a failure.
fn remove_stale(out: &Path, previous: &[PathBuf], owned: &[String]) {
    let mut noted: Vec<PathBuf> = Vec::new();
    for path in previous {
        // Compared without case: a case-only rename names the same file on a case-insensitive disk.
        if owned
            .iter()
            .any(|current| current.eq_ignore_ascii_case(&path.to_string_lossy()))
        {
            continue;
        }
        let full = out.join(path);
        match std::fs::remove_file(&full) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => eprintln!("note: could not remove `{}`: {err}", full.display()),
        }
        let mut dir = full.parent();
        while let Some(current) = dir.filter(|current| *current != out) {
            if std::fs::remove_dir(current).is_err() {
                break;
            }
            dir = current.parent();
        }
        let Some(Component::Normal(first)) = path.components().next() else {
            continue;
        };
        let project_dir = out.join(first);
        if first.to_string_lossy().ends_with(".xcodeproj")
            && project_dir.exists()
            && !noted.contains(&project_dir)
        {
            eprintln!(
                "note: kept `{}`: it holds files the export did not write (Xcode's user data); delete it if you no longer need it",
                project_dir.display()
            );
            noted.push(project_dir);
        }
    }
}

/// What the content took from the target's cooked store.
#[derive(Debug, Default)]
struct Shipped {
    maps: usize,
    bytes: u64,
    /// Referenced maps with no store entry: they load their PNG on the device.
    uncooked: usize,
    /// Meshes or maps the scan could not read: the referenced set may be incomplete.
    unscanned: usize,
    /// Terrain recipes whose bake entry went into the bundle's store.
    terrains: usize,
}

/// Bakes every terrain recipe of `content` from the files the export holds, so the exported player
/// hits the cache and never bakes, and so a recipe that fails refuses the export before it writes.
/// The project's store is consulted, so a re-export reuses the bake.
fn bake_terrains(
    project: &Path,
    content: &Content,
) -> Result<Vec<(String, ludion_terrain::cache::Baked)>, Failure> {
    let project_store = ludion_engine::terrain_cache_dir(project);
    // Asked at the first terrain: a project with none is told nothing about the store.
    let mut stored = None;
    let mut faults = Vec::new();
    let mut baked = Vec::new();
    for (relative, recipe) in &content.files {
        if !relative.ends_with(".terrain.yaml") {
            continue;
        }
        let prefix = |diagnostics: Vec<Diagnostic>| {
            diagnostics
                .into_iter()
                .map(|mut diagnostic| {
                    diagnostic.message = format!("terrain `{relative}`: {}", diagnostic.message);
                    diagnostic
                })
                .collect::<Vec<_>>()
        };
        let text = std::fs::read_to_string(&recipe.source)
            .map_err(|err| output_io(format!("could not read `{relative}`: {err}")))?;
        let document = match ludion_terrain::parse(&text) {
            Ok(document) => document,
            Err(found) => {
                faults.extend(prefix(found));
                continue;
            }
        };
        let read = |file: &str| {
            let rooted = file.starts_with(['/', '\\']) || file.as_bytes().get(1) == Some(&b':');
            content
                .files
                .get(&ludion_core::paths::sibling(relative, file))
                .filter(|_| !rooted)
                // The system's own "no such file".
                .ok_or_else(|| std::io::Error::from_raw_os_error(2))
                .and_then(|file| std::fs::read(&file.source))
                .map_err(|error| format!("could not read `{file}` in the bundle: {error}"))
        };
        let bake = if *stored.get_or_insert_with(|| ludion_assets::check_store(&project_store)) {
            ludion_terrain::cache::bake_cached(&document, &read, &project_store)
        } else {
            ludion_terrain::cache::bake_unstored(&document, &read)
        };
        match bake {
            Ok(bake) => baked.push((relative.clone(), bake)),
            Err(found) => faults.extend(prefix(found)),
        }
    }
    if faults.is_empty() {
        return Ok(baked);
    }
    const HELP: &str = "a terrain's files must sit inside the exported content (the default \
        scene's directory, an `[[import]]` tree or a `[cook]` root)";
    let none_has_help = faults.iter().all(|fault| fault.help.is_none());
    for fault in &mut faults {
        if fault.code == TERRAIN_FILE || none_has_help {
            fault.help = Some(HELP.to_string());
        }
    }
    Err(Failure::Diagnostics(faults))
}

/// Puts the bakes into the bundle's terrain store.
fn store_terrains(
    terrains: &[(String, ludion_terrain::cache::Baked)],
    content_root: &Path,
) -> Result<usize, Diagnostic> {
    let bundle_store = content_root.join(ludion_terrain::cache::DIR);
    for (relative, bake) in terrains {
        ludion_terrain::cache::store_entry(bake, &bundle_store).map_err(|err| {
            output_io(format!(
                "could not write the bake of `{relative}` into `{}`: {err}",
                bundle_store.display()
            ))
        })?;
    }
    Ok(terrains.len())
}

/// Copies the `cook` store entries the import trees and `[cook] roots` reference into the bundle,
/// beside the PNGs (the app's host finds the store from the bundled manifest). A missing entry is
/// counted, not an error: that map falls back to its PNG.
fn ship_cooked(
    project: &Path,
    manifest: &Manifest,
    content_root: &Path,
    cook: CookTarget,
) -> Result<Shipped, Diagnostic> {
    let mut shipped = Shipped::default();
    if manifest
        .cook
        .as_ref()
        .is_some_and(|section| !section.textures)
    {
        return Ok(shipped);
    }
    let mut trees = Vec::new();
    for import in &manifest.imports {
        let tree = crate::cook::CookTree::whole(project.join(&import.to), import.max_texture_size)
            .map_err(|err| output_io(format!("could not read `{}`: {err}", import.to.display())))?;
        trees.push(tree);
    }
    let roots: Vec<PathBuf> = manifest
        .cook_roots()
        .iter()
        .map(|root| project.join(root))
        .collect();
    let referenced = crate::cook::referenced_files(project, &trees, &roots, cook);
    shipped.unscanned = referenced.failed.len();
    let store = crate::cook::store_dir(project, cook);
    let dst_dir = content_root.join(".ludion/cooked").join(cook.name());
    for name in &referenced.files {
        let src = store.join(name);
        let Ok(meta) = std::fs::metadata(&src) else {
            shipped.uncooked += 1;
            continue;
        };
        let dst = dst_dir.join(name);
        create_parent(&dst)?;
        ludion_core::atomic::copy_atomic(&src, &dst)
            .map_err(|err| output_io(format!("could not copy `{}`: {err}", src.display())))?;
        shipped.maps += 1;
        shipped.bytes += meta.len();
    }
    Ok(shipped)
}

/// What the template's `{{…}}` placeholders become.
struct Substitutions<'a> {
    /// `{{name}}`: the manifest's `name`.
    name: &'a str,
    /// `{{bundle_id}}`: the `[ios]` bundle identifier.
    bundle_id: &'a str,
    /// `{{quality}}`: the `[ios]` quality preset, empty when the manifest names none.
    quality: &'a str,
    /// `{{flat_clouds}}`: `true` unless `[ios] cloud_slab = true`.
    flat_clouds: bool,
    /// `{{gradient_sky}}`: `true` unless `[ios] atmosphere = true`.
    gradient_sky: bool,
}

impl<'a> Substitutions<'a> {
    fn from_manifest(manifest: &'a manifest::Manifest) -> Result<Self, Diagnostic> {
        Ok(Substitutions {
            name: &manifest.name,
            bundle_id: manifest.ios_bundle_id()?,
            quality: manifest.ios_quality()?.unwrap_or_default(),
            flat_clouds: !manifest.ios_cloud_slab(),
            gradient_sky: !manifest.ios_atmosphere(),
        })
    }

    /// The dumb `{{…}}` substitution.
    fn apply(&self, body: &str) -> String {
        body.replace("{{name}}", self.name)
            .replace("{{bundle_id}}", self.bundle_id)
            .replace("{{quality}}", self.quality)
            .replace("{{flat_clouds}}", &self.flat_clouds.to_string())
            .replace("{{gradient_sky}}", &self.gradient_sky.to_string())
    }
}

fn create_parent(path: &Path) -> Result<(), Diagnostic> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| output_io(format!("could not create `{}`: {err}", parent.display())))?;
    }
    Ok(())
}

fn write_file(path: &Path, body: &str) -> Result<(), Diagnostic> {
    ludion_core::atomic::write_atomic(path, body)
        .map_err(|err| output_io(format!("could not write `{}`: {err}", path.display())))
}

/// The content of an export, listed and checked: the default scene's directory, `ludion.toml`, the
/// `[[import]]` trees and the `[cook]` roots, each at its project-relative path.
fn list_content(project: &Path, manifest: &Manifest) -> Result<Content, Diagnostic> {
    let scene_dir = manifest
        .default_scene
        .parent()
        .expect("manifest::load guarantees a parent directory");
    // The runtime hashes a cook root's PNGs to find their cooked keys, so such a tree ships too;
    // one inside the scene directory is already there.
    let mut trees: Vec<&Path> = manifest
        .imports
        .iter()
        .map(|import| import.to.as_path())
        .collect();
    trees.extend(
        manifest
            .cook_roots()
            .iter()
            .map(PathBuf::as_path)
            .filter(|root| !starts_with_ignore_case(root, scene_dir)),
    );
    let mut walk = content::Walk::new(project);
    walk.tree(scene_dir, Some(SAVE_DIR))?;
    // The app's host finds it by walking up from the scene directory, so its `[audio]` caps apply.
    walk.file("ludion.toml")?;
    for tree in &trees {
        walk.tree(tree, None)?;
    }
    let content = walk.finish()?;
    let folders: Vec<String> = std::iter::once(scene_dir)
        .chain(trees)
        .map(ludion_core::paths::slash)
        .collect();
    named::check(project, &content, &manifest.default_scene, &folders)?;
    Ok(content)
}

fn copy_content(content: &Content, content_root: &Path) -> Result<(), Diagnostic> {
    for dir in &content.dirs {
        let dst = content_root.join(dir);
        std::fs::create_dir_all(&dst)
            .map_err(|err| output_io(format!("could not create `{}`: {err}", dst.display())))?;
    }
    for (key, file) in &content.files {
        let dst = content_root.join(&file.dest);
        create_parent(&dst)?;
        ludion_core::atomic::copy_atomic(&file.source, &dst)
            .map_err(|err| output_io(format!("could not copy `{key}` into the bundle: {err}")))?;
    }
    Ok(())
}

/// The `xcodebuild` arguments that build the exported project, in the one (Release) configuration.
fn xcodebuild_args(out: &Path, name: &str, target: IosTarget) -> Vec<String> {
    let mut args = vec![
        "-project".to_string(),
        format!("{}/{name}.xcodeproj", out.display()),
        "-target".into(),
        name.into(),
        "-sdk".into(),
        target.sdk().into(),
        "-configuration".into(),
        "Release".into(),
    ];
    match target {
        IosTarget::IosSim => args.push("CODE_SIGNING_ALLOWED=NO".into()),
        IosTarget::Ios => {
            args.push("DEVELOPMENT_TEAM=<your team id>".into());
            args.push("-allowProvisioningUpdates".into());
        }
    }
    args.push(format!("SYMROOT={}/build", out.display()));
    args.push("build".into());
    args
}

/// A simulator device `simctl` can install into.
#[derive(Debug, PartialEq, Eq)]
struct Simulator {
    udid: String,
    name: String,
    booted: bool,
}

/// The first booted simulator, else the first available iPhone of the newest iOS runtime, from
/// `xcrun simctl list devices available -j`.
fn pick_simulator(list_json: &str) -> Option<Simulator> {
    let list: serde_json::Value = serde_json::from_str(list_json).ok()?;
    let mut runtimes: Vec<(Vec<u32>, &Vec<serde_json::Value>)> = list["devices"]
        .as_object()?
        .iter()
        .filter_map(|(key, devices)| {
            let version = key.rsplit_once("SimRuntime.iOS-")?.1;
            let version: Option<Vec<u32>> =
                version.split('-').map(|part| part.parse().ok()).collect();
            Some((version?, devices.as_array()?))
        })
        .collect();
    runtimes.sort_by(|a, b| b.0.cmp(&a.0));
    let devices = || {
        runtimes
            .iter()
            .flat_map(|(_, devices)| devices.iter())
            .filter(|device| device["isAvailable"].as_bool().unwrap_or(true))
            .filter_map(|device| {
                Some(Simulator {
                    udid: device["udid"].as_str()?.to_string(),
                    name: device["name"].as_str()?.to_string(),
                    booted: device["state"] == "Booted",
                })
            })
    };
    devices()
        .find(|device| device.booted)
        .or_else(|| devices().find(|device| device.name.starts_with("iPhone")))
}

/// The help for a developer-tool program that cannot start.
const XCODE_HELP: &str =
    "install Xcode, open it once, and select it with `xcode-select -s /Applications/Xcode.app`";

/// Runs `program` with inherited stdio; an error if it cannot start or exits non-zero.
fn stream(program: &str, args: &[String]) -> Result<(), Diagnostic> {
    let status = Command::new(program)
        .args(args)
        .status()
        .map_err(|err| export_failed(format!("could not run `{program}`: {err}"), XCODE_HELP))?;
    if status.success() {
        Ok(())
    } else {
        Err(export_failed(
            format!("`{program} {}` failed ({status})", args.join(" ")),
            "the tool's own output is printed above; fix what it reports and rerun",
        ))
    }
}

/// Builds the exported project for the simulator, installs it on a simulator and launches it,
/// blocking until the app exits.
fn simulator_lane(
    out: &Path,
    name: &str,
    bundle_id: &str,
    app_args: &[String],
) -> Result<(), Diagnostic> {
    let mut build = xcodebuild_args(out, name, IosTarget::IosSim);
    build.insert(0, "-quiet".into());
    stream("xcodebuild", &build)?;
    let app = out
        .join("build/Release-iphonesimulator")
        .join(format!("{name}.app"));

    let listing = Command::new("xcrun")
        .args(["simctl", "list", "devices", "available", "-j"])
        .stderr(Stdio::inherit())
        .output()
        .map_err(|err| export_failed(format!("could not run `xcrun simctl`: {err}"), XCODE_HELP))?;
    let simulator = pick_simulator(&String::from_utf8_lossy(&listing.stdout)).ok_or_else(|| {
        export_failed(
            "no simulator to run on: `xcrun simctl list devices available` shows no booted device or iPhone",
            "create one in Xcode (Window > Devices and Simulators)",
        )
    })?;
    println!("simulator: {} ({})", simulator.udid, simulator.name);
    let udid = simulator.udid;
    if !simulator.booted {
        stream("xcrun", &["simctl".into(), "boot".into(), udid.clone()])?;
        stream(
            "xcrun",
            &["simctl".into(), "bootstatus".into(), udid.clone()],
        )?;
    }
    stream(
        "xcrun",
        &[
            "simctl".into(),
            "install".into(),
            udid.clone(),
            app.display().to_string(),
        ],
    )?;
    let mut launch: Vec<String> = [
        "simctl",
        "launch",
        "--console-pty",
        "--terminate-running-process",
    ]
    .map(String::from)
    .into();
    launch.push(udid);
    launch.push(bundle_id.into());
    launch.extend(app_args.iter().cloned());
    stream("xcrun", &launch)
}

#[cfg(test)]
mod content_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_that_cannot_start_points_at_xcode() {
        let failure = stream("ludion-no-such-program", &[]).unwrap_err();
        assert_eq!(failure.code, EXPORT_FAILED);
        let help = failure.help.unwrap();
        assert!(help.contains("Xcode"), "{help}");
        assert!(!help.contains("printed above"), "{help}");
    }

    #[test]
    fn a_tool_that_exits_non_zero_points_at_its_own_output() {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let failure = stream(&cargo, &["--no-such-flag".to_string()]).unwrap_err();
        assert_eq!(failure.code, EXPORT_FAILED);
        assert!(failure.help.unwrap().contains("printed above"));
    }

    fn baked(key: u64, name: Option<&str>) -> ProbeBake {
        ProbeBake {
            entity: ludion_core::ids::EntityId::new(7, 0),
            name: name.map(str::to_string),
            key,
            outcome: ProbeOutcome::Captured,
            world: None,
        }
    }

    fn bundle_with_entries(tag: &str, keys: &[u64]) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("ludion-export-probes-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = root.join(".ludion/cooked/probes");
        std::fs::create_dir_all(&store).unwrap();
        for key in keys {
            std::fs::write(
                store.join(ludion_assets::cooked::cooked_file_name(*key)),
                [0u8; 10],
            )
            .unwrap();
        }
        root
    }

    #[test]
    fn present_probe_entries_pass_and_are_counted() {
        let root = bundle_with_entries("ok", &[1, 2]);
        let report = ProbeBakeReport {
            store: PathBuf::new(),
            probes: vec![baked(1, Some("a")), baked(2, None)],
        };
        let shipped = check_probe_entries(&root, &[(root.join("scenes/m.yaml"), report)]).unwrap();
        assert_eq!(
            shipped,
            ProbesShipped {
                cubes: 2,
                bytes: 20
            }
        );
    }

    #[test]
    fn a_missing_probe_entry_names_the_scene_and_the_probe() {
        let root = bundle_with_entries("miss", &[1]);
        let report = ProbeBakeReport {
            store: PathBuf::new(),
            probes: vec![baked(1, Some("a")), baked(2, Some("lamp"))],
        };
        let err = check_probe_entries(&root, &[(root.join("scenes/m.yaml"), report)]).unwrap_err();
        assert_eq!(err.code, REFLECTION_PROBE_NOT_BUNDLED);
        assert!(err.message.contains("`lamp`") && err.message.contains("scenes/m.yaml"));
        assert!(err.related.is_empty());
    }

    #[test]
    fn several_missing_entries_are_one_diagnostic_with_related() {
        let root = bundle_with_entries("two", &[]);
        let report = ProbeBakeReport {
            store: PathBuf::new(),
            probes: vec![baked(1, None), baked(2, None)],
        };
        let err = check_probe_entries(&root, &[(root.join("m.yaml"), report)]).unwrap_err();
        assert!(err.message.contains("entity 7"));
        assert_eq!(err.related.len(), 1);
    }

    #[test]
    fn the_last_artifacts_executable_is_the_host_binary() {
        let stdout = concat!(
            "{\"reason\":\"compiler-artifact\",\"executable\":\"/t/dep-bin\"}\n",
            "{\"reason\":\"compiler-artifact\",\"executable\":\"/t/game\"}\n",
            "{\"reason\":\"compiler-artifact\",\"executable\":null}\n",
            "{\"reason\":\"build-finished\",\"success\":true}\n",
        );
        assert_eq!(
            executable_from_messages(stdout),
            Some(PathBuf::from("/t/game"))
        );
        assert_eq!(executable_from_messages("not json\n"), None);
    }

    /// The keys `engine` looks its scene's probes up by; `None` with no GPU adapter.
    fn keys_of(engine: &mut ludion_engine::Engine) -> Option<Vec<u64>> {
        match engine.probe_coverage() {
            Ok(coverage) => Some(coverage.probes.iter().map(|probe| probe.key).collect()),
            Err(diagnostic) => {
                let no_adapter = diagnostic.code == ludion_core::codes::code::RENDER_NO_ADAPTER;
                assert!(
                    ludion_core::require_gpu::skip_no_adapter(no_adapter),
                    "{diagnostic}"
                );
                None
            }
        }
    }

    #[test]
    fn needs_gpu_the_bundled_probe_keys_are_the_ones_the_app_looks_up() {
        use ludion_engine::{Engine, QualitySetting};

        let (root, project) = bare_project("probe-keys");
        let scene = project.join("scenes/main.yaml");
        let authored = include_str!("../tests/fixtures/probes/scene.yaml")
            .replace("ibl_intensity: 1.0", "sky: atmosphere");
        std::fs::write(&scene, authored).unwrap();
        let mut bake = Engine::builder().load_scene_file(&scene).unwrap();
        for line in [
            "",
            "cloud_slab = true\n",
            "atmosphere = true\n",
            "cloud_slab = true\natmosphere = true\n",
            "quality = \"low\"\n",
        ] {
            std::fs::write(
                project.join("ludion.toml"),
                format!(
                    "name = \"probe\"\ndefault_scene = \"scenes/main.yaml\"\n[ios]\nbundle_id = \"a.b\"\n{line}"
                ),
            )
            .unwrap();
            let manifest = manifest::load(&project).unwrap();
            let substitutions = Substitutions::from_manifest(&manifest).unwrap();

            let quality = bake_quality(&manifest).unwrap();
            bake.set_quality(
                ludion_engine::resolve_startup_quality(Some(quality.arg()), None).unwrap(),
            );

            let mut device = Engine::builder().load_scene_file(&scene).unwrap();
            let packaged = manifest.ios_quality().unwrap().unwrap_or("full");
            device.apply_startup_quality(QualitySetting::preset(packaged).unwrap(), false);
            if substitutions.flat_clouds {
                device.default_to_flat_clouds();
            }
            if substitutions.gradient_sky {
                device.default_to_gradient_sky();
            }

            let (Some(bundled), Some(looked_up)) = (keys_of(&mut bake), keys_of(&mut device))
            else {
                break;
            };
            assert_eq!(bundled.len(), 2);
            assert_eq!(bundled, looked_up, "{line:?}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_bake_quality_file_is_removed_after_use() {
        let (root, project) = bare_project("bake-quality");
        let manifest = manifest::load(&project).unwrap();
        let quality = bake_quality(&manifest).unwrap();
        let path = quality.path.clone();
        assert!(path.is_file());
        drop(quality);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_probe_less_bundle_builds_no_host_binary() {
        let root =
            std::env::temp_dir().join(format!("ludion-export-noprobe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let content = root.join("content");
        std::fs::create_dir_all(content.join("scenes")).unwrap();
        std::fs::write(
            content.join("scenes/main.yaml"),
            "format: 1\nentities: []\n",
        )
        .unwrap();
        std::fs::write(
            root.join("ludion.toml"),
            "name = \"probe\"\ndefault_scene = \"scenes/main.yaml\"\n",
        )
        .unwrap();
        let manifest = manifest::load(&root).unwrap();
        // The project has no Cargo.toml: any build attempt would fail.
        let shipped = bake_bundle_probes(&root, &manifest, &content, "full")
            .ok()
            .unwrap();
        assert_eq!(shipped, ProbesShipped::default());
    }

    #[test]
    fn a_missing_xcrun_is_the_toolchain_diagnostic() {
        let err =
            toolchain_with(IosTarget::IosSim, "ludion-no-such-program", "rustup").unwrap_err();
        assert_eq!(err.code, EXPORT_TOOLCHAIN_UNAVAILABLE);
    }

    #[test]
    fn the_import_trees_ship_without_the_sync_record() {
        let root = std::env::temp_dir().join(format!("ludion-export-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("project");
        let derived = project.join("assets/derived/kit");
        std::fs::create_dir_all(&derived).unwrap();
        std::fs::create_dir_all(project.join("scenes")).unwrap();
        std::fs::write(project.join("scenes/main.yaml"), "entities: []\n").unwrap();
        std::fs::write(derived.join("model.prefab.yaml"), "kind: prefab\n").unwrap();
        std::fs::write(project.join("assets/derived/.ludion-sync.json"), "{}\n").unwrap();
        std::fs::write(
            project.join("ludion.toml"),
            "name = \"probe\"\ndefault_scene = \"scenes/main.yaml\"\n\n[[import]]\nfrom = \"art/*/export/*.gltf\"\nto = \"assets/derived\"\n",
        )
        .unwrap();
        let manifest = manifest::load(&project).unwrap();
        let archive = root.join("libgame.a");
        std::fs::write(&archive, "archive").unwrap();
        let out = root.join("out");
        let substitutions = Substitutions {
            name: "probe",
            bundle_id: "dev.ludion.probe",
            quality: "",
            flat_clouds: true,
            gradient_sky: true,
        };

        write_ios_export(&out, &project, &manifest, &substitutions, &archive, &[]).unwrap();

        assert!(out.join("content/scenes/main.yaml").is_file());
        assert!(out.join("content/ludion.toml").is_file());
        assert!(
            out.join("content/assets/derived/kit/model.prefab.yaml")
                .is_file()
        );
        assert!(
            !out.join("content/assets/derived/.ludion-sync.json")
                .exists()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A bare project (one scene, no imports) under a per-test temp root: `(root, project)`.
    pub(super) fn bare_project(tag: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("ludion-export-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("project");
        std::fs::create_dir_all(project.join("scenes")).unwrap();
        std::fs::write(project.join("scenes/main.yaml"), "entities: []\n").unwrap();
        std::fs::write(
            project.join("ludion.toml"),
            "name = \"probe\"\ndefault_scene = \"scenes/main.yaml\"\n",
        )
        .unwrap();
        std::fs::write(root.join("libgame.a"), "archive").unwrap();
        (root, project)
    }

    pub(super) fn export_named(
        root: &Path,
        project: &Path,
        name: &str,
        replays: &[PathBuf],
    ) -> Result<Shipped, Failure> {
        let manifest = manifest::load(project).unwrap();
        let substitutions = Substitutions {
            name,
            bundle_id: "dev.ludion.probe",
            quality: "",
            flat_clouds: true,
            gradient_sky: true,
        };
        write_ios_export(
            &root.join("out"),
            project,
            &manifest,
            &substitutions,
            &root.join("libgame.a"),
            replays,
        )
    }

    pub(super) fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "x").unwrap();
    }

    #[test]
    fn the_app_asks_for_flat_clouds_unless_the_manifest_takes_the_slab() {
        let (root, project) = bare_project("clouds");
        let out = root.join("out");
        for (line, flat) in [
            ("", true),
            ("cloud_slab = false\n", true),
            ("cloud_slab = true\n", false),
        ] {
            std::fs::write(
                project.join("ludion.toml"),
                format!(
                    "name = \"probe\"\ndefault_scene = \"scenes/main.yaml\"\n[ios]\nbundle_id = \"a.b\"\n{line}"
                ),
            )
            .unwrap();
            let manifest = manifest::load(&project).unwrap();
            let substitutions = Substitutions::from_manifest(&manifest).unwrap();
            let archive = root.join("libgame.a");
            write_ios_export(&out, &project, &manifest, &substitutions, &archive, &[]).unwrap();
            let controller = TEMPLATES
                .iter()
                .find(|t| t.rel_path.ends_with("LudionViewController.m"))
                .unwrap();
            let body = std::fs::read_to_string(out.join(substitutions.apply(controller.rel_path)))
                .unwrap();
            assert!(
                body.contains(&format!(".flat_clouds = {flat},")),
                "{line:?}: {body}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_app_asks_for_the_gradient_sky_unless_the_manifest_takes_the_atmosphere() {
        let (root, project) = bare_project("sky");
        let out = root.join("out");
        for (line, gradient) in [
            ("", true),
            ("atmosphere = false\n", true),
            ("atmosphere = true\n", false),
        ] {
            std::fs::write(
                project.join("ludion.toml"),
                format!(
                    "name = \"probe\"\ndefault_scene = \"scenes/main.yaml\"\n[ios]\nbundle_id = \"a.b\"\n{line}"
                ),
            )
            .unwrap();
            let manifest = manifest::load(&project).unwrap();
            let substitutions = Substitutions::from_manifest(&manifest).unwrap();
            let archive = root.join("libgame.a");
            write_ios_export(&out, &project, &manifest, &substitutions, &archive, &[]).unwrap();
            let controller = TEMPLATES
                .iter()
                .find(|t| t.rel_path.ends_with("LudionViewController.m"))
                .unwrap();
            let body = std::fs::read_to_string(out.join(substitutions.apply(controller.rel_path)))
                .unwrap();
            assert!(
                body.contains(&format!(".gradient_sky = {gradient},")),
                "{line:?}: {body}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_developers_save_stays_out_of_the_bundle() {
        let (root, project) = bare_project("save");
        touch(&project.join("scenes/save/profile.yaml"));
        touch(&project.join("scenes/save/profile.yaml.bak.abc"));
        touch(&project.join("scenes/sub/save/keep.png"));
        touch(&project.join("scenes/saved/x.png"));
        std::fs::write(
            project.join("ludion.toml"),
            "name = \"probe\"\ndefault_scene = \"scenes/main.yaml\"\n\n[[import]]\nfrom = \"art/*/export/*.gltf\"\nto = \"assets/derived\"\n",
        )
        .unwrap();
        touch(&project.join("assets/derived/save/y.yaml"));
        export_named(&root, &project, "probe", &[]).unwrap();
        let content = root.join("out/content");
        assert!(!content.join("scenes/save").exists());
        assert!(content.join("scenes/main.yaml").is_file());
        assert!(content.join("scenes/sub/save/keep.png").is_file());
        assert!(content.join("scenes/saved/x.png").is_file());
        assert!(content.join("assets/derived/save/y.yaml").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    pub(super) fn gray16_png(side: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, side, side);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Sixteen);
        let raw: Vec<u8> = (0..side * side)
            .flat_map(|i| ((i * 700) as u16).to_be_bytes())
            .collect();
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&raw)
            .unwrap();
        bytes
    }

    pub(super) const TERRAIN_RECIPE: &str = "format: 1\nkind: terrain\nsize:\n  - 9\n  - 9\nspacing: 1.0\nheights:\n  - op: image\n    file: h.png\n    low: 0.0\n    high: 4.0\n";

    #[test]
    fn a_bundled_terrain_ships_its_bake() {
        let (root, project) = bare_project("terrain");
        std::fs::write(project.join("scenes/ground.terrain.yaml"), TERRAIN_RECIPE).unwrap();
        std::fs::write(project.join("scenes/h.png"), gray16_png(9)).unwrap();
        let shipped = export_named(&root, &project, "probe", &[]).unwrap();
        assert_eq!(shipped.terrains, 1);
        let content = root.join("out/content");
        let store = content.join(".ludion/terrain");
        let entries: Vec<_> = std::fs::read_dir(&store).unwrap().collect();
        assert_eq!(entries.len(), 1);
        let doc = ludion_terrain::parse(TERRAIN_RECIPE).unwrap();
        let read = |file: &str| {
            std::fs::read(content.join("scenes").join(file)).map_err(|e| e.to_string())
        };
        let baked = ludion_terrain::cache::bake_cached(&doc, &read, &store).unwrap();
        assert!(baked.hit);
        assert!(
            store
                .join(ludion_terrain::cache::entry_name(baked.key))
                .is_file()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_export_takes_no_bake_from_a_store_behind_a_link_out() {
        let (root, project) = bare_project("terrain-linked-store");
        std::fs::write(project.join("scenes/ground.terrain.yaml"), TERRAIN_RECIPE).unwrap();
        std::fs::write(project.join("scenes/h.png"), gray16_png(9)).unwrap();
        // Outside: another terrain's bake under this one's key.
        let height = std::fs::read(project.join("scenes/h.png")).unwrap();
        let read = |_: &str| Ok(height.clone());
        let doc = ludion_terrain::parse(TERRAIN_RECIPE).unwrap();
        let mut planted = ludion_terrain::cache::bake_unstored(&doc, &read).unwrap();
        let taller = ludion_terrain::parse(&TERRAIN_RECIPE.replace("4.0", "9.0")).unwrap();
        let taller = ludion_terrain::cache::bake_unstored(&taller, &read).unwrap();
        planted.grid = taller.grid;
        let elsewhere = root.join("elsewhere");
        let entry =
            ludion_terrain::cache::store_entry(&planted, &elsewhere.join("terrain")).unwrap();
        let bytes = std::fs::read(&entry).unwrap();
        let link = project.join(".ludion");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
        #[cfg(windows)]
        {
            // `cmd` reads a `/` as the start of a switch.
            let native = |path: &Path| path.components().collect::<PathBuf>();
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .args([native(&link), native(&elsewhere)])
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        }
        let shipped = export_named(&root, &project, "probe", &[]);
        std::fs::remove_dir(&link)
            .or_else(|_| std::fs::remove_file(&link))
            .unwrap();
        assert_eq!(shipped.unwrap().terrains, 1);
        let name = ludion_terrain::cache::entry_name(planted.key);
        let bundled = root.join("out/content/.ludion/terrain").join(name);
        assert_ne!(std::fs::read(bundled).unwrap(), bytes, "not read");
        assert_eq!(std::fs::read(&entry).unwrap(), bytes, "not written");
        assert_eq!(
            std::fs::read_dir(elsewhere.join("terrain"))
                .unwrap()
                .count(),
            1
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_terrain_reading_outside_the_content_fails_the_export() {
        let (root, project) = bare_project("terrain-outside");
        std::fs::write(
            project.join("scenes/ground.terrain.yaml"),
            TERRAIN_RECIPE.replace("h.png", "../maps/h.png"),
        )
        .unwrap();
        std::fs::create_dir_all(project.join("maps")).unwrap();
        std::fs::write(project.join("maps/h.png"), gray16_png(9)).unwrap();
        let failure = export_named(&root, &project, "probe", &[]).unwrap_err();
        let Failure::Diagnostics(faults) = failure else {
            panic!("{failure:?}");
        };
        assert_eq!(faults[0].code, TERRAIN_FILE, "{faults:?}");
        assert!(
            faults[0].message.contains("ground.terrain.yaml"),
            "{}",
            faults[0].message
        );
        assert!(
            faults[0]
                .help
                .as_deref()
                .is_some_and(|h| h.contains("inside the exported content"))
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_scene_without_terrains_ships_no_terrain_store() {
        let (root, project) = bare_project("terrain-none");
        let shipped = export_named(&root, &project, "probe", &[]).unwrap();
        assert_eq!(shipped.terrains, 0);
        assert!(!root.join("out/content/.ludion/terrain").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failed_first_export_can_be_rerun() {
        let (root, project) = bare_project("rerun");
        std::fs::write(
            project.join("ludion.toml"),
            "name = \"probe\"\ndefault_scene = \"scenes/main.yaml\"\n\n[[import]]\nfrom = \"art/*/export/*.gltf\"\nto = \"assets/derived\"\n",
        )
        .unwrap();
        assert!(export_named(&root, &project, "probe", &[]).is_err());
        let out = root.join("out");
        assert!(!out.exists());
        assert!(resolve_out(&out, &project).is_ok());
        std::fs::create_dir_all(project.join("assets/derived")).unwrap();
        export_named(&root, &project, "probe", &[]).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_renamed_game_loses_its_old_project_and_only_that() {
        let (root, project) = bare_project("rename");
        export_named(&root, &project, "old", &[]).unwrap();
        let out = root.join("out");
        touch(&out.join("build/keep"));
        touch(&out.join("notes.txt"));
        export_named(&root, &project, "new", &[]).unwrap();
        assert!(!out.join("old.xcodeproj").exists());
        assert!(out.join("new.xcodeproj/project.pbxproj").is_file());
        assert!(out.join("build/keep").is_file() && out.join("notes.txt").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_stale_project_holding_user_data_is_kept() {
        let (root, project) = bare_project("userdata");
        export_named(&root, &project, "old", &[]).unwrap();
        let out = root.join("out");
        touch(&out.join("old.xcodeproj/xcuserdata/me.xcscheme"));
        export_named(&root, &project, "new", &[]).unwrap();
        assert!(!out.join("old.xcodeproj/project.pbxproj").exists());
        assert!(out.join("old.xcodeproj/xcuserdata/me.xcscheme").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_case_only_rename_keeps_the_project() {
        let (root, project) = bare_project("casefold");
        export_named(&root, &project, "Probe", &[]).unwrap();
        export_named(&root, &project, "probe", &[]).unwrap();
        assert!(root.join("out/probe.xcodeproj/project.pbxproj").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failed_re_export_keeps_the_earlier_entries_listed() {
        let (root, project) = bare_project("unionmarker");
        export_named(&root, &project, "old", &[]).unwrap();
        let manifest = "name = \"probe\"\ndefault_scene = \"scenes/main.yaml\"\n";
        std::fs::write(
            project.join("ludion.toml"),
            format!(
                "{manifest}\n[[import]]\nfrom = \"art/*/export/*.gltf\"\nto = \"assets/derived\"\n"
            ),
        )
        .unwrap();
        let out = root.join("out");
        assert!(export_named(&root, &project, "new", &[]).is_err());
        let listed = std::fs::read_to_string(out.join(MARKER)).unwrap();
        assert!(listed.lines().any(|l| l == "old.xcodeproj/project.pbxproj"));
        assert!(out.join("old.xcodeproj/project.pbxproj").is_file());
        std::fs::create_dir_all(project.join("assets/derived")).unwrap();
        export_named(&root, &project, "new", &[]).unwrap();
        assert!(!out.join("old.xcodeproj").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_re_export_keeps_the_current_projects_user_data() {
        let (root, project) = bare_project("keepcurrent");
        export_named(&root, &project, "new", &[]).unwrap();
        let out = root.join("out");
        touch(&out.join("new.xcodeproj/xcuserdata/me.xcscheme"));
        export_named(&root, &project, "new", &[]).unwrap();
        assert!(out.join("new.xcodeproj/xcuserdata/me.xcscheme").is_file());
        assert!(out.join("new.xcodeproj/project.pbxproj").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_marker_cannot_reach_outside_the_folder() {
        let (root, project) = bare_project("marker");
        let out = root.join("out");
        touch(&out.join("Host/Gone.m"));
        touch(&root.join("outside.txt"));
        let absolute = root.join("absolute.txt");
        touch(&absolute);
        std::fs::write(
            out.join(MARKER),
            format!("Host/Gone.m\n../outside.txt\n{}\n\n", absolute.display()),
        )
        .unwrap();
        export_named(&root, &project, "probe", &[]).unwrap();
        assert!(!out.join("Host/Gone.m").exists());
        assert!(root.join("outside.txt").is_file() && absolute.is_file());
        let substitutions = Substitutions {
            name: "probe",
            bundle_id: "dev.ludion.probe",
            quality: "",
            flat_clouds: true,
            gradient_sky: true,
        };
        let mut expected: Vec<String> = TEMPLATES
            .iter()
            .map(|t| substitutions.apply(t.rel_path))
            .collect();
        expected.sort();
        let mut listed: Vec<String> = std::fs::read_to_string(out.join(MARKER))
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        listed.sort();
        assert_eq!(listed, expected);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_replay_named_like_content_is_its_own_message() {
        let (root, project) = bare_project("replayclash");
        let replay = root.join("elsewhere/ludion.toml");
        touch(&replay);
        let failure = export_named(&root, &project, "probe", &[replay]).unwrap_err();
        let Failure::Diagnostic(err) = failure else {
            panic!("{failure:?}");
        };
        assert_eq!(err.code, EXPORT_FAILED);
        assert!(err.message.contains("bundle's content"));
        assert!(!err.message.contains("two"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A project whose `kit` mesh names two maps, with an `ios` store holding both (and a stale
    /// entry) and a `desktop` store entry. Returns the root, the project and the store file names.
    fn cooked_project(tag: &str, cook_table: &str) -> (PathBuf, PathBuf, [String; 2]) {
        use ludion_assets::cooked::{ColorSpace, CookSettings, cook_key};

        let root = std::env::temp_dir().join(format!("ludion-export-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("project");
        let kit = project.join("assets/derived/kit");
        std::fs::create_dir_all(kit.join("textures")).unwrap();
        std::fs::create_dir_all(project.join("scenes")).unwrap();
        std::fs::write(project.join("scenes/main.yaml"), "entities: []\n").unwrap();
        std::fs::write(
            kit.join("model.mesh.yaml"),
            "format: 1\nkind: mesh\nname: model\n\
             positions:\n  - 0\n  - 0\n  - 0\n  - 1\n  - 0\n  - 0\n  - 0\n  - 1\n  - 0\n\
             uvs:\n  - 0\n  - 0\n  - 1\n  - 0\n  - 0\n  - 1\n\
             indices:\n  - 0\n  - 1\n  - 2\n\
             base_color_texture:\n  path: \"textures/b.png\"\n\
             normal_texture:\n  path: \"textures/n.png\"\n",
        )
        .unwrap();
        let maps = [("b", ColorSpace::Srgb), ("n", ColorSpace::Linear)];
        let mut names = Vec::new();
        for (name, color_space) in maps {
            let bytes = format!("png {name}").into_bytes();
            std::fs::write(kit.join(format!("textures/{name}.png")), &bytes).unwrap();
            let settings = CookSettings {
                target: CookTarget::Ios,
                color_space,
                max_texture_size: None,
                alpha_cutoff: None,
            };
            let file = ludion_assets::cooked::cooked_file_name(cook_key(
                ludion_assets::content_hash(&bytes),
                &settings,
            ));
            let ios = project.join(".ludion/cooked/ios");
            std::fs::create_dir_all(&ios).unwrap();
            std::fs::write(ios.join(&file), format!("ktx2 {name}")).unwrap();
            names.push(file);
        }
        std::fs::write(project.join(".ludion/cooked/ios/stale.ktx2"), "stale").unwrap();
        let desktop = project.join(".ludion/cooked/desktop");
        std::fs::create_dir_all(&desktop).unwrap();
        std::fs::write(desktop.join("0000000000000001.ktx2"), "bc7").unwrap();
        std::fs::write(
            project.join("ludion.toml"),
            format!(
                "name = \"probe\"\ndefault_scene = \"scenes/main.yaml\"\n\n[[import]]\nfrom = \"art/*/export/*.gltf\"\nto = \"assets/derived\"\n{cook_table}"
            ),
        )
        .unwrap();
        let [b, n] = <[String; 2]>::try_from(names).unwrap();
        (root, project, [b, n])
    }

    fn export_cooked(root: &Path, project: &Path) -> Shipped {
        let manifest = manifest::load(project).unwrap();
        let archive = root.join("libgame.a");
        std::fs::write(&archive, "archive").unwrap();
        let substitutions = Substitutions {
            name: "probe",
            bundle_id: "dev.ludion.probe",
            quality: "",
            flat_clouds: true,
            gradient_sky: true,
        };
        write_ios_export(
            &root.join("out"),
            project,
            &manifest,
            &substitutions,
            &archive,
            &[],
        )
        .unwrap()
    }

    #[test]
    fn the_referenced_ios_maps_ship_beside_the_pngs() {
        let (root, project, [b, n]) = cooked_project("cooked", "");
        let shipped = export_cooked(&root, &project);
        let store = root.join("out/content/.ludion/cooked/ios");
        assert_eq!(std::fs::read(store.join(&b)).unwrap(), b"ktx2 b");
        assert_eq!(std::fs::read(store.join(&n)).unwrap(), b"ktx2 n");
        assert!(!store.join("stale.ktx2").exists());
        assert!(!root.join("out/content/.ludion/cooked/desktop").exists());
        assert_eq!(std::fs::read_dir(&store).unwrap().count(), 2);
        let textures = root.join("out/content/assets/derived/kit/textures");
        assert!(textures.join("b.png").is_file() && textures.join("n.png").is_file());
        assert_eq!(
            (shipped.maps, shipped.uncooked, shipped.unscanned),
            (2, 0, 0)
        );
        assert_eq!(shipped.bytes, 12);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_map_without_a_store_entry_is_counted_and_the_export_goes_on() {
        let (root, project, [b, n]) = cooked_project("uncooked", "");
        std::fs::remove_file(project.join(".ludion/cooked/ios").join(&b)).unwrap();
        let shipped = export_cooked(&root, &project);
        let store = root.join("out/content/.ludion/cooked/ios");
        assert!(!store.join(&b).exists());
        assert!(store.join(&n).is_file());
        assert_eq!(
            (shipped.maps, shipped.uncooked, shipped.unscanned),
            (1, 1, 0)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_cook_root_outside_the_scene_directory_ships_its_tree_and_cooked_maps() {
        let (root, project, [b, n]) = cooked_project("roots", "");
        std::fs::write(
            project.join("ludion.toml"),
            "name = \"probe\"
default_scene = \"scenes/main.yaml\"

[cook]
roots = [\"assets/derived\"]
",
        )
        .unwrap();
        let shipped = export_cooked(&root, &project);
        let store = root.join("out/content/.ludion/cooked/ios");
        assert!(store.join(&b).is_file() && store.join(&n).is_file());
        assert!(!store.join("stale.ktx2").exists());
        let textures = root.join("out/content/assets/derived/kit/textures");
        assert!(textures.join("b.png").is_file() && textures.join("n.png").is_file());
        assert!(
            root.join("out/content/assets/derived/kit/model.mesh.yaml")
                .is_file()
        );
        assert_eq!(
            (shipped.maps, shipped.uncooked, shipped.unscanned),
            (2, 0, 0)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cook_textures_false_ships_no_store() {
        let (root, project, _) = cooked_project("nocook", "\n[cook]\ntextures = false\n");
        let shipped = export_cooked(&root, &project);
        assert!(!root.join("out/content/.ludion").exists());
        assert_eq!(shipped.maps, 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_import_trees_are_copied_under_the_sync_lock() {
        let root = std::env::temp_dir().join(format!("ludion-export-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("project");
        let derived = project.join("assets/derived/kit");
        std::fs::create_dir_all(&derived).unwrap();
        std::fs::create_dir_all(project.join("scenes")).unwrap();
        std::fs::write(project.join("scenes/main.yaml"), "entities: []\n").unwrap();
        std::fs::write(derived.join("model.prefab.yaml"), "kind: prefab\n").unwrap();
        std::fs::write(
            project.join("ludion.toml"),
            "name = \"probe\"\ndefault_scene = \"scenes/main.yaml\"\n\n[[import]]\nfrom = \"art/*/export/*.gltf\"\nto = \"assets/derived\"\n",
        )
        .unwrap();
        let manifest = manifest::load(&project).unwrap();
        let archive = root.join("libgame.a");
        std::fs::write(&archive, "archive").unwrap();
        let out = root.join("out");
        let shipped = out.join("content/assets/derived/kit/model.prefab.yaml");
        let substitutions = Substitutions {
            name: "probe",
            bundle_id: "dev.ludion.probe",
            quality: "",
            flat_clouds: true,
            gradient_sky: true,
        };

        let held = crate::sync::lock_imports(&project, &manifest.imports).unwrap();
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let result =
                    write_ios_export(&out, &project, &manifest, &substitutions, &archive, &[]);
                done.send(result.is_ok()).unwrap();
            });
            assert!(
                finished
                    .recv_timeout(std::time::Duration::from_secs(1))
                    .is_err(),
                "the export finished while a sync held the lock"
            );
            assert!(!out.exists(), "the export wrote under a held lock");
            drop(held);
            assert!(
                finished
                    .recv_timeout(std::time::Duration::from_secs(60))
                    .expect("the export finishes once the lock is released")
            );
        });
        assert!(shipped.is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn no_placeholder_survives_substitution() {
        for template in TEMPLATES {
            for text in [template.rel_path, template.body] {
                let out = Substitutions {
                    name: "vigil",
                    bundle_id: "dev.ludion.vigil",
                    quality: "medium",
                    flat_clouds: false,
                    gradient_sky: false,
                }
                .apply(text);
                assert!(!out.contains("{{"), "{}: {out}", template.rel_path);
            }
        }
    }

    const LIST: &str = r#"{"devices": {
        "com.apple.CoreSimulator.SimRuntime.iOS-17-5": [
            {"udid": "A", "name": "iPad Pro", "state": "Shutdown", "isAvailable": true},
            {"udid": "B", "name": "iPhone 15", "state": "Shutdown", "isAvailable": true}],
        "com.apple.CoreSimulator.SimRuntime.iOS-18-0": [
            {"udid": "C", "name": "iPad Air", "state": "Shutdown", "isAvailable": true},
            {"udid": "D", "name": "iPhone 16", "state": "Shutdown", "isAvailable": true}],
        "com.apple.CoreSimulator.SimRuntime.iOS-9-3": [
            {"udid": "E", "name": "iPhone 6", "state": "Shutdown", "isAvailable": true}],
        "com.apple.CoreSimulator.SimRuntime.watchOS-11-0": [
            {"udid": "W", "name": "iPhone-paired Watch", "state": "Shutdown", "isAvailable": true}]
    }}"#;

    #[test]
    fn the_newest_ios_runtimes_first_iphone_is_picked() {
        let picked = pick_simulator(LIST).expect("a simulator");
        assert_eq!(
            (picked.udid.as_str(), picked.booted),
            ("D", false),
            "iOS 18 beats 17.5 and 9.3 by version, an iPhone beats an iPad, watchOS is ignored"
        );
    }

    #[test]
    fn a_booted_simulator_wins_over_a_newer_iphone() {
        let list = LIST.replace(
            r#""udid": "A", "name": "iPad Pro", "state": "Shutdown""#,
            r#""udid": "A", "name": "iPad Pro", "state": "Booted""#,
        );
        let picked = pick_simulator(&list).expect("a simulator");
        assert_eq!((picked.udid.as_str(), picked.booted), ("A", true));
    }

    #[test]
    fn no_simulator_is_none() {
        assert_eq!(pick_simulator(r#"{"devices": {}}"#), None);
        assert_eq!(pick_simulator("not json"), None);
        let ipads = r#"{"devices": {"com.apple.CoreSimulator.SimRuntime.iOS-18-0": [
            {"udid": "C", "name": "iPad Air", "state": "Shutdown"}]}}"#;
        assert_eq!(pick_simulator(ipads), None);
        let unavailable = r#"{"devices": {"com.apple.CoreSimulator.SimRuntime.iOS-18-0": [
            {"udid": "D", "name": "iPhone 16", "state": "Shutdown", "isAvailable": false}]}}"#;
        assert_eq!(pick_simulator(unavailable), None);
    }

    #[test]
    fn the_archive_is_the_last_artifact_with_one() {
        let stdout = concat!(
            "{\"reason\":\"compiler-artifact\",\"filenames\":[\"/t/libdep.rlib\"]}\n",
            "{\"reason\":\"compiler-artifact\",\"filenames\":[\"/t/libdep.a\"]}\n",
            "{\"reason\":\"compiler-artifact\",\"filenames\":[\"/t/libgame.a\"]}\n",
            "{\"reason\":\"build-finished\",\"success\":true}\n",
        );
        assert_eq!(
            archive_from_messages(stdout),
            Some(PathBuf::from("/t/libgame.a"))
        );
    }
}
