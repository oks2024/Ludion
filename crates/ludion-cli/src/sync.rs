//! Implementation of `ludion sync [--project <dir>] [--json]` — keeps a project's derived import
//! trees fresh and their texture maps, and those of any `[cook] roots` directory, cooked.
//!
//! Each `[[import]]` table in `ludion.toml` names glTF sources (`from`, a glob) and a derived root
//! (`to`); a match `<dir>/<stem>.gltf` compiles into `<to>/<stem>/` exactly as `ludion import` would.
//! An entry is fresh when its glTF's directory (every file's size and mtime match the record, else
//! the content hash does) and the importer's source fingerprint
//! (`ludion_import::IMPORTER_FINGERPRINT`, its dependency closure hashed at build time) are
//! unchanged since the last sync and every file it wrote is still there, recorded in
//! `<to>/.ludion-sync.json`. The record is also ownership. Refused (`L1245`): a `to` holding files
//! without it, a record that does not parse or names a folder outside `to`, a link on the way to
//! `to` or to the cooked store, and, per entry, anything standing at `<to>/<stem>` that the sync
//! did not make. A record entry proves it made a folder when it lists outputs; one without outputs
//! only when the folder is empty or its prefab's `generated_from` names `<stem>`. The sync deletes
//! only folders it made, plus its own `.sync-`/`.old-` staging debris; a failed import is recorded
//! only if it left a tree, and a removal that failed stays recorded until it succeeds. An import compiles into `<to>/.sync-<stem>`
//! and is swapped in whole: never a partially written tree, though for an instant during the swap
//! none at all. The sync holds
//! `<to>/.ludion-sync.lock`; a second sync waits for it (saying so on stderr), then re-reads the
//! record and re-decides ownership under the lock. Each table writes an intent record (every stem it
//! is about to import, with no outputs) before its first swap, so a sync killed midway leaves stems
//! the next run owns and re-imports. After the import stage, still under the locks, the cook stage
//! (`cook.rs`) compresses the imported meshes' maps, and the maps of every `*.mesh.yaml` under a
//! `[cook] roots` directory, into `.ludion/cooked/`; a cook failure never undoes an import. A project
//! with roots also holds `.ludion/.ludion-sync.lock` for the stage, since a roots-only project has no
//! table lock.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{File, TryLockError};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};

use ludion_assets::import_sync::{
    FileStamp, LOCK_FILE, RECORD_FILE, SyncRecord as Record, SyncRecordEntry as RecordEntry,
    collect_files, directory_fingerprint, expand_import_sources, source_hash,
};
use ludion_core::atomic::write_atomic;
use ludion_core::codes::code::{IMPORT_OUTPUT_IO, IMPORT_SYNC_REFUSED};
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ownership;
use ludion_core::paths::{PathRefusal, slash, stem_refusal};

use crate::cook::{
    CookOutcome, CookRequest, CookTree, Walked, check_roots, cook_project, store_dir, walk_links,
};
use crate::diagnostic;
use ludion_assets::cooked::CookTarget;
use ludion_engine::manifest::{self, ImportSection};
use ludion_engine::{ProbePrune, QualitySetting};
use ludion_import::{PREFAB_FILE, import_gltf};

use crate::bake_probes::{self, Warmed};

/// One glTF a table's `from` matched.
#[derive(Debug, Clone)]
struct Entry {
    stem: String,
    source: String,
    /// Empty until `resolve_hashes` fills it under the lock.
    hash: String,
    /// The glTF's directory, absolute.
    dir: PathBuf,
    fingerprint: Vec<FileStamp>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Plan {
    import: Vec<String>,
    skip: Vec<String>,
    remove: Vec<String>,
}

/// What to do per stem: import what is new, changed, or built by another importer; skip what is
/// fresh and complete (`present` says every recorded output exists); remove what the record holds
/// that is no longer found. `found` is sorted by stem.
fn plan(
    found: &[Entry],
    previous: Option<&Record>,
    importer: &str,
    present: impl Fn(&str, &[String]) -> bool,
) -> Plan {
    let mut plan = Plan::default();
    let same_importer = previous.is_some_and(|record| record.importer == importer);
    for entry in found {
        let fresh = same_importer
            && previous
                .and_then(|record| record.entries.get(&entry.stem))
                .is_some_and(|old| {
                    old.hash == entry.hash
                        && old.source == entry.source
                        && !old.outputs.is_empty()
                        && present(&entry.stem, &old.outputs)
                });
        if fresh {
            plan.skip.push(entry.stem.clone());
        } else {
            plan.import.push(entry.stem.clone());
        }
    }
    if let Some(record) = previous {
        plan.remove = record
            .entries
            .keys()
            .filter(|stem| !found.iter().any(|entry| &entry.stem == *stem))
            .cloned()
            .collect();
    }
    plan
}

/// An entry's import: its warnings and written files, or the diagnostics that failed it.
type ImportResult = Result<(Vec<Diagnostic>, Vec<String>), Vec<Diagnostic>>;

/// One table after discovery and the refusal checks.
struct Table {
    to: PathBuf,
    /// The table's `lod` entries, as import options.
    lods: Vec<ludion_import::LodSpec>,
    found: Vec<Entry>,
    /// Read under the lock, after discovery.
    previous: Option<Record>,
}

/// What one sync did, per `[[import]]` entry stem.
#[derive(Default)]
struct Outcome {
    /// The cook stage's result; `None` when it did not run.
    cook: Option<CookOutcome>,
    imported: Vec<String>,
    skipped: Vec<String>,
    removed: Vec<String>,
    failed: Vec<(String, Vec<Diagnostic>)>,
    /// What the successful imports warned about, in print order.
    warnings: Vec<Diagnostic>,
    /// The manifest has no `[[import]]` table and no `[cook]` root: nothing was looked at.
    no_tables: bool,
}

/// Syncs every table. `Err` covers what aborts before any import: the manifest, a refused table or
/// cook root, a held lock, a table that cannot be claimed or a source that cannot be hashed. A
/// per-entry import failure stays in `Outcome::failed`.
fn sync_project(project: &Path, cook: &CookRequest) -> Result<Outcome, Vec<Diagnostic>> {
    let manifest = manifest::load(project).map_err(|diagnostic| vec![diagnostic])?;
    if manifest.imports.is_empty() && manifest.cook_roots().is_empty() {
        return Ok(Outcome {
            no_tables: true,
            ..Outcome::default()
        });
    }
    let root = std::path::absolute(project).map_err(|error| {
        vec![Diagnostic::new(
            IMPORT_OUTPUT_IO,
            format!("could not resolve `{}`: {error}", project.display()),
        )]
    })?;
    let importer = ludion_import::IMPORTER_FINGERPRINT;
    let cook_textures = manifest
        .cook
        .as_ref()
        .is_none_or(|section| section.textures);
    let cook_runs = cook.enabled && cook_textures;
    let cook_roots: Vec<PathBuf> = manifest
        .cook_roots()
        .iter()
        .map(|dir| root.join(dir))
        .collect();

    let mut tables = Vec::new();
    let mut refusals = Vec::new();
    for section in &manifest.imports {
        match discover(&root, section) {
            Ok(table) => tables.push(table),
            Err(diagnostic) => refusals.push(diagnostic),
        }
    }
    // The sweep deletes what the store holds, so every target's store is checked, as each `to` is.
    let mut targets = manifest.cook_targets();
    for extra in &cook.extra_targets {
        if !targets.contains(extra) {
            targets.push(*extra);
        }
    }
    targets.sort_by_key(|target| matches!(target, CookTarget::Ios));
    if cook_runs {
        refusals.extend(check_roots(&root, &cook_roots));
        refusals.extend(
            targets
                .iter()
                .find_map(|&target| refuse_link(&root, &store_dir(&root, target)).err()),
        );
    }
    if !refusals.is_empty() {
        return Err(refusals);
    }

    // Wait, never refuse: the check gate, `ludion dev` and the editor's game slot sync the same
    // project concurrently, and a waiter reads the record and re-decides ownership under the lock,
    // so it finds what the first sync wrote fresh. Manifest order is the same in every process
    // and nested roots are refused, so the locks cannot deadlock.
    let mut locks = Vec::new();
    for table in &tables {
        locks.push(lock_root(&table.to).map_err(|failure| vec![failure])?);
    }
    if cook_runs {
        locks.extend(lock_cook_store(&root, &manifest).map_err(|failure| vec![failure])?);
    }
    let mut refusals = Vec::new();
    for table in &mut tables {
        match claim(&table.to) {
            Ok(previous) => table.previous = previous,
            Err(diagnostic) => refusals.push(diagnostic),
        }
    }
    for table in &mut tables {
        if let Err(diagnostic) = resolve_hashes(table) {
            refusals.push(diagnostic);
        }
    }
    if !refusals.is_empty() {
        return Err(refusals);
    }
    let mut outcome = Outcome::default();
    for table in &tables {
        sync_table(&root, table, importer, &mut outcome);
    }
    if cook_runs {
        let trees: Vec<CookTree> = tables
            .iter()
            .zip(&manifest.imports)
            .map(|(table, section)| CookTree {
                to: table.to.clone(),
                stems: table.found.iter().map(|entry| entry.stem.clone()).collect(),
                max_texture_size: section.max_texture_size,
            })
            .collect();
        outcome.cook = Some(cook_project(&root, &trees, &cook_roots, &targets));
    }
    drop(locks);
    Ok(outcome)
}

/// Opens `<to>/.ludion-sync.lock` and blocks until this process holds it, saying on stderr when it
/// has to wait.
fn lock_root(to: &Path) -> Result<File, Diagnostic> {
    std::fs::create_dir_all(to).map_err(|error| io_failure("create", to, &error))?;
    let path = to.join(LOCK_FILE);
    let file = File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .map_err(|error| io_failure("open", &path, &error))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            eprintln!(
                "waiting for the lock on {}: another sync or export is using it",
                to.display()
            );
            file.lock()
                .map_err(|error| io_failure("lock", &path, &error))?;
        }
        Err(TryLockError::Error(error)) => return Err(io_failure("lock", &path, &error)),
    }
    Ok(file)
}

/// Locks every table's `to` root, in manifest order (the order every sync takes them, so two
/// holders cannot deadlock). `ludion export` holds these while it copies the derived trees, so it
/// never ships a tree a sync is midway through swapping.
pub(crate) fn lock_imports(
    project: &Path,
    imports: &[ImportSection],
) -> Result<Vec<File>, Diagnostic> {
    imports
        .iter()
        .map(|import| lock_root(&project.join(&import.to)))
        .collect()
}

/// The lock on the cooked store, `<project>/.ludion/.ludion-sync.lock` (outside the swept target
/// directories), taken after the table locks. `None` without `[cook] roots`: an import-only project
/// is guarded by its table locks and never creates it.
pub(crate) fn lock_cook_store(
    project: &Path,
    manifest: &manifest::Manifest,
) -> Result<Option<File>, Diagnostic> {
    if manifest.cook_roots().is_empty() {
        return Ok(None);
    }
    lock_root(&project.join(".ludion")).map(Some)
}

/// The files [`lock_imports`] and [`lock_cook_store`] would make, for a caller that must know
/// where they lead before it takes them.
pub(crate) fn lock_files(project: &Path, manifest: &manifest::Manifest) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = manifest
        .imports
        .iter()
        .map(|import| project.join(&import.to))
        .collect();
    if !manifest.cook_roots().is_empty() {
        roots.push(project.join(".ludion"));
    }
    roots.iter().map(|root| root.join(LOCK_FILE)).collect()
}

/// True when `to` holds nothing but the sync's own lock and debris.
fn holds_only_artifacts(to: &Path) -> bool {
    to.read_dir()
        .is_ok_and(|mut entries| entries.all(|e| e.is_ok_and(|e| is_sync_artifact(&e.file_name()))))
}

fn unowned(to: &Path) -> Diagnostic {
    refused(
        format!(
            "`{}` exists and holds files the sync did not write (no `{RECORD_FILE}`)",
            to.display()
        ),
        "point `[[import]] to` somewhere else, or delete it by hand only if everything in it is \
         derived: files made by hand in it would go too",
    )
}

/// Under the lock: the table's record, or `None` for a `to` that holds nothing foreign. A record
/// that does not parse and a record-less `to` with foreign files are `L1245` refusals.
fn claim(to: &Path) -> Result<Option<Record>, Diagnostic> {
    if let Some(record) = read_record(to)? {
        return Ok(Some(record));
    }
    if holds_only_artifacts(to) {
        Ok(None)
    } else {
        Err(unowned(to))
    }
}

/// Refuses a link on the way from the project to `dir`: the sync writes and deletes below it.
fn refuse_link(root: &Path, dir: &Path) -> Result<(), Diagnostic> {
    match walk_links(root, dir) {
        Ok(Walked::Link(link)) => Err(refused(
            format!(
                "`{}` is a symbolic link or junction, on the way to `{}`",
                link.display(),
                dir.display()
            ),
            "replace the link with a real directory; the sync writes only inside the project",
        )),
        Ok(_) => Ok(()),
        Err((part, error)) => Err(io_failure("read", &part, &error)),
    }
}

/// Whether two paths are one folder, as when names differ in case and the disk ignores it.
fn same_folder(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Whose is what stands at `<to>/<stem>`.
enum Owner {
    /// The sync's, or nothing stands there.
    Ours,
    Foreign,
    /// It could not be read: left alone this run, and the record keeps what it says.
    Unknown(Diagnostic),
}

/// An entry names the folder by its stem or, in another case, by being the same folder. One with
/// outputs records a tree the sync made. One without records only an intent, so what stands there
/// must show it: see [`holds_our_tree`].
fn owner(to: &Path, previous: Option<&Record>, stem: &str) -> Owner {
    let dest = to.join(stem);
    match std::fs::symlink_metadata(&dest) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Owner::Ours,
        // The sync swaps in real folders, so a link was put there by someone else.
        Ok(found) if found.is_symlink() => return Owner::Foreign,
        _ => {}
    }
    let mut unread = None;
    for (owned, entry) in previous.iter().flat_map(|record| &record.entries) {
        let named = owned == stem
            || (owned.eq_ignore_ascii_case(stem) && same_folder(&to.join(owned), &dest));
        if !named {
            continue;
        }
        if !entry.outputs.is_empty() {
            return Owner::Ours;
        }
        match holds_our_tree(&dest, owned) {
            Ok(true) => return Owner::Ours,
            Ok(false) => {}
            Err(error) => unread = Some(error),
        }
    }
    match unread {
        Some(error) => Owner::Unknown(refused(
            format!("could not read `{}`: {error}", slash(&dest)),
            "check its permissions and that nothing holds it open, then run `ludion sync` again",
        )),
        None => Owner::Foreign,
    }
}

/// Whether `dir` is an empty folder, or holds the prefab of an import of `<stem>.gltf`: trees are
/// swapped in whole, so the sync's always has one.
fn holds_our_tree(dir: &Path, stem: &str) -> std::io::Result<bool> {
    if !std::fs::symlink_metadata(dir)?.is_dir() {
        return Ok(false);
    }
    if dir.read_dir()?.next().is_none() {
        return Ok(true);
    }
    match std::fs::read_to_string(dir.join(PREFAB_FILE)) {
        Ok(text) => Ok(ownership::generated_from(&text)
            .and_then(|source| Path::new(source).file_stem())
            .is_some_and(|source| source.eq_ignore_ascii_case(stem))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whether a failed import of `stem` left something to own: its tree, or the previous one where a
/// failed swap set it aside.
fn leaves_a_tree(to: &Path, stem: &str) -> bool {
    [stem.to_string(), format!(".old-{stem}")]
        .iter()
        .any(|name| std::fs::symlink_metadata(to.join(name)).is_ok())
}

/// Windows drops a trailing dot or space, so `crate.` would name the folder `crate`.
fn trailing_dot_or_space(name: &str) -> bool {
    name.ends_with(['.', ' '])
}

/// Whether a record key names a folder of its own inside `to`. A reserved or `:` name passes when
/// it is one plain component here: a tree synced elsewhere may hold one, and renaming the source
/// removes it. A trailing dot or space passes only where the disk keeps it.
fn key_stays_inside(to: &Path, key: &str) -> bool {
    let plain = || {
        let mut parts = Path::new(key).components();
        matches!(parts.next(), Some(Component::Normal(part)) if part == key)
            && parts.next().is_none()
    };
    let allowed = match stem_refusal(key) {
        None => true,
        Some(PathRefusal::Reserved | PathRefusal::Prefixed) => plain(),
        Some(_) => false,
    };
    if !allowed || !trailing_dot_or_space(key) {
        return allowed;
    }
    let stands = !matches!(
        std::fs::symlink_metadata(to.join(key)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound
    );
    let listing: std::io::Result<Vec<OsString>> = to
        .read_dir()
        .and_then(|entries| entries.map(|entry| Ok(entry?.file_name())).collect());
    plain() && is_own_folder(key, stands, &listing.unwrap_or_default())
}

/// Whether what `key` resolves to, if anything, is listed under that very name (ASCII case aside)
/// and not reached by dropping its trailing dot or space.
fn is_own_folder(key: &str, stands: bool, listing: &[OsString]) -> bool {
    !stands || listing.iter().any(|name| name.eq_ignore_ascii_case(key))
}

fn write_record(to: &Path, record: &Record) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(record).expect("a record serializes");
    write_atomic(&to.join(RECORD_FILE), text + "\n")
}

/// The lock, or staging debris: what a sync that has not yet written its record leaves in `to`.
fn is_sync_artifact(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy();
    name == LOCK_FILE
        || name.starts_with(".sync-")
        || name.starts_with(".old-")
        || ludion_core::atomic::is_temp_name_for(&name, RECORD_FILE)
}

/// The table's record: `None` when absent, an `L1245` refusal when it cannot be read, does not
/// parse or names a folder outside `to`.
fn read_record(to: &Path) -> Result<Option<Record>, Diagnostic> {
    let path = to.join(RECORD_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(refused(
                format!("could not read `{}`: {error}", path.display()),
                "check its permissions and that nothing holds it open, then run `ludion sync` again",
            ));
        }
    };
    let help = format!(
        "delete `{}` if every folder in `{}` is derived, then delete those folders and run \
         `ludion sync` again; keep what was made by hand by moving it out first",
        path.display(),
        to.display()
    );
    let record = serde_json::from_str::<Record>(&text).map_err(|error| {
        refused(
            format!("`{}` is not a sync record ({error})", path.display()),
            &help,
        )
    })?;
    if let Some(key) = record.entries.keys().find(|key| !key_stays_inside(to, key)) {
        let by_hand = format!(
            "remove the `{key}` entry from `{}` by hand and run `ludion sync` again; this disk \
             reads that name as another folder, which stays as it is",
            path.display()
        );
        return Err(refused(
            format!(
                "`{}` names `{key}`, which is not a folder of its own inside `{}`",
                path.display(),
                to.display()
            ),
            if trailing_dot_or_space(key) {
                &by_hand
            } else {
                &help
            },
        ));
    }
    Ok(Some(record))
}

/// What `ensure_fresh` did, for a caller's one-line report.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Summary {
    pub imported: usize,
    pub skipped: usize,
    pub removed: usize,
}

/// The in-process entry `dev` and `export` call: brings the project's derived imports and their
/// cooked maps up to date. A project with no `ludion.toml`, or neither an `[[import]]` table nor a
/// `[cook]` root, is a no-op.
/// Prints each entry's import warnings; a failed entry is an `Err` carrying all its diagnostics. A
/// map that fails to cook is printed and never an `Err`: it still loads from its source PNG.
pub(crate) fn ensure_fresh(project: &Path, cook: &CookRequest) -> Result<Summary, Vec<Diagnostic>> {
    if !project.join("ludion.toml").is_file() {
        return Ok(Summary::default());
    }
    let outcome = sync_project(project, cook)?;
    for failed in outcome.cook.iter().flat_map(|cook| &cook.failed) {
        eprintln!("sync: could not cook {} ({}):", failed.map, failed.target);
        for diagnostic in &failed.diagnostics {
            diagnostic::print(diagnostic);
        }
    }
    for warning in outcome.cook.iter().flat_map(|cook| &cook.warnings) {
        diagnostic::print(warning);
    }
    if outcome.failed.is_empty() {
        return Ok(Summary {
            imported: outcome.imported.len(),
            skipped: outcome.skipped.len(),
            removed: outcome.removed.len(),
        });
    }
    Err(outcome
        .failed
        .into_iter()
        .flat_map(|(_, diagnostics)| diagnostics)
        .collect())
}

/// Runs `ludion sync`. Exit 1 when the manifest is unusable, a table is refused (nothing is
/// written), any entry failed to import or cook, or the probe warm hit a bake error.
pub(crate) fn run(
    project: &Path,
    json: bool,
    cook: &CookRequest,
    quality: &QualitySetting,
) -> ExitCode {
    let outcome = match sync_project(project, cook) {
        Ok(outcome) => outcome,
        Err(diagnostics) => {
            for diagnostic in &diagnostics {
                diagnostic::print(diagnostic);
            }
            if json {
                print_json(false, &Outcome::default(), &Warmed::default(), &diagnostics);
            }
            return ExitCode::FAILURE;
        }
    };
    if outcome.no_tables {
        if !json {
            println!(
                "sync: no [[import]] tables or [cook] roots in {}",
                project.join("ludion.toml").display()
            );
        }
        let warmed = warm_probes(project, json, quality);
        let ok = bake_probes::warm_ok(&warmed);
        if json {
            print_json(ok, &outcome, &warmed, &warm_diagnostics(&warmed));
        } else {
            print_warmed(&warmed);
        }
        return if ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    for (stem, diagnostics) in &outcome.failed {
        eprintln!("sync: could not import `{stem}`:");
        for diagnostic in diagnostics {
            diagnostic::print(diagnostic);
        }
    }
    let cook_failed = outcome.cook.iter().flat_map(|cook| &cook.failed);
    for failed in cook_failed.clone() {
        eprintln!("sync: could not cook {} ({}):", failed.map, failed.target);
        for diagnostic in &failed.diagnostics {
            diagnostic::print(diagnostic);
        }
    }
    for warning in outcome.cook.iter().flat_map(|cook| &cook.warnings) {
        diagnostic::print(warning);
    }
    let warmed = warm_probes(project, json, quality);
    let ok = outcome.failed.is_empty()
        && cook_failed.clone().next().is_none()
        && bake_probes::warm_ok(&warmed);
    if json {
        let rendered: Vec<Diagnostic> = outcome
            .warnings
            .iter()
            .chain(outcome.failed.iter().flat_map(|(_, d)| d))
            .chain(cook_failed.flat_map(|failed| &failed.diagnostics))
            .chain(outcome.cook.iter().flat_map(|cook| &cook.warnings))
            .cloned()
            .chain(warm_diagnostics(&warmed))
            .collect();
        print_json(ok, &outcome, &warmed, &rendered);
    } else {
        for stem in &outcome.imported {
            println!("imported {stem}");
        }
        for stem in &outcome.skipped {
            println!("skipped {stem} (fresh)");
        }
        for stem in &outcome.removed {
            println!("removed {stem}");
        }
        for (stem, _) in &outcome.failed {
            println!("failed {stem}");
        }
        println!(
            "sync: {} imported, {} skipped, {} removed, {} failed",
            outcome.imported.len(),
            outcome.skipped.len(),
            outcome.removed.len(),
            outcome.failed.len()
        );
        if let Some(cook) = &outcome.cook {
            println!(
                "cook: {} cooked, {} reused, {} failed",
                cook.cooked,
                cook.reused,
                cook.failed.len()
            );
        }
        print_warmed(&warmed);
    }
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Warms the probe store for the default scene's directory at `quality`, then prunes it. Human
/// progress notes print only when `quiet` is false, so `--json` keeps stdout to the one object. A
/// manifest `run` has already loaded is read again here, cheaply. The prune runs on every path out
/// of the warm (no probes, no GPU, a stopped warm); `keys` is what this warm resolved.
// The prune reads the wall clock for entry ages: a pipeline verb's cache hygiene, never the sim.
#[allow(clippy::disallowed_methods)]
fn warm_probes(project: &Path, quiet: bool, quality: &QualitySetting) -> Warmed {
    let Ok(manifest) = manifest::load(project) else {
        return Warmed::default();
    };
    let Some(scene_dir) = manifest.default_scene.parent() else {
        return Warmed::default();
    };
    let mut warmed = bake_probes::warm(project, scene_dir, quality, quiet);
    warmed.pruned =
        ludion_engine::prune_probe_store(project, &warmed.keys, std::time::SystemTime::now());
    warmed
}

/// The diagnostics the warm adds to the envelope: the load errors, then the bake failure.
fn warm_diagnostics(warmed: &Warmed) -> Vec<Diagnostic> {
    warmed
        .load_errors
        .iter()
        .chain(&warmed.failure)
        .cloned()
        .collect()
}

/// The human summary of a warm, silent when no scene held a probe.
fn print_warmed(warmed: &Warmed) {
    if warmed.scenes > 0 {
        println!(
            "probes: {} captured, {} stored, in {} scenes",
            warmed.captured, warmed.stored, warmed.scenes
        );
    }
    if !warmed.skipped.is_empty() {
        println!(
            "skipped {} scenes the CLI cannot load: bake them with the game's --bake-probes",
            warmed.skipped.len()
        );
    }
    for line in pruned_lines(&warmed.pruned) {
        println!("{line}");
    }
}

/// The prune's human lines: what was removed, and a cap still exceeded.
fn pruned_lines(pruned: &ProbePrune) -> Vec<String> {
    let mut lines = Vec::new();
    let removed = pruned.entries + pruned.temps;
    if removed > 0 {
        lines.push(format!(
            "probes: pruned {removed} ({:.1} MB)",
            pruned.bytes as f64 / 1e6
        ));
    }
    if pruned.over_cap {
        lines.push(format!(
            "probes: the store is {:.2} GiB, over the 4 GiB cap; everything left was used within 24 h or belongs to this warm, so nothing more was removed",
            pruned.store_bytes as f64 / (1u64 << 30) as f64
        ));
    }
    lines
}

/// The shared `--json` envelope: the per-stem lists, then `rendered` — every diagnostic the run
/// printed, in print order (a refusal is `ok: false` and `L1245` here).
fn print_json(ok: bool, outcome: &Outcome, warmed: &Warmed, rendered: &[Diagnostic]) {
    let failed: Vec<_> = outcome
        .failed
        .iter()
        .map(|(stem, diagnostics)| serde_json::json!({ "stem": stem, "diagnostics": diagnostics }))
        .collect();
    let cook = outcome.cook.as_ref();
    let cook_failed: Vec<_> = cook
        .iter()
        .flat_map(|cook| &cook.failed)
        .map(|failed| {
            serde_json::json!({
                "map": failed.map,
                "target": failed.target,
                "diagnostics": failed.diagnostics,
            })
        })
        .collect();
    let fields = serde_json::json!({
        "imported": outcome.imported,
        "skipped": outcome.skipped,
        "removed": outcome.removed,
        "failed": failed,
        "cooked": cook.map_or(0, |cook| cook.cooked),
        "cook_reused": cook.map_or(0, |cook| cook.reused),
        "cook_failed": cook_failed,
        "store_bytes": cook.map_or(0, |cook| cook.store_bytes),
        "probes_captured": warmed.captured,
        "probes_stored": warmed.stored,
        "probe_scenes_skipped": warmed.skipped,
        "probes_pruned": warmed.pruned.entries + warmed.pruned.temps,
        "probes_pruned_bytes": warmed.pruned.bytes,
        "probe_store_bytes": warmed.pruned.store_bytes,
        "probe_store_over_cap": warmed.pruned.over_cap,
    });
    let envelope = serde_json::Value::Object(diagnostic::json_envelope(ok, fields, rendered));
    println!("{envelope}");
}

fn refused(message: String, help: &str) -> Diagnostic {
    Diagnostic::new(IMPORT_SYNC_REFUSED, message).with_help(help.to_string())
}

/// The refusal for a source directory the walk could not read: a link, or an I/O error.
fn source_refusal(dir: &Path, error: std::io::Error) -> Diagnostic {
    if error.kind() == std::io::ErrorKind::InvalidInput {
        return refused(
            error.to_string(),
            "replace the link with the files, or move it out of the glTF's directory",
        );
    }
    refused(
        format!("could not read `{}`: {error}", dir.display()),
        "check the path and permissions",
    )
}

/// Fills each entry's hash: the recorded one when its fingerprint matches, else the content hash.
/// Runs under the lock, once `previous` is known.
fn resolve_hashes(table: &mut Table) -> Result<(), Diagnostic> {
    for entry in &mut table.found {
        let recorded = table
            .previous
            .as_ref()
            .and_then(|record| record.entries.get(&entry.stem))
            .filter(|old| old.source == entry.source);
        entry.hash = source_hash(&entry.dir, &entry.fingerprint, recorded)
            .map_err(|error| source_refusal(&entry.dir, error))?;
    }
    Ok(())
}

/// Expands a table's `from`, fingerprints each source, and checks the `to` tree is the sync's to write.
fn discover(root: &Path, section: &ImportSection) -> Result<Table, Diagnostic> {
    let sources = expand_import_sources(root, &section.from);
    if sources.is_empty() {
        return Err(refused(
            format!(
                "`[[import]] from` = `{}` matches no `.gltf` file under `{}`",
                section.from,
                root.display()
            ),
            "check the glob for a typo (`*` matches within one path segment, `**` is not supported)",
        ));
    }
    let mut found: Vec<Entry> = Vec::new();
    for source in sources {
        let stem = Path::new(&source)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        if let Some(refusal) = stem_refusal(&stem) {
            return Err(refused(
                format!(
                    "`{source}` cannot import as `{stem}`: the name {}",
                    refusal.describe()
                ),
                "rename the source",
            ));
        }
        if trailing_dot_or_space(&stem) {
            return Err(refused(
                format!("`{source}` cannot import as `{stem}`: the name ends in a dot or a space"),
                "rename the source",
            ));
        }
        if let Some(first) = found
            .iter()
            .find(|entry| entry.stem.eq_ignore_ascii_case(&stem))
        {
            return Err(refused(
                format!(
                    "`{}` and `{source}` both import as `{stem}` (into `{}/{stem}`)",
                    first.source,
                    section.to.display()
                ),
                "rename one of the sources: each lands in `<to>/<stem>/`, and stems that differ only in case share a directory on Windows and macOS",
            ));
        }
        let dir = root.join(Path::new(&source).parent().unwrap_or(Path::new("")));
        // Before the folder is read: a link on the way may lead anywhere.
        if ludion_assets::real_path_to_read(root, &dir)
            .map_err(|error| source_refusal(&dir, error))?
            .is_none()
        {
            return Err(refused(
                format!(
                    "`[[import]] from` = `{}` finds `{source}` through a link that leads outside \
                     the project",
                    section.from
                ),
                "copy the art into the project, or move the whole project to the disk that holds the art",
            ));
        }
        let fingerprint =
            directory_fingerprint(&dir).map_err(|error| source_refusal(&dir, error))?;
        found.push(Entry {
            stem,
            source,
            hash: String::new(),
            dir,
            fingerprint,
        });
    }
    found.sort_by(|a, b| a.stem.cmp(&b.stem));

    let to = root.join(&section.to);
    refuse_link(root, &to)?;
    // A root that has never seen a sync (no record, no lock) is refused before it gets a lock
    // file; once a lock exists the decision is `claim`'s, under the lock.
    if !to.join(RECORD_FILE).is_file()
        && !to.join(LOCK_FILE).exists()
        && to.exists()
        && !holds_only_artifacts(&to)
    {
        return Err(unowned(&to));
    }
    Ok(Table {
        to,
        lods: section
            .lod
            .iter()
            .map(|entry| ludion_import::LodSpec {
                screen_size: entry.screen_size,
                ratio: entry.ratio,
            })
            .collect(),
        found,
        previous: None,
    })
}

/// The importer fingerprint plus the table's LOD options, which shape the tree as the importer does.
fn table_importer(importer: &str, lods: &[ludion_import::LodSpec]) -> String {
    if lods.is_empty() {
        return importer.to_string();
    }
    let levels: Vec<String> = lods
        .iter()
        .map(|lod| match lod.ratio {
            Some(ratio) => format!("{}:{ratio}", lod.screen_size),
            None => lod.screen_size.to_string(),
        })
        .collect();
    format!("{importer}+lod[{}]", levels.join(","))
}

/// Applies one table's plan: removals, then parallel imports, then the record.
fn sync_table(root: &Path, table: &Table, importer: &str, outcome: &mut Outcome) {
    // The record's importer also names the table's import options, so changing `lod` re-imports.
    let importer = &table_importer(importer, &table.lods);
    let mut plan = plan(
        &table.found,
        table.previous.as_ref(),
        importer,
        |stem, outputs| {
            outputs
                .iter()
                .all(|file| table.to.join(stem).join(file).is_file())
        },
    );
    // Refused here, before the intent record: a stem it names counts as meant for the sync.
    let mut refused_kits: Vec<String> = Vec::new();
    let mut disowned: Vec<String> = Vec::new();
    for stem in &plan.import {
        let failure = match owner(&table.to, table.previous.as_ref(), stem) {
            Owner::Ours => continue,
            Owner::Unknown(failure) => failure,
            Owner::Foreign => {
                disowned.push(stem.clone());
                refused(
                    format!(
                        "`{}` exists and the sync did not make it",
                        slash(&table.to.join(stem))
                    ),
                    "move it elsewhere or rename the source; delete it only if nothing in it was \
                     made by hand",
                )
            }
        };
        refused_kits.push(stem.clone());
        outcome.failed.push((stem.clone(), vec![failure]));
    }
    plan.import.retain(|stem| !refused_kits.contains(stem));
    let mut removed: Vec<String> = plan.remove.clone();
    // Ownership is the record's: a directory goes only when a record entry names it. What a
    // killed run leaves is covered because the intent record below names every stem before its
    // swap; staging debris is swept by name.
    let mut debris: Vec<String> = Vec::new();
    if let Ok(read) = table.to.read_dir() {
        debris = read
            .filter_map(Result::ok)
            .filter(|entry| entry.path().is_dir())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".sync-") || name.starts_with(".old-"))
            .collect();
        debris.sort();
    }
    removed.sort();
    if let Err(error) = std::fs::create_dir_all(&table.to) {
        let failure = io_failure("create", &table.to, &error);
        outcome
            .failed
            .push((table.to.display().to_string(), vec![failure]));
        return;
    }
    let mut intent = Record {
        importer: importer.to_string(),
        entries: table
            .previous
            .as_ref()
            .map(|previous| previous.entries.clone())
            .unwrap_or_default(),
    };
    for stem in &disowned {
        intent.entries.remove(stem);
    }
    for entry in table
        .found
        .iter()
        .filter(|entry| plan.import.contains(&entry.stem))
    {
        intent
            .entries
            .insert(entry.stem.clone(), record_entry(entry, Vec::new()));
    }
    if let Err(error) = write_record(&table.to, &intent) {
        let failure = io_failure("write", &table.to.join(RECORD_FILE), &error);
        outcome
            .failed
            .push((RECORD_FILE.to_string(), vec![failure]));
        return;
    }
    for name in debris {
        let _ = remove_dir(&table.to.join(name));
    }
    let mut gone = Vec::new();
    let mut stuck = Vec::new();
    for stem in removed {
        let removal = match owner(&table.to, table.previous.as_ref(), &stem) {
            Owner::Ours => remove_dir(&table.to.join(&stem)),
            // Left where it is; its entry leaves the record.
            Owner::Foreign => continue,
            Owner::Unknown(failure) => Err(failure),
        };
        match removal {
            Ok(()) => gone.push(stem),
            Err(failure) => {
                stuck.push(stem.clone());
                outcome.failed.push((stem, vec![failure]));
            }
        }
    }
    let removed = gone;

    let jobs: Vec<&Entry> = table
        .found
        .iter()
        .filter(|entry| plan.import.contains(&entry.stem))
        .collect();
    let next = AtomicUsize::new(0);
    let workers = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(jobs.len());
    let mut results: Vec<(usize, ImportResult)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(entry) = jobs.get(index) else { break };
                        done.push((index, import_entry(root, table, entry)));
                    }
                    done
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().expect("import worker panicked"))
            .collect()
    });
    results.sort_by_key(|(index, _)| *index);

    let mut record = Record {
        importer: importer.to_string(),
        entries: BTreeMap::new(),
    };
    let mut imported_ok: Vec<&str> = Vec::new();
    for ((_, result), entry) in results.into_iter().zip(&jobs) {
        match result {
            Ok((warnings, outputs)) => {
                for warning in warnings {
                    diagnostic::print(&warning);
                    outcome.warnings.push(warning);
                }
                record
                    .entries
                    .insert(entry.stem.clone(), record_entry(entry, outputs));
                imported_ok.push(&entry.stem);
            }
            Err(diagnostics) => {
                // With no tree there is nothing to own: one made later is someone else's.
                if leaves_a_tree(&table.to, &entry.stem) {
                    record
                        .entries
                        .insert(entry.stem.clone(), record_entry(entry, Vec::new()));
                }
                outcome.failed.push((entry.stem.clone(), diagnostics));
            }
        }
    }
    for entry in &table.found {
        if plan.skip.contains(&entry.stem) {
            let outputs = table
                .previous
                .as_ref()
                .and_then(|previous| previous.entries.get(&entry.stem))
                .map(|old| old.outputs.clone())
                .unwrap_or_default();
            record
                .entries
                .insert(entry.stem.clone(), record_entry(entry, outputs));
        }
    }
    // A removal that failed stays owned and is retried, unless the folder is now an accepted
    // kit's under another case: the retry would delete that kit. A kit refused this run keeps its
    // entry too.
    for stem in stuck.into_iter().chain(
        refused_kits
            .iter()
            .filter(|stem| !disowned.contains(stem))
            .cloned(),
    ) {
        let taken = table.found.iter().any(|entry| {
            entry.stem != stem
                && !refused_kits.contains(&entry.stem)
                && entry.stem.eq_ignore_ascii_case(&stem)
                && same_folder(&table.to.join(&entry.stem), &table.to.join(&stem))
        });
        let old = table
            .previous
            .as_ref()
            .and_then(|previous| previous.entries.get(&stem));
        if !taken && let Some(old) = old {
            record.entries.insert(stem, old.clone());
        }
    }
    // Report in sorted stem order, whatever order the workers finished in.
    outcome.imported.extend(
        table
            .found
            .iter()
            .map(|e| e.stem.as_str())
            .filter(|s| imported_ok.contains(s))
            .map(String::from),
    );
    outcome.skipped.extend(plan.skip);
    outcome.removed.extend(removed);

    if let Err(error) = write_record(&table.to, &record) {
        let failure = io_failure("write", &table.to.join(RECORD_FILE), &error);
        outcome
            .failed
            .push((RECORD_FILE.to_string(), vec![failure]));
    }
}

pub(crate) fn io_failure(action: &str, path: &Path, error: &std::io::Error) -> Diagnostic {
    Diagnostic::new(
        IMPORT_OUTPUT_IO,
        format!("could not {action} `{}`: {error}", path.display()),
    )
    .with_help(
        "check that nothing holds the files open (a viewer or indexer) and the disk is writable",
    )
}

/// Removes a derived directory; one that is already gone is fine.
fn remove_dir(path: &Path) -> Result<(), Diagnostic> {
    match std::fs::remove_dir_all(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(io_failure("remove", path, &error))
        }
        _ => Ok(()),
    }
}

fn record_entry(entry: &Entry, outputs: Vec<String>) -> RecordEntry {
    RecordEntry {
        source: entry.source.clone(),
        hash: entry.hash.clone(),
        outputs,
        fingerprint: entry.fingerprint.clone(),
    }
}

/// Imports into `<to>/.sync-<stem>` (a sibling, so `generated_from` paths match a hand import) and
/// swaps it in; a failed import never touches the live tree.
fn import_entry(root: &Path, table: &Table, entry: &Entry) -> ImportResult {
    let to = &table.to;
    let staging = to.join(format!(".sync-{}", entry.stem));
    let dest = to.join(&entry.stem);
    let old = to.join(format!(".old-{}", entry.stem));
    remove_dir(&staging).map_err(|failure| vec![failure])?;
    let imported = match import_gltf(
        &root.join(&entry.source),
        &staging,
        &ludion_import::ImportOptions {
            allow_lossy: false,
            lods: table.lods.clone(),
        },
    ) {
        Ok(imported) => imported,
        Err(mut diagnostics) => {
            let _ = remove_dir(&staging);
            // Many kits import at once: each diagnostic has to say which file it is about.
            for diagnostic in &mut diagnostics {
                diagnostic.message = format!("`{}`: {}", entry.source, diagnostic.message);
            }
            return Err(diagnostics);
        }
    };
    let mut outputs = Vec::new();
    if let Err(error) = collect_files(&staging, &staging, &mut outputs) {
        let _ = remove_dir(&staging);
        return Err(vec![io_failure("read", &staging, &error)]);
    }
    outputs.sort();
    if let Err(failure) = swap_in(&staging, &dest, &old) {
        let _ = remove_dir(&staging);
        return Err(vec![failure]);
    }
    Ok((imported.warnings, outputs))
}

fn swap_in(staging: &Path, dest: &Path, old: &Path) -> Result<(), Diagnostic> {
    remove_dir(old)?;
    let had_old = dest.exists();
    if had_old {
        rename_retry(dest, old).map_err(|error| io_failure("rename", dest, &error))?;
    }
    if let Err(error) = rename_retry(staging, dest) {
        if had_old && let Err(restore) = rename_retry(old, dest) {
            return Err(Diagnostic::new(
                IMPORT_OUTPUT_IO,
                format!(
                    "could not rename `{}` ({error}), and could not restore the previous tree from `{}` ({restore})",
                    slash(staging),
                    slash(old)
                ),
            )
            .with_help(format!(
                "move `{}` back to `{}`, or run `ludion sync` to re-import",
                slash(old),
                slash(dest)
            )));
        }
        return Err(io_failure("rename", staging, &error));
    }
    remove_dir(old)
}

/// Windows refuses to rename a directory while a reader holds a file in it, usually briefly; only
/// those errors are retried, with a growing back-off (about 2 s in all).
fn rename_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::io::ErrorKind;
    let mut attempt = 1;
    let mut delay = 50;
    loop {
        match std::fs::rename(from, to) {
            // 32 is Windows' ERROR_SHARING_VIOLATION, which has no distinct ErrorKind.
            Err(error)
                if attempt < 8
                    && (matches!(
                        error.kind(),
                        ErrorKind::PermissionDenied | ErrorKind::ResourceBusy
                    ) || error.raw_os_error() == Some(32)) =>
            {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(delay));
                delay = (delay * 2).min(400);
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_set_aside_by_a_failed_swap_is_still_recorded() {
        let to = std::env::temp_dir().join(format!("ludion-sync-aside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&to);
        std::fs::create_dir_all(&to).unwrap();
        assert!(!leaves_a_tree(&to, "a"));
        std::fs::create_dir(to.join(".old-a")).unwrap();
        assert!(leaves_a_tree(&to, "a"));
        std::fs::remove_dir_all(&to).unwrap();
    }

    fn entry(stem: &str, hash: &str) -> Entry {
        Entry {
            stem: stem.into(),
            source: format!("k/{stem}.gltf"),
            hash: hash.into(),
            dir: PathBuf::new(),
            fingerprint: Vec::new(),
        }
    }

    fn record(importer: &str, entries: &[(&str, &str)]) -> Record {
        Record {
            importer: importer.into(),
            entries: entries
                .iter()
                .map(|(stem, hash)| {
                    (
                        (*stem).to_string(),
                        RecordEntry {
                            source: format!("k/{stem}.gltf"),
                            hash: (*hash).into(),
                            outputs: vec!["m.yaml".into()],
                            fingerprint: Vec::new(),
                        },
                    )
                })
                .collect(),
        }
    }

    #[test]
    fn a_trailing_dot_key_needs_a_folder_listed_under_that_name() {
        let listing = |names: &[&str]| names.iter().map(OsString::from).collect::<Vec<_>>();
        // Where the dot is dropped, `crate.` resolves to the listed `crate`.
        assert!(!is_own_folder("crate.", true, &listing(&["crate", "b"])));
        assert!(!is_own_folder("crate ", true, &listing(&["crate"])));
        assert!(!is_own_folder("crate.", true, &[]));
        assert!(is_own_folder(
            "crate.",
            true,
            &listing(&["crate", "Crate."])
        ));
        assert!(is_own_folder("crate.", false, &listing(&["b"])));
        let nowhere = Path::new("no-such-root");
        for key in [".", "..", "...", "a/.", "../x.", "/x."] {
            assert!(!key_stays_inside(nowhere, key), "{key}");
        }
    }

    #[test]
    fn an_unchanged_tree_skips_everything() {
        let found = [entry("a", "1"), entry("b", "2")];
        let previous = record("x", &[("a", "1"), ("b", "2")]);
        let plan = plan(&found, Some(&previous), "x", |_, _| true);
        assert_eq!(plan.skip, ["a", "b"]);
        assert!(plan.import.is_empty() && plan.remove.is_empty());
    }

    #[test]
    fn a_new_importer_reimports_everything() {
        let found = [entry("a", "1"), entry("b", "2")];
        let previous = record("x", &[("a", "1"), ("b", "2")]);
        let plan = plan(&found, Some(&previous), "y", |_, _| true);
        assert_eq!(plan.import, ["a", "b"]);
        assert!(plan.skip.is_empty());
    }

    #[test]
    fn a_changed_hash_reimports_only_that_entry() {
        let found = [entry("a", "1"), entry("b", "3")];
        let previous = record("x", &[("a", "1"), ("b", "2")]);
        let plan = plan(&found, Some(&previous), "x", |_, _| true);
        assert_eq!(plan.import, ["b"]);
        assert_eq!(plan.skip, ["a"]);
    }

    #[test]
    fn a_vanished_source_is_removed() {
        let found = [entry("a", "1")];
        let previous = record("x", &[("a", "1"), ("gone", "9")]);
        let plan = plan(&found, Some(&previous), "x", |_, _| true);
        assert_eq!(plan.remove, ["gone"]);
        assert_eq!(plan.skip, ["a"]);
    }

    #[test]
    fn no_record_imports_everything() {
        let plan = plan(&[entry("a", "1")], None, "x", |_, _| true);
        assert_eq!(plan.import, ["a"]);
        assert!(plan.remove.is_empty());
    }

    #[test]
    fn a_missing_output_reimports_that_entry() {
        let found = [entry("a", "1"), entry("b", "2")];
        let previous = record("x", &[("a", "1"), ("b", "2")]);
        let plan = plan(&found, Some(&previous), "x", |stem, _| stem != "a");
        assert_eq!(plan.import, ["a"]);
        assert_eq!(plan.skip, ["b"]);
    }

    #[test]
    fn a_record_without_outputs_reimports() {
        let found = [entry("a", "1")];
        let mut previous = record("x", &[("a", "1")]);
        previous.entries.get_mut("a").unwrap().outputs.clear();
        let plan = plan(&found, Some(&previous), "x", |_, _| true);
        assert_eq!(plan.import, ["a"]);
    }

    #[test]
    fn a_lock_and_staging_dirs_are_the_syncs_own() {
        use std::ffi::OsStr;
        assert!(is_sync_artifact(OsStr::new(".ludion-sync.lock")));
        assert!(is_sync_artifact(OsStr::new(".sync-a")));
        assert!(is_sync_artifact(OsStr::new(".old-a")));
        assert!(is_sync_artifact(OsStr::new("..ludion-sync.json.12.0.tmp")));
        assert!(!is_sync_artifact(OsStr::new("..other.json.12.0.tmp")));
        assert!(!is_sync_artifact(OsStr::new("hand.txt")));
        assert!(!is_sync_artifact(OsStr::new(".hidden")));
    }

    #[test]
    fn a_failed_removal_is_l1203_and_a_missing_directory_is_fine() {
        let dir = std::env::temp_dir().join(format!("ludion-sync-unit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(remove_dir(&dir.join("absent")).is_ok());
        let file = dir.join("file.txt");
        std::fs::write(&file, "x").unwrap();
        let failure = remove_dir(&file).unwrap_err();
        assert_eq!(failure.code, IMPORT_OUTPUT_IO);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_fresh_is_a_no_op_without_a_manifest_or_import_tables() {
        let dir = std::env::temp_dir().join(format!("ludion-sync-fresh-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cook = CookRequest::default();
        assert_eq!(ensure_fresh(&dir, &cook).unwrap(), Summary::default());
        assert_eq!(dir.read_dir().unwrap().count(), 0);

        std::fs::write(
            dir.join("ludion.toml"),
            "name = \"scratch\"\ndefault_scene = \"scenes/main.yaml\"\n",
        )
        .unwrap();
        assert_eq!(ensure_fresh(&dir, &cook).unwrap(), Summary::default());
        assert_eq!(dir.read_dir().unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_prune_lines_report_removals_and_an_exceeded_cap() {
        assert!(pruned_lines(&ProbePrune::default()).is_empty());
        let lines = pruned_lines(&ProbePrune {
            entries: 2,
            temps: 1,
            bytes: 3_000_000,
            store_bytes: 5 << 30,
            over_cap: true,
        });
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("pruned 3 (3.0 MB)"), "{lines:?}");
        assert!(lines[1].contains("5.00 GiB") && lines[1].contains("4 GiB cap"));
    }

    /// One triangle, so that hundreds of syncs stay quick.
    const TRIANGLE: &str = r#"{"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"name":"tri","mesh":0}],"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}],"bufferViews":[{"buffer":0,"byteLength":36}],"buffers":[{"byteLength":36,"uri":"data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAA"}]}"#;

    /// `record` with one thing wrong, the same for the same `seed`. `elsewhere` is a folder to name
    /// by its full path; it lies in the test's scratch folder, as every name here does.
    fn damage(record: &serde_json::Value, seed: u64, elsewhere: &Path) -> Vec<u8> {
        use serde_json::{Value, json};
        /// Entry names that reach, or look like they reach, past the folder.
        const NAMES: [&str; 10] = [
            "..",
            ".",
            "",
            "../..",
            "../made",
            "a/../../made",
            "made",
            "A",
            "a.",
            "a ",
        ];
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut below = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as usize
        };
        let mut record = record.clone();
        let mut text = record.to_string().into_bytes();
        match below(5) {
            0 => {
                text.truncate(below(text.len()));
                return text;
            }
            1 => {
                for _ in 0..1 + below(4) {
                    let at = below(text.len());
                    text[at] = below(256) as u8;
                }
                return text;
            }
            2 => {
                let entries = record["entries"].as_object_mut().expect("entries");
                let entry = entries.values().next().cloned().unwrap_or(json!({}));
                let name = match below(NAMES.len() + 1) {
                    n if n < NAMES.len() => NAMES[n].to_string(),
                    _ => elsewhere.display().to_string(),
                };
                entries.insert(name, entry);
            }
            3 => record["importer"] = json!("another"),
            _ => {
                // One field of one entry, or the entry itself, becomes something else.
                let stem = ["a", "b"][below(2)];
                let other = [
                    Value::Null,
                    json!(-1),
                    json!(""),
                    json!([]),
                    json!(["../../beside.txt"]),
                    json!(["../made/by-hand.txt"]),
                    json!({}),
                ];
                let value = other[below(other.len())].clone();
                let field = ["source", "hash", "outputs", "fingerprint", ""][below(5)];
                if field.is_empty() {
                    record["entries"][stem] = value;
                } else {
                    record["entries"][stem][field] = value;
                }
                if below(2) == 0 {
                    record["importer"] = json!("another");
                }
            }
        }
        record.to_string().into_bytes()
    }

    #[test]
    fn a_damaged_record_never_removes_a_file_outside_the_derived_tree() {
        // In the build folder. The deepest a name above climbs is `project`, inside `root`.
        let binary = std::env::current_exe().unwrap();
        let root = binary
            .parent()
            .unwrap()
            .join(format!("ludion-sync-damaged-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("project");
        for kit in ["a", "b"] {
            let export = project.join("kits").join(kit);
            std::fs::create_dir_all(&export).unwrap();
            std::fs::write(export.join(format!("{kit}.gltf")), TRIANGLE).unwrap();
        }
        std::fs::write(
            project.join("ludion.toml"),
            "name = \"probe\"\ndefault_scene = \"scenes/main.yaml\"\n\n[[import]]\nfrom = \"kits/*/*.gltf\"\nto = \"assets/derived\"\n",
        )
        .unwrap();
        let planted = [
            root.join("outside.txt"),
            project.join("beside.txt"),
            project.join("assets/beside.txt"),
            project.join("assets/made/by-hand.txt"),
        ];
        for path in &planted {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "planted").unwrap();
        }
        let cook = CookRequest::default();
        ensure_fresh(&project, &cook).expect("the sound project syncs");
        let record_path = project.join("assets/derived").join(RECORD_FILE);
        let sound: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&record_path).unwrap()).unwrap();

        let mut accepted = 0;
        for iteration in 0..500 {
            let damaged = damage(&sound, iteration, &project.join("assets/made"));
            std::fs::write(&record_path, &damaged).unwrap();
            let synced = std::panic::catch_unwind(|| ensure_fresh(&project, &cook).is_ok());
            let text = String::from_utf8_lossy(&damaged);
            let synced = synced.unwrap_or_else(|_| panic!("record {iteration} panics: {text}"));
            accepted += usize::from(synced);
            for path in &planted {
                let kept = std::fs::read(path).is_ok_and(|bytes| bytes == b"planted");
                assert!(kept, "record {iteration} took {}: {text}", path.display());
            }
        }
        // Some records have to get past the reader, or nothing was tried.
        assert!(
            accepted >= 50,
            "only {accepted} damaged records were synced"
        );
        println!("{accepted} of 500 damaged records synced");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
