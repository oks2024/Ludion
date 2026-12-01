//! The real `ludion export --target windows`: a scaffold exported, then its player launched from
//! another directory. `#[ignore]`d (a release engine build, minutes) and it opens a window:
//! `node scripts/check.mjs --full` runs it.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Duration;

/// The engine workspace root (`.../crates/ludion-cli` -> hop up two).
fn engine_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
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
    let out = base.join("out");
    let export = Command::new(ludion)
        .args(["export", "--target", "windows", "--out"])
        .arg(&out)
        .current_dir(base.join("smoke_export"))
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

    let exe = out.join("smoke_export.exe");
    assert!(exe.is_file());
    assert!(out.join("content/ludion.toml").is_file());
    assert!(out.join("content/scenes/main.yaml").is_file());
    let marker = fs::read_to_string(out.join(".ludion-export")).expect("read the marker");
    assert!(
        marker.lines().any(|line| line == "smoke_export.exe"),
        "{marker}"
    );

    let elsewhere = base.join("elsewhere");
    let appdata = base.join("appdata");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::create_dir_all(&appdata).unwrap();
    let log = appdata.join("smoke_export/player.log");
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
