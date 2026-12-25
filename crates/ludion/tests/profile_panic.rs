//! `--profile` of a game whose system panics fails with `L4007` instead of timing a stopped world.
//! Each case re-runs this test binary as a headless host running that argv mode. No GPU: the child
//! asks wgpu for a backend that offers no adapter.

#![cfg(feature = "wire")]

use std::path::Path;
use std::process::{Command, Output, Stdio};

use ludion::LaunchRoots;
use ludion::embed::{Embedded, StartOptions};
use ludion::prelude::*;
use ludion_core::require_gpu::FORBID_GPU_ENV;

const CHILD_DIR: &str = "LUDION_PROFILE_PANIC_DIR";
const CHILD_FRAME: &str = "LUDION_PROFILE_PANIC_FRAME";
const SCENE: &str = "format: 1\nseed: 7\nentities: []\n";
/// The profile measures 8 frames after 2 of warm-up.
const FRAMES: &str = "8";

/// The frame whose tick the child's system panics on.
static DOOM: std::sync::OnceLock<u64> = std::sync::OnceLock::new();

fn doomed(_world: &mut World, ctx: &SystemCtx) {
    assert!(Some(&ctx.frame.as_u64()) != DOOM.get(), "doomed");
}

/// The child: runs `--profile` in place of hosting and exits with its verdict.
#[test]
#[ignore = "the child process of the tests below"]
fn child_host() {
    let (Some(dir), Ok(frame)) = (std::env::var_os(CHILD_DIR), std::env::var(CHILD_FRAME)) else {
        return;
    };
    DOOM.set(frame.parse().expect("a frame number"))
        .expect("set once");
    let dir = std::path::PathBuf::from(dir);
    let builder = Engine::builder()
        .system("doomed", doomed)
        .default_scene("main.yaml");
    let roots = LaunchRoots {
        content: dir.clone(),
        save: dir,
    };
    let options = StartOptions {
        argv: Some(
            [
                "game",
                "--profile",
                FRAMES,
                "--profile-check",
                "budget.toml",
            ]
            .map(String::from)
            .to_vec(),
        ),
        ..StartOptions::default()
    };
    let host = Embedded::start(builder, roots, None, options).expect("the host starts");
    let ended = host.ended();
    let _ = ended.recv();
    let success = format!("{:?}", host.stop()) == format!("{:?}", std::process::ExitCode::SUCCESS);
    // Exits here so the test harness writes nothing after the mode's own output.
    std::process::exit(i32::from(!success));
}

fn profile_panicking_on(dir: &Path, frame: u64) -> Output {
    Command::new(std::env::current_exe().unwrap())
        .args([
            "child_host",
            "--exact",
            "--ignored",
            "--nocapture",
            "--quiet",
            "--test-threads=1",
        ])
        .env(CHILD_DIR, dir)
        .env(CHILD_FRAME, frame.to_string())
        .env("WGPU_BACKEND", "noop")
        // Safe: noop offers no adapter, so the child still cannot reach a GPU.
        .env_remove(FORBID_GPU_ENV)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn assert_fails_with_the_panic(case: &str, frame: u64) {
    let dir = std::env::temp_dir().join(format!(
        "ludion-profile-panic-test-{}-{case}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.yaml"), SCENE).unwrap();
    std::fs::write(dir.join("budget.toml"), "frame_total_ms = 100000.0\n").unwrap();

    let output = profile_panicking_on(&dir, frame);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    // What libtest prints before the body of the one test it runs.
    let written = stdout
        .strip_prefix("\nrunning 1 test\n")
        .unwrap_or_else(|| panic!("the child ran no test: {stdout:?}"));

    assert_eq!(output.status.code(), Some(1), "stderr:\n{stderr}");
    assert_eq!(written, "", "stderr:\n{stderr}");
    assert_eq!(stderr.matches("error[L4007]").count(), 1, "{stderr}");
    assert!(!stderr.contains("within budget"), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_panic_in_the_warmup_fails_the_profile() {
    assert_fails_with_the_panic("warmup", 1);
}

#[test]
fn a_panic_in_the_measured_window_fails_the_profile() {
    assert_fails_with_the_panic("measured", 5);
}
