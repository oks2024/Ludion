//! The real `ludion export --target windows`: a scaffold exported, then its player launched from
//! another directory. `#[ignore]`d (a release engine build, minutes) and it opens a window:
//! `node scripts/check.mjs --full` runs it.

mod common;
#[path = "../src/export/windows/pe.rs"]
mod pe;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Duration;

/// The exported game's manifest name: digit-led, which Cargo refuses as a package name.
const NAME: &str = "2048_export";

/// The engine workspace root (`.../crates/ludion-cli` -> hop up two).
fn engine_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn u16_at(bytes: &[u8], at: usize) -> usize {
    usize::from(u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap()))
}

fn u32_at(bytes: &[u8], at: usize) -> usize {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
}

/// The payload of an `.ico` file's first image.
fn first_image(ico: &[u8]) -> &[u8] {
    let (size, offset) = (u32_at(ico, 6 + 8), u32_at(ico, 6 + 12));
    &ico[offset..offset + size]
}

/// The entry names in a zip's central directory.
fn zip_names(zip: &[u8]) -> Vec<String> {
    let end = zip.len() - 22;
    assert_eq!(u32_at(zip, end), 0x0605_4b50, "no end of central directory");
    let mut at = u32_at(zip, end + 16);
    (0..u16_at(zip, end + 10))
        .map(|_| {
            assert_eq!(u32_at(zip, at), 0x0201_4b50, "a broken central record");
            let (name, extra, comment) = (
                u16_at(zip, at + 28),
                u16_at(zip, at + 30),
                u16_at(zip, at + 32),
            );
            let text = String::from_utf8(zip[at + 46..at + 46 + name].to_vec()).unwrap();
            at += 46 + name + extra + comment;
            text
        })
        .collect()
}

/// The launched player, killed when the test ends however it ends.
struct Player(Child);

impl Player {
    fn launch(exe: &Path, cwd: &Path, appdata: &Path) -> Self {
        Self(
            Command::new(exe)
                .current_dir(cwd)
                .env("LOCALAPPDATA", appdata)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("launch the exported player"),
        )
    }

    /// The exit status, if the player ends within about `seconds` (a poll count: the crate's clippy
    /// denylist bans `Instant::now`).
    fn exit_within(&mut self, seconds: u32) -> Option<ExitStatus> {
        for _ in 0..seconds * 10 {
            if let Some(status) = self.0.try_wait().expect("poll the player") {
                return Some(status);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        None
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "builds the engine in release and opens a window"]
fn needs_gpu_windows_export_launches_from_another_directory() {
    let (base, _lock) = common::stable_scratch("export_windows");
    let ludion = env!("CARGO_BIN_EXE_ludion");
    let status = Command::new(ludion)
        .args(["new", "smoke_export"])
        .current_dir(&base)
        .status()
        .expect("run `ludion new`");
    assert!(status.success(), "`ludion new smoke_export` failed");

    // As `new`'s scaffold test: an inherited override wins, else the engine's own target dir, so
    // the nested builds reuse its artifacts.
    let target_dir = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| engine_root().join("target"));
    let game = base.join("smoke_export");
    let icon = fs::read(engine_root().join("editor/app/src-tauri/icons/icon.ico"))
        .expect("read the editor's icon");
    fs::write(game.join("icon.ico"), &icon).unwrap();
    let mut manifest = fs::read_to_string(game.join("ludion.toml")).unwrap();
    let scaffold_name = "name = \"smoke_export\"";
    assert!(manifest.contains(scaffold_name), "{manifest}");
    manifest = manifest.replace(scaffold_name, &format!("name = \"{NAME}\""));
    manifest.push_str("\n[windows]\nicon = \"icon.ico\"\n");
    fs::write(game.join("ludion.toml"), manifest).unwrap();

    let out = base.join("out");
    let export = Command::new(ludion)
        .args(["export", "--target", "windows", "--zip", "--out"])
        .arg(&out)
        .current_dir(&game)
        .env("CARGO_TARGET_DIR", &target_dir)
        .output()
        .expect("run `ludion export`");
    let stderr = String::from_utf8_lossy(&export.stderr);
    if stderr.contains("L0022") {
        eprintln!("SKIPPED needs_gpu_windows_export_launches_from_another_directory:\n{stderr}");
        return;
    }
    assert!(
        export.status.success(),
        "the export failed\n--- stdout ---\n{}\n--- stderr ---\n{stderr}",
        String::from_utf8_lossy(&export.stdout),
    );
    println!("{}", String::from_utf8_lossy(&export.stdout));

    let exe_name = format!("{NAME}.exe");
    let exe = out.join(&exe_name);
    assert!(exe.is_file());
    assert!(out.join("content/ludion.toml").is_file());
    assert!(out.join("content/scenes/main.yaml").is_file());
    let marker = fs::read_to_string(out.join(".ludion-export")).expect("read the marker");
    assert!(marker.lines().any(|line| line == exe_name), "{marker}");

    let bytes = fs::read(&exe).expect("read the player");
    let image = first_image(&icon);
    assert!(
        bytes.windows(image.len()).any(|window| window == image),
        "the icon's first image is not in the player"
    );
    let imports = pe::imported_dlls(&bytes).expect("read the player's imports");
    assert!(
        !imports.is_empty()
            && !imports
                .iter()
                .any(|name| pe::is_vc_runtime(name) || pe::is_openmp(name)),
        "{imports:?}"
    );
    println!("imports: {imports:?}");
    let zip = fs::read(base.join("out.zip")).expect("read the zip");
    let names = zip_names(&zip);
    for name in [
        format!("{NAME}/{exe_name}"),
        format!("{NAME}/content/ludion.toml"),
    ] {
        assert!(names.contains(&name), "{names:?}");
    }
    println!(
        "exe {} bytes, zip {} bytes, {} zip entries",
        bytes.len(),
        zip.len(),
        names.len()
    );

    let elsewhere = base.join("elsewhere");
    let appdata = base.join("appdata");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::create_dir_all(&appdata).unwrap();
    let log = appdata.join(NAME).join("player.log");
    {
        let mut player = Player::launch(&exe, &elsewhere, &appdata);
        let exited = player.exit_within(8);
        assert!(
            exited.is_none(),
            "the player ended early ({exited:?}): {}",
            fs::read_to_string(&log).unwrap_or_default()
        );
    }
    assert!(log.is_file(), "the player wrote no {}", log.display());

    fs::rename(out.join("content"), base.join("content-aside")).expect("move the content aside");
    let mut player = Player::launch(&exe, &elsewhere, &appdata);
    let status = player
        .exit_within(30)
        .expect("a player without content ends");
    assert!(!status.success(), "a player without content must fail");
    let text = fs::read_to_string(&log).expect("read the player log");
    assert!(
        !text.trim().is_empty(),
        "the diagnostic never reached the log"
    );
    println!("player.log without content:\n{text}");
}
