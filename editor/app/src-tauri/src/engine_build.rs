//! Builds a program of the engine workspace and says where it is, so that the program can then be
//! started from any folder.
//!
//! Cargo takes its settings (`.cargo`, `rust-toolchain.toml`) from the folder it runs in, and a
//! game project may come from a stranger. So the build runs in the engine checkout, and nothing but
//! the built program runs in the project.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::Serialize;

use crate::children::{BUILD_ALLOWANCE, HostChildren, RunOutput};
use crate::stage::AppStages;

/// `cargo build` for one binary of the engine workspace, with rustc's rendered diagnostics left on
/// stderr and the built artifacts reported as JSON on stdout.
pub fn build_argv(repo_root: &Path, package: &str, bin: &str) -> Vec<String> {
    vec![
        "build".to_string(),
        "-q".to_string(),
        "--message-format=json-render-diagnostics".to_string(),
        "--manifest-path".to_string(),
        repo_root.join("Cargo.toml").to_string_lossy().into_owned(),
        "-p".to_string(),
        package.to_string(),
        "--bin".to_string(),
        bin.to_string(),
    ]
}

/// [`build_argv`] as a command run in the checkout.
pub fn build_command(repo_root: &Path, package: &str, bin: &str) -> Command {
    let mut command = Command::new("cargo");
    command
        .args(build_argv(repo_root, package, bin))
        .current_dir(repo_root);
    command
}

/// The bin executable a single cargo message declares, or `None` if it is not a `compiler-artifact`
/// for a `bin` target that produced an `executable`. A build's reader folds it over every message
/// and keeps the last hit.
pub fn artifact_executable(value: &serde_json::Value) -> Option<PathBuf> {
    if value.get("reason").and_then(serde_json::Value::as_str) != Some("compiler-artifact") {
        return None;
    }
    let is_bin = value
        .get("target")
        .and_then(|t| t.get("kind"))
        .and_then(serde_json::Value::as_array)
        .is_some_and(|kinds| kinds.iter().any(|k| k.as_str() == Some("bin")));
    if !is_bin {
        return None;
    }
    value
        .get("executable")
        .and_then(serde_json::Value::as_str)
        .map(PathBuf::from)
}

/// The program a finished build reported, or `None` if the build did not succeed.
pub fn built_program(output: &RunOutput) -> Option<PathBuf> {
    if output.code != Some(0) {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .filter_map(|message| artifact_executable(&message))
        .next_back()
}

/// The engine programs a terminal runs.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineTools {
    pub mcp_path: String,
    /// The folder holding the programs: the terminal gets it first on its PATH.
    pub bin_dir: String,
    /// The compiler's text when `ludion-mcp` did not build: `mcp_path` is then an earlier one.
    pub mcp_error: Option<String>,
    /// The compiler's text when `ludion` did not build.
    pub ludion_error: Option<String>,
    /// Whether a `ludion`, from this build or an earlier one, is in `bin_dir`.
    pub ludion_present: bool,
}

/// One build under [`BUILD_ALLOWANCE`]: the program, or the text saying why there is none.
fn build_one(children: &HostChildren, command: Command, bin: &str) -> Result<PathBuf, String> {
    let output = children.run(command, BUILD_ALLOWANCE).map_err(|e| {
        format!("could not run `cargo build` for `{bin}`: {e}. Check that cargo is on PATH.")
    })?;
    built_program(&output).ok_or_else(|| {
        let mut text = String::from_utf8_lossy(&output.stderr).into_owned();
        if output.timed_out {
            text.push_str(&format!(
                "\nthe editor stopped building `{bin}` after {} s.",
                BUILD_ALLOWANCE.as_secs()
            ));
        } else if output.cancelled {
            text.push_str(&format!("\nthe editor stopped building `{bin}`."));
        } else if output.code == Some(0) {
            text.push_str(&format!("\nthe build reported no `{bin}` program."));
        }
        text
    })
}

/// Where a build of the checkout leaves its programs, as cargo says it: a failed build reports no
/// path. `None` if cargo cannot say.
fn programs_dir(children: &HostChildren, repo_root: &Path) -> Option<PathBuf> {
    let mut command = Command::new("cargo");
    command
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(repo_root.join("Cargo.toml"))
        .current_dir(repo_root);
    let output = children.run(command, Duration::from_secs(120)).ok()?;
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let target = metadata.get("target_directory")?.as_str()?;
    // The builds here are dev builds.
    Some(Path::new(target).join("debug"))
}

/// `ludion-mcp` and `ludion`, both built. One that fails to build is served by an earlier build of
/// it where there is one: on Windows a running program is held open, and an agent is most needed
/// when the engine does not compile. `Err` only when there is no `ludion-mcp` at all.
fn engine_tools_with(
    children: &HostChildren,
    command: impl Fn(&str, &str) -> Command,
    earlier_dir: impl FnOnce() -> Option<PathBuf>,
) -> Result<EngineTools, String> {
    let file = |bin: &str| format!("{bin}{}", std::env::consts::EXE_SUFFIX);
    let mcp = build_one(children, command("ludion-mcp", "ludion-mcp"), "ludion-mcp");
    let ludion = build_one(children, command("ludion-cli", "ludion"), "ludion");
    let (mcp, mcp_error) = match mcp {
        Ok(path) => (path, None),
        Err(text) => {
            let earlier = earlier_dir()
                .map(|dir| dir.join(file("ludion-mcp")))
                .filter(|path| path.is_file());
            match earlier {
                Some(path) => (path, Some(text)),
                None => {
                    return Err(match ludion {
                        Err(other) if other != text => format!("{text}\n{other}"),
                        _ => text,
                    });
                }
            }
        }
    };
    let bin_dir = mcp
        .parent()
        .ok_or_else(|| format!("`{}` has no folder", mcp.display()))?;
    Ok(EngineTools {
        bin_dir: bin_dir.to_string_lossy().into_owned(),
        ludion_present: bin_dir.join(file("ludion")).is_file(),
        mcp_path: mcp.to_string_lossy().into_owned(),
        mcp_error,
        ludion_error: ludion.err(),
    })
}

/// Build the programs a terminal runs. `Err` carries the compiler's text.
#[tauri::command(async)]
pub fn engine_tools(state: tauri::State<'_, AppStages>) -> Result<EngineTools, String> {
    engine_tools_with(
        &state.children,
        |package, bin| build_command(&state.repo_root, package, bin),
        || programs_dir(&state.children, &state.repo_root),
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::children::tests::child_of;

    /// A build that reports `LUDION_BUILD_PROGRAM`, or fails when that is empty.
    #[test]
    fn reporting_child() {
        if let Ok(program) = std::env::var("LUDION_BUILD_PROGRAM") {
            if program.is_empty() {
                eprintln!("rustc: it does not compile");
                std::process::exit(101);
            }
            let message = serde_json::json!({
                "reason": "compiler-artifact",
                "target": { "kind": ["bin"] },
                "executable": program,
            });
            println!("\n{message}");
        }
    }

    pub(crate) fn reporting(program: &str) -> Command {
        let mut command = child_of(
            "engine_build::tests::reporting_child",
            "LUDION_BUILD_UNUSED",
        );
        command.env("LUDION_BUILD_PROGRAM", program);
        command
    }

    #[test]
    fn the_build_names_one_binary_of_the_checkout() {
        let argv = build_argv(Path::new("repo"), "ludion-cli", "ludion");
        assert_eq!(argv[0], "build");
        assert!(argv.ends_with(&["-p", "ludion-cli", "--bin", "ludion"].map(String::from)));
    }

    /// Builds where each program named in `failing` does not compile.
    fn failing<'a>(dir: &'a Path, failing: &'a [&str]) -> impl Fn(&str, &str) -> Command + 'a {
        move |_, bin| {
            if failing.contains(&bin) {
                reporting("")
            } else {
                reporting(dir.join(bin).to_str().unwrap())
            }
        }
    }

    /// A scratch folder holding an earlier build of each of `bins`.
    fn earlier(tag: &str, bins: &[&str]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ludion-tools-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for bin in bins {
            let file = format!("{bin}{}", std::env::consts::EXE_SUFFIX);
            std::fs::write(dir.join(file), "").unwrap();
        }
        dir
    }

    #[test]
    fn a_failed_ludion_build_still_gives_the_mcp_server() {
        let dir = earlier("ludion", &[]);
        let tools = engine_tools_with(&HostChildren::default(), failing(&dir, &["ludion"]), || {
            unreachable!("ludion-mcp built")
        })
        .unwrap();
        assert_eq!(tools.bin_dir, dir.to_str().unwrap());
        assert!(tools.mcp_error.is_none());
        assert!(!tools.ludion_present);
        assert!(tools.ludion_error.unwrap().contains("does not compile"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_mcp_build_uses_the_earlier_one() {
        let dir = earlier("mcp", &["ludion-mcp"]);
        let tools = engine_tools_with(
            &HostChildren::default(),
            failing(&dir, &["ludion-mcp"]),
            || Some(dir.clone()),
        )
        .unwrap();
        let file = format!("ludion-mcp{}", std::env::consts::EXE_SUFFIX);
        assert_eq!(tools.mcp_path, dir.join(file).to_str().unwrap());
        assert!(tools.mcp_error.unwrap().contains("does not compile"));
        assert!(tools.ludion_error.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_mcp_build_with_no_earlier_one_is_the_compilers_text() {
        let dir = earlier("none", &[]);
        let err = engine_tools_with(
            &HostChildren::default(),
            failing(&dir, &["ludion-mcp"]),
            || Some(dir.clone()),
        )
        .unwrap_err();
        assert!(err.contains("does not compile"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn when_both_builds_fail_both_are_reported() {
        let dir = earlier("both", &["ludion-mcp", "ludion"]);
        let tools = engine_tools_with(
            &HostChildren::default(),
            failing(&dir, &["ludion-mcp", "ludion"]),
            || Some(dir.clone()),
        )
        .unwrap();
        assert!(tools.mcp_error.is_some() && tools.ludion_error.is_some());
        assert!(tools.ludion_present);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cargo_says_where_the_earlier_programs_are() {
        let base = earlier("metadata", &[]);
        fake_engine(&base);
        let dir = programs_dir(&HostChildren::default(), &base).unwrap();
        assert!(dir.ends_with(Path::new("target").join("debug")) || dir.ends_with("debug"));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The smallest tree that builds like the engine: a `ludion` program that reports where it
    /// runs and with what.
    pub(crate) fn fake_engine(dir: &Path) {
        let write = |rel: &str, text: &str| {
            let path = dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "Cargo.toml",
            "[workspace]\nmembers = [\"ludion-cli\"]\nresolver = \"3\"\n",
        );
        write(
            "ludion-cli/Cargo.toml",
            "[package]\nname = \"ludion-cli\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n\
             [[bin]]\nname = \"ludion\"\npath = \"main.rs\"\n",
        );
        write(
            "ludion-cli/main.rs",
            r#"fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    println!("args={}", args.join(" "));
    println!("cwd={}", std::env::current_dir().unwrap().display());
}
"#,
        );
    }
}
