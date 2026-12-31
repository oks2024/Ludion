//! A project's files are read only where they really are: inside the project, or inside the engine
//! checkout its `.ludion/engine` links. A link in a project that leads elsewhere is refused unless
//! the user's own environment says to follow it.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once, OnceLock, PoisonError};

use ludion_core::codes::code;
use ludion_core::diagnostics::{Diagnostic, Severity};

use crate::{fold_parents, project_root, real_path};

/// The environment variable that, set to `1`, lets reads follow links out of a project. Only the
/// user's environment is asked, never a file of the project.
pub const FOLLOW_LINKS_VAR: &str = "LUDION_FOLLOW_LINKS";

macro_rules! read_help {
    () => {
        "copy the files into the project, or import them with `[[import]]`; to follow links out \
         of a project you trust, set LUDION_FOLLOW_LINKS=1 in your own environment"
    };
}

macro_rules! write_help {
    () => {
        "save to a place inside the project, or replace the link by the real file or folder"
    };
}

/// The further cure where the folder lies in no project that says how far it goes.
macro_rules! manifest_help {
    () => {
        "; or put a `ludion.toml` at the project's top folder, if the files belong to it"
    };
}

/// What to do about a refused link: the `help` of its diagnostic.
pub const LINK_HELP: &str = read_help!();

/// Why a read or a write was refused; carried inside the [`io::Error`].
#[derive(Debug)]
struct LinkRefusal {
    message: String,
    write: bool,
    /// No `ludion.toml` was found for the folder.
    loose: bool,
}

impl std::fmt::Display for LinkRefusal {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(&self.message)
    }
}

impl std::error::Error for LinkRefusal {}

fn refusal(message: String, write: bool, dir: &Path) -> io::Error {
    let loose =
        real_project(dir).is_some_and(|(project, _)| !project.join("ludion.toml").is_file());
    let refused = LinkRefusal {
        message,
        write,
        loose,
    };
    io::Error::new(io::ErrorKind::PermissionDenied, refused)
}

/// The `help` of the diagnostic a caller makes of a failed read or write: [`LINK_HELP`] for a read
/// a link refused, what to do instead for a write, else `otherwise`.
pub fn link_help<'a>(error: &io::Error, otherwise: &'a str) -> &'a str {
    match error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<LinkRefusal>())
    {
        Some(refused) => match (refused.write, refused.loose) {
            (false, false) => LINK_HELP,
            (false, true) => concat!(read_help!(), manifest_help!()),
            (true, false) => write_help!(),
            (true, true) => concat!(write_help!(), manifest_help!()),
        },
        None => otherwise,
    }
}

/// Folders found inside their project, by the project's real root and the folder as spelled.
static INSIDE: Mutex<BTreeSet<(PathBuf, PathBuf)>> = Mutex::new(BTreeSet::new());

/// The project of a folder as asked, as spelled and where it really is.
static ROOTS: Mutex<BTreeMap<PathBuf, (PathBuf, PathBuf)>> = Mutex::new(BTreeMap::new());

/// Forgets which folders were found inside their project, and where each project is, so that a
/// folder since replaced by a link, or a `ludion.toml` added or removed, is seen. A load calls
/// this as it starts.
///
/// # Example
/// ```
/// ludion_assets::forget_checked_folders();
/// ```
pub fn forget_checked_folders() {
    INSIDE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    ROOTS.lock().unwrap_or_else(PoisonError::into_inner).clear();
}

/// Refuses `path`, a file below the content folder `dir`, when it really lies outside the project
/// of `dir`. A file that is not there passes, for the read to report.
///
/// A folder found inside is remembered until [`forget_checked_folders`]: a further file of it costs
/// one look at whether it is a link itself.
///
/// The project is the nearest folder holding `ludion.toml` at or above `dir`, as `dir` is spelled
/// and then as it really is; without one it is `dir` itself. It is looked up once per spelling.
///
/// # Errors
/// A link that leads out of the project, or to nothing, unless [`FOLLOW_LINKS_VAR`] is `1`
/// ([`link_help`] recognizes it); or the filesystem's own, for a path it cannot look at.
///
/// # Example
/// ```
/// use ludion_assets::check_links;
/// let dir = std::env::temp_dir().join(format!("ludion-doc-links-{}", std::process::id()));
/// std::fs::create_dir_all(&dir)?;
/// assert!(check_links(&dir, &dir.join("not-there.png")).is_ok());
/// std::fs::remove_dir_all(&dir)?;
/// # Ok::<(), std::io::Error>(())
/// ```
pub fn check_links(dir: &Path, path: &Path) -> io::Result<()> {
    let Some(link) = link_out(dir, path, Engine::Inside)? else {
        return Ok(());
    };
    if follow_links() {
        warn_followed(&link);
        return Ok(());
    }
    let why = format!("`{link}` is a link that leads out of the project, or to nothing");
    Err(refusal(why, false, dir))
}

/// Refuses `path` as the destination of a write below the content folder `dir`: a link, wherever it
/// leads, since a write would replace it by a file; and a place a link takes out of the project, the
/// engine checkout `.ludion/engine` links included, whatever [`FOLLOW_LINKS_VAR`] says.
///
/// # Errors
/// As above, or the filesystem's own.
///
/// # Example
/// ```
/// use ludion_assets::check_destination;
/// let dir = std::env::temp_dir().join(format!("ludion-doc-dest-{}", std::process::id()));
/// std::fs::create_dir_all(&dir)?;
/// assert!(check_destination(&dir, &dir.join("new.yaml")).is_ok());
/// std::fs::remove_dir_all(&dir)?;
/// # Ok::<(), std::io::Error>(())
/// ```
pub fn check_destination(dir: &Path, path: &Path) -> io::Result<()> {
    if std::fs::symlink_metadata(path).is_ok_and(|entry| entry.is_symlink()) {
        let name = path.strip_prefix(dir).unwrap_or(path);
        let name = name.display();
        let why = format!("`{name}` is a link, and writing would replace it by a file");
        return Err(refusal(why, true, dir));
    }
    match link_out(dir, path, Engine::Outside)? {
        None => Ok(()),
        Some(link) => {
            let why = format!(
                "`{link}` is a link that leads out of the project, and nothing is written through it"
            );
            Err(refusal(why, true, dir))
        }
    }
}

/// [`std::fs::read_to_string`] for a path a command line names: [`check_links`] first against every
/// project its folder, as spelled, lies in (each folder above it that holds a `ludion.toml`).
///
/// # Errors
/// Those of both.
///
/// # Example
/// ```
/// let found = ludion_assets::read_typed(std::path::Path::new("not-there.yaml"));
/// assert_eq!(found.unwrap_err().kind(), std::io::ErrorKind::NotFound);
/// ```
pub fn read_typed(path: &Path) -> io::Result<String> {
    check_typed(path)?;
    std::fs::read_to_string(path)
}

/// The refusal of [`read_typed`] without the read, for a path handed on to a loader.
///
/// # Errors
/// Those of [`check_links`].
///
/// # Example
/// ```
/// assert!(ludion_assets::check_typed(std::path::Path::new("not-there.yaml")).is_ok());
/// ```
pub fn check_typed(path: &Path) -> io::Result<()> {
    let (projects, spelled) = typed_in_projects(path)?;
    // A checkout that any of them links is part of it to read, whatever the folders around it say.
    let engine_file = || {
        let real = real_path(&spelled).ok().flatten();
        real.is_some_and(|real| {
            projects
                .iter()
                .filter_map(|project| real_project(project))
                .filter_map(|(_, root)| engine_checkout(&root))
                .any(|engine| real.starts_with(engine))
        })
    };
    for project in &projects {
        if let Err(error) = check_links(project, &spelled)
            && !engine_file()
        {
            return Err(error);
        }
    }
    Ok(())
}

/// [`check_destination`] for a file a command is about to write, or compare with what it would
/// write, against every project its folder, as spelled, lies in. A destination spelled outside
/// every project passes.
///
/// # Errors
/// Those of [`check_destination`].
///
/// # Example
/// ```
/// assert!(ludion_assets::check_output(std::path::Path::new("new.yaml")).is_ok());
/// ```
pub fn check_output(path: &Path) -> io::Result<()> {
    let (projects, spelled) = typed_in_projects(path)?;
    for project in &projects {
        check_destination(project, &spelled)?;
    }
    Ok(())
}

/// The projects a typed `path` is spelled in, outermost first, with the path made absolute. All of
/// them count: a link's target that holds a manifest of its own is still outside the project that
/// holds the link.
fn typed_in_projects(path: &Path) -> io::Result<(Vec<PathBuf>, PathBuf)> {
    let spelled = std::path::absolute(path)?;
    let folder = spelled.parent().unwrap_or(&spelled);
    let manifest = |project: &Path| project.join("ludion.toml").is_file();
    let mut projects: Vec<PathBuf> = fold_parents(folder)
        .ancestors()
        .filter(|above| manifest(above))
        .map(Path::to_path_buf)
        .collect();
    projects.reverse();
    // A folder reached through a link from outside has its project where it really is.
    if projects.is_empty() {
        projects.extend(
            real_project(folder)
                .map(|(project, _)| project)
                .filter(|project| manifest(project)),
        );
    }
    Ok((projects, spelled))
}

/// Whether the store `store`, a folder two below its project (`.ludion/<name>`), is used: not when a
/// link takes it out of the project, into the linked engine checkout or elsewhere, unless the user
/// follows links. The first such refusal of a process is said.
///
/// # Example
/// ```
/// assert!(ludion_assets::check_store(std::path::Path::new("no-project/.ludion/terrain")));
/// ```
pub fn check_store(store: &Path) -> bool {
    static SAID: Once = Once::new();
    let project = store.ancestors().nth(2).unwrap_or(store);
    let why = match link_out(project, store, Engine::Outside) {
        Ok(None) => return true,
        Ok(Some(link)) if follow_links() => {
            warn_followed(&link);
            return true;
        }
        Ok(Some(link)) => {
            format!("`{link}` is a link that leads out of the project, or to nothing")
        }
        Err(error) => error.to_string(),
    };
    SAID.call_once(|| {
        let refused = refusal(why, false, project);
        let help = link_help(&refused, LINK_HELP);
        warn_link(format!(
            "bakes are not kept, and are made again on each run: {refused}; {help}"
        ));
    });
    false
}

/// [`std::fs::read_to_string`] after [`check_links`].
///
/// # Errors
/// Those of both.
pub fn read_to_string(dir: &Path, path: &Path) -> io::Result<String> {
    check_links(dir, path)?;
    std::fs::read_to_string(path)
}

/// [`std::fs::read`] after [`check_links`].
///
/// # Errors
/// Those of both.
pub fn read(dir: &Path, path: &Path) -> io::Result<Vec<u8>> {
    check_links(dir, path)?;
    std::fs::read(path)
}

/// Whether the engine checkout `.ludion/engine` links counts as part of the project: to read, not
/// to write.
#[derive(Clone, Copy, PartialEq)]
enum Engine {
    Inside,
    Outside,
}

/// The link, as written below `dir`, that takes `path` out of the project; `None` when the file is
/// inside it.
fn link_out(dir: &Path, path: &Path, engine: Engine) -> io::Result<Option<String>> {
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    // Nothing below a folder that does not resolve can be opened.
    let Some((spelled, root)) = real_project(dir) else {
        return Ok(None);
    };
    let link = match std::fs::symlink_metadata(path) {
        Ok(entry) => entry.is_symlink(),
        Err(error) => !missing(&error),
    };
    let folder = (root.clone(), path.parent().unwrap_or(dir).to_path_buf());
    let known = || INSIDE.lock().unwrap_or_else(PoisonError::into_inner);
    if engine == Engine::Inside && !link && known().contains(&folder) {
        return Ok(None);
    }
    let real = match path.canonicalize() {
        Ok(real) => Some(real),
        Err(_) => match real_path(path) {
            Ok(real) => real,
            Err(error) if missing(&error) => return Ok(None),
            Err(error) => return Err(error),
        },
    };
    let own = real.as_ref().is_some_and(|real| real.starts_with(&root));
    let linked = !own
        && engine == Engine::Inside
        && real.is_some_and(|real| engine_checkout(&root).is_some_and(|e| real.starts_with(e)));
    if !own && !linked {
        // Climbing out with no link on the way is for the caller's path rule, not this one.
        let engine = (engine == Engine::Inside)
            .then(|| engine_checkout(&root))
            .flatten();
        let inside = |real: &Path| {
            real.starts_with(&root) || engine.as_ref().is_some_and(|e| real.starts_with(e))
        };
        return Ok(crosses_link(&spelled, path).then(|| link_name(dir, path, inside)));
    }
    // A file that is not itself a link lies where its folder does. Only the project's own folders
    // are remembered, since a write asks them too.
    if own && !link && folder.1.is_dir() {
        known().insert(folder);
    }
    Ok(None)
}

/// [`real_path_within`](crate::real_path_within) for a file that is only read: the engine checkout
/// `root` links as `.ludion/engine` counts as inside.
///
/// # Errors
/// As [`real_path_within`](crate::real_path_within).
///
/// # Example
/// ```
/// let dir = std::env::temp_dir();
/// assert!(ludion_assets::real_path_to_read(&dir, &dir.join("new.png"))?.is_some());
/// # Ok::<(), std::io::Error>(())
/// ```
pub fn real_path_to_read(root: &Path, path: &Path) -> io::Result<Option<PathBuf>> {
    let root = if root.as_os_str().is_empty() {
        Path::new(".")
    } else {
        root
    };
    let root = root.canonicalize()?;
    let engine = engine_checkout(&root);
    let inside = |real: &PathBuf| {
        real.starts_with(&root) || engine.as_ref().is_some_and(|e| real.starts_with(e))
    };
    Ok(crate::real_path(path)?.filter(inside))
}

/// Whether `path`, which leads out of the project `root`, may be opened all the same: into the
/// engine checkout the project links, or because the user follows links.
pub(crate) fn followed_out_of(root: &Path, path: &Path, written: &str) -> bool {
    let into_engine = root.canonicalize().ok().is_some_and(|root| {
        engine_checkout(&root).is_some_and(|engine| {
            real_path(path).is_ok_and(|real| real.is_some_and(|real| real.starts_with(engine)))
        })
    });
    if into_engine {
        return true;
    }
    let follow = follow_links();
    if follow {
        warn_followed(written);
    }
    follow
}

fn missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// Whether opening `path` goes through a link, those the project itself is reached by aside.
fn crosses_link(project: &Path, path: &Path) -> bool {
    let Ok(path) = std::path::absolute(path) else {
        return true;
    };
    let mut at = PathBuf::new();
    path.components().any(|part| {
        at.push(part);
        !project.starts_with(&at)
            && std::fs::symlink_metadata(&at).is_ok_and(|entry| entry.is_symlink())
    })
}

/// The project of `dir`, as spelled and where it really is, remembered once it resolves.
fn real_project(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let lock = || ROOTS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(found) = lock().get(dir) {
        return Some(found.clone());
    }
    let spelled = fold_parents(&std::path::absolute(dir).ok()?);
    // By its spelling first: a folder of the project that is a link out must not become a project
    // of its own. A folder reached through a link from outside has its project where it really is.
    let project = spelled
        .ancestors()
        .find(|folder| folder.join("ludion.toml").is_file())
        .map(Path::to_path_buf)
        .or_else(|| project_root(dir).map(|(root, _)| root))
        .unwrap_or_else(|| spelled.clone());
    let found = (project.clone(), project.canonicalize().ok()?);
    lock().insert(dir.to_path_buf(), found.clone());
    Some(found)
}

/// The real path of the engine checkout `project` links as `.ludion/engine`, which its scaffold
/// reads by design. A link to anything that is not a checkout does not count.
fn engine_checkout(project: &Path) -> Option<PathBuf> {
    let engine = project.join(".ludion/engine").canonicalize().ok()?;
    let checkout =
        engine.join("Cargo.toml").is_file() && engine.join("crates/ludion/Cargo.toml").is_file();
    checkout.then_some(engine)
}

/// The first link on the way from `dir` to `path` whose target is not `inside`, as written; else
/// the last link met, or `dir` itself when the link is at or above it.
fn link_name(dir: &Path, path: &Path, inside: impl Fn(&Path) -> bool) -> String {
    let below = path.strip_prefix(dir).unwrap_or(path);
    let mut at = dir.to_path_buf();
    let mut named = None;
    for part in below.components() {
        at.push(part);
        if std::fs::symlink_metadata(&at).is_ok_and(|entry| entry.is_symlink()) {
            let written = at.strip_prefix(dir).unwrap_or(&at);
            named = Some(written.to_string_lossy().replace('\\', "/"));
            if !real_path(&at).is_ok_and(|real| real.is_some_and(|real| inside(&real))) {
                break;
            }
        }
    }
    named.unwrap_or_else(|| dir.to_string_lossy().into_owned())
}

/// Whether the user's environment says to follow links out, read once.
fn follow_links() -> bool {
    static FOLLOW: OnceLock<bool> = OnceLock::new();
    *FOLLOW.get_or_init(|| match std::env::var_os(FOLLOW_LINKS_VAR) {
        None => false,
        Some(value) if value == "1" => true,
        Some(value) => {
            warn_link(format!(
                "{FOLLOW_LINKS_VAR} is `{}`, which is read as unset: only `1` follows links",
                value.to_string_lossy()
            ));
            false
        }
    })
}

fn warn_followed(link: &str) {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        warn_link(format!(
            "`{link}` leads out of the project and is followed, as are other such links, because \
             {FOLLOW_LINKS_VAR}=1"
        ));
    });
}

/// Prints `message` as the `L1321` warning about a link that leads out of a project.
///
/// # Example
/// ```
/// ludion_assets::warn_link("`art` is not walked".to_string());
/// ```
pub fn warn_link(message: String) {
    ludion_core::console::error_line(
        Diagnostic::new(code::CONTENT_PATH_OUTSIDE_ROOT, message).with_severity(Severity::Warning),
    );
}
