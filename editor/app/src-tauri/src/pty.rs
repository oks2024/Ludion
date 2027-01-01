//! Native PTY host for the editor's embedded terminals.
//!
//! Generic spawn/write/resize/kill/list surface over `portable-pty` (ConPTY on
//! Windows). Nothing here is Claude-specific — persona/command assembly lives in
//! the frontend; this module only runs whatever program it is handed and streams
//! the raw PTY bytes back out through an [`PtyEventSink`].
//!
//! A terminal opens in a project folder that may come from a stranger, so a program name is looked
//! up in `PATH` alone: never in that folder, nor through a relative `PATH` entry.
//!
//! The registry ([`PtyRegistry`]) is generic over the sink so its plumbing is
//! testable without a Tauri `AppHandle` (see the tests at the bottom of the file).

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};

use crate::children::HostChildren;
use crate::stage::AppStages;
use crate::trust::Trust;

/// Waiter poll cadence: how often the waiter thread checks for child exit / a kill
/// request. Small enough to feel instant, large enough to be free at idle.
const WAIT_POLL: Duration = Duration::from_millis(50);

/// Drain poll cadence for [`PtyRegistry::shutdown`]. Tighter than [`WAIT_POLL`] because a caller is
/// blocked on it — teardown is the one place latency is paid synchronously.
const DRAIN_POLL: Duration = Duration::from_millis(10);

/// A cursor-position report for row 1, column 1 — the answer to the `ESC [ 6 n` device-status
/// query. See [`ConPty::drop`] for why teardown sends one.
const CURSOR_POSITION_REPORT: &[u8] = b"\x1b[1;1R";

/// How long a dropped registry gives its sessions to close. Bounded because this can run on the
/// app's exit path, and generous because the alternative to waiting is a leaked pseudoconsole.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// Env vars accepted either as ordered pairs (`[["K","V"], …]`) or a JS object.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum EnvVars {
    Pairs(Vec<(String, String)>),
    Map(HashMap<String, String>),
}

impl Default for EnvVars {
    fn default() -> Self {
        EnvVars::Pairs(Vec::new())
    }
}

impl EnvVars {
    fn for_each(&self, mut f: impl FnMut(&str, &str)) {
        match self {
            EnvVars::Pairs(v) => v.iter().for_each(|(k, val)| f(k, val)),
            EnvVars::Map(m) => m.iter().for_each(|(k, val)| f(k, val)),
        }
    }
}

fn default_cols() -> u16 {
    80
}
fn default_rows() -> u16 {
    24
}

/// Parameters for [`PtyRegistry::spawn`]. Field names are the pinned frontend contract.
#[derive(Debug, Clone, Deserialize)]
pub struct SpawnOpts {
    pub id: String,
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub env: EnvVars,
    /// A folder put first on the child's `PATH`, composed here: the window cannot read it.
    #[serde(default, rename = "pathFirst")]
    pub path_first: Option<String>,
    #[serde(default = "default_cols")]
    pub cols: u16,
    #[serde(default = "default_rows")]
    pub rows: u16,
}

/// Structured, non-panicking failure surface. Serializes to a readable string at
/// the command boundary.
#[derive(Debug)]
pub enum PtyError {
    AlreadyLive(String),
    NoSession(String),
    CmdlineTooLong(String),
    Spawn(String),
    Io(String),
}

impl std::fmt::Display for PtyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PtyError::AlreadyLive(id) => write!(f, "pty session '{id}' is already live"),
            PtyError::NoSession(id) => write!(f, "no live pty session '{id}'"),
            PtyError::CmdlineTooLong(msg) => write!(f, "{msg}"),
            PtyError::Spawn(msg) => write!(f, "failed to spawn pty: {msg}"),
            PtyError::Io(msg) => write!(f, "pty io error: {msg}"),
        }
    }
}

impl std::error::Error for PtyError {}

/// The OS ceiling on an assembled command line. Windows' `CreateProcess` caps
/// `lpCommandLine` at 32,767 UTF-16 units; the Unix limit is on the whole argv+envp
/// block, and macOS' `ARG_MAX` is the tighter of the two we ship on.
#[cfg(windows)]
const CMDLINE_LIMIT: usize = 32_767;
#[cfg(not(windows))]
const CMDLINE_LIMIT: usize = 262_144;

/// Conservative upper bound on the assembled command line, in the units the OS counts.
/// Deliberately over-estimates the per-argument quoting (a quote or backslash may need one
/// escape character): a check that trips slightly early is correct, one that trips late is not.
fn cmdline_units(program: &str, args: &[String]) -> usize {
    let quoted = |s: &str| s.encode_utf16().count() + 3 + s.matches(['"', '\\']).count();
    quoted(program) + args.iter().map(|a| quoted(a)).sum::<usize>()
}

/// Reject an over-long command line before spawning, naming the argument responsible.
/// `CreateProcess` otherwise fails with an opaque OS error, and the argument that blows the
/// budget is always the big one (today: `--append-system-prompt`, carrying the persona file).
fn check_cmdline(program: &str, args: &[String]) -> Result<(), PtyError> {
    let total = cmdline_units(program, args);
    if total <= CMDLINE_LIMIT {
        return Ok(());
    }
    let biggest = args
        .iter()
        .enumerate()
        .max_by_key(|(_, a)| a.encode_utf16().count());
    let culprit = match biggest {
        Some((i, arg)) => {
            let len = arg.encode_utf16().count();
            // Name the flag it belongs to when there is one — `--append-system-prompt` is far
            // more actionable than "argument 4".
            match args.get(i.wrapping_sub(1)).filter(|f| f.starts_with("--")) {
                Some(flag) if i > 0 => format!(" The largest argument is `{flag}` ({len} chars)."),
                _ => format!(" The largest argument is {len} chars."),
            }
        }
        None => String::new(),
    };
    Err(PtyError::CmdlineTooLong(format!(
        "command line is {total} characters, over this OS's {CMDLINE_LIMIT}-character limit.{culprit} \
         The persona file is the usual cause — trim `editor/personas/<view>.md` (it is passed inline \
         as the appended system prompt) and try again."
    )))
}

/// Whether the OS can start `file` as a program.
fn is_program(file: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        file.is_file()
    }
}

/// The file a program name stands for: `name` itself when absolute, else the first match in the
/// absolute entries of `path`. On Windows each folder is tried with each `pathext` extension before
/// the bare name, which beside a batch file is a shell script Windows cannot start.
pub(crate) fn find_program(name: &str, path: &OsStr, pathext: Option<&OsStr>) -> Option<PathBuf> {
    if Path::new(name).is_absolute() {
        return Some(PathBuf::from(name));
    }
    if name.chars().any(std::path::is_separator) {
        return None;
    }
    let mut names = Vec::new();
    if cfg!(windows) {
        let pathext = pathext.and_then(OsStr::to_str).unwrap_or(".EXE");
        names.extend(
            pathext
                .split(';')
                .filter(|e| !e.is_empty())
                .map(|e| OsString::from(format!("{name}{e}"))),
        );
    }
    names.push(OsString::from(name));
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
        .find(|file| is_program(file))
}

/// What a batch file's `cmd` cuts an argument at, or reads as its own syntax.
const CMD_SYNTAX: [char; 9] = ['\n', '\r', '"', '%', '&', '|', '<', '>', '^'];

/// What Windows starts for the `name` found as `file`. A batch file runs under `cmd`, which does
/// not pass every argument on as written. npm installs `claude` as one, beside the package's own
/// program, so that program is started instead. Any other batch file is refused such an argument.
fn windows_start(name: &str, file: PathBuf, args: &[String]) -> Result<PathBuf, PtyError> {
    let is = |ext: &str| {
        file.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(ext))
    };
    if !is("cmd") && !is("bat") {
        return Ok(file);
    }
    if is("cmd") && name.eq_ignore_ascii_case("claude") {
        let package = Path::new("node_modules/@anthropic-ai/claude-code/bin/claude.exe");
        let mut program = file.clone();
        program.pop();
        program.extend(package.components());
        if is_program(&program) {
            return Ok(program);
        }
    }
    if args.iter().any(|arg| arg.contains(CMD_SYNTAX)) {
        return Err(PtyError::Spawn(format!(
            "`{}` is a batch file: Windows would cut or run parts of the text this terminal \
             passes to it, so it was not started. Install the program's native build (for claude, \
             the native installer), then restart the editor.",
            file.display()
        )));
    }
    Ok(file)
}

/// What a claude session puts in the environment of what it starts, to tie it to itself: a socket
/// and a token among them. They go because the terminal is the user's own session, not a part of
/// the one the editor was started from. A fixed list, so that the user's claude settings
/// (`CLAUDE_CONFIG_DIR`, `CLAUDE_CODE_USE_*`), keys and proxy stay.
const CLAUDE_SESSION: [&str; 12] = [
    "CLAUDECODE",
    "CLAUDE_PID",
    "CLAUDE_EFFORT",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_CHILD_NOTES_DIR",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
];

/// A command for `program` holding the editor's own environment, less the claude session the editor
/// may itself have been started from. On Windows the builder would read the variables from the
/// registry, dropping what the editor was started with.
fn editor_command(program: &str) -> CommandBuilder {
    let mut cmd = CommandBuilder::new(program);
    if cfg!(windows) {
        cmd.env_clear();
        for (key, value) in std::env::vars_os() {
            cmd.env(key, value);
        }
    }
    if cmd.get_env("CLAUDECODE").is_some() {
        for name in CLAUDE_SESSION {
            cmd.env_remove(name);
        }
    }
    cmd
}

/// Keep the folder a child starts in from choosing what runs: `cmd`'s program becomes an absolute
/// file found in `PATH`, and the child (with whatever it starts in turn) gets no relative `PATH`
/// entry and, on Windows, no current-folder lookup.
fn pin_program(cmd: &mut CommandBuilder, name: &str, args: &[String]) -> Result<(), PtyError> {
    let path = cmd.get_env("PATH").unwrap_or_default().to_os_string();
    let file = find_program(name, &path, cmd.get_env("PATHEXT")).ok_or_else(|| {
        PtyError::Spawn(format!(
            "`{name}` was not found in PATH (the project folder and relative PATH entries are \
             not searched). Install it or add its folder to PATH, then restart the editor."
        ))
    })?;
    let file = if cfg!(windows) {
        windows_start(name, file, args)?
    } else {
        file
    };
    cmd.get_argv_mut()[0] = file.into_os_string();

    let entries: Vec<PathBuf> = std::env::split_paths(&path).collect();
    if entries.iter().any(|dir| !dir.is_absolute()) {
        let kept: Vec<&PathBuf> = entries.iter().filter(|dir| dir.is_absolute()).collect();
        if kept.is_empty() {
            // An empty `PATH` means the current folder on unix; an unset one does not.
            cmd.env_remove("PATH");
        } else {
            let joined = std::env::join_paths(kept).map_err(|e| PtyError::Spawn(e.to_string()))?;
            cmd.env("PATH", joined);
        }
    }
    #[cfg(windows)]
    cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
    Ok(())
}

/// Put `dir`, which must be absolute, ahead of the entries of `cmd`'s `PATH`.
fn put_first_on_path(cmd: &mut CommandBuilder, dir: &str) -> Result<(), PtyError> {
    if !Path::new(dir).is_absolute() {
        return Err(PtyError::Spawn(format!(
            "`{dir}` cannot go first on PATH: it is not an absolute folder"
        )));
    }
    let path = cmd.get_env("PATH").unwrap_or_default().to_os_string();
    let entries = std::iter::once(PathBuf::from(dir)).chain(std::env::split_paths(&path));
    let joined = std::env::join_paths(entries).map_err(|e| PtyError::Spawn(e.to_string()))?;
    cmd.env("PATH", joined);
    Ok(())
}

/// How long `opencode --version` may take.
const VERSION_ALLOWANCE: Duration = Duration::from_secs(10);

/// What `opencode --version` says in a terminal opened in `project_dir` that has `bin_dir` first on
/// its `PATH`; `None` if it cannot be run, fails or is not done by `deadline`.
fn version_of(
    children: &HostChildren,
    mut cmd: CommandBuilder,
    project_dir: &str,
    bin_dir: &str,
    deadline: Duration,
) -> Option<String> {
    let program = cmd.get_argv()[0].to_str()?.to_string();
    let args: &[&str] = if cfg!(windows) {
        &["/c", "opencode", "--version"]
    } else {
        &["--version"]
    };
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    start_as(&mut cmd, &program, &args, Some(bin_dir)).ok()?;

    let argv = cmd.get_argv();
    let mut command = std::process::Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .env_clear()
        .envs(cmd.iter_full_env_as_str())
        // Where the terminal starts it: a version manager may answer differently in another folder.
        .current_dir(project_dir);
    let output = children.run(command, deadline).ok()?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (output.code == Some(0) && !text.is_empty()).then_some(text)
}

/// Give `cmd` its arguments and settle which file it starts, with `path_first` ahead on `PATH`.
fn start_as(
    cmd: &mut CommandBuilder,
    program: &str,
    args: &[String],
    path_first: Option<&str>,
) -> Result<(), PtyError> {
    cmd.args(args);
    if let Some(first) = path_first {
        put_first_on_path(cmd, first)?;
    }
    pin_program(cmd, program, args)
}

/// Receives the raw output/exit stream of every session. Cloned into each
/// reader thread, so it must be cheap to clone and `Send`.
pub trait PtyEventSink: Clone + Send + 'static {
    /// Raw PTY bytes. Never pre-decoded to `String` here: a read can split a
    /// UTF-8 multibyte sequence, so lossy decoding at this seam would corrupt it.
    fn output(&self, id: &str, bytes: &[u8]);
    /// Fired exactly once when the child exits (including after an explicit kill).
    fn exit(&self, id: &str, code: Option<i32>);
}

/// An open pseudoconsole, counted for as long as the OS holds it.
///
/// Dropping the master IS `ClosePseudoConsole` on Windows, and it can block — so the count falls
/// only once the OS has actually released the host process, which is precisely what
/// [`PtyRegistry::shutdown`] waits on. Wrapping it (rather than counting at the two call sites) is
/// what makes the count true no matter *who* drops the session: the closer thread on a normal exit,
/// `shutdown`, or the registry's own `Drop`.
///
/// The stakes are not bookkeeping: a pseudoconsole that outlives its owner is an orphaned
/// `conhost.exe` spinning a full core until the machine reboots. [`ConPty::drop`] carries the how
/// and the why.
struct ConPty {
    /// Both `Some` until `Drop`, which takes them in a load-bearing order (see below).
    master: Option<Box<dyn MasterPty + Send>>,
    /// Shared so a write can proceed after the registry lock is released; `Drop` empties it.
    writer: Arc<Mutex<Option<Box<dyn Write + Send>>>>,
    open: Arc<AtomicUsize>,
}

impl ConPty {
    fn new(
        master: Box<dyn MasterPty + Send>,
        writer: Box<dyn Write + Send>,
        open: Arc<AtomicUsize>,
    ) -> Self {
        open.fetch_add(1, Ordering::SeqCst);
        Self {
            master: Some(master),
            writer: Arc::new(Mutex::new(Some(writer))),
            open,
        }
    }

    fn writer(&self) -> Arc<Mutex<Option<Box<dyn Write + Send>>>> {
        Arc::clone(&self.writer)
    }

    fn resize(&self, size: PtySize) -> Result<(), PtyError> {
        match self.master.as_ref() {
            Some(master) => master.resize(size).map_err(|e| PtyError::Io(e.to_string())),
            None => Err(PtyError::Io("pseudoconsole is closing".to_string())),
        }
    }
}

impl Drop for ConPty {
    fn drop(&mut self) {
        // ANSWER THE CURSOR QUERY BEFORE CLOSING, or this drop never returns.
        //
        // portable-pty creates the pseudoconsole with `PSEUDOCONSOLE_INHERIT_CURSOR`, so conhost
        // opens by emitting a DSR cursor-position query (`ESC [ 6 n`) and does not finish starting
        // up until a terminal answers it. A live xterm.js frontend does. Nobody else ever does —
        // and a conhost still stuck in that handshake cannot process `ClosePseudoConsole` either,
        // so the close blocks FOREVER (measured: no return in 90 s; answering it first, 10 ms) and
        // strands the host process as an orphan that spins a core on a headless session. This is
        // what accumulated four `conhost.exe --headless --inheritcursor` processes on the Windows
        // CI agent (2026-08-09) and is the reason this file used to describe the close as taking
        // "tens of seconds": it was not slow, it was hung, and the process exited before anyone saw
        // it finish.
        //
        // The race is why it looked intermittent: a session torn down before conhost emits the
        // query closes cleanly, so only the sessions that lived a few milliseconds longer leak.
        // Sending the report unprompted is harmless — the session is over, and a frontend that
        // already answered leaves conhost with nothing waiting on this one.
        let mut writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(writer) = writer.as_mut() {
            let _ = writer.write_all(CURSOR_POSITION_REPORT);
            let _ = writer.flush();
        }
        // Then in this order: input handle, the close itself, and only then the count — a
        // `shutdown` that returned before the OS had released the host process would report a leak
        // as clean. The writer lives in this struct, rather than beside it in `Session`, precisely
        // so both steps are stated here instead of resting on field-declaration order.
        // The Option, not field order, keeps this true even if a write still holds an Arc clone.
        drop(writer.take());
        drop(writer);
        drop(self.master.take());
        self.open.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Live per-session handles held in the registry: the pseudoconsole (which owns resize and the
/// write half, so that its teardown order is expressible) and a kill flag the waiter thread
/// watches. The read half lives in the reader thread; the `Child` lives in the waiter thread.
///
/// Windows/ConPTY notes that shape this design:
/// - Dropping the master is `ClosePseudoConsole`, which BLOCKS until the attached
///   child exits, and the reader only sees EOF once the master is closed. So exit is
///   detected off the pty (via the child handle), not off reader EOF. It also blocks
///   forever unless conhost's opening cursor query has been answered — see [`ConPty::drop`],
///   which is where a session's teardown actually lives.
/// - `clone_killer()` can hand back a handle that reports `ERROR_INVALID_HANDLE`, so
///   we do not kill through a cloned handle; the waiter kills the child it owns.
///
/// The waiter thread polls the owned child, is the sole owner of the reap + `exit`
/// emit, and honours the kill flag — so kill and natural exit share one path.
struct Session {
    pty: ConPty,
    kill_flag: Arc<AtomicBool>,
}

pub struct PtyRegistry<S: PtyEventSink> {
    sessions: Arc<Mutex<HashMap<String, Session>>>,
    /// Pseudoconsoles the OS still holds. Rises with every successful spawn and falls only when a
    /// `ConPty` has finished closing — which is later than the session leaving `sessions`, since the
    /// close is deliberately offloaded. `shutdown` therefore has to wait on both.
    open_cons: Arc<AtomicUsize>,
    sink: S,
}

impl<S: PtyEventSink> PtyRegistry<S> {
    pub fn new(sink: S) -> Self {
        Self {
            sessions: Arc::new(Mutex::new(HashMap::new())),
            open_cons: Arc::new(AtomicUsize::new(0)),
            sink,
        }
    }

    pub fn spawn(&self, opts: SpawnOpts) -> Result<(), PtyError> {
        self.spawn_from(editor_command(&opts.program), opts)
    }

    /// [`Self::spawn`] on a builder that already names the program and holds its base environment.
    fn spawn_from(&self, mut cmd: CommandBuilder, opts: SpawnOpts) -> Result<(), PtyError> {
        let mut sessions = self.sessions.lock().unwrap();
        if sessions.contains_key(&opts.id) {
            return Err(PtyError::AlreadyLive(opts.id));
        }
        check_cmdline(&opts.program, &opts.args)?;

        if !opts.cwd.is_empty() {
            cmd.cwd(&opts.cwd);
        }
        opts.env.for_each(|k, v| {
            cmd.env(k, v);
        });
        // Before the pseudoconsole: a refusal must not leave one to close.
        start_as(
            &mut cmd,
            &opts.program,
            &opts.args,
            opts.path_first.as_deref(),
        )?;

        let pair = native_pty_system()
            .openpty(PtySize {
                rows: opts.rows,
                cols: opts.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| PtyError::Spawn(e.to_string()))?;

        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| PtyError::Spawn(e.to_string()))?;
        // Release the slave side now: with it open the master never sees EOF when
        // the child exits, so the reader thread would block forever.
        drop(pair.slave);

        let (mut reader, writer) = match pair
            .master
            .try_clone_reader()
            .and_then(|reader| pair.master.take_writer().map(|writer| (reader, writer)))
        {
            Ok(io) => io,
            Err(e) => {
                // The child is already running; without a session nothing else would end it.
                let _ = child.kill();
                let _ = child.wait();
                return Err(PtyError::Spawn(e.to_string()));
            }
        };

        // Reader: forward raw bytes until EOF. EOF arrives only once the waiter
        // drops the master (see `Session` note), so this thread outlives the child.
        let reader_sink = self.sink.clone();
        let reader_id = opts.id.clone();
        let reader_thread = thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => reader_sink.output(&reader_id, &buf[..n]),
                }
            }
        });

        // Waiter: poll the owned child for exit (a blocking `wait` could not be
        // interrupted by a kill request). On a kill request, terminate the child it
        // owns (the owned handle works even where a cloned killer does not). Once the
        // child is gone, reap from the registry and emit `exit` immediately. Kill and
        // natural exit converge here, and `exit` fires exactly once.
        let kill_flag = Arc::new(AtomicBool::new(false));
        let waiter_flag = Arc::clone(&kill_flag);
        let sink = self.sink.clone();
        let sessions_for_thread = Arc::clone(&self.sessions);
        let id = opts.id.clone();
        thread::spawn(move || {
            let mut child = child;
            let mut tree_ended = false;
            let code = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break Some(status.exit_code() as i32),
                    Ok(None) => {}
                    Err(_) => break None,
                }
                if waiter_flag.load(Ordering::Relaxed) {
                    // Windows ends a process without what it started, a batch file's `cmd`
                    // without the program. unix hangs the session up with the terminal.
                    if cfg!(windows)
                        && !tree_ended
                        && let Some(pid) = child.process_id()
                    {
                        crate::children::kill_tree_of(pid);
                        tree_ended = true;
                    }
                    let _ = child.kill();
                }
                thread::sleep(WAIT_POLL);
            };
            let removed = sessions_for_thread.lock().unwrap().remove(&id);
            sink.exit(&id, code);
            // Closing the pseudoconsole (dropping the master) is not instant even when it is
            // healthy, so it is offloaded and never delays `exit`, the list-removal, or a same-id
            // respawn. Dropping the master also EOFs the reader, which this thread then joins.
            // Offloaded is not unobserved: `open_cons` falls only when the close has finished, so
            // `shutdown` can still wait for it.
            thread::spawn(move || {
                drop(removed);
                let _ = reader_thread.join();
            });
        });

        sessions.insert(
            opts.id,
            Session {
                pty: ConPty::new(pair.master, writer, Arc::clone(&self.open_cons)),
                kill_flag,
            },
        );
        Ok(())
    }

    /// Kill every live session and block until the OS has released every pseudoconsole, or
    /// `timeout` elapses. Returns whether it drained.
    ///
    /// Both halves of the wait are load-bearing: a session leaves `sessions` the moment the child is
    /// reaped, but its pseudoconsole closes later on a detached thread (see `spawn`). Waiting only
    /// on the map would return while the host process was still open — the exact leak this exists to
    /// prevent.
    pub fn shutdown(&self, timeout: Duration) -> bool {
        for session in self.sessions.lock().unwrap().values() {
            session.kill_flag.store(true, Ordering::Relaxed);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let drained = self.sessions.lock().unwrap().is_empty()
                && self.open_cons.load(Ordering::SeqCst) == 0;
            if drained {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(DRAIN_POLL);
        }
    }

    pub fn write(&self, id: &str, data: &str) -> Result<(), PtyError> {
        // Cloned out so a blocking write never holds the registry lock.
        let writer = {
            let sessions = self.sessions.lock().unwrap();
            sessions
                .get(id)
                .ok_or_else(|| PtyError::NoSession(id.to_string()))?
                .pty
                .writer()
        };
        let mut writer = writer.lock().unwrap_or_else(PoisonError::into_inner);
        let writer = writer
            .as_mut()
            .ok_or_else(|| PtyError::Io("pseudoconsole is closing".to_string()))?;
        writer
            .write_all(data.as_bytes())
            .and_then(|()| writer.flush())
            .map_err(|e| PtyError::Io(e.to_string()))
    }

    pub fn resize(&self, id: &str, cols: u16, rows: u16) -> Result<(), PtyError> {
        let sessions = self.sessions.lock().unwrap();
        let session = sessions
            .get(id)
            .ok_or_else(|| PtyError::NoSession(id.to_string()))?;
        session.pty.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
    }

    pub fn kill(&self, id: &str) -> Result<(), PtyError> {
        let sessions = self.sessions.lock().unwrap();
        let session = sessions
            .get(id)
            .ok_or_else(|| PtyError::NoSession(id.to_string()))?;
        // Signal only; the waiter thread terminates the child it owns, then reaps and
        // emits the single `exit`. Non-blocking, and there is no cloned-handle kill.
        session.kill_flag.store(true, Ordering::Relaxed);
        Ok(())
    }

    #[cfg(test)]
    pub fn list(&self) -> Vec<String> {
        self.sessions.lock().unwrap().keys().cloned().collect()
    }
}

/// Closing the registry closes its pseudoconsoles. Windows does not take a child down with its
/// parent and does not close a pseudoconsole for a process that exits without doing so, so without
/// this every dropped registry — an exiting app, a finished test binary — leaves an orphaned
/// `conhost.exe` behind. Bounded rather than unbounded: on the exit path a hang would be worse than
/// the leak, and killing the children first (what `shutdown` does) is what makes the close prompt.
impl<S: PtyEventSink> Drop for PtyRegistry<S> {
    fn drop(&mut self) {
        let _ = self.shutdown(SHUTDOWN_GRACE);
    }
}

// ---- Tauri glue ------------------------------------------------------------

const B64: base64::engine::general_purpose::GeneralPurpose =
    base64::engine::general_purpose::STANDARD;

#[derive(Clone, Serialize)]
struct OutputPayload {
    id: String,
    #[serde(rename = "dataB64")]
    data_b64: String,
}

#[derive(Clone, Serialize)]
struct ExitPayload {
    id: String,
    code: Option<i32>,
}

/// Sink that forwards to the webview as Tauri events.
#[derive(Clone)]
pub struct AppSink {
    app: tauri::AppHandle,
}

impl PtyEventSink for AppSink {
    fn output(&self, id: &str, bytes: &[u8]) {
        use tauri::Emitter as _;
        let _ = self.app.emit(
            "pty://output",
            OutputPayload {
                id: id.to_string(),
                data_b64: B64.encode(bytes),
            },
        );
    }
    fn exit(&self, id: &str, code: Option<i32>) {
        use tauri::Emitter as _;
        let _ = self.app.emit(
            "pty://exit",
            ExitPayload {
                id: id.to_string(),
                code,
            },
        );
    }
}

/// [`PtyRegistry::spawn`] in a project whose code and agent settings the human said yes to. They
/// are read here, right before the program starts.
fn spawn_trusted<S: PtyEventSink>(
    trust: &Trust,
    registry: &PtyRegistry<S>,
    opts: SpawnOpts,
) -> Result<(), String> {
    trust.require_agent(&opts.cwd)?;
    registry.spawn(opts).map_err(|e| e.to_string())
}

pub type AppPtyRegistry = PtyRegistry<AppSink>;

pub fn registry(app: tauri::AppHandle) -> AppPtyRegistry {
    PtyRegistry::new(AppSink { app })
}

#[tauri::command(async)]
pub fn pty_spawn(
    state: tauri::State<'_, AppPtyRegistry>,
    trust: tauri::State<'_, Trust>,
    opts: SpawnOpts,
) -> Result<(), String> {
    spawn_trusted(&trust, &state, opts)
}

#[tauri::command]
pub async fn pty_write(
    state: tauri::State<'_, AppPtyRegistry>,
    id: String,
    data: String,
) -> Result<(), String> {
    state.write(&id, &data).map_err(|e| e.to_string())
}

/// [`version_of`] in a project whose code and agent settings the human said yes to: opencode may
/// read the settings of the folder it starts in, and may be a program of that folder's choosing.
fn version_in_trusted(
    trust: &Trust,
    children: &HostChildren,
    cmd: CommandBuilder,
    project_dir: &str,
    bin_dir: &str,
    deadline: Duration,
) -> Result<Option<String>, String> {
    trust.require_agent(project_dir)?;
    Ok(version_of(children, cmd, project_dir, bin_dir, deadline))
}

/// [`version_of`] for the `opencode` a terminal with `bin_dir` as its `path_first` would start.
#[tauri::command(async)]
pub fn opencode_version(
    state: tauri::State<'_, AppStages>,
    trust: tauri::State<'_, Trust>,
    bin_dir: String,
    project_dir: String,
) -> Result<Option<String>, String> {
    let program = if cfg!(windows) { "cmd.exe" } else { "opencode" };
    let cmd = editor_command(program);
    version_in_trusted(
        &trust,
        &state.children,
        cmd,
        &project_dir,
        &bin_dir,
        VERSION_ALLOWANCE,
    )
}

#[tauri::command]
pub fn pty_resize(
    state: tauri::State<'_, AppPtyRegistry>,
    id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    state.resize(&id, cols, rows).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn pty_kill(state: tauri::State<'_, AppPtyRegistry>, id: String) -> Result<(), String> {
    state.kill(&id).map_err(|e| e.to_string())
}

/// Atomically write `<cwd>/.ludion/editor-context.json` (the editor→agent context
/// bridge). Temp-file-then-rename so a reader never sees a half-written file.
#[tauri::command]
pub fn write_editor_context(cwd: String, json: String) -> Result<(), String> {
    crate::confine::check(&cwd)?;
    let dir = Path::new(&cwd).join(".ludion");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let target = dir.join("editor-context.json");
    crate::project::replace_atomic(&target, json.as_bytes()).map_err(|e| e.to_string())
}

/// Read a UTF-8 text file for the frontend. Deliberately dumb: the drawer uses it to
/// tail a spawned instance's statusline sink (`<project>/.ludion/claude-status-<id>.json`),
/// which the host has no push channel for. A missing/locked file surfaces as an `Err`
/// string the caller treats as "no payload yet", never a crash.
#[tauri::command]
pub fn read_editor_file(path: String) -> Result<String, String> {
    crate::confine::check(&path)?;
    std::fs::read_to_string(&path).map_err(|e| e.to_string())
}

/// A file's modification time in milliseconds since the UNIX epoch — the Game Designer view's
/// change-poll signal for the open source file, and the baseline a save adopts.
#[derive(Debug, Clone, Serialize)]
pub struct FileStat {
    #[serde(rename = "mtimeMs")]
    pub mtime_ms: f64,
}

/// Read a file's mtime as epoch milliseconds. Errors (missing/unreadable) surface as a string.
fn file_mtime_ms(path: &Path) -> Result<f64, String> {
    let modified = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .map_err(|e| e.to_string())?;
    let dur = modified
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?;
    Ok(dur.as_secs_f64() * 1000.0)
}

/// Stat a path — a file for the code panel's change poll, a directory for the frontend's
/// project-dir probe. A missing path is an `Err` the caller reads as "gone / not readable", never a
/// crash.
#[tauri::command]
pub fn stat_editor_file(path: String) -> Result<FileStat, String> {
    crate::confine::check(&path)?;
    file_mtime_ms(Path::new(&path)).map(|mtime_ms| FileStat { mtime_ms })
}

/// Atomically write a text file (temp sibling + rename, so a reader never sees a half-written
/// file — the same posture as `write_editor_context`) and return the new mtime, which the
/// frontend adopts as its own baseline so its own write doesn't read back as an external change.
/// Missing parent directories are created first. With `create_new`, an existing file is never
/// replaced: the write is refused instead.
#[tauri::command]
pub fn write_editor_file(
    path: String,
    text: String,
    create_new: Option<bool>,
) -> Result<FileStat, String> {
    crate::confine::check(&path)?;
    let target = Path::new(&path);
    if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("could not create `{}`: {e}", parent.display()))?;
    }
    if target.file_name().is_none() {
        return Err(format!("not a file path: {path}"));
    }
    if create_new == Some(true) {
        crate::project::create_new_atomic(target, text.as_bytes()).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                format!(
                    "`{path}` already exists — open it instead of creating it; nothing was written."
                )
            } else {
                e.to_string()
            }
        })?;
        return file_mtime_ms(target).map(|mtime_ms| FileStat { mtime_ms });
    }
    crate::project::replace_atomic(target, text.as_bytes()).map_err(|e| e.to_string())?;
    file_mtime_ms(target).map(|mtime_ms| FileStat { mtime_ms })
}

/// Repo-relative paths the drawer needs to assemble a `claude` spawn: the persona file it
/// passes to `--append-system-prompt-file` (read at spawn, so edits to the versioned file
/// take effect on the next terminal), the statusline relay script, and the repo root (for
/// the `ludion-mcp` dev invocation's `--manifest-path`). `launch_project` carries the process's
/// `--project` argument, if any (`crate::project::launch_project`), for the boot probe.
#[derive(Debug, Clone, Serialize)]
pub struct EditorPaths {
    #[serde(rename = "repoRoot")]
    pub repo_root: String,
    #[serde(rename = "personasDir")]
    pub personas_dir: String,
    #[serde(rename = "relayScript")]
    pub relay_script: String,
    #[serde(rename = "launchProject")]
    pub launch_project: Option<String>,
}

/// Resolve the repo root from this crate's compile-time location
/// (`<repo>/editor/app/src-tauri`). Correct for the dev/local-build editor — the same
/// posture as the `cargo run -p ludion-mcp` fallback — and the single point to revisit if
/// the editor is ever shipped as a relocatable bundle (bundling is off in `tauri.conf.json` for
/// this reason).
pub fn repo_root() -> Result<std::path::PathBuf, String> {
    Path::new(env!("CARGO_MANIFEST_DIR")) // <repo>/editor/app/src-tauri
        .parent() // <repo>/editor/app
        .and_then(Path::parent) // <repo>/editor
        .and_then(Path::parent) // <repo>
        .map(Path::to_path_buf)
        .ok_or_else(|| "could not resolve repo root from manifest dir".to_string())
}

/// The repo-relative paths the drawer needs, derived from [`repo_root`].
#[tauri::command]
pub fn editor_paths() -> Result<EditorPaths, String> {
    let repo_root = repo_root()?;
    let s = |p: std::path::PathBuf| p.to_string_lossy().into_owned();
    Ok(EditorPaths {
        repo_root: s(repo_root.clone()),
        personas_dir: s(repo_root.join("editor").join("personas")),
        relay_script: s(repo_root
            .join("editor")
            .join("terminal")
            .join("statusline-relay.mjs")),
        launch_project: crate::project::launch_project(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::time::{Duration, Instant};

    #[derive(Debug)]
    enum Ev {
        Output(Vec<u8>),
        Exit(Option<i32>),
    }

    #[derive(Clone)]
    struct TestSink {
        tx: Sender<Ev>,
    }

    impl PtyEventSink for TestSink {
        fn output(&self, _id: &str, bytes: &[u8]) {
            let _ = self.tx.send(Ev::Output(bytes.to_vec()));
        }
        fn exit(&self, _id: &str, code: Option<i32>) {
            let _ = self.tx.send(Ev::Exit(code));
        }
    }

    /// Spawn under the fork guard (`children::tests`): portable-pty forks, which would duplicate a
    /// port lock a stage test is holding.
    fn spawn_guarded(reg: &PtyRegistry<TestSink>, opts: SpawnOpts) -> Result<(), PtyError> {
        let _fork = crate::children::tests::forking();
        reg.spawn(opts)
    }

    fn sink() -> (TestSink, Receiver<Ev>) {
        let (tx, rx) = channel();
        (TestSink { tx }, rx)
    }

    #[test]
    fn cmdline_check_passes_a_realistic_spawn_and_names_the_oversized_argument() {
        // A persona-sized system prompt plus the inline mcp/settings JSON stays well inside budget.
        let ok = vec![
            "--model".to_string(),
            "opus".to_string(),
            "--append-system-prompt".to_string(),
            "p".repeat(8_000),
            "--mcp-config".to_string(),
            "{\"mcpServers\":{}}".to_string(),
        ];
        assert!(check_cmdline("claude", &ok).is_ok());

        let over = vec![
            "--model".to_string(),
            "opus".to_string(),
            "--append-system-prompt".to_string(),
            "p".repeat(CMDLINE_LIMIT + 1),
        ];
        let msg = check_cmdline("claude", &over).unwrap_err().to_string();
        assert!(msg.contains("--append-system-prompt"), "{msg}");
        assert!(msg.contains("editor/personas"), "{msg}");
        assert!(!msg.contains("failed to spawn pty"), "{msg}");
    }

    #[test]
    fn cmdline_check_runs_before_anything_is_allocated() {
        let (s, _rx) = sink();
        let registry = PtyRegistry::new(s);
        let nowhere = std::env::temp_dir().join("ludion-pty-no-such-folder");
        let nowhere = nowhere.to_string_lossy().into_owned();
        let err = registry
            .spawn(SpawnOpts {
                id: "too-long".to_string(),
                program: "claude".to_string(),
                args: vec!["x".repeat(CMDLINE_LIMIT + 1)],
                cwd: String::new(),
                env: EnvVars::Pairs(vec![("PATH".to_string(), nowhere)]),
                path_first: None,
                cols: 80,
                rows: 24,
            })
            .unwrap_err()
            .to_string();
        assert!(err.contains("over this OS's"), "{err}");
        assert!(registry.list().is_empty());
    }

    // A long-lived child that writes something first. Natural-exit children (`echo` and
    // friends) are NOT used here: headless, no terminal emulator answers ConPTY's initial
    // `\x1b[6n` cursor-position query, so such a child can stall and never exit — a real
    // xterm frontend replies and unblocks it. The deterministic path is spawn -> kill.
    //
    // The child must emit on its own, because only Windows gets output for free: ConPTY's
    // init handshake reaches the reader before the child writes a byte, while a unix pty
    // carries exactly what the child sends and a bare `sleep` sends nothing. So the unix
    // side echoes a token first, then sleeps — long-lived and observable on both.
    fn long_opts(id: &str) -> SpawnOpts {
        let (program, args) = if cfg!(windows) {
            (
                "ping",
                vec!["-n".to_string(), "60".to_string(), "127.0.0.1".to_string()],
            )
        } else {
            (
                "sh",
                vec!["-c".to_string(), "echo ready; sleep 60".to_string()],
            )
        };
        SpawnOpts {
            id: id.to_string(),
            program: program.to_string(),
            args,
            cwd: String::new(),
            env: EnvVars::Pairs(vec![("PATH".to_string(), system_path())]),
            path_first: None,
            cols: 80,
            rows: 24,
        }
    }

    /// The folder of the system's own programs, the only one some spawns may search.
    fn system_path() -> String {
        if cfg!(windows) {
            let root = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
            root.join("System32").to_string_lossy().into_owned()
        } else {
            "/bin".to_string()
        }
    }

    /// Wait for session `id` to end, answering ConPTY's cursor query: a short-lived child can
    /// stall until it is answered.
    fn run_to_the_end(reg: &PtyRegistry<TestSink>, rx: &Receiver<Ev>, id: &str) -> bool {
        let mut answered = false;
        wait_for(rx, Duration::from_secs(20), |e| {
            if matches!(e, Ev::Output(_)) && !answered {
                answered = reg.write(id, "\x1b[1;1R").is_ok();
            }
            matches!(e, Ev::Exit(_))
        })
        .is_some()
    }

    /// Block until an event satisfying `pred` arrives (returning it), or time out.
    fn wait_for(
        rx: &Receiver<Ev>,
        timeout: Duration,
        mut pred: impl FnMut(&Ev) -> bool,
    ) -> Option<Ev> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Ok(ev) = rx.recv_timeout(Duration::from_millis(200))
                && pred(&ev)
            {
                return Some(ev);
            }
        }
        None
    }

    #[test]
    fn spawn_forwards_output_write_resize_then_kill_exits_and_reaps() {
        let (s, rx) = sink();
        let reg = PtyRegistry::new(s);
        spawn_guarded(&reg, long_opts("s1")).unwrap();
        assert_eq!(reg.list(), vec!["s1".to_string()]);

        // Output plumbing: ConPTY's init handshake reliably reaches the reader/sink.
        match wait_for(&rx, Duration::from_secs(5), |e| matches!(e, Ev::Output(_))) {
            Some(Ev::Output(bytes)) => assert!(!bytes.is_empty(), "empty output chunk"),
            _ => panic!("no output was forwarded from the pty"),
        }

        // Write/resize succeed on a live session.
        reg.write("s1", "\r").unwrap();
        reg.resize("s1", 100, 40).unwrap();

        reg.kill("s1").unwrap();
        match wait_for(&rx, Duration::from_secs(10), |e| matches!(e, Ev::Exit(_))) {
            Some(Ev::Exit(_code)) => {}
            _ => panic!("kill did not produce an exit event"),
        }

        let deadline = Instant::now() + Duration::from_secs(2);
        while !reg.list().is_empty() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(reg.list().is_empty(), "session was not reaped after kill");

        // Reaped is not closed: the pseudoconsole outlives the session by however long the detached
        // closer takes. Gate that too, or the test passes while leaking a `conhost.exe`.
        //
        // This is the test that catches the cursor-query deadlock (`ConPty::drop`), because it is
        // the one that waits for output — i.e. the one whose session lives long enough for conhost
        // to ask the question. It closes in ~10 ms when the answer is sent and never at all when it
        // is not, so the budget is generous rather than tuned.
        assert!(
            reg.shutdown(Duration::from_secs(10)),
            "pseudoconsole was still open after the session was reaped"
        );
    }

    #[test]
    fn duplicate_id_is_rejected() {
        let (s, rx) = sink();
        let reg = PtyRegistry::new(s);
        spawn_guarded(&reg, long_opts("dup1")).unwrap();

        match spawn_guarded(&reg, long_opts("dup1")) {
            Err(PtyError::AlreadyLive(id)) => assert_eq!(id, "dup1"),
            other => panic!("expected AlreadyLive, got {other:?}"),
        }

        // `kill` only raises a flag, so returning here would end the test — and, under a one-process
        // -per-test runner, the whole process — before the waiter had killed the child or closed the
        // pseudoconsole. That is how this test used to leak an orphaned host on every CI run.
        reg.kill("dup1").unwrap();
        assert!(
            wait_for(&rx, Duration::from_secs(10), |e| matches!(e, Ev::Exit(_))).is_some(),
            "kill did not produce an exit event"
        );
        assert!(
            reg.shutdown(Duration::from_secs(10)),
            "pseudoconsole leaked"
        );
    }

    /// The regression gate for the leak itself: a registry closed with a session still live must
    /// close that session's pseudoconsole, with the caller killing nothing first.
    ///
    /// **Waiting for output is what makes this a gate.** A session torn down before conhost emits
    /// its cursor-position query closes cleanly even with the deadlock present, so a test that
    /// spawned and immediately shut down would pass either way (this one did, before the wait was
    /// added). The first output chunk IS that query, so it is the signal that the session has
    /// reached the state that used to hang forever.
    ///
    /// It asserts on our own open-pseudoconsole count, never the OS process table: the CI agents and
    /// dev boxes this runs on have unrelated `conhost.exe` processes coming and going, and a flaky
    /// test is a P0 bug.
    #[test]
    fn shutdown_closes_a_pseudoconsole_that_asked_for_the_cursor() {
        let (s, rx) = sink();
        let reg = PtyRegistry::new(s);
        spawn_guarded(&reg, long_opts("live")).unwrap();
        assert_eq!(reg.open_cons.load(Ordering::SeqCst), 1);
        assert!(
            wait_for(&rx, Duration::from_secs(5), |e| matches!(e, Ev::Output(_))).is_some(),
            "no output from the pty — the session never reached the handshake this gates"
        );

        assert!(
            reg.shutdown(Duration::from_secs(10)),
            "shutdown did not drain a live session"
        );
        assert!(reg.list().is_empty());
        assert_eq!(reg.open_cons.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn write_and_resize_on_missing_session_error() {
        let (s, _rx) = sink();
        let reg = PtyRegistry::new(s);
        assert!(matches!(
            reg.write("ghost", "x"),
            Err(PtyError::NoSession(_))
        ));
        assert!(matches!(
            reg.resize("ghost", 10, 10),
            Err(PtyError::NoSession(_))
        ));
        assert!(matches!(reg.kill("ghost"), Err(PtyError::NoSession(_))));
    }

    /// A scratch tree for the program lookup: a project (the terminal's folder), a `bin` folder
    /// standing for an installed tool, and a home, so that no spawn reaches the owner's tools.
    struct Lookup {
        base: PathBuf,
        project: PathBuf,
        bin: PathBuf,
        /// The spawn's `path_first`.
        first: Option<String>,
        /// Variables of the spawn beside `PATH` and the home.
        extra: Vec<(String, String)>,
    }

    impl Lookup {
        fn new(tag: &str) -> Self {
            let base =
                std::env::temp_dir().join(format!("ludion-lookup-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&base);
            let (project, bin) = (base.join("project"), base.join("bin"));
            for dir in [&project, &bin, &base.join("home")] {
                std::fs::create_dir_all(dir).unwrap();
            }
            Self {
                base,
                project,
                bin,
                first: None,
                extra: Vec::new(),
            }
        }

        /// Run `program` in a terminal opened in the project, with `path` as its `PATH`, to its end.
        fn run(&self, program: &str, args: &[&str], path: &OsStr) -> Result<(), PtyError> {
            let (s, rx) = sink();
            let reg = PtyRegistry::new(s);
            let home = self.base.join("home").to_string_lossy().into_owned();
            let opts = SpawnOpts {
                id: "lookup".to_string(),
                program: program.to_string(),
                args: args.iter().map(|a| a.to_string()).collect(),
                cwd: self.project.to_string_lossy().into_owned(),
                env: EnvVars::Pairs(
                    [
                        ("PATH".to_string(), path.to_string_lossy().into_owned()),
                        ("HOME".to_string(), home.clone()),
                        ("USERPROFILE".to_string(), home),
                    ]
                    .into_iter()
                    .chain(self.extra.clone())
                    .collect(),
                ),
                path_first: self.first.clone(),
                cols: 80,
                rows: 24,
            };
            // Nothing but a scratch program, or the system's shell, may be what this starts.
            let first = self.first.iter().map(PathBuf::from);
            let searched = std::env::join_paths(first.chain(std::env::split_paths(path))).unwrap();
            let pathext = std::env::var_os("PATHEXT");
            if let Some(file) = find_program(program, &searched, pathext.as_deref()) {
                assert!(
                    file.starts_with(&self.base) || file.starts_with(system_path()),
                    "`{program}` resolves outside the scratch: {}",
                    file.display()
                );
            }
            // Some shells that run tests already set this; the editor's environment does not.
            let mut base = editor_command(program);
            base.env_remove("NoDefaultCurrentDirectoryInExePath");
            {
                let _fork = crate::children::tests::forking();
                reg.spawn_from(base, opts)?;
            }
            assert!(
                run_to_the_end(&reg, &rx, "lookup"),
                "`{program}` did not exit"
            );
            Ok(())
        }
    }

    impl Drop for Lookup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    /// A script in `dir` that leaves `ran.txt` beside itself.
    #[cfg(windows)]
    fn plant(dir: &Path, file: &str) {
        std::fs::create_dir_all(dir).unwrap();
        if file.ends_with(".exe") {
            // A real executable: the shell itself, told by its arguments to leave the marker.
            let cmd = Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32/cmd.exe");
            std::fs::copy(cmd, dir.join(file)).unwrap();
        } else {
            std::fs::write(dir.join(file), "@echo off\r\necho ran>\"%~dp0ran.txt\"\r\n").unwrap();
        }
    }

    #[cfg(unix)]
    fn plant(dir: &Path, file: &str) {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::create_dir_all(dir).unwrap();
        let marker = dir.join("ran.txt");
        let script = format!("#!/bin/sh\necho ran > '{}'\n", marker.display());
        std::fs::write(dir.join(file), script).unwrap();
        let mode = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(dir.join(file), mode).unwrap();
    }

    /// The `PATH`s a case runs under, each with the project folder that would be run from: a plain
    /// one, one with `.` and an empty entry, one with a relative folder.
    fn paths(t: &Lookup) -> [(PathBuf, OsString); 3] {
        let mut system = vec![t.bin.clone()];
        if cfg!(windows) {
            system.push(Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32"));
        }
        let with = |first: &[&str]| {
            let entries = first.iter().map(PathBuf::from).chain(system.clone());
            std::env::join_paths(entries).unwrap()
        };
        [
            (t.project.clone(), with(&[])),
            (t.project.clone(), with(&[".", ""])),
            (t.project.join("tools"), with(&["tools"])),
        ]
    }

    /// Start `program` over a project that holds `planted` and assert that only the installed
    /// `installed` ran.
    fn only_the_installed_one_runs(planted: &str, installed: &str, through_cmd: bool) {
        let stem = installed.split('.').next().unwrap();
        for case in 0..3 {
            let t = Lookup::new(&format!("{planted}-{through_cmd}-{case}"));
            let (dir, path) = paths(&t)[case].clone();
            plant(&dir, planted);
            plant(&t.bin, installed);
            // Read by a planted or installed `.exe`; a script ignores them.
            let marker = ["/d", "/c", "copy nul ran.txt"];
            let mut args: Vec<&str> = Vec::new();
            let program = if through_cmd {
                args.extend(["/d", "/c", stem]);
                "cmd.exe"
            } else {
                stem
            };
            if cfg!(windows) {
                args.extend(marker);
            }
            t.run(program, &args, &path).unwrap();
            assert!(
                !dir.join("ran.txt").exists() && !t.project.join("ran.txt").exists(),
                "the project's `{planted}` ran (PATH case {case}, through cmd: {through_cmd})"
            );
            assert!(
                t.bin.join("ran.txt").exists(),
                "the installed `{installed}` did not run (PATH case {case}, through cmd: {through_cmd})"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_terminal_never_starts_the_projects_program() {
        // Windows' direct start takes no file from the terminal's folder by itself; these rows
        // hold that.
        for planted in ["claude.cmd", "claude.bat", "claude.exe"] {
            only_the_installed_one_runs(planted, "claude.cmd", false);
        }
    }

    #[cfg(windows)]
    #[test]
    fn cmd_in_a_terminal_never_starts_the_projects_program() {
        for planted in ["claude.cmd", "claude.bat", "claude.exe"] {
            only_the_installed_one_runs(planted, "claude.cmd", true);
        }
        for planted in ["opencode.cmd", "opencode.bat"] {
            only_the_installed_one_runs(planted, "opencode.cmd", true);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_terminal_never_starts_the_projects_program() {
        for name in ["claude", "opencode"] {
            only_the_installed_one_runs(name, name, false);
        }
    }

    /// Under a `PATH` with `.` and an empty entry, the folder put first still wins, and nothing of
    /// the project runs, started directly or (on Windows) by the shell in the terminal.
    #[test]
    fn the_folder_put_first_wins_and_relative_entries_stay_dropped() {
        let direct = ("claude", Vec::new());
        let through_cmd = ("cmd.exe", vec!["/d", "/c", "claude"]);
        let mut cases = vec![direct];
        if cfg!(windows) {
            cases.push(through_cmd);
        }
        for (i, (program, args)) in cases.into_iter().enumerate() {
            let mut t = Lookup::new(&format!("first-{i}"));
            let (first, name) = (t.base.join("first"), installed_name());
            plant(&first, name);
            plant(&t.bin, name);
            plant(&t.project, name);
            t.first = Some(first.to_string_lossy().into_owned());
            let path = paths(&t)[1].1.clone();
            t.run(program, &args, &path).unwrap();
            assert!(first.join("ran.txt").exists(), "{program}");
            assert!(!t.bin.join("ran.txt").exists(), "{program}");
            assert!(!t.project.join("ran.txt").exists(), "{program}");
        }
    }

    #[test]
    fn a_relative_folder_is_not_put_on_path() {
        let mut t = Lookup::new("first-relative");
        plant(&t.project.join("tools"), installed_name());
        t.first = Some("tools".to_string());
        let path = paths(&t)[0].1.clone();
        let err = t.run("claude", &[], &path).unwrap_err().to_string();
        assert!(err.contains("not an absolute folder"), "{err}");
        assert!(!t.project.join("tools").join("ran.txt").exists());
    }

    fn installed_name() -> &'static str {
        if cfg!(windows) {
            "claude.cmd"
        } else {
            "claude"
        }
    }

    #[test]
    fn a_program_that_is_not_in_path_is_named() {
        let t = Lookup::new("missing");
        plant(&t.project, installed_name());
        let path = std::env::join_paths([Path::new("."), &t.bin]).unwrap();
        let err = t.run("claude", &[], &path).unwrap_err().to_string();
        assert!(err.contains("`claude` was not found in PATH"), "{err}");
        assert!(!t.project.join("ran.txt").exists());
    }

    /// The arguments that make a copy of this test binary run [`probe_child`]; what follows them
    /// is left to it.
    const PROBE: [&str; 4] = ["--exact", "pty::tests::probe_child", "--nocapture", "--"];

    /// A terminal's program for the tests: writes what it was started with to the file that
    /// `LUDION_PTY_PROBE` names.
    #[test]
    fn probe_child() {
        let Some(out) = std::env::var_os("LUDION_PTY_PROBE") else {
            return;
        };
        let args: Vec<String> = std::env::args().skip_while(|a| a != "--").skip(1).collect();
        let var = |name| std::env::var(name).unwrap_or_default();
        let seen = serde_json::json!({
            "args": args,
            "PATH": var("PATH"),
            "mark": var("LUDION_PTY_MARK"),
            "claude": std::env::vars()
                .filter(|(name, _)| {
                    SESSION.contains(&name.as_str()) || KEPT.contains(&name.as_str())
                })
                .collect::<std::collections::BTreeMap<_, _>>(),
        });
        std::fs::write(out, seen.to_string()).unwrap();
    }

    /// Copy this test binary to `file`.
    fn probe_at(file: &Path) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::copy(std::env::current_exe().unwrap(), file).unwrap();
    }

    fn seen(dir: &Path) -> serde_json::Value {
        let text = std::fs::read_to_string(dir.join("seen.json")).expect("the program ran");
        serde_json::from_str(&text).unwrap()
    }

    /// `claude` as npm installs it in `bin`: a shell script, the batch file Windows runs, and,
    /// with `exe`, the package's program. The batch file leaves `ran.txt` when it runs.
    #[cfg(windows)]
    fn npm_claude(t: &mut Lookup, exe: bool) {
        std::fs::write(t.bin.join("claude"), "#!/bin/sh\nexit 1\n").unwrap();
        plant(&t.bin, "claude.cmd");
        if exe {
            probe_at(
                &t.bin
                    .join("node_modules/@anthropic-ai/claude-code/bin/claude.exe"),
            );
        }
        t.extra = vec![("LUDION_PTY_PROBE".to_string(), "seen.json".to_string())];
    }

    /// Arguments of the kinds `cmd` cuts or reads as its own syntax.
    #[cfg(windows)]
    const HOSTILE_TO_CMD: [&str; 7] = [
        "--append-system-prompt",
        "one\r\ntwo\nthree \"four\" & five",
        "--mcp-config",
        r#"{"mcpServers":{"a":{"command":"b c"}}}"#,
        "--settings",
        "100% %PATH% | < > ^ !",
        "--last",
    ];

    #[cfg(windows)]
    #[test]
    fn an_npm_claude_receives_every_argument_unchanged() {
        let mut t = Lookup::new("npm");
        npm_claude(&mut t, true);
        let path = paths(&t)[0].1.clone();
        let args: Vec<&str> = PROBE.into_iter().chain(HOSTILE_TO_CMD).collect();
        t.run("claude", &args, &path).unwrap();
        assert_eq!(seen(&t.project)["args"], serde_json::json!(HOSTILE_TO_CMD));
        assert!(!t.bin.join("ran.txt").exists(), "the batch file ran");
    }

    #[cfg(windows)]
    #[test]
    fn an_npm_claude_without_its_program_is_refused_those_arguments() {
        let mut t = Lookup::new("npm-bare");
        npm_claude(&mut t, false);
        let path = paths(&t)[0].1.clone();
        let err = t.run("claude", &HOSTILE_TO_CMD, &path).unwrap_err();
        let err = err.to_string();
        assert!(
            err.contains("claude.cmd") || err.contains("claude.CMD"),
            "{err}"
        );
        assert!(err.contains("native installer"), "{err}");
        assert!(!t.bin.join("ran.txt").exists(), "the batch file ran");
    }

    #[cfg(windows)]
    #[test]
    fn a_batch_file_is_refused_each_character_cmd_would_act_on() {
        for file in ["tool.cmd", "tool.bat"] {
            let t = Lookup::new(&format!("batch-{file}"));
            plant(&t.bin, file);
            let path = paths(&t)[0].1.clone();
            for bad in ['\n', '\r', '"', '%', '&', '|', '<', '>', '^'] {
                let arg = format!("a{bad}b");
                let err = t.run("tool", &["fine", &arg], &path);
                assert!(err.is_err(), "{file} took {bad:?}");
                assert!(!t.bin.join("ran.txt").exists(), "{file} ran with {bad:?}");
            }
            t.run("tool", &["two words", "--flag=1"], &path).unwrap();
            assert!(t.bin.join("ran.txt").exists(), "{file} did not run");
        }
    }

    #[cfg(windows)]
    #[test]
    fn an_extension_is_tried_before_the_bare_name_in_each_folder() {
        let t = Lookup::new("order");
        let (a, b) = (t.base.join("a"), t.base.join("b"));
        for dir in [&a, &b] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(a.join("tool"), "").unwrap();
        std::fs::write(b.join("tool.cmd"), "").unwrap();
        let path = std::env::join_paths([&a, &b]).unwrap();
        let find = || find_program("tool", &path, Some(OsStr::new(".EXE;.cmd"))).unwrap();
        assert_eq!(find(), a.join("tool"), "the folders keep their order");
        std::fs::write(a.join("tool.cmd"), "").unwrap();
        assert_eq!(find(), a.join("tool.cmd"));
    }

    /// What a claude session puts in the environment of what it starts, `CLAUDECODE` first.
    const SESSION: [&str; 12] = [
        "CLAUDECODE",
        "CLAUDE_PID",
        "CLAUDE_EFFORT",
        "CLAUDE_CODE_ENTRYPOINT",
        "CLAUDE_CODE_EXECPATH",
        "CLAUDE_CODE_SESSION_ID",
        "CLAUDE_CODE_CHILD_SESSION",
        "CLAUDE_CODE_CHILD_NOTES_DIR",
        "CLAUDE_CODE_SESSION_ATTENDED",
        "CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS",
        "CLAUDE_CODE_MESSAGING_SOCKET",
        "CLAUDE_CODE_MESSAGING_TOKEN",
    ];

    /// The user's own settings among what a claude user sets: these stay.
    const KEPT: [&str; 3] = ["CLAUDE_CONFIG_DIR", "ANTHROPIC_API_KEY", "HTTPS_PROXY"];

    /// What a terminal's program sees when the editor was started with a marker, a `PATH` holding
    /// that program, a user's claude setting and the variables of a claude session, `CLAUDECODE`
    /// among them only when `in_claude`. Every value of the session is a stand-in.
    fn seen_from_an_editor(t: &Lookup, in_claude: bool) -> (serde_json::Value, OsString) {
        let probe = format!("ludion-env-probe{}", std::env::consts::EXE_SUFFIX);
        probe_at(&t.bin.join(probe));
        let path = std::env::join_paths([t.bin.clone(), PathBuf::from(system_path())]).unwrap();
        let home = t.base.join("home");
        let mut editor =
            crate::children::tests::child_of("pty::tests::editor_child", "LUDION_PTY_EDITOR");
        editor
            .env("PATH", &path)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("LUDION_PTY_PROJECT", &t.project)
            .env("LUDION_PTY_PROBE", "seen.json")
            .env("LUDION_PTY_MARK", "set for the editor");
        for name in KEPT.into_iter().chain(SESSION) {
            editor.env(name, "stand-in");
        }
        if !in_claude {
            editor.env_remove("CLAUDECODE");
        }
        let out = crate::children::HostChildren::default()
            .run(editor, Duration::from_secs(60))
            .unwrap();
        assert_eq!(
            out.code,
            Some(0),
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (seen(&t.project), path)
    }

    /// The terminal's program is found through, and sees, the `PATH` and the variables of the
    /// editor's own process.
    #[test]
    fn a_terminal_gets_the_environment_the_editor_was_started_with() {
        let t = Lookup::new("env");
        let (seen, path) = seen_from_an_editor(&t, false);
        assert_eq!(seen["mark"], "set for the editor");
        assert_eq!(seen["PATH"], path.to_str().unwrap());
        // Outside a claude session these are the user's own.
        assert_eq!(seen["claude"]["CLAUDE_CODE_SESSION_ID"], "stand-in");
    }

    /// An editor started from a claude session does not pass that session on to its terminal; the
    /// user's claude settings stay.
    #[test]
    fn a_terminal_takes_over_no_outer_claude_session() {
        let t = Lookup::new("session");
        let (seen, _) = seen_from_an_editor(&t, true);
        assert_eq!(
            seen["claude"],
            serde_json::json!({
                "ANTHROPIC_API_KEY": "stand-in",
                "CLAUDE_CONFIG_DIR": "stand-in",
                "HTTPS_PROXY": "stand-in",
            })
        );
    }

    /// The editor of [`a_terminal_gets_the_environment_the_editor_was_started_with`].
    #[test]
    fn editor_child() {
        let Some(project) = std::env::var_os("LUDION_PTY_PROJECT") else {
            return;
        };
        if std::env::var_os("LUDION_PTY_EDITOR").is_none() {
            return;
        }
        let path = std::env::var_os("PATH").unwrap();
        let pathext = std::env::var_os("PATHEXT");
        if let Some(file) = find_program("ludion-env-probe", &path, pathext.as_deref()) {
            let scratch = Path::new(&project).parent().unwrap();
            assert!(file.starts_with(scratch), "{}", file.display());
        }
        let (s, rx) = sink();
        let reg = PtyRegistry::new(s);
        let opts = SpawnOpts {
            id: "env".to_string(),
            program: "ludion-env-probe".to_string(),
            args: PROBE.iter().map(|a| a.to_string()).collect(),
            cwd: project.to_string_lossy().into_owned(),
            env: EnvVars::default(),
            path_first: None,
            cols: 80,
            rows: 24,
        };
        spawn_guarded(&reg, opts).unwrap();
        assert!(run_to_the_end(&reg, &rx, "env"), "the program did not exit");
    }

    /// An `opencode` for the version question: on unix the shell script `unix`, on Windows the batch
    /// file lines `windows`.
    fn fake_opencode(dir: &Path, unix: &str, windows: &str) {
        std::fs::create_dir_all(dir).unwrap();
        let (name, text) = if cfg!(windows) {
            ("opencode.cmd", format!("@echo off\r\n{windows}\r\n"))
        } else {
            ("opencode", format!("#!/bin/sh\n{unix}\n"))
        };
        let file = dir.join(name);
        std::fs::write(&file, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    /// The command the version question starts from, with `path` as its `PATH`, so that no
    /// `opencode` of the machine is reached.
    fn version_command(path: &OsStr) -> CommandBuilder {
        let program = if cfg!(windows) { "cmd.exe" } else { "opencode" };
        let mut base = editor_command(program);
        base.env("PATH", path);
        base
    }

    /// Ask for the version in `project` with `bin_dir` first and `path` behind it.
    fn asked_version(
        project: &Path,
        bin_dir: &Path,
        path: &OsStr,
        deadline: Duration,
    ) -> Option<String> {
        version_of(
            &HostChildren::default(),
            version_command(path),
            &project.to_string_lossy(),
            &bin_dir.to_string_lossy(),
            deadline,
        )
    }

    #[test]
    fn the_version_is_what_the_terminals_opencode_says() {
        let t = Lookup::new("version");
        fake_opencode(
            &t.bin,
            "[ \"$1\" = --version ] && echo 'opencode v2.0.24'",
            "if \"%1\"==\"--version\" echo opencode v2.0.24",
        );
        let behind = t.base.join("behind");
        fake_opencode(&behind, "echo 1.0.0", "echo 1.0.0");
        let path = std::env::join_paths([behind, PathBuf::from(system_path())]).unwrap();
        let said = asked_version(&t.project, &t.bin, &path, Duration::from_secs(20));
        assert_eq!(said.as_deref(), Some("opencode v2.0.24"));
    }

    #[test]
    fn an_opencode_that_fails_has_no_version() {
        let t = Lookup::new("version-failure");
        fake_opencode(&t.bin, "echo 1.19.6\nexit 1", "echo 1.19.6\r\nexit /b 1");
        let path = OsString::from(system_path());
        assert_eq!(
            asked_version(&t.project, &t.bin, &path, Duration::from_secs(20)),
            None
        );
    }

    #[test]
    fn an_opencode_that_hangs_has_no_version() {
        let t = Lookup::new("version-hang");
        fake_opencode(
            &t.bin,
            "echo 1.19.6\nsleep 30",
            "echo 1.19.6\r\nping -n 30 127.0.0.1 >nul",
        );
        let path = OsString::from(system_path());
        let started = Instant::now();
        assert_eq!(
            asked_version(&t.project, &t.bin, &path, Duration::from_secs(1)),
            None
        );
        assert!(started.elapsed() < Duration::from_secs(15));
    }

    /// The question runs in the project's folder, so a relative entry would find what it holds.
    #[test]
    fn the_version_is_not_asked_through_a_relative_path_entry() {
        let t = Lookup::new("version-relative");
        fake_opencode(&t.project.join("tools"), "echo 1.0.0", "echo 1.0.0");
        let path = std::env::join_paths(["tools".into(), PathBuf::from(system_path())]).unwrap();
        assert_eq!(
            asked_version(&t.project, &t.bin, &path, Duration::from_secs(20)),
            None
        );
    }

    /// A folder that is not trusted starts no process; a trusted one is where the question runs.
    #[test]
    fn the_version_is_asked_only_in_a_trusted_project_and_from_its_folder() {
        use crate::trust::tests::{manifest, say_yes, scratch_trust};

        let t = Lookup::new("version-trust");
        manifest(&t.project);
        // The folder it ran in gets a marker, and answers for itself.
        fake_opencode(
            &t.bin,
            ": > ran.txt\ncat version.txt",
            "type nul > ran.txt\r\ntype version.txt",
        );
        std::fs::write(t.project.join("version.txt"), "1.19.6\n").unwrap();
        let path = OsString::from(system_path());
        let trust = scratch_trust(&t.base);
        let ask = |dir: &Path| {
            let _fork = crate::children::tests::forking();
            version_in_trusted(
                &trust,
                &HostChildren::default(),
                version_command(&path),
                &dir.to_string_lossy(),
                &t.bin.to_string_lossy(),
                Duration::from_secs(20),
            )
        };

        for dir in [t.project.as_path(), Path::new("")] {
            let err = ask(dir).unwrap_err();
            assert!(err.contains("is not trusted to run"), "{err}");
        }
        assert!(!t.project.join("ran.txt").exists() && !t.bin.join("ran.txt").exists());

        say_yes(&trust, &t.project);
        assert_eq!(ask(&t.project).unwrap().as_deref(), Some("1.19.6"));
        assert!(t.project.join("ran.txt").exists());
    }

    #[test]
    fn a_terminal_opens_only_in_a_project_somebody_said_yes_to() {
        use crate::trust::tests::{manifest, say_yes, scratch_trust};

        let t = Lookup::new("trust");
        manifest(&t.project);
        plant(&t.bin, installed_name());
        let stand_in = std::fs::read(t.bin.join(installed_name())).unwrap();
        let path = paths(&t)[0].1.clone();
        let pathext = std::env::var_os("PATHEXT");
        let found = find_program("claude", &path, pathext.as_deref()).unwrap();
        assert!(found.starts_with(&t.bin), "{}", found.display());
        assert_eq!(std::fs::read(&found).unwrap(), stand_in);

        let trust = scratch_trust(&t.base);
        let (s, rx) = sink();
        let reg = PtyRegistry::new(s);
        let home = t.base.join("home").to_string_lossy().into_owned();
        let opts = |cwd: &Path| SpawnOpts {
            id: "trust".to_string(),
            program: "claude".to_string(),
            args: Vec::new(),
            cwd: cwd.to_string_lossy().into_owned(),
            env: EnvVars::Pairs(vec![
                ("PATH".to_string(), path.to_string_lossy().into_owned()),
                ("HOME".to_string(), home.clone()),
                ("USERPROFILE".to_string(), home.clone()),
            ]),
            path_first: None,
            cols: 80,
            rows: 24,
        };
        let spawn = |opts: SpawnOpts| {
            let _fork = crate::children::tests::forking();
            spawn_trusted(&trust, &reg, opts)
        };
        let marker = t.bin.join("ran.txt");

        for cwd in [t.project.as_path(), Path::new(""), &t.bin] {
            let err = spawn(opts(cwd)).unwrap_err();
            assert!(err.contains("is not trusted to run"), "{err}");
        }
        assert!(reg.list().is_empty() && !marker.exists());

        say_yes(&trust, &t.project);
        spawn(opts(&t.project)).unwrap();
        assert!(run_to_the_end(&reg, &rx, "trust"), "it did not exit");
        assert!(marker.exists());

        std::fs::remove_file(&marker).unwrap();
        std::fs::write(t.project.join(".mcp.json"), "{}").unwrap();
        let err = spawn(opts(&t.project)).unwrap_err();
        assert!(err.contains("agent settings"), "{err}");
        assert!(!marker.exists());
    }

    /// The shape of a program installed as a batch file: the terminal's own child is `cmd`, and
    /// what does the work is a process under it, which would still be writing seconds later. The
    /// terminal to close starts last, so that a wait to start another cannot outlast its program.
    #[cfg(windows)]
    #[test]
    fn closing_a_terminal_ends_what_its_program_started() {
        let t = Lookup::new("tree");
        let slashed = |name: &str| t.base.join(name).display().to_string();
        std::fs::write(
            t.bin.join("standin.cmd"),
            "@echo off\r\ncmd /d /c \"%~dp0work.cmd\" %STANDIN%\r\n",
        )
        .unwrap();
        std::fs::write(
            t.bin.join("work.cmd"),
            format!(
                "@echo off\r\necho x> \"{base}\\started-%1\"\r\nping -n 16 127.0.0.1 >nul\r\n\
                 echo x> \"{base}\\late-%1\"\r\n",
                base = t.base.display()
            ),
        )
        .unwrap();
        let path = std::env::join_paths([t.bin.as_os_str(), system_path().as_ref()]).unwrap();
        let opts = |id: &str| SpawnOpts {
            id: id.to_string(),
            program: "standin".to_string(),
            args: Vec::new(),
            cwd: t.base.to_string_lossy().into_owned(),
            env: EnvVars::Pairs(vec![
                ("PATH".to_string(), path.to_string_lossy().into_owned()),
                ("STANDIN".to_string(), id.to_string()),
            ]),
            path_first: None,
            cols: 80,
            rows: 24,
        };
        let found = find_program("standin", &path, Some(".CMD".as_ref())).unwrap();
        assert!(found.starts_with(&t.bin), "{}", found.display());
        let started = |reg: &PtyRegistry<TestSink>, id: &str| {
            // The pseudoconsole can stall its program until the cursor query is answered.
            std::thread::sleep(Duration::from_millis(500));
            let _ = reg.write(id, "\x1b[1;1R");
            let deadline = Instant::now() + Duration::from_secs(20);
            while !Path::new(&slashed(&format!("started-{id}"))).exists() {
                assert!(Instant::now() < deadline, "`{id}` never started");
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        let late = |id: &str| Path::new(&slashed(&format!("late-{id}"))).exists();

        let (s, _rx) = sink();
        let reg = PtyRegistry::new(s);
        for id in ["other", "killed"] {
            spawn_guarded(&reg, opts(id)).unwrap();
            started(&reg, id);
        }
        reg.kill("killed").unwrap();
        std::thread::sleep(Duration::from_secs(18));
        assert!(!late("killed"), "a program outlived its closed terminal");
        assert!(late("other"), "the other terminal did not go on");

        spawn_guarded(&reg, opts("shut")).unwrap();
        started(&reg, "shut");
        assert!(reg.shutdown(Duration::from_secs(10)), "it did not drain");
        std::thread::sleep(Duration::from_secs(18));
        assert!(!late("shut"), "a program outlived the editor's shutdown");
    }

    const TEST_MANIFEST: &str = "name = \"t\"\ndefault_scene = \"scenes/main.yaml\"\n";

    #[test]
    fn write_editor_context_writes_atomically() {
        let dir = std::env::temp_dir().join(format!("ludion-pty-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ludion.toml"), TEST_MANIFEST).unwrap();
        let cwd = dir.to_string_lossy().to_string();

        write_editor_context(cwd.clone(), r#"{"a":1}"#.to_string()).unwrap();
        let written =
            std::fs::read_to_string(Path::new(&cwd).join(".ludion").join("editor-context.json"))
                .unwrap();
        assert_eq!(written, r#"{"a":1}"#);

        // A second write replaces the file in place (rename-over-existing).
        write_editor_context(cwd.clone(), r#"{"a":2}"#.to_string()).unwrap();
        let written =
            std::fs::read_to_string(Path::new(&cwd).join(".ludion").join("editor-context.json"))
                .unwrap();
        assert_eq!(written, r#"{"a":2}"#);

        // `read_editor_file` round-trips a written file and errors (not panics) on a missing one.
        assert_eq!(
            read_editor_file(
                Path::new(&cwd)
                    .join(".ludion")
                    .join("editor-context.json")
                    .to_string_lossy()
                    .into_owned()
            )
            .unwrap(),
            r#"{"a":2}"#
        );
        assert!(
            read_editor_file(
                Path::new(&cwd)
                    .join("nope.json")
                    .to_string_lossy()
                    .into_owned()
            )
            .is_err()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stat_and_write_editor_file_round_trip_atomically() {
        let dir = std::env::temp_dir().join(format!("ludion-file-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ludion.toml"), TEST_MANIFEST).unwrap();
        let path = dir.join("movement.rs");
        let path_s = path.to_string_lossy().into_owned();

        // Stat on a missing file is an error, not a panic.
        assert!(stat_editor_file(path_s.clone()).is_err());

        // Write returns a plausible mtime and lands the exact bytes; the temp sibling is gone.
        let first = write_editor_file(path_s.clone(), "fn a() {}\n".to_string(), None).unwrap();
        assert!(first.mtime_ms > 0.0);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "fn a() {}\n");
        assert!(no_tmp_left(&dir), "temp file was left behind");

        // Stat matches the write's reported mtime (same underlying file), and a second write
        // replaces the content in place.
        let statted = stat_editor_file(path_s.clone()).unwrap();
        assert_eq!(statted.mtime_ms, first.mtime_ms);
        write_editor_file(path_s.clone(), "fn b() {}\n".to_string(), None).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "fn b() {}\n");

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn no_tmp_left(dir: &Path) -> bool {
        std::fs::read_dir(dir)
            .unwrap()
            .all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".tmp"))
    }

    #[test]
    fn create_new_writes_a_fresh_path_and_never_replaces_an_existing_file() {
        let dir = std::env::temp_dir().join(format!("ludion-file-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ludion.toml"), TEST_MANIFEST).unwrap();
        let path = dir.join("p.yaml");
        let path_s = path.to_string_lossy().into_owned();
        write_editor_file(path_s.clone(), "one\n".into(), Some(true)).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\n");
        assert!(no_tmp_left(&dir));
        let err = write_editor_file(path_s, "two\n".into(), Some(true)).unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\n");
        assert!(no_tmp_left(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_editor_file_creates_missing_parent_dirs() {
        let dir = std::env::temp_dir().join(format!("ludion-file-parent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ludion.toml"), TEST_MANIFEST).unwrap();
        let path = dir.join("a").join("b").join("file.txt");
        write_editor_file(
            path.to_string_lossy().into_owned(),
            "hi\n".to_string(),
            None,
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hi\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_editor_file_outside_every_root_is_refused_and_creates_nothing() {
        let dir = std::env::temp_dir().join(format!("ludion-file-outside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a").join("file.txt");
        let err = write_editor_file(path.to_string_lossy().into_owned(), "x".to_string(), None)
            .unwrap_err();
        assert!(err.contains("outside the engine checkout"), "{err}");
        assert!(!dir.join("a").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn editor_paths_resolves_repo_layout() {
        let paths = editor_paths().unwrap();
        // The relay/persona paths hang off the resolved repo root.
        assert!(paths.personas_dir.starts_with(&paths.repo_root));
        assert!(paths.relay_script.starts_with(&paths.repo_root));
        assert!(paths.relay_script.ends_with("statusline-relay.mjs"));
        assert!(paths.personas_dir.ends_with("personas"));
    }
}
