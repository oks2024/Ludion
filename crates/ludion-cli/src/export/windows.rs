//! `ludion export --target windows`: a release player, built from a generated Cargo project, beside
//! the game's content.
//!
//! Everything Windows-specific lives in the player template's text (`templates/windows/`), which this
//! crate embeds and never compiles.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use ludion_assets::cooked::CookTarget;
use ludion_core::codes::code::{
    EXPORT_FLAGS_INVALID, EXPORT_TOOLCHAIN_UNAVAILABLE, MANIFEST_INVALID,
};
use ludion_core::diagnostics::Diagnostic;
use ludion_core::paths;
use ludion_engine::manifest::{self, Manifest};
use serde_json::Value;

use self::pe::{imported_dlls, is_openmp, is_vc_runtime};
use self::rustflags::{Flags, player_flags};
use super::icon::load_icon;
use super::zip::{bundle_files, write_zip};
use super::{
    Failure, MARKER, Shipped, bake_bundle_probes, canonical_project, check_boot_scene,
    check_content, create_parent, executable_from_messages, export_failed, output_io, resolve_out,
    shipped_line, write_export, write_file,
};

mod pe;
mod rustflags;

const CARGO_TEMPLATE: &str = include_str!("../../templates/windows/Cargo.toml.tpl");
const MAIN_TEMPLATE: &str = include_str!("../../templates/windows/main.rs");
const BUILD_SCRIPT: &str = include_str!("../../templates/windows/build.rs");

pub(super) fn export(out: &Path, project: &Path, zip: bool) -> Result<(), Failure> {
    let canonical = canonical_project(project)?;
    // Cargo, the game binary and diagnostics get the path without the `\\?\` prefix canonicalizing
    // adds; `resolve_out` compares canonical paths.
    let project = plain(&canonical);
    let manifest = manifest::load(&project)?;
    check_name(&manifest.name)?;
    let icon = manifest
        .windows
        .as_ref()
        .and_then(|windows| windows.icon.as_deref())
        .map(|icon| load_icon(&project, icon))
        .transpose()?;
    let out = plain(&resolve_out(out, &canonical)?);
    let zip_path = zip.then(|| zip_target(&out)).transpose()?;
    let host = host_check(&project)?;
    let flags = player_flags(
        &|name| std::env::var(name).ok(),
        &project,
        cargo_home(&project).as_deref(),
        &host,
    )?;
    let cook = crate::cook::CookRequest {
        enabled: true,
        extra_targets: vec![CookTarget::Desktop],
    };
    crate::sync::ensure_fresh(&project, &cook).map_err(Failure::Diagnostics)?;
    check_boot_scene(&project)?;
    check_content(&project, &manifest)?;

    let game = game_crate(&project)?;
    if let Some(wire) = game.wire {
        eprintln!("{}", wire_note(wire, &project.join("Cargo.toml")));
    }
    let built = build_player(&project, &manifest.name, &game, icon.as_deref(), &flags)?;

    let exe = format!("{}.exe", manifest.name);
    let shipped = ship_player(&out, &project, &manifest, &exe, &built)?;
    let probes = bake_bundle_probes(&project, &manifest, &out.join("content"), "full")?;

    let bytes = std::fs::metadata(out.join(&exe))
        .map_err(|err| output_io(format!("could not read the exported `{exe}`: {err}")))?
        .len();
    println!("{}", shipped_line(&shipped, &probes, CookTarget::Desktop));
    println!(
        "exported `{}` for windows to {} ({exe}, {:.1} MB)",
        manifest.name,
        out.display(),
        bytes as f64 / 1e6
    );
    if let Some(zip_path) = zip_path {
        let files = bundle_files(&out, &exe)?;
        let bytes = write_zip(&out, &manifest.name, &files, &zip_path)?;
        println!(
            "zipped to {} ({:.1} MB)",
            zip_path.display(),
            bytes as f64 / 1e6
        );
    }
    Ok(())
}

/// Writes the export around the built player, refusing one that needs the Visual C++ runtime
/// before `out` is touched.
fn ship_player(
    out: &Path,
    project: &Path,
    manifest: &Manifest,
    exe: &String,
    built: &Path,
) -> Result<Shipped, Failure> {
    if let Some(warning) = check_runtime(built)? {
        eprintln!("{warning}");
    }
    let write_owned = |out: &Path| {
        let dst = out.join(exe);
        create_parent(&dst)?;
        ludion_core::atomic::copy_atomic(built, &dst)
            .map(|_| ())
            .map_err(|err| output_io(format!("could not copy `{}`: {err}", built.display())))
    };
    write_export(
        out,
        project,
        manifest,
        std::slice::from_ref(exe),
        write_owned,
        CookTarget::Desktop,
        &[],
    )
}

/// Refuses a player that imports a DLL of the Visual C++ runtime, which Windows does not include.
/// OpenMP has no static library, so an import of it alone is only a warning, returned to print.
fn check_runtime(exe: &Path) -> Result<Option<String>, Diagnostic> {
    let unread = |why: String| {
        export_failed(
            format!(
                "could not check the built player `{}` for the Visual C++ runtime: {why}",
                exe.display()
            ),
            "rerun the export; an antivirus may still have held the file",
        )
    };
    let image = std::fs::read(exe).map_err(|err| unread(err.to_string()))?;
    let imports = imported_dlls(&image).map_err(|why| unread(why.to_string()))?;
    let openmp: Vec<&str> = imports
        .iter()
        .filter(|name| is_openmp(name))
        .map(String::as_str)
        .collect();
    if !imports.iter().any(|name| is_vc_runtime(name)) {
        return Ok((!openmp.is_empty()).then(|| {
            format!(
                "note: the player imports `{}` (OpenMP), so a PC needs the Visual C++ runtime \
                 to start it; building the dependency without OpenMP avoids this",
                openmp.join("`, `")
            )
        }));
    }
    let runtime: Vec<&str> = imports
        .iter()
        .filter(|name| is_vc_runtime(name) || is_openmp(name))
        .map(String::as_str)
        .collect();
    let mut help = vec![
        "the export links the C runtime statically, so a dependency of the game brings its own \
         build of it (a prebuilt library): replace it, or build it against the static runtime; a \
         `target-feature=-crt-static` under `[target.'cfg(...)']` in the cargo config does this too",
    ];
    if !openmp.is_empty() {
        help.push(
            "`VCOMP140` is OpenMP, which has no static library: build the dependency that uses it \
             without OpenMP",
        );
    }
    Err(export_failed(
        format!(
            "the built player imports `{}`, part of the Visual C++ runtime, which a PC may not have",
            runtime.join("`, `")
        ),
        &help.join("; "),
    ))
}

/// Where cargo keeps its own config.
fn cargo_home(project: &Path) -> Option<PathBuf> {
    match std::env::var_os("CARGO_HOME") {
        // Cargo reads a relative one from where it runs.
        Some(home) if !home.is_empty() => Some(project.join(home)),
        _ => std::env::home_dir().map(|home| home.join(".cargo")),
    }
}

/// Refuses a manifest name Win32 reads as a device. `manifest::load` already limits the name to
/// ASCII letters, digits, `_` and `-`.
fn check_name(name: &str) -> Result<(), Diagnostic> {
    if !paths::is_reserved_device(name) {
        return Ok(());
    }
    Err(Diagnostic::new(
        MANIFEST_INVALID,
        format!(
            "`name`: `{name}` is a reserved Windows device name; the exe and the save folder cannot \
             use it"
        ),
    )
    .with_help("rename the game in ludion.toml"))
}

/// `<out>.zip`. An existing one is replaced only when `out` is a previous export, so this runs
/// before the export writes its own marker.
fn zip_target(out: &Path) -> Result<PathBuf, Diagnostic> {
    let mut zip = out.as_os_str().to_owned();
    zip.push(".zip");
    let zip = PathBuf::from(zip);
    if zip.exists() && !out.join(MARKER).exists() {
        return Err(Diagnostic::new(
            EXPORT_FLAGS_INVALID,
            format!(
                "`--zip` would replace `{}`, and `{}` is not a previous export",
                zip.display(),
                out.display()
            ),
        )
        .with_help("move or delete `<out>.zip`, or pick another `--out`"));
    }
    Ok(zip)
}

/// `path` without the verbatim prefix of a drive path (`\\?\C:\…`); any other path unchanged.
fn plain(path: &Path) -> PathBuf {
    path.to_str()
        .and_then(|text| text.strip_prefix(r"\\?\"))
        .filter(|rest| rest.as_bytes().get(1) == Some(&b':'))
        .map_or_else(|| path.to_path_buf(), PathBuf::from)
}

/// The host's triple, refusing a toolchain that does not link Windows MSVC binaries.
fn host_check(project: &Path) -> Result<String, Diagnostic> {
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let output = Command::new(&rustc)
        .arg("-vV")
        .current_dir(project)
        .stderr(Stdio::inherit())
        .output()
        .map_err(|err| {
            Diagnostic::new(
                EXPORT_TOOLCHAIN_UNAVAILABLE,
                format!("could not run `{} -vV`: {err}", rustc.to_string_lossy()),
            )
            .with_help("check that `rustc` is on PATH (`rustc --version`)")
        })?;
    check_host(&String::from_utf8_lossy(&output.stdout))
}

fn check_host(version: &str) -> Result<String, Diagnostic> {
    let host = version
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .map(str::trim);
    if let Some(host) = host.filter(|host| host.ends_with("-pc-windows-msvc")) {
        return Ok(host.to_string());
    }
    Err(Diagnostic::new(
        EXPORT_TOOLCHAIN_UNAVAILABLE,
        format!(
            "a Windows export builds on a Windows host (the MSVC linker); this toolchain's host is \
             `{}`",
            host.unwrap_or("unknown")
        ),
    )
    .with_help("run the export on Windows with the `x86_64-pc-windows-msvc` Rust toolchain"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wire {
    DefaultFeatures,
    Listed,
}

fn wire_note(wire: Wire, manifest: &Path) -> String {
    let how = match wire {
        Wire::DefaultFeatures => "keeps its default features",
        Wire::Listed => "lists `wire` in its features",
    };
    format!(
        "note: the `ludion` dependency in `{}` {how}, which enables `wire`, so the exported \
         player listens on loopback 127.0.0.1:9411 as `launch` documents; a scaffold's dependency \
         (`default-features = false`) ships with no listener",
        manifest.display()
    )
}

/// What the generated player needs to know about the game's crate.
#[derive(Debug)]
struct GameCrate {
    package: String,
    /// The player's own `ludion` dependency, as a TOML value.
    ludion_dep: String,
    /// How the game's `ludion` dependency enables `wire`, which unification passes to the player.
    wire: Option<Wire>,
    target_directory: PathBuf,
    workspace_root: PathBuf,
}

fn game_crate(project: &Path) -> Result<GameCrate, Diagnostic> {
    const HELP: &str = "cargo printed its own errors above; fix the game's manifest and rerun";
    let manifest_path = project.join("Cargo.toml");
    let output = Command::new(cargo())
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .arg("--manifest-path")
        .arg(&manifest_path)
        .current_dir(project)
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
            format!("`cargo metadata` failed ({})", output.status),
            HELP,
        ));
    }
    let metadata = serde_json::from_slice(&output.stdout).map_err(|err| {
        export_failed(
            format!("`cargo metadata` printed no readable JSON: {err}"),
            HELP,
        )
    })?;
    game_from_metadata(&metadata, &manifest_path)
}

/// Reads the package whose manifest is `manifest_path` out of `cargo metadata`'s JSON, which lists
/// every member of a workspace.
fn game_from_metadata(metadata: &Value, manifest_path: &Path) -> Result<GameCrate, Diagnostic> {
    const DEP_HELP: &str = "the game must depend on `ludion` by path or version";
    let same = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let wanted = same(manifest_path);
    let package = metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|package| {
            package["manifest_path"]
                .as_str()
                .is_some_and(|path| same(Path::new(path)) == wanted)
        })
        .ok_or_else(|| {
            export_failed(
                format!("`{}` declares no package", manifest_path.display()),
                "`--project` must be the game's own crate, not a virtual workspace",
            )
        })?;
    let dependency = package["dependencies"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|dep| dep["name"] == "ludion" && dep["kind"].is_null())
        .ok_or_else(|| export_failed("the game has no `ludion` dependency", DEP_HELP))?;

    let source = if let Some(path) = dependency["path"].as_str() {
        format!("path = {}", toml_string(path))
    } else {
        let from_registry = dependency["source"]
            .as_str()
            .is_some_and(|source| source.starts_with("registry+"));
        match dependency["req"].as_str().filter(|_| from_registry) {
            Some(req) => format!("version = {}", toml_string(req)),
            None => {
                return Err(export_failed(
                    format!(
                        "the game's `ludion` dependency comes from `{}`, which the player cannot \
                         name",
                        dependency["source"].as_str().unwrap_or("an unknown source")
                    ),
                    DEP_HELP,
                ));
            }
        }
    };
    let lists_wire = dependency["features"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|feature| feature == "wire");

    let field = |value: &Value, name: &str| {
        value.as_str().map(str::to_string).ok_or_else(|| {
            export_failed(
                format!("`cargo metadata` reported no `{name}`"),
                "update the Rust toolchain",
            )
        })
    };
    Ok(GameCrate {
        package: field(&package["name"], "name")?,
        ludion_dep: format!("{{ {source}, default-features = false, features = [\"window\"] }}"),
        wire: if lists_wire {
            Some(Wire::Listed)
        } else {
            (dependency["uses_default_features"] == true).then_some(Wire::DefaultFeatures)
        },
        target_directory: field(&metadata["target_directory"], "target_directory")?.into(),
        workspace_root: field(&metadata["workspace_root"], "workspace_root")?.into(),
    })
}

fn toml_string(text: &str) -> String {
    toml::Value::String(text.to_string()).to_string()
}

fn cargo() -> std::ffi::OsString {
    std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into())
}

/// The lockfile that pins the game's resolved versions: its own, else its workspace's (a member has
/// none of its own).
fn game_lockfile(project: &Path, workspace_root: &Path) -> Option<PathBuf> {
    [project, workspace_root]
        .into_iter()
        .map(|dir| dir.join("Cargo.lock"))
        .find(|lock| lock.is_file())
}

/// Writes the player project's `Cargo.toml`, `main.rs` and `build.rs`, the icon's `icon.res` (or
/// removes an earlier one), and the game's lockfile when it has one.
fn write_player(
    dir: &Path,
    project: &Path,
    name: &str,
    game: &GameCrate,
    icon: Option<&[u8]>,
) -> Result<(), Diagnostic> {
    let game_path = project.to_str().ok_or_else(|| {
        export_failed(
            format!("`{}` is not valid UTF-8", project.display()),
            "move the project to a path Cargo's manifest can name",
        )
    })?;
    // The package first: the later values are paths and specs, which are not substituted again.
    let manifest = CARGO_TEMPLATE
        .replace("{{package}}", &game.package)
        .replace("{{game_path}}", &toml_string(game_path))
        .replace("{{ludion_dep}}", &game.ludion_dep);
    write_file(&dir.join("Cargo.toml"), &manifest)?;
    write_file(
        &dir.join("main.rs"),
        &MAIN_TEMPLATE.replace("{{name}}", &format!("{name:?}")),
    )?;
    write_file(&dir.join("build.rs"), BUILD_SCRIPT)?;
    let res = dir.join("icon.res");
    match icon {
        Some(bytes) => ludion_core::atomic::write_atomic(&res, bytes)
            .map_err(|err| output_io(format!("could not write `{}`: {err}", res.display())))?,
        None => match std::fs::remove_file(&res) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                return Err(output_io(format!(
                    "could not remove `{}`: {err}",
                    res.display()
                )));
            }
            _ => {}
        },
    }
    if let Some(lock) = game_lockfile(project, &game.workspace_root) {
        ludion_core::atomic::copy_atomic(&lock, &dir.join("Cargo.lock"))
            .map_err(|err| output_io(format!("could not copy `{}`: {err}", lock.display())))?;
    }
    Ok(())
}

/// Builds the player in release into the game's target directory and returns its executable.
fn build_player(
    project: &Path,
    name: &str,
    game: &GameCrate,
    icon: Option<&[u8]>,
    flags: &[Flags],
) -> Result<PathBuf, Diagnostic> {
    const HELP: &str = "the game's library must export `pub fn game() -> EngineBuilder` \
                        (`ludion new` writes it); cargo's errors are above";
    let dir = game
        .target_directory
        .join("ludion-export")
        .join(format!("{name}-windows"));
    std::fs::create_dir_all(&dir)
        .map_err(|err| output_io(format!("could not create `{}`: {err}", dir.display())))?;
    write_player(&dir, project, name, game, icon)?;

    let output = Command::new(cargo())
        .args(["build", "--release", "--manifest-path"])
        .arg(dir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&game.target_directory)
        .arg("--message-format=json-render-diagnostics")
        .current_dir(project)
        .envs(flags.iter().map(|flags| (&flags.var, &flags.value)))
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
            format!("the player build failed ({})", output.status),
            HELP,
        ));
    }
    executable_from_messages(&String::from_utf8_lossy(&output.stdout))
        .ok_or_else(|| export_failed("cargo reported no executable for the player", HELP))
}

#[cfg(test)]
mod tests {
    use ludion_core::codes::code::EXPORT_FAILED;
    use serde_json::json;

    use super::pe::tests::image;
    use super::*;

    fn dependency(extra: Value) -> Value {
        let mut dep = json!({
            "name": "ludion", "kind": null, "req": "^0.1.0", "source": null,
            "features": [], "uses_default_features": false,
        });
        for (key, value) in extra.as_object().unwrap() {
            dep[key] = value.clone();
        }
        dep
    }

    fn metadata(packages: &[(&str, &str, Value)]) -> Value {
        let packages: Vec<Value> = packages
            .iter()
            .map(|(name, manifest, dep)| {
                json!({ "name": name, "manifest_path": manifest, "dependencies": [dep] })
            })
            .collect();
        json!({ "packages": packages, "target_directory": "/ws/target", "workspace_root": "/ws" })
    }

    fn read(dep: Value) -> Result<GameCrate, Diagnostic> {
        let metadata = metadata(&[("demo", "/ws/demo/Cargo.toml", dep)]);
        game_from_metadata(&metadata, Path::new("/ws/demo/Cargo.toml"))
    }

    fn parsed_ludion(game: &GameCrate) -> toml::Table {
        toml::from_str(&format!("ludion = {}", game.ludion_dep)).unwrap()
    }

    #[test]
    fn a_path_dependency_stays_a_path_with_its_backslashes() {
        let path = r"D:\engine\crates\ludion";
        let game = read(dependency(json!({ "path": path }))).unwrap();
        let spec = parsed_ludion(&game);
        assert_eq!(spec["ludion"]["path"].as_str(), Some(path));
        assert_eq!(spec["ludion"]["default-features"].as_bool(), Some(false));
        assert_eq!(spec["ludion"]["features"][0].as_str(), Some("window"));
    }

    #[test]
    fn a_registry_dependency_stays_a_version() {
        let source = "registry+https://github.com/rust-lang/crates.io-index";
        let game = read(dependency(json!({ "source": source }))).unwrap();
        let spec = parsed_ludion(&game);
        assert_eq!(spec["ludion"]["version"].as_str(), Some("^0.1.0"));
        assert!(spec["ludion"].get("path").is_none());
    }

    #[test]
    fn a_git_or_missing_dependency_is_refused() {
        let git = dependency(json!({ "source": "git+https://example.com/ludion", "req": "*" }));
        let other = dependency(json!({ "name": "serde" }));
        let dev_only = dependency(json!({ "kind": "dev", "path": "/e/ludion" }));
        for dep in [git, other, dev_only] {
            let err = read(dep).unwrap_err();
            assert_eq!(err.code, EXPORT_FAILED);
            assert!(err.help.unwrap().contains("by path or version"));
        }
    }

    #[test]
    fn wire_is_noted_when_the_defaults_or_the_feature_keep_it() {
        let wire = |extra: Value| {
            let mut extra = extra;
            extra["path"] = json!("/e/ludion");
            read(dependency(extra)).unwrap().wire
        };
        assert_eq!(wire(json!({})), None);
        assert_eq!(wire(json!({ "features": ["window"] })), None);
        assert_eq!(
            wire(json!({ "uses_default_features": true })),
            Some(Wire::DefaultFeatures)
        );
        assert_eq!(wire(json!({ "features": ["wire"] })), Some(Wire::Listed));
        let note = wire_note(Wire::Listed, Path::new("/g/Cargo.toml"));
        assert!(
            note.contains("/g/Cargo.toml") && note.contains("127.0.0.1:9411"),
            "{note}"
        );
    }

    #[test]
    fn the_member_whose_manifest_is_the_projects_is_picked() {
        let metadata = metadata(&[
            (
                "first",
                "/ws/first/Cargo.toml",
                dependency(json!({ "path": "/e/first" })),
            ),
            (
                "second",
                "/ws/second/Cargo.toml",
                dependency(json!({ "path": "/e/second" })),
            ),
        ]);
        let game = game_from_metadata(&metadata, Path::new("/ws/second/Cargo.toml")).unwrap();
        assert_eq!(game.package, "second");
        assert!(game.ludion_dep.contains("/e/second"), "{}", game.ludion_dep);
        assert_eq!(game.workspace_root, Path::new("/ws"));
        assert_eq!(game.target_directory, Path::new("/ws/target"));
        let err = game_from_metadata(&metadata, Path::new("/ws/Cargo.toml")).unwrap_err();
        assert_eq!(err.code, EXPORT_FAILED);
    }

    #[test]
    fn a_member_without_a_lockfile_uses_its_workspaces() {
        let root =
            std::env::temp_dir().join(format!("ludion-export-lockfile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let member = root.join("member");
        std::fs::create_dir_all(&member).unwrap();
        assert_eq!(game_lockfile(&member, &root), None);
        std::fs::write(root.join("Cargo.lock"), "workspace").unwrap();
        assert_eq!(game_lockfile(&member, &root), Some(root.join("Cargo.lock")));
        std::fs::write(member.join("Cargo.lock"), "own").unwrap();
        assert_eq!(
            game_lockfile(&member, &root),
            Some(member.join("Cargo.lock"))
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_player_project_has_no_placeholder_left() {
        let root =
            std::env::temp_dir().join(format!("ludion-export-player-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let game = read(dependency(json!({ "path": r"D:\engine\ludion" }))).unwrap();
        std::fs::write(root.join("icon.res"), "an earlier export's").unwrap();
        write_player(&root, Path::new(r"D:\games\demo"), "2048", &game, None).unwrap();
        assert!(!root.join("icon.res").exists(), "a stale icon.res stayed");
        assert!(root.join("build.rs").is_file());
        let demo = Path::new(r"D:\games\demo");
        write_player(&root, demo, "2048", &game, Some(b"res")).unwrap();
        assert_eq!(std::fs::read(root.join("icon.res")).unwrap(), b"res");
        let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
        let main = std::fs::read_to_string(root.join("main.rs")).unwrap();
        assert!(!manifest.contains("{{") && !main.contains("{{name}}"));
        assert!(!manifest.contains("2048"), "{manifest}");
        let manifest: toml::Table = toml::from_str(&manifest).unwrap();
        assert_eq!(manifest["package"]["name"].as_str(), Some("ludion-player"));
        assert_eq!(manifest["bin"][0]["name"].as_str(), Some("ludion-player"));
        assert_eq!(
            manifest["dependencies"]["game"]["path"].as_str(),
            Some(r"D:\games\demo")
        );
        assert!(main.contains(r#".join("2048")"#), "{main}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn only_a_windows_msvc_host_passes() {
        let version = |host: &str| format!("rustc 1.94.0\nbinary: rustc\nhost: {host}\n");
        assert!(check_host(&version("x86_64-pc-windows-msvc")).is_ok());
        assert!(check_host(&version("aarch64-pc-windows-msvc")).is_ok());
        for host in ["x86_64-pc-windows-gnu", "aarch64-apple-darwin"] {
            let err = check_host(&version(host)).unwrap_err();
            assert_eq!(err.code, EXPORT_TOOLCHAIN_UNAVAILABLE);
            assert!(err.message.contains(host), "{}", err.message);
        }
        assert!(check_host("").is_err());
    }

    #[test]
    fn a_player_that_needs_the_runtime_is_refused_and_out_stays_as_it_was() {
        let root =
            std::env::temp_dir().join(format!("ludion-export-runtime-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("project");
        std::fs::create_dir_all(project.join("scenes")).unwrap();
        std::fs::write(project.join("scenes/main.yaml"), "entities: []\n").unwrap();
        std::fs::write(
            project.join("ludion.toml"),
            "name = \"probe\"\ndefault_scene = \"scenes/main.yaml\"\n",
        )
        .unwrap();
        let manifest = manifest::load(&project).unwrap();
        let exe = "probe.exe".to_string();
        let built = root.join("built.exe");
        let out = root.join("out");
        let ship = || ship_player(&out, &project, &manifest, &exe, &built);
        let refused = |needle: &str| {
            let Err(Failure::Diagnostic(err)) = ship() else {
                panic!("shipped a player that must be refused");
            };
            assert_eq!(err.code, EXPORT_FAILED);
            assert!(err.message.contains(needle), "{}", err.message);
        };

        for name in [
            "VCRUNTIME140.dll",
            "vcruntime140_1.dll",
            "MSVCP140.dll",
            "CONCRT140.dll",
        ] {
            std::fs::write(&built, image(true, &["KERNEL32.dll", name], &[])).unwrap();
            refused(name);
            std::fs::write(&built, image(true, &["KERNEL32.dll"], &[name])).unwrap();
            refused(name);
        }
        assert!(!out.exists(), "a refusal created --out");

        // OpenMP beside the runtime changes nothing; alone, the player ships.
        std::fs::write(
            &built,
            image(true, &["vcomp140.dll", "VCRUNTIME140.dll"], &[]),
        )
        .unwrap();
        refused("VCRUNTIME140.dll");
        assert!(!out.exists(), "a refusal created --out");
        std::fs::write(&built, image(true, &["KERNEL32.dll", "vcomp140.DLL"], &[])).unwrap();
        ship().unwrap();
        assert_eq!(
            std::fs::read(out.join(&exe)).unwrap(),
            std::fs::read(&built).unwrap()
        );

        std::fs::write(&built, image(true, &["KERNEL32.dll"], &[])).unwrap();
        ship().unwrap();
        // A hand edit of the earlier export survives a refusal too.
        std::fs::write(out.join("content/ludion.toml"), "edited").unwrap();
        let before = tree(&out);
        std::fs::write(&built, image(true, &["msvcp140.DLL"], &[])).unwrap();
        refused("msvcp140.DLL");
        std::fs::write(&built, b"MZ, then nothing a reader can follow").unwrap();
        refused("built.exe");
        std::fs::remove_file(&built).unwrap();
        refused("built.exe");
        assert_eq!(tree(&out), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_refusal_and_the_warning_say_what_to_do_about_each_library() {
        let check = |names: &[&str]| {
            let root = std::env::temp_dir().join(format!(
                "ludion-export-help-{}-{}",
                names.join("-"),
                std::process::id()
            ));
            std::fs::create_dir_all(&root).unwrap();
            let exe = root.join("built.exe");
            std::fs::write(&exe, image(true, names, &[])).unwrap();
            let checked = check_runtime(&exe);
            let _ = std::fs::remove_dir_all(&root);
            checked
        };
        let openmp = check(&["VCOMP140.dll"]).unwrap().expect("a warning");
        for part in ["VCOMP140.dll", "Visual C++ runtime", "without OpenMP"] {
            assert!(openmp.contains(part), "no `{part}`: {openmp}");
        }
        assert_eq!(check(&["KERNEL32.dll"]).unwrap(), None);
        let help = |names: &[&str]| check(names).unwrap_err().help.unwrap();
        let crt = help(&["CONCRT140.dll"]);
        assert!(crt.contains("static runtime"), "{crt}");
        assert!(!crt.contains("OpenMP"), "{crt}");
        let both = help(&["vcomp140.dll", "MSVCP140.dll"]);
        assert!(
            both.contains("without OpenMP") && both.contains("static runtime"),
            "{both}"
        );
    }

    /// Every file under `dir` with its bytes.
    fn tree(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut files = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files.extend(tree(&path));
            } else {
                files.push((path.clone(), std::fs::read(path).unwrap()));
            }
        }
        files.sort();
        files
    }

    #[test]
    fn only_a_verbatim_drive_prefix_is_stripped() {
        assert_eq!(plain(Path::new(r"\\?\D:\a\b")), PathBuf::from(r"D:\a\b"));
        for kept in [r"\\?\UNC\server\share", r"D:\a", "/home/a"] {
            assert_eq!(plain(Path::new(kept)), PathBuf::from(kept));
        }
    }
}
