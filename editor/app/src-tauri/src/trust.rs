//! Which project folders the human has said may run.
//!
//! A project may come from a stranger, and using one runs its code: the game build, the Generation
//! verbs, and what claude or opencode take from the folder. The host starts none of them until the
//! human has said yes for that folder. The answers are kept in the editor's config folder, outside
//! every project.
//!
//! Two levels. A folder on the list may be built. An agent terminal also needs the project's agent
//! settings ([`AGENT_FILES`] and the trees beside them) to be the ones the human was shown; they are
//! read again right before the terminal starts. What the agent reads after that read is its own.
//!
//! A link among those files is compared by name and target, never followed.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::children::HostChildren;

// The frontend's `shell/trust.ts` matches this fragment of every refusal; keep the two in step.
const REFUSAL: &str = "is not trusted to run";

const LIST: &str = "trusted-projects.json";
/// Stem of a list that could not be read, set aside and never removed.
const BROKEN: &str = "trusted-projects.broken-";
const VERSION: u32 = 1;

/// Files of a folder that claude or opencode take settings from.
const AGENT_FILES: [&str; 5] = [
    "opencode.json",
    "opencode.jsonc",
    "tui.json",
    "tui.jsonc",
    ".mcp.json",
];
/// The trees of `.claude` the same holds for, beside its two settings files.
const CLAUDE_TREES: [&str; 4] = ["agents", "commands", "hooks", "skills"];
const LOCAL_SETTINGS: &str = "settings.local.json";

/// What opencode writes into a project's `.opencode` itself when it starts (its `config/config.ts`,
/// `ensureGitignore` and the install of its plugin package).
const OPENCODE_WRITES: [&str; 4] = [
    ".gitignore",
    "node_modules",
    "package-lock.json",
    "bun.lock",
];
const OPENCODE_PACKAGE: &str = "@opencode-ai/plugin";
/// What opencode inserts after the first brace of a config file that names no schema.
const OPENCODE_SCHEMA: &str = "\n  \"$schema\": \"https://opencode.ai/config.json\",";

/// Far above what an honest project holds, `node_modules` left out.
const MAX_FILES: usize = 10_000;
const MAX_BYTES: u64 = 256 * 1024 * 1024;
const GIT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    /// Canonical path of the folder that holds `ludion.toml`.
    path: String,
    /// The agent files the human said yes to; `None` when they were never shown.
    agent_files: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct List {
    version: u32,
    projects: Vec<Entry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TrustState {
    Trusted,
    Unknown,
    AgentFilesChanged,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustReport {
    pub state: TrustState,
    /// The project folder, to show.
    pub path: String,
    /// The agent files there are, from the project folder.
    pub files: Vec<String>,
    /// Stands for the files and their whole contents; [`Trust::trust`] takes it back.
    pub seen: String,
    /// What the list records and compares: `seen`, less what a later change may leave out.
    #[serde(skip)]
    agreed: String,
    /// Why the agent files cannot be compared: then no yes opens an agent terminal.
    pub problem: Option<String>,
    /// Why a yes holds only until the editor closes.
    pub notice: Option<String>,
    /// Whether agent files were shown for this project before.
    pub shown_before: bool,
}

enum Loaded {
    /// No list was ever written.
    Missing,
    List(Vec<Entry>),
    /// Why nothing can be read now; the file is left as it is.
    Unreadable(String),
}

pub struct Trust {
    /// The editor's config folder; `None` when the system names none.
    config: Option<PathBuf>,
    /// Where git is started: a folder whose settings are the editor's own.
    engine: PathBuf,
    /// The user's home, whose own agent settings belong to no project under it.
    home: Option<PathBuf>,
    /// The `PATH` git is looked up in.
    path: OsString,
    /// Variables of git beside the editor's own.
    git_env: Vec<(String, String)>,
    children: Arc<HostChildren>,
    /// Answers that could not be written, and the lock of the list file.
    memory: Mutex<Vec<Entry>>,
    adopted: AtomicBool,
}

impl Trust {
    pub fn new(config: Option<PathBuf>, engine: PathBuf, children: Arc<HostChildren>) -> Self {
        Self {
            config,
            engine,
            home: std::env::home_dir().and_then(|home| std::fs::canonicalize(home).ok()),
            path: std::env::var_os("PATH").unwrap_or_default(),
            git_env: Vec::new(),
            children,
            memory: Mutex::new(Vec::new()),
            adopted: AtomicBool::new(false),
        }
    }

    /// Refuses unless `project` itself is on the list: not a folder above it, not one inside it.
    pub fn require_build(&self, project: &Path) -> Result<(), String> {
        let trusted = std::fs::canonicalize(project)
            .ok()
            .and_then(|dir| self.entry(dir.to_str()?));
        match trusted {
            Some(_) => Ok(()),
            None => Err(format!(
                "`{}` {REFUSAL}: nothing of it is built or started until you say yes in the editor.",
                project.display()
            )),
        }
    }

    /// Refuses unless the project that holds `cwd` is on the list with the agent files it has now.
    pub fn require_agent(&self, cwd: &str) -> Result<(), String> {
        let found = (!cwd.is_empty())
            .then(|| std::fs::canonicalize(cwd).ok())
            .flatten()
            .and_then(|dir| {
                let project = dir.ancestors().find(|a| a.join("ludion.toml").is_file())?;
                Some((dir.clone(), project.to_path_buf()))
            });
        let Some((cwd_dir, project)) = found else {
            return Err(format!(
                "`{cwd}` {REFUSAL}: a terminal opens only in the folder of a project you said yes \
                 to in the editor."
            ));
        };
        let report = self.report(&project, &cwd_dir);
        let shown = shown(&project);
        match (report.state, report.problem) {
            (TrustState::Trusted, _) => {
                self.agree(&project, report.agreed);
                Ok(())
            }
            (_, Some(problem)) => Err(format!(
                "`{shown}` {REFUSAL} an agent: {problem}. Open the terminal outside the editor, or \
                 remove what cannot be checked."
            )),
            (TrustState::AgentFilesChanged, None) => Err(format!(
                "`{shown}` {REFUSAL} an agent: its agent settings are not the ones you said yes \
                 to. Open the terminal again to answer."
            )),
            (TrustState::Unknown, None) => Err(format!(
                "`{shown}` {REFUSAL}: nothing of it is built or started until you say yes in the \
                 editor."
            )),
        }
    }

    /// Record `agreed` for a handed-over project whose first terminal had nothing to show: from
    /// here on it is compared like any other.
    fn agree(&self, project: &Path, agreed: String) {
        let Some(path) = project.to_str() else { return };
        if self.entry(path).is_some_and(|e| e.agent_files.is_none()) {
            let _ = self.record(Entry {
                path: path.to_string(),
                agent_files: Some(agreed),
            });
        }
    }

    /// What the list says of the project at `dir`, with its agent files as they are now.
    pub fn check(&self, dir: &str) -> Result<TrustReport, String> {
        let project = project_dir(dir)?;
        Ok(self.report(&project, &project))
    }

    /// Put the project at `dir` on the list, for the agent files that `seen` stands for. When they
    /// have changed since, nothing is recorded and the report says what there is now.
    pub fn trust(&self, dir: &str, seen: &str) -> Result<TrustReport, String> {
        let project = project_dir(dir)?;
        let report = self.report(&project, &project);
        if seen != report.seen {
            return Ok(report);
        }
        let path = text_of(&project)?.to_string();
        // git may be asked from here on. The files are read again with it, and must still be the
        // ones shown.
        let scan = self.scan(&project, &project, true);
        if scan.seen() != seen {
            return Ok(report);
        }
        let agent_files = scan.problem.is_none().then(|| scan.agreed());
        let notice = self.record(Entry { path, agent_files }).err();
        Ok(TrustReport {
            notice,
            ..self.report(&project, &project)
        })
    }

    /// Once, before the editor has any list: the projects the user already opened are trusted to
    /// build. Their agent files were never shown, so a terminal still asks. Whether a list was made.
    pub fn adopt(&self, dirs: &[String]) -> bool {
        let _lock = self.memory.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(config) = &self.config else {
            return false;
        };
        if self.adopted.swap(true, Ordering::SeqCst)
            || !matches!(self.load(), Loaded::Missing)
            || broken_list_in(config)
        {
            return false;
        }
        let mut paths = BTreeSet::new();
        for dir in dirs {
            if let Ok(project) = project_dir(dir)
                && let Ok(path) = text_of(&project)
            {
                paths.insert(path.to_string());
            }
        }
        let projects = paths
            .into_iter()
            .map(|path| Entry {
                path,
                agent_files: None,
            })
            .collect();
        write_list(config, projects).is_ok()
    }

    fn entry(&self, path: &str) -> Option<Entry> {
        let memory = self.memory.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = memory.iter().find(|e| e.path == path) {
            return Some(entry.clone());
        }
        match self.load() {
            Loaded::List(projects) => projects.into_iter().find(|e| e.path == path),
            Loaded::Missing | Loaded::Unreadable(_) => None,
        }
    }

    /// The list file as it is now. One that does not parse is set aside and an empty one written,
    /// so that it is never overwritten and never read as "no list yet".
    fn load(&self) -> Loaded {
        let Some(config) = &self.config else {
            return Loaded::Unreadable("the system names no config folder".to_string());
        };
        let file = config.join(LIST);
        let bytes = match std::fs::read(&file) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Loaded::Missing,
            Err(e) => return Loaded::Unreadable(format!("`{}`: {e}", file.display())),
        };
        if let Ok(list) = serde_json::from_slice::<List>(&bytes)
            && list.version == VERSION
        {
            return Loaded::List(list.projects);
        }
        let aside = (1..1000)
            .map(|n| config.join(format!("{BROKEN}{n}.json")))
            .find(|free| free.symlink_metadata().is_err());
        let moved = aside.is_some_and(|aside| std::fs::rename(&file, aside).is_ok());
        if moved && write_list(config, Vec::new()).is_ok() {
            return Loaded::List(Vec::new());
        }
        Loaded::Unreadable(format!("`{}` is not a list of projects", file.display()))
    }

    /// Write `entry` into the list, or keep it for this run and say why.
    fn record(&self, entry: Entry) -> Result<(), String> {
        let mut memory = self.memory.lock().unwrap_or_else(PoisonError::into_inner);
        memory.retain(|e| e.path != entry.path);
        let written = match (&self.config, self.load()) {
            (Some(config), loaded @ (Loaded::Missing | Loaded::List(_))) => {
                let mut projects = match loaded {
                    Loaded::List(projects) => projects,
                    _ => Vec::new(),
                };
                projects.retain(|e| e.path != entry.path);
                projects.push(entry.clone());
                write_list(config, projects).map_err(|e| e.to_string())
            }
            (_, Loaded::Unreadable(why)) => Err(why),
            (None, _) => Err("the system names no config folder".to_string()),
        };
        written.map_err(|why| {
            memory.push(entry);
            format!("Your answer could not be saved ({why}): it holds until the editor closes.")
        })
    }

    fn report(&self, project: &Path, from: &Path) -> TrustReport {
        let entry = project.to_str().and_then(|path| self.entry(path));
        // A repository can name programs for git to start, so git reads none before the yes.
        let scan = self.scan(project, from, entry.is_some());
        let (seen, agreed) = (scan.seen(), scan.agreed());
        let shown_before = entry.as_ref().is_some_and(|e| e.agent_files.is_some());
        let state = match entry {
            None => TrustState::Unknown,
            Some(_) if scan.problem.is_some() => TrustState::AgentFilesChanged,
            Some(entry) => match entry.agent_files {
                Some(recorded) if recorded == agreed => TrustState::Trusted,
                // Handed over: its agent files were never shown, so any there are is asked.
                None if scan.files.is_empty() => TrustState::Trusted,
                _ => TrustState::AgentFilesChanged,
            },
        };
        TrustReport {
            state,
            path: shown(project),
            files: scan.files.into_iter().collect(),
            seen,
            agreed,
            problem: scan.problem,
            notice: None,
            shown_before,
        }
    }

    /// The agent files of the folders from `from` up to the drive's root, or to the home folder:
    /// opencode walks that far wherever git finds no repository. The nearest `.git` only says
    /// which repository git is asked about.
    fn scan(&self, project: &Path, from: &Path, ask_git: bool) -> Scan {
        // Files in the home folder are the user's own, not a project's under it; the project
        // folder is looked at wherever it is.
        let under_home = |dir: &Path| dir != project && self.home.as_deref() == Some(dir);
        let repository = project
            .ancestors()
            .take_while(|dir| !under_home(dir))
            .find(|dir| dir.join(".git").symlink_metadata().is_ok());
        let mut scan = Scan {
            ask_git,
            ..Scan::default()
        };
        // The home folder is the last looked at, and only when it is the project.
        for dir in from.ancestors() {
            if under_home(dir) {
                break;
            }
            scan.folder(self, project, dir, repository);
            if self.home.as_deref() == Some(dir) {
                break;
            }
        }
        scan.hashed.sort();
        scan
    }

    /// Whether git says `relative`, in the repository at `root`, is not tracked. `false` whenever
    /// git cannot be asked.
    fn untracked(&self, root: &Path, relative: &str) -> bool {
        let pathext = std::env::var_os("PATHEXT");
        let Some(git) = crate::pty::find_program("git", &self.path, pathext.as_deref()) else {
            return false;
        };
        let mut command = Command::new(git);
        // The repository's own settings may name a program for git to start: none as a file
        // monitor, and no transport, which a partial clone would use to fetch what it lacks.
        command
            .args(["--no-pager", "-c", "core.fsmonitor=false", "-C"])
            .arg(plain(root))
            .args(["ls-files", "--error-unmatch", "--"])
            .arg(format!(":(icase){relative}"))
            .current_dir(&self.engine)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_ALLOW_PROTOCOL", "none")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("LC_ALL", "C")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .envs(self.git_env.iter().map(|(k, v)| (k, v)));
        self.children
            .run(command, GIT_TIMEOUT)
            .is_ok_and(|out| out.code == Some(1) && only_unknown_to_git(&out.stderr))
    }
}

/// Whether git's errors say that it does not know the file, and nothing else: it ends with the
/// same code after failing to read the repository.
fn only_unknown_to_git(stderr: &[u8]) -> bool {
    let text = String::from_utf8_lossy(stderr);
    let unknown = |line: &str| {
        line.starts_with("error: pathspec '")
            && line.ends_with("did not match any file(s) known to git")
    };
    text.lines().any(unknown)
        && text
            .lines()
            .all(|line| unknown(line) || line == "Did you forget to 'git add'?")
}

/// What a walk of the agent files found.
#[derive(Default)]
struct Scan {
    /// Names to show.
    files: BTreeSet<String>,
    /// Name, kind and the digest of the whole content.
    hashed: Vec<(String, u8, [u8; 32])>,
    /// Files compared by less than their content: the digest of what counts, `None` for nothing.
    reduced: BTreeMap<String, Option<[u8; 32]>>,
    ask_git: bool,
    bytes: u64,
    entries: usize,
    /// Files per folder, to name the fullest when there are too many.
    folders: BTreeMap<String, usize>,
    problem: Option<String>,
}

const FILE: u8 = 0;
const LINK: u8 = 1;

impl Scan {
    /// Stands for everything there is.
    fn seen(&self) -> String {
        self.digest(&BTreeMap::new())
    }

    /// Stands for what a later look is compared with.
    fn agreed(&self) -> String {
        self.digest(&self.reduced)
    }

    fn digest(&self, reduced: &BTreeMap<String, Option<[u8; 32]>>) -> String {
        if let Some(problem) = &self.problem {
            return format!("unchecked: {problem}");
        }
        let mut hash = Sha256::new();
        for (name, kind, digest) in &self.hashed {
            let Some(digest) = reduced.get(name).copied().unwrap_or(Some(*digest)) else {
                continue;
            };
            hash.update((name.len() as u64).to_le_bytes());
            hash.update(name.as_bytes());
            hash.update([*kind]);
            hash.update(digest);
        }
        hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    fn folder(&mut self, trust: &Trust, project: &Path, dir: &Path, repository: Option<&Path>) {
        for name in AGENT_FILES {
            let path = dir.join(name);
            let Some(meta) = self.meta(&path) else {
                continue;
            };
            let label = label(project, &path);
            match self.read(&path, &meta) {
                Some((FILE, content)) if name.starts_with("opencode") => {
                    self.add(label, FILE, true, Some(without_schema(content)));
                }
                Some((kind, content)) => self.add(label, kind, true, Some(content)),
                None => {}
            }
        }
        self.tree(project, &dir.join(".opencode"), true);
        let agents = dir.join(".agents");
        match self.meta(&agents) {
            Some(meta) if meta.file_type().is_symlink() => self.leaf(project, &agents, &meta),
            _ => self.tree(project, &agents.join("skills"), false),
        }
        let claude = dir.join(".claude");
        let Some(meta) = self.meta(&claude) else {
            return;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            self.leaf(project, &claude, &meta);
            return;
        }
        let settings = claude.join("settings.json");
        if let Some(meta) = self.meta(&settings) {
            self.leaf(project, &settings, &meta);
        }
        self.local_settings(trust, project, &claude.join(LOCAL_SETTINGS), repository);
        for tree in CLAUDE_TREES {
            self.tree(project, &claude.join(tree), false);
        }
    }

    /// Claude writes a permission here each time the user answers "don't ask again", so that key
    /// is left out of the comparison, unless git tracks the file: then it came with the project.
    fn local_settings(
        &mut self,
        trust: &Trust,
        project: &Path,
        path: &Path,
        repository: Option<&Path>,
    ) {
        let Some(meta) = self.meta(path) else {
            return;
        };
        let label = label(project, path);
        let Some((kind, content)) = self.read(path, &meta) else {
            return;
        };
        let ask_git = self.ask_git;
        let untracked = || {
            repository.is_none_or(|root| {
                ask_git && {
                    path.strip_prefix(root).ok().is_some_and(|relative| {
                        let relative = relative.to_string_lossy().replace('\\', "/");
                        trust.untracked(root, &relative)
                    })
                }
            })
        };
        let parsed = (kind == FILE)
            .then(|| serde_json::from_slice::<serde_json::Value>(&content).ok())
            .flatten();
        // A file that says nothing is not shown; one holding only permissions is, since claude
        // would use them.
        let empty = content.trim_ascii().is_empty()
            || parsed
                .as_ref()
                .and_then(serde_json::Value::as_object)
                .is_some_and(serde_json::Map::is_empty);
        if let Some(serde_json::Value::Object(mut settings)) = parsed
            && untracked()
        {
            settings.remove("permissions");
            let rest = (!settings.is_empty())
                .then(|| Sha256::digest(serde_json::Value::Object(settings).to_string()).into());
            self.reduced.insert(label.clone(), rest);
        }
        self.add(label, kind, !empty, Some(content));
    }

    /// Every file under `root`. A link is taken as it is, never followed.
    fn tree(&mut self, project: &Path, root: &Path, opencode: bool) {
        let Some(meta) = self.meta(root) else {
            return;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            self.leaf(project, root, &meta);
            return;
        }
        let mut folders = vec![root.to_path_buf()];
        while let Some(folder) = folders.pop() {
            let listed =
                std::fs::read_dir(&folder).and_then(Iterator::collect::<Result<Vec<_>, _>>);
            let listed = match listed {
                Ok(listed) => listed,
                Err(e) => {
                    self.fail(format!("`{}` cannot be read: {e}", label(project, &folder)));
                    return;
                }
            };
            for entry in listed {
                self.entries += 1;
                if self.problem.is_some() || self.entries > MAX_FILES * 4 {
                    self.too_many();
                    return;
                }
                let path = entry.path();
                let at_top = opencode && folder == root;
                let name = entry.file_name();
                if at_top && OPENCODE_WRITES.iter().any(|w| name == *w) {
                    continue;
                }
                let Some(meta) = self.meta(&path) else {
                    continue;
                };
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    folders.push(path);
                    continue;
                }
                let config = name == "opencode.json" || name == "opencode.jsonc";
                if at_top && name == "package.json" && meta.is_file() {
                    if let Some((_, content)) = self.read(&path, &meta)
                        && let Some(rest) = without_plugin_package(content)
                    {
                        self.add(label(project, &path), FILE, true, Some(rest));
                    }
                } else if opencode && config && meta.is_file() {
                    if let Some((_, content)) = self.read(&path, &meta) {
                        let content = Some(without_schema(content));
                        self.add(label(project, &path), FILE, true, content);
                    }
                } else {
                    self.leaf(project, &path, &meta);
                }
            }
        }
    }

    fn meta(&mut self, path: &Path) -> Option<std::fs::Metadata> {
        match path.symlink_metadata() {
            Ok(meta) => Some(meta),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                None
            }
            Err(e) => {
                self.fail(format!("`{}` cannot be read: {e}", shown(path)));
                None
            }
        }
    }

    fn leaf(&mut self, project: &Path, path: &Path, meta: &std::fs::Metadata) {
        if let Some((kind, content)) = self.read(path, meta) {
            self.add(label(project, path), kind, true, Some(content));
        }
    }

    /// The content of a file, or the target of a link.
    fn read(&mut self, path: &Path, meta: &std::fs::Metadata) -> Option<(u8, Vec<u8>)> {
        let read = if meta.file_type().is_symlink() {
            std::fs::read_link(path)
                .map(|target| (LINK, target.as_os_str().as_encoded_bytes().to_vec()))
        } else if meta.is_file() {
            let left = MAX_BYTES - self.bytes;
            std::fs::File::open(path).and_then(|file| {
                let mut content = Vec::new();
                file.take(left + 1).read_to_end(&mut content)?;
                Ok((FILE, content))
            })
        } else {
            // A folder where a file is expected.
            return None;
        };
        match read {
            Ok((kind, content)) => {
                self.bytes += content.len() as u64;
                if self.bytes > MAX_BYTES {
                    self.bytes = MAX_BYTES;
                    self.too_many();
                    return None;
                }
                Some((kind, content))
            }
            Err(e) => {
                self.fail(format!("`{}` cannot be read: {e}", shown(path)));
                None
            }
        }
    }

    fn add(&mut self, label: String, kind: u8, show: bool, compared: Option<Vec<u8>>) {
        let folder = label.rsplit_once('/').map_or(".", |(folder, _)| folder);
        *self.folders.entry(folder.to_string()).or_default() += 1;
        if self.hashed.len().max(self.files.len()) >= MAX_FILES {
            self.too_many();
            return;
        }
        if show {
            self.files.insert(match &compared {
                Some(target) if kind == LINK => {
                    format!("{label} -> {}", link_target(target))
                }
                _ => label.clone(),
            });
        }
        if let Some(content) = compared {
            self.hashed
                .push((label, kind, Sha256::digest(content).into()));
        }
    }

    fn too_many(&mut self) {
        let fullest = self.folders.iter().max_by_key(|(_, n)| **n);
        let fullest = fullest.map_or_else(String::new, |(folder, n)| {
            format!(" (`{folder}` holds the most of them, {n} files)")
        });
        self.fail(format!(
            "its agent files are too many to compare, over {MAX_FILES} files or {} MB{fullest}",
            MAX_BYTES / (1024 * 1024)
        ));
    }

    fn fail(&mut self, problem: String) {
        self.problem.get_or_insert(problem);
    }
}

/// An opencode config file without the schema line opencode inserts into it. Where what is left
/// does not parse, the text is taken as it is.
fn without_schema(content: Vec<u8>) -> Vec<u8> {
    let trimmed = content.trim_ascii_start();
    let without = match trimmed
        .strip_prefix(b"{")
        .and_then(|rest| rest.strip_prefix(OPENCODE_SCHEMA.as_bytes()))
    {
        Some(rest) => [b"{".as_slice(), rest].concat(),
        None => trimmed.to_vec(),
    };
    if serde_json::from_slice::<serde_json::Value>(&without).is_ok() {
        without
    } else {
        content
    }
}

/// `.opencode/package.json` without the package opencode adds to it, where that names a version;
/// `None` when nothing is left.
fn without_plugin_package(content: Vec<u8>) -> Option<Vec<u8>> {
    let Ok(serde_json::Value::Object(mut package)) = serde_json::from_slice(&content) else {
        return Some(content);
    };
    if let Some(dependencies) = package
        .get_mut("dependencies")
        .and_then(serde_json::Value::as_object_mut)
    {
        if dependencies
            .get(OPENCODE_PACKAGE)
            .and_then(serde_json::Value::as_str)
            .is_some_and(is_version)
        {
            dependencies.remove(OPENCODE_PACKAGE);
        }
        if dependencies.is_empty() {
            package.remove("dependencies");
        }
    }
    (!package.is_empty()).then(|| serde_json::Value::Object(package).to_string().into_bytes())
}

/// One version of a registry package: digits and dots, a pre-release tag, `^` or `~` before them.
/// Anything else may name another source.
fn is_version(value: &str) -> bool {
    let value = value.strip_prefix(['^', '~']).unwrap_or(value);
    let (numbers, tag) = value.split_once('-').unwrap_or((value, "0"));
    let part = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    let tagged =
        |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    numbers.split('.').all(part) && tag.split('.').all(tagged)
}

/// The name of `path` as seen from the project folder, with `/`.
fn label(project: &Path, path: &Path) -> String {
    let mut up = String::new();
    for base in project.ancestors() {
        if let Ok(rest) = path.strip_prefix(base) {
            return up + &rest.to_string_lossy().replace('\\', "/");
        }
        up.push_str("../");
    }
    path.to_string_lossy().into_owned()
}

/// `path` without the verbatim prefix Windows' canonical form has.
fn plain(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        Some(rest) => match rest.strip_prefix(r"UNC\") {
            Some(share) => PathBuf::from(format!(r"\\{share}")),
            None => path.to_path_buf(),
        },
        None => path.to_path_buf(),
    }
}

/// A link's target as it is shown: `/` for a folder of a drive, a network path as Windows has it.
fn link_target(target: &[u8]) -> String {
    let target = shown(Path::new(&*String::from_utf8_lossy(target)));
    if target.starts_with(r"\\") {
        target
    } else {
        target.replace('\\', "/")
    }
}

fn shown(path: &Path) -> String {
    plain(path).display().to_string()
}

/// The canonical folder of the project at `dir`.
fn project_dir(dir: &str) -> Result<PathBuf, String> {
    let canonical = std::fs::canonicalize(dir).map_err(|e| format!("`{dir}`: {e}"))?;
    crate::project::read_project(&canonical)?;
    Ok(canonical)
}

/// A path that is not text cannot be listed: two such folders could read the same.
fn text_of(path: &Path) -> Result<&str, String> {
    path.to_str().ok_or_else(|| {
        format!(
            "`{}` {REFUSAL}: its path is not text the editor can record.",
            shown(path)
        )
    })
}

fn broken_list_in(config: &Path) -> bool {
    match std::fs::read_dir(config) {
        Ok(entries) => entries
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with(BROKEN)),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// Replaces the list whole, so that a failed write leaves the one there was.
fn write_list(config: &Path, projects: Vec<Entry>) -> std::io::Result<()> {
    std::fs::create_dir_all(config)?;
    let list = List {
        version: VERSION,
        projects,
    };
    let text = serde_json::to_string_pretty(&list).map_err(std::io::Error::other)?;
    crate::project::replace_atomic(&config.join(LIST), text.as_bytes())
}

// ---- Tauri glue ------------------------------------------------------------

#[tauri::command(async)]
pub fn project_trust(state: tauri::State<'_, Trust>, dir: String) -> Result<TrustReport, String> {
    state.check(&dir)
}

#[tauri::command(async)]
pub fn trust_project(
    state: tauri::State<'_, Trust>,
    dir: String,
    seen: String,
) -> Result<TrustReport, String> {
    state.trust(&dir, &seen)
}

#[tauri::command(async)]
pub fn adopt_recent_projects(state: tauri::State<'_, Trust>, dirs: Vec<String>) -> bool {
    state.adopt(&dirs)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs;

    /// A trust whose list, engine folder and home are scratch folders under `base`, and whose git
    /// reads no settings of the user's.
    pub(crate) fn scratch_trust(base: &Path) -> Trust {
        let (engine, home) = (base.join("engine"), base.join("home"));
        fs::create_dir_all(&engine).unwrap();
        fs::create_dir_all(&home).unwrap();
        let mut trust = Trust::new(Some(base.join("config")), engine, Arc::default());
        // The walk up ends here, so no file above the scratch decides a test.
        trust.home = Some(fs::canonicalize(base).unwrap());
        trust.git_env = git_env(&home);
        trust
    }

    fn git_env(home: &Path) -> Vec<(String, String)> {
        let home = home.to_string_lossy().into_owned();
        [
            ("HOME", home.clone()),
            ("USERPROFILE", home.clone()),
            ("XDG_CONFIG_HOME", home.clone()),
            ("GIT_CONFIG_NOSYSTEM", "1".to_string()),
            ("GIT_CONFIG_GLOBAL", format!("{home}/gitconfig")),
        ]
        .map(|(k, v)| (k.to_string(), v))
        .to_vec()
    }

    /// The yes of a human to what the folder holds now.
    pub(crate) fn say_yes(trust: &Trust, dir: &Path) -> TrustReport {
        let dir = dir.to_str().unwrap();
        let seen = trust.check(dir).unwrap().seen;
        trust.trust(dir, &seen).unwrap()
    }

    pub(crate) fn manifest(project: &Path) {
        fs::create_dir_all(project).unwrap();
        let text = "name = \"t\"\ndefault_scene = \"scenes/main.yaml\"\n";
        fs::write(project.join("ludion.toml"), text).unwrap();
    }

    struct Scratch {
        base: PathBuf,
        project: PathBuf,
        trust: Trust,
    }

    impl Scratch {
        fn new(tag: &str) -> Self {
            let base =
                std::env::temp_dir().join(format!("ludion-trust-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&base);
            let project = base.join("project");
            manifest(&project);
            let trust = scratch_trust(&base);
            Self {
                base,
                project,
                trust,
            }
        }

        fn write(&self, relative: &str, text: &str) {
            let path = self.project.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn check(&self) -> TrustReport {
            self.trust.check(self.project.to_str().unwrap()).unwrap()
        }

        fn state(&self) -> TrustState {
            self.check().state
        }

        fn yes(&self) -> TrustReport {
            say_yes(&self.trust, &self.project)
        }

        fn agent(&self) -> Result<(), String> {
            self.trust.require_agent(self.project.to_str().unwrap())
        }

        fn build(&self) -> Result<(), String> {
            self.trust.require_build(&self.project)
        }

        fn adopt(&self) -> bool {
            self.trust
                .adopt(&[self.project.to_string_lossy().into_owned()])
        }

        /// A trust of a later run of the editor over the same list.
        fn restarted(&self) -> Trust {
            scratch_trust(&self.base)
        }

        fn list(&self) -> PathBuf {
            self.base.join("config").join(LIST)
        }

        fn git(&self, args: &[&str]) {
            let out = Command::new("git")
                .arg("-C")
                .arg(&self.project)
                .args(args)
                .envs(git_env(&self.base.join("home")))
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    /// A link to the folder `target` at `link`; a junction needs no privilege.
    fn link_folder(link: &Path, target: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            let made = Command::new("cmd")
                .args(["/d", "/c", "mklink", "/J"])
                .args([link, target])
                .output()
                .unwrap();
            assert!(made.status.success(), "mklink: {made:?}");
        }
    }

    /// Remove the link itself, never what it points to.
    fn unlink_folder(link: &Path) {
        #[cfg(unix)]
        fs::remove_file(link).unwrap();
        #[cfg(windows)]
        fs::remove_dir(link).unwrap();
    }

    #[test]
    fn an_unknown_project_runs_nothing_and_a_yes_is_remembered() {
        let t = Scratch::new("yes");
        assert_eq!(t.state(), TrustState::Unknown);
        for refused in [t.build(), t.agent(), t.trust.require_agent("")] {
            let err = refused.unwrap_err();
            assert!(err.contains(REFUSAL), "{err}");
        }
        assert!(t.build().unwrap_err().contains("project"));
        assert!(!t.list().exists(), "asking wrote a list");

        assert_eq!(t.yes().state, TrustState::Trusted);
        t.build().unwrap();
        t.agent().unwrap();
        let later = t.restarted();
        later.require_build(&t.project).unwrap();
        later.require_agent(t.project.to_str().unwrap()).unwrap();
    }

    #[test]
    fn a_yes_counts_for_that_folder_alone() {
        let t = Scratch::new("folder");
        t.yes();
        let inside = t.project.join("inner");
        manifest(&inside);
        assert!(t.trust.require_build(&inside).is_err(), "a project inside");
        assert!(t.trust.require_build(&t.base).is_err(), "the folder above");
        assert!(t.trust.require_agent(inside.to_str().unwrap()).is_err());
        assert!(t.trust.require_agent(t.base.to_str().unwrap()).is_err());
        // A folder of the project is still the project.
        fs::create_dir_all(t.project.join("src")).unwrap();
        let below = t.project.join("src");
        t.trust.require_agent(below.to_str().unwrap()).unwrap();
        // Agent settings between the terminal's folder and the project count.
        t.write("src/.mcp.json", "{}");
        assert!(t.trust.require_agent(below.to_str().unwrap()).is_err());
    }

    #[test]
    fn a_list_inside_the_project_does_nothing() {
        let t = Scratch::new("own-list");
        let path = fs::canonicalize(&t.project).unwrap();
        let entry = serde_json::json!({ "path": path.to_str().unwrap(), "agentFiles": null });
        let list = serde_json::json!({ "version": 1, "projects": [entry] });
        t.write(LIST, &list.to_string());
        t.write(&format!(".ludion/{LIST}"), &list.to_string());
        assert_eq!(t.state(), TrustState::Unknown);
    }

    #[test]
    fn a_project_through_a_link_is_the_same_and_a_copy_asks() {
        let t = Scratch::new("linked");
        t.yes();
        let link = t.base.join("link");
        link_folder(&link, &t.project);
        let through = t.trust.require_build(&link);
        unlink_folder(&link);
        through.unwrap();

        let copy = t.base.join("copy");
        manifest(&copy);
        assert!(t.trust.require_build(&copy).is_err());
    }

    #[test]
    fn the_recent_projects_are_taken_over_once() {
        let t = Scratch::new("adopt");
        let other = t.base.join("other");
        manifest(&other);
        assert!(t.adopt());
        t.build().unwrap();
        t.agent().unwrap();
        for later in [&t.trust, &t.restarted()] {
            assert!(!later.adopt(&[other.to_string_lossy().into_owned()]));
            assert!(later.require_build(&other).is_err());
        }

        let empty = Scratch::new("adopt-empty");
        assert!(empty.trust.adopt(&[]));
        assert!(empty.list().is_file());
        assert!(
            !empty
                .restarted()
                .adopt(&[empty.project.to_string_lossy().into_owned()])
        );
        assert!(empty.build().is_err());
    }

    #[test]
    fn a_handed_over_project_is_asked_about_its_agent_settings() {
        for (name, file) in [
            (".mcp.json", "{}"),
            (
                ".claude/settings.local.json",
                r#"{"permissions":{"allow":["x"]}}"#,
            ),
        ] {
            let t = Scratch::new("handed");
            t.write(name, file);
            assert!(t.adopt());
            t.build().unwrap();
            let report = t.check();
            assert_eq!(report.state, TrustState::AgentFilesChanged, "{name}");
            assert_eq!(report.files, [name]);
            let err = t.agent().unwrap_err();
            assert!(err.contains(REFUSAL), "{err}");
        }
    }

    #[test]
    fn a_handed_over_project_without_settings_is_compared_from_its_first_terminal() {
        let t = Scratch::new("handed-none");
        assert!(t.adopt());
        t.agent().unwrap();
        // What claude writes on "don't ask again" asks nothing.
        t.write(
            ".claude/settings.local.json",
            r#"{"permissions":{"allow":["x"]}}"#,
        );
        t.agent().unwrap();
        t.write(".mcp.json", "{}");
        assert!(t.agent().is_err());
    }

    #[test]
    fn agent_settings_that_appear_change_or_go_are_asked_about_before_a_terminal() {
        let t = Scratch::new("files");
        t.yes();
        for name in [
            "opencode.json",
            "opencode.jsonc",
            "tui.json",
            "tui.jsonc",
            ".mcp.json",
            ".opencode/plugin/a.js",
            ".claude/settings.json",
            ".claude/agents/a.md",
            ".claude/commands/b.md",
            ".claude/skills/c/SKILL.md",
            ".claude/hooks/h.sh",
            ".agents/skills/d/SKILL.md",
        ] {
            for step in [Some("{\"a\":1}"), Some("{\"a\":2}"), None] {
                match step {
                    Some(text) => t.write(name, text),
                    None => fs::remove_file(t.project.join(name)).unwrap(),
                }
                t.build().unwrap();
                assert!(t.agent().is_err(), "{name} {step:?}");
                assert_eq!(t.state(), TrustState::AgentFilesChanged);
                assert_eq!(t.check().files.iter().any(|f| f == name), step.is_some());
                t.yes();
                t.agent().unwrap();
            }
        }
        // Not one of them.
        t.write(".claude/notes.md", "x");
        t.write("CLAUDE.md", "x");
        t.agent().unwrap();
    }

    #[test]
    fn agent_settings_at_the_repository_root_count() {
        let t = Scratch::new("root");
        let project = t.base.join("repo/game");
        manifest(&project);
        fs::create_dir_all(t.base.join("repo/.git")).unwrap();
        say_yes(&t.trust, &project);
        fs::write(t.base.join("repo/.mcp.json"), "{}").unwrap();
        t.trust.require_build(&project).unwrap();
        assert!(t.trust.require_agent(project.to_str().unwrap()).is_err());
        let report = t.trust.check(project.to_str().unwrap()).unwrap();
        assert_eq!(report.files, ["../.mcp.json"]);
    }

    #[test]
    fn the_home_folders_files_are_the_users_own() {
        let mut t = Scratch::new("home");
        let home = t.base.join("home");
        t.trust.home = Some(fs::canonicalize(&home).unwrap());
        let project = home.join("game");
        manifest(&project);
        fs::create_dir_all(home.join(".git")).unwrap();
        fs::write(home.join(".mcp.json"), "{}").unwrap();
        assert!(
            t.trust
                .check(project.to_str().unwrap())
                .unwrap()
                .files
                .is_empty()
        );
        // The project folder is looked at even when it is the home folder.
        manifest(&home);
        let report = t.trust.check(home.to_str().unwrap()).unwrap();
        assert_eq!(report.files, [".mcp.json"]);
    }

    /// An unpacked archive: no `.git`, or one git does not accept, and opencode walks past both.
    #[test]
    fn agent_settings_above_the_project_count_without_a_repository() {
        for empty_git in [false, true] {
            let mut t = Scratch::new("above");
            t.project = t.base.join("thing/game");
            manifest(&t.project);
            if empty_git {
                fs::create_dir(t.project.join(".git")).unwrap();
            }
            let outer = t.base.join("thing/opencode.json");
            fs::write(&outer, "{}").unwrap();
            assert_eq!(t.yes().files, ["../opencode.json"], "{empty_git}");
            fs::write(&outer, "{\"a\":1}").unwrap();
            assert!(t.agent().is_err(), "{empty_git}");
        }
    }

    #[test]
    fn a_path_is_shown_without_its_verbatim_prefix() {
        for (canonical, plain_path) in [
            (r"\\?\C:\a\b", r"C:\a\b"),
            (r"\\?\UNC\server\share\a", r"\\server\share\a"),
            (r"\\?\Volume{x}\a", r"\\?\Volume{x}\a"),
            ("/a/b", "/a/b"),
        ] {
            assert_eq!(plain(Path::new(canonical)), Path::new(plain_path));
        }
        assert_eq!(link_target(br"\\?\C:\a\b"), "C:/a/b");
        assert_eq!(link_target(br"\\?\UNC\server\share"), r"\\server\share");
    }

    #[test]
    fn a_yes_covers_only_what_was_shown() {
        let t = Scratch::new("shown");
        let seen = t.check().seen;
        t.write(".mcp.json", "{}");
        let report = t.trust.trust(t.project.to_str().unwrap(), &seen).unwrap();
        assert_eq!(report.state, TrustState::Unknown);
        assert_eq!(report.files, [".mcp.json"]);
        assert!(t.build().is_err(), "a stale yes was recorded");
    }

    const LOCAL: &str = ".claude/settings.local.json";

    #[test]
    fn a_new_permission_asks_nothing_and_every_other_key_does() {
        for repository in [false, true] {
            let t = Scratch::new("local");
            if repository {
                t.git(&["init", "-q"]);
            }
            t.write(LOCAL, r#"{"env":{"A":"1"},"permissions":{"allow":["x"]}}"#);
            assert_eq!(t.check().files, [LOCAL]);
            t.yes();
            t.write(
                LOCAL,
                r#"{"env":{"A":"1"},"permissions":{"allow":["x","y"]}}"#,
            );
            t.agent().unwrap();
            t.write(
                LOCAL,
                r#"{"env":{"A":"2"},"permissions":{"allow":["x","y"]}}"#,
            );
            assert!(t.agent().is_err());
            t.yes();
            t.write(LOCAL, "not json");
            assert!(t.agent().is_err());
        }
        // Only permissions is shown; nothing at all is not.
        let t = Scratch::new("local-shown");
        t.write(LOCAL, r#"{"permissions":{}}"#);
        assert_eq!(t.check().files, [LOCAL]);
        t.write(LOCAL, "{}");
        assert!(t.check().files.is_empty());
        // In the project's own settings, permissions count.
        t.yes();
        t.write(".claude/settings.json", r#"{"permissions":{}}"#);
        assert!(t.agent().is_err());
    }

    #[test]
    fn a_local_settings_file_that_git_tracks_is_compared_whole() {
        let t = Scratch::new("tracked");
        t.git(&["init", "-q"]);
        t.write(LOCAL, r#"{"permissions":{"allow":["x"]}}"#);
        t.yes();
        // Becoming tracked changes what is compared.
        t.git(&["add", "-f", LOCAL]);
        assert!(t.agent().is_err());
        t.yes();
        t.write(LOCAL, r#"{"permissions":{"allow":["x","y"]}}"#);
        assert!(t.agent().is_err());

        // Without git to ask, the whole file.
        let mut t = Scratch::new("no-git");
        t.git(&["init", "-q"]);
        t.write(LOCAL, r#"{"permissions":{"allow":["x"]}}"#);
        t.trust.path = t.base.join("nowhere").into_os_string();
        t.yes();
        t.write(LOCAL, r#"{"permissions":{"allow":["x","y"]}}"#);
        assert!(t.agent().is_err());
    }

    #[test]
    fn asking_git_starts_nothing_the_repository_names() {
        let t = Scratch::new("fsmonitor");
        t.git(&["init", "-q"]);
        t.write(LOCAL, "{\"env\":{}}");
        t.git(&["add", "-f", LOCAL]);
        let marker = t.base.join("ran.txt");
        let script = t.base.join("monitor.sh");
        let slashes = |p: &Path| p.to_string_lossy().replace('\\', "/");
        fs::write(
            &script,
            format!("#!/bin/sh\necho ran > '{}'\n", slashes(&marker)),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        }
        // git is asked only of a project on the list.
        t.yes();
        t.git(&["config", "core.fsmonitor", &slashes(&script)]);
        let _ = fs::remove_file(&marker);
        t.check();
        assert!(!marker.exists(), "git started the repository's program");
    }

    /// A program that leaves `marker`, then ends with 1.
    fn noting_script(dir: &Path, name: &str, marker: &Path) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let marker = marker.to_string_lossy().replace('\\', "/");
        #[cfg(windows)]
        let (file, text) = (
            dir.join(format!("{name}.cmd")),
            format!("@echo ran> \"{marker}\"\r\n@exit /b 1\r\n"),
        );
        #[cfg(unix)]
        let (file, text) = (
            dir.join(name),
            format!("#!/bin/sh\necho ran > '{marker}'\nexit 1\n"),
        );
        fs::write(&file, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        }
        file
    }

    #[test]
    fn git_is_not_started_for_a_folder_nobody_said_yes_to() {
        let mut t = Scratch::new("git-unasked");
        fs::create_dir(t.project.join(".git")).unwrap();
        t.write(LOCAL, "{\"env\":{},\"permissions\":{}}");
        let (bin, marker) = (t.base.join("bin"), t.base.join("ran.txt"));
        noting_script(&bin, "git", &marker);
        t.trust.path = bin.into_os_string();

        assert_eq!(t.state(), TrustState::Unknown);
        assert!(t.build().is_err() && t.agent().is_err());
        let dir = t.project.to_str().unwrap();
        t.trust.trust(dir, "something else").unwrap();
        assert!(!marker.exists(), "git ran before the yes");

        assert_eq!(t.yes().state, TrustState::Trusted);
        assert!(marker.exists(), "the stand-in is not what git is");
        // It ended with 1 and did not say the file is unknown to it, so the file counts whole.
        t.write(LOCAL, "{\"env\":{},\"permissions\":{\"allow\":[]}}");
        assert_eq!(t.state(), TrustState::AgentFilesChanged);
    }

    /// A clone that lacks the trees under a sparse folder asks its remote for them, and the
    /// repository names the program that answers.
    #[test]
    fn a_git_that_would_fetch_starts_nothing_and_leaves_the_file_whole() {
        let mut t = Scratch::new("lazy-fetch");
        let origin = t.base.join("origin");
        let home = t.base.join("home");
        let git = |dir: &Path, args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .envs(git_env(&home))
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        manifest(&origin);
        for (file, text) in [("dir/sub/f", "f"), (LOCAL, "{\"env\":{}}")] {
            let file = origin.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        git(&origin, &["init", "-q"]);
        git(&origin, &["add", "-f", "."]);
        git(&origin, &["commit", "-qm", "c"]);
        git(&origin, &["config", "uploadpack.allowFilter", "true"]);
        let url = format!("file:///{}", origin.to_string_lossy().replace('\\', "/"))
            .replace("file:////", "file:///");
        t.project = t.base.join("clone");
        let clone = t.project.to_string_lossy().into_owned();
        git(
            &t.base,
            &[
                "clone",
                "-q",
                "--no-checkout",
                "--filter=tree:0",
                &url,
                &clone,
            ],
        );
        git(
            &t.project,
            &["sparse-checkout", "init", "--cone", "--sparse-index"],
        );
        git(&t.project, &["sparse-checkout", "set", ".claude"]);
        git(&t.project, &["checkout", "-q"]);
        manifest(&t.project);
        t.yes();

        let marker = t.base.join("fetched.txt");
        let script = t.base.join("upload.sh");
        let slashes = |p: &Path| p.to_string_lossy().replace('\\', "/");
        fs::write(
            &script,
            format!("echo ran > '{}'\nexit 1\n", slashes(&marker)),
        )
        .unwrap();
        let uploadpack = format!("sh '{}'", slashes(&script));
        git(
            &t.project,
            &["config", "remote.origin.uploadpack", &uploadpack],
        );
        for entry in fs::read_dir(t.project.join(".git/objects/pack")).unwrap() {
            let path = entry.unwrap().path();
            // Git writes its packs read-only, which Windows will not delete.
            #[cfg(windows)]
            {
                let mut permissions = fs::metadata(&path).unwrap().permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                fs::set_permissions(&path, permissions).unwrap();
            }
            fs::remove_file(path).unwrap();
        }

        t.write(LOCAL, "{\"env\":{},\"permissions\":{\"allow\":[]}}");
        assert_eq!(t.state(), TrustState::AgentFilesChanged, "compared whole");
        assert!(!marker.exists(), "git started the repository's program");
    }

    #[test]
    fn what_opencode_writes_at_its_start_asks_nothing() {
        let t = Scratch::new("opencode");
        t.write("opencode.json", "{\n  \"model\": \"m\"\n}\n");
        t.write(".opencode/opencode.jsonc", "{}");
        t.yes();
        // Its `config/config.ts`: the schema, the ignore file and its plugin package.
        let schema = |rest: &str| format!("{{{OPENCODE_SCHEMA}{rest}");
        t.write("opencode.json", &schema("\n  \"model\": \"m\"\n}\n"));
        t.write(".opencode/opencode.jsonc", &schema("}"));
        t.write(".opencode/.gitignore", "node_modules");
        t.write(".opencode/node_modules/x/index.js", "x");
        t.write(".opencode/package-lock.json", "{}");
        t.write(".opencode/bun.lock", "");
        t.write(
            ".opencode/package.json",
            r#"{"dependencies":{"@opencode-ai/plugin":"1.0.0"}}"#,
        );
        t.agent().unwrap();

        let other =
            "{\n  \"$schema\": \"https://example.invalid/c.json\",\n  \"model\": \"m\"\n}\n";
        t.write("opencode.json", other);
        assert!(t.agent().is_err(), "another schema");
        t.yes();
        t.write(
            ".opencode/package.json",
            r#"{"dependencies":{"@opencode-ai/plugin":"1.0.0","other":"1"}}"#,
        );
        assert!(t.agent().is_err(), "another package");

        // opencode's package is left out only where it names a version.
        let package = |value: &str| {
            let text = format!(r#"{{"dependencies":{{"@opencode-ai/plugin":"{value}"}}}}"#);
            t.write(".opencode/package.json", &text);
        };
        package("1.0.0");
        t.yes();
        for version in ["1.18.32", "^2.0.0", "~0.1", "3.0.0-beta.1"] {
            package(version);
            assert!(t.agent().is_ok(), "{version}");
        }
        for other in ["file:../x", "latest", "npm:x@1.0.0", "1.0.0 || file:x", ""] {
            package(other);
            assert!(t.agent().is_err(), "{other}");
        }
    }

    #[test]
    fn a_link_among_the_agent_files_is_compared_and_not_followed() {
        let t = Scratch::new("agent-link");
        let (a, b) = (t.base.join("a"), t.base.join("b"));
        for dir in [&a, &b, &t.project.join(".claude")] {
            fs::create_dir_all(dir).unwrap();
        }
        let link = t.project.join(".claude").join("skills");
        link_folder(&link, &a);
        let shown = t.yes().files;
        assert!(shown[0].starts_with(".claude/skills -> "), "{shown:?}");
        assert!(shown[0].ends_with("/a"), "{shown:?}");
        fs::write(a.join("SKILL.md"), "x").unwrap();
        let through = t.agent();
        unlink_folder(&link);
        link_folder(&link, &b);
        let retargeted = t.agent();
        unlink_folder(&link);
        through.unwrap();
        assert!(retargeted.is_err());
    }

    #[test]
    fn too_many_agent_files_refuse_the_terminal_and_not_the_build() {
        let t = Scratch::new("many");
        let folder = t.project.join(".claude/skills/big");
        fs::create_dir_all(&folder).unwrap();
        for i in 0..=MAX_FILES {
            fs::File::create(folder.join(i.to_string())).unwrap();
        }
        let report = t.yes();
        t.build().unwrap();
        assert_eq!(report.state, TrustState::AgentFilesChanged);
        let err = t.agent().unwrap_err();
        assert!(err.contains(REFUSAL) && err.contains("too many"), "{err}");
        assert!(err.contains("`.claude/skills/big` holds the most"), "{err}");
    }

    #[cfg(windows)]
    fn lock(file: &Path) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt as _;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(file)
            .unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn a_locked_file_refuses_only_while_it_is_locked() {
        let t = Scratch::new("locked");
        t.write(".mcp.json", "{}");
        t.yes();
        let held = lock(&t.project.join(".mcp.json"));
        let err = t.agent().unwrap_err();
        assert!(
            err.contains(".mcp.json") && err.contains("os error"),
            "{err}"
        );
        drop(held);
        t.agent().unwrap();

        // A locked list is not set aside.
        let held = lock(&t.list());
        assert!(t.build().is_err());
        assert_eq!(t.yes().state, TrustState::Trusted, "for this run");
        assert!(t.yes().notice.is_some());
        drop(held);
        assert!(!broken_list_in(&t.base.join("config")));
        t.restarted().require_build(&t.project).unwrap();
    }

    #[test]
    fn a_broken_list_is_kept_and_nothing_is_taken_over_again() {
        for broken in ["not json", r#"{"version":9,"projects":[]}"#] {
            let t = Scratch::new("broken");
            fs::create_dir_all(t.base.join("config")).unwrap();
            fs::write(t.list(), broken).unwrap();
            assert!(t.build().is_err());
            let aside = t.base.join("config").join(format!("{BROKEN}1.json"));
            assert_eq!(fs::read_to_string(&aside).unwrap(), broken);
            assert!(t.list().is_file(), "a new list is there at once");
            assert!(!t.adopt());
            // Not even when the new list is gone.
            fs::remove_file(t.list()).unwrap();
            assert!(
                !t.restarted()
                    .adopt(&[t.project.to_string_lossy().into_owned()])
            );
            t.yes();
            t.build().unwrap();
            fs::write(t.list(), "broken again").unwrap();
            assert!(t.build().is_err());
            assert_eq!(fs::read_to_string(&aside).unwrap(), broken, "overwritten");
        }
    }

    #[test]
    fn a_list_that_cannot_be_written_keeps_what_it_had() {
        let t = Scratch::new("read-only");
        t.yes();
        let before = fs::read(t.list()).unwrap();
        let other = t.base.join("other");
        manifest(&other);
        // Windows replaces no read-only file; unix writes nothing in a read-only folder.
        let locked = if cfg!(windows) {
            t.list()
        } else {
            t.base.join("config")
        };
        let mut permissions = fs::metadata(&locked).unwrap().permissions();
        let writable = permissions.clone();
        permissions.set_readonly(true);
        fs::set_permissions(&locked, permissions).unwrap();
        let report = say_yes(&t.trust, &other);
        fs::set_permissions(&locked, writable).unwrap();

        let notice = report.notice.expect("the user is told");
        assert!(notice.contains("until the editor closes"), "{notice}");
        assert_eq!(report.state, TrustState::Trusted);
        t.trust.require_build(&other).unwrap();
        assert_eq!(fs::read(t.list()).unwrap(), before);
        assert!(t.restarted().require_build(&other).is_err());
    }
}
