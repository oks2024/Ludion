//! A host keeps running when what it prints has nowhere to go. Each case re-runs this test binary as
//! a headless game host, drops the read end of one of its pipes, and requires a clean stop. No GPU:
//! the host only ticks.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use ludion::LaunchRoots;
use ludion::embed::{Embedded, StartOptions};
use ludion::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const CHILD_DIR: &str = "LUDION_STDERR_CLOSED_DIR";
const CHILD_STREAM: &str = "LUDION_STDERR_CLOSED_STREAM";
const TICKS_WANTED: u64 = 60;
const BOUND: Duration = Duration::from_secs(60);
const SCENE: &str = "format: 1\nseed: 7\nentities: []\n";

#[derive(Serialize, Deserialize, JsonSchema, Default, Clone, Debug)]
#[serde(default)]
struct SaveState {
    saves: u32,
}

/// Where the child's system reports the ticks it has run.
static TICKS: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

fn save_often(world: &mut World, ctx: &SystemCtx) {
    let frame = ctx.frame.as_u64();
    if frame.is_multiple_of(5)
        && let Some(profile) = world.resource_mut::<Profile<SaveState>>()
    {
        profile.get_mut().saves += 1;
        profile.save();
    }
    if let Some(ticks) = TICKS.get() {
        let _ = std::fs::write(ticks, frame.to_string());
    }
}

/// The child: hosts until the parent asks it to stop or the host ends on its own, then exits with
/// the host's verdict.
#[test]
#[ignore = "the child process of the tests below"]
fn child_host() {
    let (Some(dir), Ok(stream)) = (std::env::var_os(CHILD_DIR), std::env::var(CHILD_STREAM)) else {
        return;
    };
    let dir = PathBuf::from(dir);
    wait_for(|| dir.join("closed").exists());
    TICKS.set(dir.join("ticks")).expect("set once");

    let builder = Engine::builder()
        .profile::<SaveState>()
        .system("save_often", save_often)
        .default_scene("main.yaml");
    let roots = LaunchRoots {
        content: dir.clone(),
        save: dir.clone(),
    };
    let mut options = StartOptions::default();
    if stream == "stdout" {
        // A restore that fails and a bound listener: the two that print to stdout while starting.
        options.restore = Some(dir.join("no-such-snapshot.json"));
        #[cfg(feature = "wire")]
        {
            options.listen = Some("127.0.0.1:0".to_string());
        }
    }
    let host = Embedded::start(builder, roots, None, options).expect("the host starts");
    let ended = host.ended();
    wait_for(|| {
        dir.join("stop").exists()
            || matches!(
                ended.try_recv(),
                Err(crossbeam_channel::TryRecvError::Disconnected)
            )
    });
    let code = host.stop();
    // Exits here so the test harness writes nothing more to the closed stream.
    let success = format!("{code:?}") == format!("{:?}", std::process::ExitCode::SUCCESS);
    std::process::exit(i32::from(!success));
}

#[test]
fn a_closed_stderr_does_not_stop_the_game() {
    assert_survives_a_closed("stderr");
}

#[test]
fn a_closed_stdout_does_not_stop_the_game() {
    assert_survives_a_closed("stdout");
}

// The bound on waiting for another process is a wall-clock one; no sim code reads it.
#[allow(clippy::disallowed_methods)]
fn wait_for(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + BOUND;
    while !done() {
        assert!(Instant::now() < deadline, "timed out after {BOUND:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Kills the child if the test ends while it still runs.
struct Reaped(Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn ticks(dir: &Path) -> u64 {
    std::fs::read_to_string(dir.join("ticks"))
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(0)
}

fn assert_survives_a_closed(stream: &str) {
    let dir = std::env::temp_dir().join(format!(
        "ludion-stderr-closed-test-{}-{stream}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.yaml"), SCENE).unwrap();
    // A file where the save folder belongs: every save fails, and says so.
    std::fs::write(dir.join("save"), "not a folder").unwrap();

    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "child_host",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_DIR, &dir)
        .env(CHILD_STREAM, stream)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match stream {
        "stderr" => command.stderr(Stdio::piped()),
        _ => command.stdout(Stdio::piped()),
    };
    let mut child = Reaped(command.spawn().unwrap());
    drop(child.0.stderr.take());
    // libtest writes to stdout before the test body runs, so that pipe closes only once it has.
    let stdout = child.0.stdout.take().map(|mut pipe| {
        let mut seen = Vec::new();
        let mut byte = [0];
        while !seen.ends_with(b"child_host ... ") {
            if std::io::Read::read(&mut pipe, &mut byte).unwrap() == 0 {
                break;
            }
            seen.push(byte[0]);
        }
        pipe
    });
    drop(stdout);
    std::fs::write(dir.join("closed"), "").unwrap();

    let mut status: Option<ExitStatus> = None;
    wait_for(|| {
        status = child.0.try_wait().unwrap();
        status.is_some() || ticks(&dir) >= TICKS_WANTED
    });
    if status.is_none() {
        std::fs::write(dir.join("stop"), "").unwrap();
        wait_for(|| {
            status = child.0.try_wait().unwrap();
            status.is_some()
        });
    }
    let status = status.expect("the child exited");
    assert_eq!(
        status.code(),
        Some(0),
        "with {stream} closed the host exited {status} after {} ticks",
        ticks(&dir)
    );
    let _ = std::fs::remove_dir_all(&dir);
}
