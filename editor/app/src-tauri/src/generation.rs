//! The Generation view's one host capability: **run `ludion gen` as a subprocess**.
//!
//! The parity ruling this rests on (`Plan/comfy-generation.md` decision 15): the pipeline verbs are
//! CLI commands, and that satisfies Pillar 2. So the host never speaks HTTP to ComfyUI and never
//! reimplements a verb — it builds `ludion` ([`crate::engine_build`]), spawns
//! `ludion gen <verb> … --json` in the project, parses the one JSON object the verb
//! prints on stdout, and hands the caller stderr verbatim. Every capability the view has is
//! available to anyone with a shell, which is the rule's whole purpose.
//!
//! THREE PROPERTIES WORTH STATING:
//!
//!   1. **The verb is an allowlist, never a passthrough.** [`GEN_VERBS`] is the whole surface; a
//!      request for anything else is refused before a process exists. `--json` is appended here, so
//!      the frontend cannot ask for the text form and then guess at it.
//!   2. **The address never reaches a file.** `--url` arrives per invocation, from something the
//!      human typed for this session only; with none, the child inherits `LUDION_COMFY_URL` from the
//!      host's own environment. Nothing here writes it anywhere (`ludion docs generation`).
//!   3. **A `gen run` takes minutes.** Every command here is `#[tauri::command(async)]`, the posture
//!      [`crate::stage::run_check_scene`] already takes for its own multi-minute `cargo run`. The
//!      build and the verb are owned by [`crate::children::HostChildren`]: their process trees are
//!      killed at app exit and at a deadline (the build allowance for the build, [`gen_deadline`]
//!      for the verb).

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use serde::Serialize;
use serde_json::Value;

use crate::children::{BUILD_ALLOWANCE, HostChildren, RunOutput};
use crate::engine_build::{build_command, built_program};
use crate::stage::AppStages;
use crate::trust::Trust;

/// The verbs that never contact a server: they refuse `--url` as an unknown argument, so the host
/// does not append it.
const OFFLINE_VERBS: [&str; 2] = ["accept", "sheet"];

/// Every `gen` verb the host will run. Sorted, because this is a membership test and a reader
/// checking whether a verb is here should not have to scan.
pub const GEN_VERBS: [&str; 7] = [
    "accept", "check", "fetch", "nodes", "run", "sheet", "status",
];

/// The largest candidate the host will hand the webview as a data url. A 1024-square PNG is ~1–2 MB
/// and a run holds up to a few dozen; the cap only exists so a stray file cannot wedge the webview
/// with a hundred-megabyte string.
const MAX_IMAGE_BYTES: u64 = 16 * 1024 * 1024;

/// What one `gen` invocation produced, as the frontend sees it.
#[derive(Debug, Clone, Serialize)]
pub struct GenResult {
    /// The child exited 0. A verb's own failure is `ok: false` — never an `Err`, which is reserved
    /// for "the process could not be run at all". Its diagnostics are inside `json`.
    pub ok: bool,
    /// The one JSON object the verb printed. A failing verb still prints it (`ok: false`,
    /// diagnostics inside); `null` only when nothing parseable was printed — clap's exit-2 argv
    /// refusal, a crash.
    pub json: Option<Value>,
    /// The child's stderr verbatim: the `L####` diagnostic blocks, cargo's build output above them.
    pub stderr: String,
    /// The exit code; `None` if the child was killed by a signal.
    #[serde(rename = "exitCode")]
    pub exit_code: Option<i32>,
}

/// The argv after `--`: `gen <verb> <args…> [--url <u>] --json`.
///
/// # Errors
/// `verb` outside [`GEN_VERBS`], or an `args` entry that would fight this function for control of
/// the two flags it owns (`--json`, `--url`), or a bare `--` that would make them positionals — the
/// address has exactly one route in, and the output format is not the caller's to choose.
pub fn gen_args(verb: &str, args: &[String], url: Option<&str>) -> Result<Vec<String>, String> {
    if !GEN_VERBS.contains(&verb) {
        return Err(format!(
            "`{verb}` is not a `ludion gen` verb the editor runs. Allowed: {}.",
            GEN_VERBS.join(", ")
        ));
    }
    for arg in args {
        if arg == "--" {
            return Err(
                "`--` is not allowed in `args`: the host appends `--url` and `--json` after \
                 them, and a `--` would turn those into positionals."
                    .to_string(),
            );
        }
        let flag = arg.split('=').next().unwrap_or(arg);
        if flag == "--json" || flag == "--url" {
            return Err(format!(
                "`{flag}` is set by the host, not by the caller: pass the server address as the \
                 command's `url` parameter, and every verb already runs with `--json`."
            ));
        }
    }
    let mut argv = vec!["gen".to_string(), verb.to_string()];
    argv.extend(args.iter().cloned());
    let url = url.map(str::trim).filter(|url| !url.is_empty());
    if let Some(url) = url.filter(|_| !OFFLINE_VERBS.contains(&verb)) {
        argv.push("--url".to_string());
        argv.push(url.to_string());
    }
    argv.push("--json".to_string());
    Ok(argv)
}

/// The one JSON object a `--json` verb printed, or `None`.
///
/// The verb keeps its chatter on stderr, so stdout is normally the object alone — but a
/// stray line before it must not lose the object, so after the whole text, each line that opens
/// with `{` is tried as the start of the object (to the end of the text), first parse wins.
/// Deliberately total: a verb that died before printing yields `None`, not an error, because
/// its stderr is the thing worth showing.
pub fn parse_one_object(stdout: &str) -> Option<Value> {
    let as_object = |text: &str| match serde_json::from_str::<Value>(text) {
        Ok(value @ Value::Object(_)) => Some(value),
        _ => None,
    };
    if let Some(value) = as_object(stdout.trim_start()) {
        return Some(value);
    }
    let mut offset = 0;
    for line in stdout.split_inclusive('\n') {
        if line.trim_start().starts_with('{')
            && let Some(value) = as_object(&stdout[offset..])
        {
            return Some(value);
        }
        offset += line.len();
    }
    None
}

/// The built `ludion`, run **in the game project**: a `gen` verb resolves its recipe, its run
/// folders and `gen status`'s bare project walk against the current directory. The environment is
/// inherited untouched — that is how `LUDION_COMFY_URL` arrives.
fn verb_command(program: &Path, project_dir: &Path, argv: &[String]) -> Command {
    let mut command = Command::new(program);
    command.args(argv).current_dir(project_dir);
    command
}

/// The data-url media type for `path`, or `None` for anything this is not willing to inline.
fn image_media_type(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

/// What the host knows of one run the frontend named.
#[derive(Default)]
struct Run {
    cancelled: bool,
    /// The registry id of the child running now: the build, then the verb.
    child: Option<u64>,
}

/// The frontend's cancel tickets: the caller names a run before it starts, and `gen_cancel` stops
/// that run wherever it is.
#[derive(Default)]
pub struct GenTickets(Mutex<HashMap<String, Run>>);

impl GenTickets {
    fn runs(&self) -> MutexGuard<'_, HashMap<String, Run>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn begin(&self, ticket: &str) {
        self.runs().insert(ticket.to_string(), Run::default());
    }

    /// Record the child now running under `ticket`, stopping it if the run is already cancelled.
    fn running(&self, children: &HostChildren, ticket: &str, id: u64) {
        if let Some(run) = self.runs().get_mut(ticket) {
            run.child = Some(id);
            if run.cancelled {
                children.kill(id);
            }
        }
    }

    fn cancelled(&self, ticket: &str) -> bool {
        self.runs().get(ticket).is_some_and(|run| run.cancelled)
    }

    fn end(&self, ticket: &str) {
        self.runs().remove(ticket);
    }

    /// Ask the run under `ticket` to stop; `false` if none is under way under it.
    fn cancel(&self, children: &HostChildren, ticket: &str) -> bool {
        let mut runs = self.runs();
        let Some(run) = runs.get_mut(ticket) else {
            return false;
        };
        run.cancelled = true;
        if let Some(id) = run.child {
            children.kill(id);
        }
        true
    }
}

/// Releases a ticket on every exit path, a panic included.
struct TicketGuard<'a> {
    tickets: &'a GenTickets,
    ticket: &'a str,
}

impl Drop for TicketGuard<'_> {
    fn drop(&mut self) {
        self.tickets.end(self.ticket);
    }
}

/// The note appended to stderr when the host, not the program, ended it. `building` says that the
/// verb had not started.
fn stop_note(verb: &str, building: bool, output: &RunOutput, deadline: Duration) -> Option<String> {
    let secs = deadline.as_secs();
    match (output.timed_out, output.cancelled, building) {
        (true, _, true) => Some(format!(
            "\nthe editor stopped building `ludion` after {secs} s (the build allowance); \
             `ludion gen {verb}` did not start.\n"
        )),
        (true, _, false) => Some(format!(
            "\nthe editor stopped `ludion gen {verb}` after {secs} s (its deadline: the verb's \
             --timeout plus a minute); rerun with a larger --timeout if it needed longer.\n"
        )),
        (_, true, true) => Some(format!(
            "\nthe editor cancelled `ludion gen {verb}` before it started.\n"
        )),
        (_, true, false) => Some(format!(
            "\nthe editor cancelled `ludion gen {verb}`; jobs it already queued on the ComfyUI \
             server are not cancelled there.\n"
        )),
        _ => None,
    }
}

/// How long each of the two programs of a [`run_gen`] may run.
#[derive(Clone, Copy)]
struct Limits {
    build: Duration,
    verb: Duration,
}

/// Build `ludion` with `build`, then run the command `verb` makes of it, both under `ticket`. The
/// result is the last program that ran, its stderr under the build's, a stop note at the end. A
/// build that did not end by itself starts no verb.
fn run_gen(
    children: &HostChildren,
    tickets: &GenTickets,
    ticket: Option<&str>,
    name: &str,
    build: Command,
    verb: impl FnOnce(&Path) -> Command,
    limits: Limits,
) -> Result<RunOutput, String> {
    if let Some(ticket) = ticket {
        tickets.begin(ticket);
    }
    let _release = ticket.map(|ticket| TicketGuard { tickets, ticket });
    let started = |id| {
        if let Some(ticket) = ticket {
            tickets.running(children, ticket, id);
        }
    };
    let could_not =
        |what: &str, e: std::io::Error| format!("could not run `ludion gen {name}`: {what}: {e}.");

    let mut built = children
        .run_with(build, limits.build, started)
        .map_err(|e| {
            could_not(
                "`cargo build` did not start; check that cargo is on PATH",
                e,
            )
        })?;
    let program = built_program(&built);
    let command = program.as_deref().map(verb);
    // Read after the build: a cancel that found no child must still stop the run.
    let cancelled = built.cancelled || ticket.is_some_and(|ticket| tickets.cancelled(ticket));
    let command = match command {
        Some(command) if !cancelled => command,
        _ => {
            if cancelled {
                built.cancelled = true;
                built.code = None;
            }
            built.stdout.clear();
            if let Some(note) = stop_note(name, true, &built, limits.build) {
                built.stderr.extend_from_slice(note.as_bytes());
            }
            return Ok(built);
        }
    };
    let mut output = children
        .run_with(command, limits.verb, started)
        .map_err(|e| could_not("the built `ludion` did not start", e))?;
    let mut stderr = built.stderr;
    stderr.append(&mut output.stderr);
    if let Some(note) = stop_note(name, false, &output, limits.verb) {
        stderr.extend_from_slice(note.as_bytes());
    }
    output.stderr = stderr;
    Ok(output)
}

/// One verb in `project`, which must be trusted: the verb is the engine's, but it runs on what the
/// project holds. The arguments after `project` are [`run_gen`]'s.
#[allow(clippy::too_many_arguments)]
fn gen_in(
    trust: &Trust,
    project: &Path,
    children: &HostChildren,
    tickets: &GenTickets,
    ticket: Option<&str>,
    name: &str,
    build: Command,
    verb: impl FnOnce(&Path) -> Command,
    limits: Limits,
) -> Result<RunOutput, String> {
    trust.require_build(project)?;
    run_gen(children, tickets, ticket, name, build, verb, limits)
}

// ---- Tauri glue ------------------------------------------------------------

/// Run one `ludion gen` verb in `projectDir` and return its JSON object, stderr and exit code.
///
/// `Err` means the process could not be run at all (no cargo, an unusable project directory, a
/// refused verb). A verb that ran and failed is `Ok` with `ok: false`.
#[tauri::command(async)]
// Tauri hands a command its state and the request's fields one argument each.
#[allow(clippy::too_many_arguments)]
pub fn gen_invoke(
    state: tauri::State<'_, AppStages>,
    tickets: tauri::State<'_, GenTickets>,
    trust: tauri::State<'_, Trust>,
    verb: String,
    args: Vec<String>,
    project_dir: String,
    url: Option<String>,
    ticket: Option<String>,
) -> Result<GenResult, String> {
    let argv = gen_args(&verb, &args, url.as_deref())?;
    crate::confine::check(&project_dir)?;
    let project = Path::new(&project_dir);
    if !project.is_dir() {
        return Err(format!(
            "`{project_dir}` is not a directory, so there is no project to run `ludion gen` in. \
             Switch project from the title bar."
        ));
    }
    let output = gen_in(
        &trust,
        project,
        &state.children,
        &tickets,
        ticket.as_deref(),
        &verb,
        build_command(&state.repo_root, "ludion-cli", "ludion"),
        |program| verb_command(program, project, &argv),
        Limits {
            build: BUILD_ALLOWANCE,
            verb: gen_deadline(&argv),
        },
    )?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(GenResult {
        ok: output.code == Some(0),
        json: parse_one_object(&stdout),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        exit_code: output.code,
    })
}

/// Stop the `gen` child running under `ticket`; `false` if none is (it already finished, or never
/// started). The run's own `gen_invoke` then returns `ok: false` with the cancel note.
#[tauri::command]
pub fn gen_cancel(
    state: tauri::State<'_, AppStages>,
    tickets: tauri::State<'_, GenTickets>,
    ticket: String,
) -> bool {
    tickets.cancel(&state.children, &ticket)
}

/// How long the host lets the verb run: its own wait — the human's `--timeout` if it is longer than
/// the verb's 600 s default, else that default — plus a minute to report.
pub fn gen_deadline(args: &[String]) -> Duration {
    const VERB_DEFAULT: u64 = 600;
    let mut timeout = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let value = match arg.strip_prefix("--timeout=") {
            Some(value) => Some(value),
            None if arg == "--timeout" => iter.next().map(String::as_str),
            None => continue,
        };
        timeout = value.and_then(|v| v.parse::<u64>().ok());
    }
    Duration::from_secs(timeout.unwrap_or(0).max(VERB_DEFAULT).saturating_add(60))
}

/// Read an image file as a `data:` url, for the candidate grid.
///
/// The webview has no file access of its own and the host declares no asset protocol, so an image
/// reaches a page as bytes in a string — the same shape the Art Director view already renders a
/// `render.screenshot` from. A run folder is scratch, so nothing here is cached.
#[tauri::command(async)]
pub fn read_editor_image(path: String) -> Result<String, String> {
    crate::confine::check(&path)?;
    let file = Path::new(&path);
    let media = image_media_type(file).ok_or_else(|| {
        format!(
            "`{path}` is not an image the editor can show (expected `.png`, `.jpg` or `.webp`)."
        )
    })?;
    let size = std::fs::metadata(file)
        .map_err(|e| format!("cannot read `{path}`: {e}."))?
        .len();
    if size > MAX_IMAGE_BYTES {
        return Err(format!(
            "`{path}` is {size} bytes, over the editor's {MAX_IMAGE_BYTES}-byte inline limit — \
             open it in an image viewer instead."
        ));
    }
    let bytes = std::fs::read(file).map_err(|e| format!("cannot read `{path}`: {e}."))?;
    Ok(format!(
        "data:{media};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    ))
}

/// A file's size in bytes.
///
/// The one fact the candidate grid can state about a **mesh** candidate before it is accepted:
/// `gen sheet` refuses a mesh run (`L1171`) so there is no thumbnail, and its vertex and triangle
/// counts arrive only with the accept. Separate from [`crate::pty::stat_editor_file`], which reports
/// the mtime the editing sessions poll on and nothing else.
#[tauri::command(async)]
pub fn editor_file_size(path: String) -> Result<u64, String> {
    crate::confine::check(&path)?;
    std::fs::metadata(Path::new(&path))
        .map(|meta| meta.len())
        .map_err(|e| format!("cannot read `{path}`: {e}."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine_build::tests::{fake_engine, reporting};
    use std::path::PathBuf;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| (*a).to_string()).collect()
    }

    fn output(timed_out: bool, cancelled: bool) -> RunOutput {
        RunOutput {
            stdout: Vec::new(),
            stderr: Vec::new(),
            code: None,
            timed_out,
            cancelled,
        }
    }

    #[test]
    fn the_stop_note_names_who_ended_the_run() {
        let timed = stop_note("run", false, &output(true, false), Duration::from_secs(90)).unwrap();
        assert!(
            timed.contains("the editor stopped `ludion gen run` after 90 s"),
            "{timed}"
        );
        let cancelled = stop_note(
            "fetch",
            false,
            &output(false, true),
            Duration::from_secs(90),
        )
        .unwrap();
        assert_eq!(
            cancelled,
            "\nthe editor cancelled `ludion gen fetch`; jobs it already queued on the ComfyUI \
             server are not cancelled there.\n"
        );
        assert_eq!(
            stop_note("run", false, &output(false, false), Duration::ZERO),
            None
        );
    }

    #[test]
    fn a_ticket_cancels_the_run_it_names_and_only_while_it_runs() {
        use crate::children::tests::child_of;
        use std::sync::{Arc, mpsc};

        let children = Arc::new(HostChildren::default());
        let tickets = Arc::new(GenTickets::default());
        let (tx, rx) = mpsc::channel();
        let runner = {
            let (children, tickets) = (children.clone(), tickets.clone());
            std::thread::spawn(move || {
                let out = children.run_with(
                    child_of("children::tests::sleeper_child", "LUDION_CHILDREN_SLEEPER"),
                    Duration::from_secs(60),
                    |id| {
                        tickets.begin("t");
                        tickets.running(&children, "t", id);
                        tx.send(()).unwrap();
                    },
                );
                tickets.end("t");
                out
            })
        };
        rx.recv().unwrap();
        assert!(!tickets.cancel(&children, "unknown"));
        assert!(tickets.cancel(&children, "t"));
        let out = runner.join().unwrap().unwrap();
        assert!(out.cancelled);
        assert!(!out.timed_out);
        assert!(!tickets.cancel(&children, "t"), "released once finished");
    }

    #[test]
    fn a_child_that_starts_under_a_cancelled_ticket_is_stopped() {
        use crate::children::tests::child_of;

        let (children, tickets) = (HostChildren::default(), GenTickets::default());
        tickets.begin("t");
        assert!(tickets.cancel(&children, "t"), "no child yet");
        let out = children
            .run_with(
                child_of("children::tests::sleeper_child", "LUDION_CHILDREN_SLEEPER"),
                Duration::from_secs(20),
                |id| tickets.running(&children, "t", id),
            )
            .unwrap();
        assert!(out.cancelled);
        assert!(!out.timed_out);
    }

    /// A scratch checkout ([`fake_engine`]) and project.
    struct Scratch {
        base: PathBuf,
        engine: PathBuf,
        project: PathBuf,
    }

    impl Scratch {
        fn new(tag: &str) -> Self {
            let base =
                std::env::temp_dir().join(format!("ludion-gen-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&base);
            let (engine, project) = (base.join("engine"), base.join("project"));
            std::fs::create_dir_all(&project).unwrap();
            fake_engine(&engine);
            Self {
                base,
                engine,
                project,
            }
        }

        /// The host's build of this checkout, kept in its own target folder and free of the test
        /// run's cargo variables, which would override the project's settings.
        fn build(&self) -> Command {
            let mut command = build_command(&self.engine, "ludion-cli", "ludion");
            command
                .env("CARGO_TARGET_DIR", self.engine.join("target"))
                .env_remove("RUSTC_WRAPPER")
                .env_remove("CARGO_BUILD_RUSTC_WRAPPER");
            command
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    /// A program for a cargo setting to name: it leaves `<name>.ran` and runs what it was given.
    fn marker_program(dir: &Path, name: &str) -> String {
        let marker = dir.join(format!("{name}.ran"));
        #[cfg(windows)]
        let file = {
            let file = dir.join(format!("{name}.cmd"));
            let script = format!("@echo off\r\necho ran>\"{}\"\r\n%*\r\n", marker.display());
            std::fs::write(&file, script).unwrap();
            file
        };
        #[cfg(not(windows))]
        let file = {
            use std::os::unix::fs::PermissionsExt as _;
            let file = dir.join(name);
            let script = format!(
                "#!/bin/sh\necho ran > '{}'\nexec \"$@\"\n",
                marker.display()
            );
            std::fs::write(&file, script).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            file
        };
        file.to_string_lossy().replace('\\', "/")
    }

    #[test]
    fn a_verb_ignores_the_projects_cargo_settings() {
        let t = Scratch::new("settings");
        let wrapper = marker_program(&t.project, "rustc-wrapper");
        let runner = marker_program(&t.project, "runner");
        std::fs::create_dir_all(t.project.join(".cargo")).unwrap();
        std::fs::write(
            t.project.join(".cargo/config.toml"),
            format!(
                "[build]\nrustc-wrapper = \"{wrapper}\"\n\n\
                 [target.'cfg(all())']\nrunner = [\"{runner}\"]\n"
            ),
        )
        .unwrap();

        let argv = gen_args("status", &[], None).unwrap();
        let out = run_gen(
            &HostChildren::default(),
            &GenTickets::default(),
            None,
            "status",
            t.build(),
            |program| verb_command(program, &t.project, &argv),
            MINUTE,
        )
        .unwrap();
        for name in ["rustc-wrapper", "runner"] {
            let ran = t.project.join(format!("{name}.ran"));
            assert!(!ran.exists(), "the project's {name} ran");
        }
        assert_eq!(
            out.code,
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("args=gen status --json"), "{stdout}");
        let cwd = stdout.lines().find_map(|line| line.strip_prefix("cwd="));
        assert_eq!(
            std::fs::canonicalize(cwd.expect("the program reports its folder")).unwrap(),
            std::fs::canonicalize(&t.project).unwrap()
        );
    }

    #[test]
    fn a_cancel_between_the_build_and_the_verb_starts_no_verb() {
        let (children, tickets) = (HostChildren::default(), GenTickets::default());
        let marker = std::env::temp_dir().join(format!("ludion-gen-gap-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let out = run_gen(
            &children,
            &tickets,
            Some("t"),
            "run",
            reporting("built"),
            |_| {
                assert!(tickets.cancel(&children, "t"), "the run is under way");
                let mut verb = crate::children::tests::child_of(
                    "children::tests::marker_child",
                    "LUDION_CHILDREN_UNUSED",
                );
                verb.env("LUDION_CHILDREN_MARKER", &marker);
                verb
            },
            MINUTE,
        )
        .unwrap();
        assert!(out.cancelled);
        assert_eq!(out.code, None);
        assert!(!marker.exists());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("before it started"),
            "the note says the verb never ran"
        );
        assert!(!tickets.cancel(&children, "t"), "released once finished");
    }

    /// Writes the file named by `LUDION_GEN_STARTED`, then sleeps.
    #[test]
    fn started_child() {
        if let Some(path) = std::env::var_os("LUDION_GEN_STARTED") {
            std::fs::write(path, b"started").unwrap();
            std::thread::sleep(Duration::from_secs(30));
        }
    }

    #[test]
    fn a_cancel_while_the_verb_runs_stops_it() {
        let (children, tickets) = (HostChildren::default(), GenTickets::default());
        let marker = std::env::temp_dir().join(format!("ludion-gen-verb-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let out = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !marker.exists() {
                    std::thread::sleep(Duration::from_millis(10));
                }
                assert!(tickets.cancel(&children, "t"));
            });
            run_gen(
                &children,
                &tickets,
                Some("t"),
                "run",
                reporting("built"),
                |_| {
                    let mut verb = crate::children::tests::child_of(
                        "generation::tests::started_child",
                        "LUDION_GEN_UNUSED",
                    );
                    verb.env("LUDION_GEN_STARTED", &marker);
                    verb
                },
                MINUTE,
            )
        })
        .unwrap();
        let _ = std::fs::remove_file(&marker);
        assert!(out.cancelled);
        assert!(!out.timed_out);
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("already queued"),
            "the note is the one for a verb that ran"
        );
    }

    #[test]
    fn a_cancel_during_the_build_starts_no_verb() {
        let (children, tickets) = (HostChildren::default(), GenTickets::default());
        let marker = std::env::temp_dir().join(format!("ludion-gen-build-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let mut build = crate::children::tests::child_of(
            "generation::tests::started_child",
            "LUDION_GEN_UNUSED",
        );
        build.env("LUDION_GEN_STARTED", &marker);
        let start = std::time::Instant::now();
        let out = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !marker.exists() {
                    std::thread::sleep(Duration::from_millis(10));
                }
                assert!(tickets.cancel(&children, "t"));
            });
            run_gen(
                &children,
                &tickets,
                Some("t"),
                "run",
                build,
                |_| unreachable!("a stopped build has no program"),
                MINUTE,
            )
        })
        .unwrap();
        let _ = std::fs::remove_file(&marker);
        assert!(out.cancelled);
        assert!(String::from_utf8_lossy(&out.stderr).contains("before it started"));
        // The child sleeps for 30 s: only a kill ends it sooner.
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the build ran on"
        );
    }

    /// Ample for both programs of a test's run.
    const MINUTE: Limits = Limits {
        build: Duration::from_secs(60),
        verb: Duration::from_secs(60),
    };

    /// Reports the program it built, then stays running.
    #[test]
    fn slow_build_child() {
        if std::env::var_os("LUDION_GEN_SLOW_BUILD").is_some() {
            let message = serde_json::json!({
                "reason": "compiler-artifact",
                "target": { "kind": ["bin"] },
                "executable": "built",
            });
            println!("\n{message}");
            std::thread::sleep(Duration::from_secs(10));
        }
    }

    #[test]
    fn a_build_past_its_limit_is_stopped_and_starts_no_verb() {
        let build = crate::children::tests::child_of(
            "generation::tests::slow_build_child",
            "LUDION_GEN_SLOW_BUILD",
        );
        let out = run_gen(
            &HostChildren::default(),
            &GenTickets::default(),
            None,
            "run",
            build,
            |_| unreachable!("a stopped build starts no verb"),
            Limits {
                build: Duration::from_secs(1),
                ..MINUTE
            },
        )
        .unwrap();
        assert!(out.timed_out);
        assert_eq!(out.code, None);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("stopped building `ludion` after 1 s"),
            "{stderr}"
        );
        assert!(
            stderr.contains("`ludion gen run` did not start"),
            "{stderr}"
        );
    }

    /// Writes the file named by `LUDION_GEN_NOTE` and reports a program.
    #[test]
    fn noting_child() {
        if let Some(note) = std::env::var_os("LUDION_GEN_NOTE") {
            std::fs::write(note, b"ran").unwrap();
            let message = serde_json::json!({
                "reason": "compiler-artifact",
                "target": { "kind": ["bin"] },
                "executable": "built",
            });
            println!("\n{message}");
        }
    }

    fn noting(note: &Path) -> Command {
        let mut command = crate::children::tests::child_of(
            "generation::tests::noting_child",
            "LUDION_GEN_UNUSED",
        );
        command.env("LUDION_GEN_NOTE", note);
        command
    }

    #[test]
    fn an_untrusted_project_starts_neither_the_build_nor_the_verb() {
        use crate::trust::tests::{manifest, say_yes, scratch_trust};

        let base = std::env::temp_dir().join(format!("ludion-gen-trust-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let project = base.join("project");
        manifest(&project);
        let trust = scratch_trust(&base);
        let (built, ran) = (base.join("built"), base.join("ran"));
        let run = || {
            gen_in(
                &trust,
                &project,
                &HostChildren::default(),
                &GenTickets::default(),
                None,
                "run",
                noting(&built),
                |_| noting(&ran),
                MINUTE,
            )
        };

        let err = run().unwrap_err();
        assert!(err.contains("is not trusted to run"), "{err}");
        assert!(!built.exists() && !ran.exists());

        say_yes(&trust, &project);
        run().unwrap();
        assert!(built.exists() && ran.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_verb_list_is_the_whole_surface() {
        for verb in GEN_VERBS {
            assert!(
                gen_args(verb, &[], None).is_ok(),
                "`{verb}` is listed but refused"
            );
        }
        for denied in [
            "serve", "render", "import", "", "gen", "Check", "run --", "rm",
        ] {
            let err = gen_args(denied, &[], None).unwrap_err();
            assert!(
                err.contains("is not a `ludion gen` verb"),
                "`{denied}`: {err}"
            );
            assert!(
                err.contains("accept, check"),
                "the refusal lists them: {err}"
            );
        }
    }

    #[test]
    fn the_argv_is_the_verb_then_the_callers_args_then_json() {
        assert_eq!(
            gen_args(
                "accept",
                &args(&[
                    "generation/runs/idol-portrait/20260918T113000Z-1a2b3c4d",
                    "3",
                    "--out",
                    "scenes/assets/idol.png",
                ]),
                None,
            )
            .unwrap(),
            args(&[
                "gen",
                "accept",
                "generation/runs/idol-portrait/20260918T113000Z-1a2b3c4d",
                "3",
                "--out",
                "scenes/assets/idol.png",
                "--json",
            ])
        );
    }

    #[test]
    fn a_typed_url_is_appended_once_and_an_empty_one_is_not_appended_at_all() {
        let with = gen_args(
            "check",
            &args(&["r.gen.yaml"]),
            Some(" http://127.0.0.1:8188 "),
        )
        .unwrap();
        assert_eq!(
            with,
            args(&[
                "gen",
                "check",
                "r.gen.yaml",
                "--url",
                "http://127.0.0.1:8188",
                "--json",
            ]),
            "trimmed, and the flag appears exactly once"
        );
        // An empty field in the view means "say nothing": the child then inherits
        // `LUDION_COMFY_URL`, which is the documented default path.
        for blank in ["", "   "] {
            let without = gen_args("check", &args(&["r.gen.yaml"]), Some(blank)).unwrap();
            assert!(!without.contains(&"--url".to_string()), "{without:?}");
        }
    }

    #[test]
    fn an_offline_verb_never_gets_a_url() {
        for verb in OFFLINE_VERBS {
            let argv = gen_args(verb, &args(&["run-dir"]), Some("http://127.0.0.1:8188")).unwrap();
            assert!(!argv.contains(&"--url".to_string()), "{verb}: {argv:?}");
        }
    }

    #[test]
    fn the_caller_cannot_take_over_the_two_flags_the_host_owns() {
        for stolen in ["--json", "--url", "--url=http://elsewhere:8188"] {
            let err = gen_args("run", &args(&["r.gen.yaml", stolen]), None).unwrap_err();
            assert!(err.contains("is set by the host"), "`{stolen}`: {err}");
        }
        let err = gen_args("run", &args(&["r.gen.yaml", "--"]), None).unwrap_err();
        assert!(err.contains("`--` is not allowed"), "{err}");
        // A verb's own flags are untouched — the guard is two names, not a general filter.
        assert!(
            gen_args(
                "run",
                &args(&["r.gen.yaml", "--count", "8", "--seed", "7", "--no-wait"]),
                None
            )
            .is_ok()
        );
    }

    #[test]
    fn the_json_object_is_read_whatever_precedes_it_on_stdout() {
        let object = "{\n  \"kind\": \"image\",\n  \"offline\": \"ok\"\n}\n";
        let parsed = parse_one_object(object).expect("a bare object parses");
        assert_eq!(parsed["kind"], "image");

        // The verbs print one compact line, with or without a stray line before it.
        let compact = "{\"kind\":\"image\",\"offline\":\"ok\"}\n";
        assert_eq!(parse_one_object(compact).unwrap()["offline"], "ok");
        let noisy_compact = format!("Blocking waiting for file lock\n{compact}");
        assert_eq!(parse_one_object(&noisy_compact).unwrap()["kind"], "image");

        // A line the tool did not mean to print must not lose the object under it.
        let noisy = format!("Blocking waiting for file lock\n{object}");
        assert_eq!(
            parse_one_object(&noisy).expect("the object is still found")["offline"],
            "ok"
        );
    }

    #[test]
    fn stdout_without_an_object_is_none_not_a_guess() {
        assert_eq!(parse_one_object(""), None);
        assert_eq!(parse_one_object("error: no such recipe\n"), None);
        // A JSON array or scalar is not what a `--json` verb prints, so it is not accepted as one.
        assert_eq!(parse_one_object("[1, 2]"), None);
        assert_eq!(parse_one_object("\"ok\""), None);
        // A `{` that is not a JSON start must not hide the object after it.
        assert_eq!(
            parse_one_object("note: {seed}\n{\"kind\":\"image\"}\n").unwrap()["kind"],
            "image"
        );
        assert_eq!(parse_one_object("{ not json\n{\"a\":1}\n").unwrap()["a"], 1);
        // A truncated object (a killed child) is a parse failure, never a partial reading.
        assert_eq!(parse_one_object("{\"kind\": \"im"), None);
    }

    #[test]
    fn the_deadline_is_a_minute_over_the_longer_of_the_timeout_and_the_default() {
        let floor = Duration::from_secs(660);
        let long = Duration::from_secs(3660);
        assert_eq!(gen_deadline(&args(&["r.gen.yaml"])), floor);
        assert_eq!(
            gen_deadline(&args(&["r.gen.yaml", "--timeout", "3600"])),
            long
        );
        assert_eq!(gen_deadline(&args(&["r.gen.yaml", "--timeout=3600"])), long);
        assert_eq!(gen_deadline(&args(&["--timeout", "5"])), floor);
        assert_eq!(gen_deadline(&args(&["--timeout", "soon"])), floor);
        assert_eq!(gen_deadline(&args(&["--timeout"])), floor);
    }

    #[test]
    fn only_inlineable_image_extensions_are_offered_a_media_type() {
        assert_eq!(image_media_type(Path::new("0003.png")), Some("image/png"));
        assert_eq!(image_media_type(Path::new("a/B.PNG")), Some("image/png"));
        assert_eq!(image_media_type(Path::new("x.jpeg")), Some("image/jpeg"));
        assert_eq!(image_media_type(Path::new("x.webp")), Some("image/webp"));
        // A mesh candidate has no thumbnail by construction (`gen sheet` refuses a mesh run), so
        // the grid must never be handed one to try.
        assert_eq!(image_media_type(Path::new("0000.glb")), None);
        assert_eq!(image_media_type(Path::new("run.json")), None);
        assert_eq!(image_media_type(Path::new("noext")), None);
    }

    #[test]
    fn a_refused_image_names_the_path_and_what_was_expected() {
        let dir = std::env::temp_dir().join(format!("ludion-gen-refused-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("ludion.toml"),
            "name = \"t\"\ndefault_scene = \"scenes/main.yaml\"\n",
        )
        .unwrap();
        let glb = dir.join("0000.glb").to_string_lossy().into_owned();
        let err = read_editor_image(glb).unwrap_err();
        assert!(err.contains("0000.glb"), "{err}");
        assert!(err.contains(".png"), "{err}");
        let missing = dir
            .join("no-such-candidate.png")
            .to_string_lossy()
            .into_owned();
        let err = read_editor_image(missing).unwrap_err();
        assert!(err.contains("cannot read"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn image_and_size_reads_outside_every_root_are_refused() {
        let dir = std::env::temp_dir().join(format!("ludion-gen-outside-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("0000.png").to_string_lossy().into_owned();
        assert!(
            read_editor_image(path.clone())
                .unwrap_err()
                .contains("outside the engine checkout")
        );
        assert!(
            editor_file_size(path)
                .unwrap_err()
                .contains("outside the engine checkout")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_image_round_trips_as_a_data_url_and_its_size_is_readable() {
        let dir = std::env::temp_dir().join(format!("ludion-gen-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("ludion.toml"),
            "name = \"t\"\ndefault_scene = \"scenes/main.yaml\"\n",
        )
        .unwrap();
        let path = dir.join("0000.png");
        std::fs::write(&path, b"\x89PNG\r\n").unwrap();
        let name = path.to_string_lossy().into_owned();
        let url = read_editor_image(name.clone()).unwrap();
        assert!(url.starts_with("data:image/png;base64,"), "{url}");
        let encoded = url.trim_start_matches("data:image/png;base64,");
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .unwrap(),
            b"\x89PNG\r\n"
        );
        assert_eq!(editor_file_size(name).unwrap(), 6);
        assert!(
            editor_file_size(dir.join("nope.glb").to_string_lossy().into_owned())
                .unwrap_err()
                .contains("cannot read")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
