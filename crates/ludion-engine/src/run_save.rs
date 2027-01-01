//! The suspended run: `save/suspend.json`, the whole running game written so a later boot can offer
//! to continue it.
//!
//! A game system calls [`RunSave::suspend`]; the engine drains the request at the frame boundary
//! (beside the [profile save](crate::Profile::save)) and, in a live host only, writes the
//! [`engine.snapshot`](crate::Engine) document inside an envelope carrying a [`BuildStamp`]. The
//! stamp lives in the envelope, never in the snapshot document, so the replay content hash does not
//! move. [`RunSave::pending`] reports the file read at boot.

use std::any::TypeId;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use ludion_core::atomic::Staged;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::time::FrameIndex;
use ludion_ecs::Registry;
use ludion_protocol::hash::WireHash;
use ludion_protocol::restore::RestoreEntry;
use ludion_protocol::schema;
use serde::{Deserialize, Serialize};
use serde_json::value::{RawValue, to_raw_value};
use serde_json::{Value, json};

use crate::checkpoints::{DiskDrift, KeptMigration, Migration, RefusalKind};
use crate::docs::DocKind;
use crate::player_profile::{
    BackupAt, BackupError, BackupMode, LockWait, PlayerFile, backup_file, pause, read_player_file,
    remove_after_backup,
};

/// The suspended run's path under the save root.
pub(crate) const RUN_SAVE_PATH: &str = "save/suspend.json";

/// The envelope's `format`; a file with a larger one is refused and left where it is.
const RUN_SAVE_FORMAT: u32 = 1;

/// What built the run that was saved: the engine version and a hash of the registered component and
/// data-doc schemas, engine built-ins included (prose stripped). A saved run is offered back to the
/// build that wrote it, and to another game build of the same engine version that loses nothing
/// ([`DiskDrift::Refuse`] keeps those out).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildStamp {
    /// The engine version that wrote the file.
    pub engine_version: String,
    /// The hash of the registered component and data-doc schemas.
    pub game_schema: WireHash,
    /// The hash of the builder's `ProjectileConfig`, `None` without a pool. A file without the
    /// field reads as `None`, so a game that has a pool refuses it.
    #[serde(default)]
    pub projectiles: Option<WireHash>,
    /// A hash per registered component, so a refusal can name what changed. A file without the
    /// field names nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub components: Option<ComponentHashes>,
}

/// Per component name, the hash of its schema with prose and `default` values stripped, split by
/// who registers it. The file keeps the split because a removed component is in no registry.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentHashes {
    /// The components the engine provides.
    pub engine: BTreeMap<String, WireHash>,
    /// The components the game registers.
    pub game: BTreeMap<String, WireHash>,
}

/// The components the engine provides: the built-ins, and those a builder feature or an engine
/// `register` function adds. A name alone does not make a component the engine's.
static ENGINE_COMPONENTS: LazyLock<BTreeMap<String, TypeId>> = LazyLock::new(|| {
    let mut registry = crate::builtin_registry();
    register_optional_components(&mut registry).expect("engine component names are unique");
    registry
        .iter()
        .map(|info| (info.name().to_string(), info.type_id()))
        .collect()
});

fn register_optional_components(registry: &mut Registry) -> Result<(), Diagnostic> {
    use crate::dialogue::{DialogueControl, DialogueLine};

    registry.register::<DialogueLine>("DialogueLine")?;
    registry.register::<DialogueControl>("DialogueControl")?;
    registry.register::<crate::localization::LocaleState>("LocaleState")?;
    crate::sequences::register(registry)?;
    crate::trail::register(registry)?;
    crate::surface_ribbon::register(registry)?;
    crate::ai_levels::register(registry)?;
    crate::formation::register(registry)?;
    crate::target_assist::register(registry)?;
    crate::attack_places::register(registry)?;
    registry.register::<ludion_ai::AiRate>("AiRate")
}

/// Drops the schema keyword `default` from a prose-stripped schema. Property and definition names,
/// and the data under `examples`, `const` and `enum`, are kept.
fn strip_defaults(value: Value) -> Value {
    const NAME_MAPS: [&str; 5] = [
        "properties",
        "$defs",
        "definitions",
        "patternProperties",
        "dependentSchemas",
    ];
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .filter(|(k, _)| k != "default")
                .map(|(k, v)| {
                    let v = match v {
                        v if matches!(k.as_str(), "examples" | "const" | "enum") => v,
                        Value::Object(names) if NAME_MAPS.contains(&k.as_str()) => Value::Object(
                            names
                                .into_iter()
                                .map(|(n, s)| (n, strip_defaults(s)))
                                .collect(),
                        ),
                        v => strip_defaults(v),
                    };
                    (k, v)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(strip_defaults).collect()),
        other => other,
    }
}

/// The [`ComponentHashes`] of every registered component, for the [`BuildStamp`].
pub(crate) fn component_hashes(registry: &Registry) -> ComponentHashes {
    let mut hashes = ComponentHashes::default();
    for info in registry.iter() {
        let schema = strip_defaults(schema::strip_inert(info.schema().clone()));
        let side = if ENGINE_COMPONENTS.get(info.name()) == Some(&info.type_id()) {
            &mut hashes.engine
        } else {
            &mut hashes.game
        };
        side.insert(info.name().to_string(), schema::canonical_hash(&schema));
    }
    hashes
}

/// The sentence that says which components differ between two builds, `None` when none does.
///
/// A component in both is blamed on its owner when its hash differs, as is a game component added
/// or removed. An engine component in only one of the two is a feature the game switched, so it is
/// listed without blame.
fn changed_components(saved: &ComponentHashes, current: &ComponentHashes) -> Option<String> {
    let find = |hashes: &ComponentHashes, name: &str| {
        hashes
            .engine
            .get(name)
            .or_else(|| hashes.game.get(name))
            .copied()
    };
    let differs =
        |other: &ComponentHashes, name: &str, hash| find(other, name).is_some_and(|h| h != hash);
    let absent = |other: &ComponentHashes, name: &str| find(other, name).is_none();
    let engine: BTreeSet<&String> = saved
        .engine
        .iter()
        .filter(|(name, hash)| differs(current, name, **hash))
        .map(|(name, _)| name)
        .collect();
    let game: BTreeSet<&String> = saved
        .game
        .iter()
        .filter(|(name, hash)| find(current, name) != Some(**hash))
        .map(|(name, _)| name)
        .chain(current.game.keys().filter(|name| absent(saved, name)))
        .collect();
    let in_use: BTreeSet<&String> = saved
        .engine
        .keys()
        .filter(|name| absent(current, name))
        .chain(current.engine.keys().filter(|name| absent(saved, name)))
        .collect();

    let list = |names: &BTreeSet<&String>| {
        let listed: Vec<String> = names.iter().take(3).map(|n| format!("`{n}`")).collect();
        let mut text = listed.join(", ");
        if names.len() > listed.len() {
            text.push_str(&format!(" and {} more", names.len() - listed.len()));
        }
        text
    };
    let blamed: Vec<String> = [("engine", &engine), ("game", &game)]
        .into_iter()
        .filter(|(_, names)| !names.is_empty())
        .map(|(owner, names)| format!("the {owner}'s {}", list(names)))
        .collect();
    let blamed = (!blamed.is_empty())
        .then(|| format!("{} changed since this run was saved", blamed.join(" and ")));
    if in_use.is_empty() {
        return blamed;
    }
    Some(match blamed {
        Some(blamed) => format!(
            "{blamed}; the engine components in use differ too: {}",
            list(&in_use)
        ),
        None => format!(
            "the engine components in use changed since this run was saved: {}",
            list(&in_use)
        ),
    })
}

/// The hash of the builder's projectile pool config, for the [`BuildStamp`].
pub(crate) fn projectile_config_hash(config: &crate::ProjectileConfig) -> WireHash {
    WireHash::of_bytes(&serde_json::to_vec(config).expect("a config always serializes"))
}

/// The hash of every registered component schema and data-doc kind, in registration order, with
/// doc-comment prose stripped so editing a `///` line does not invalidate saved runs.
pub(crate) fn game_schema_hash(registry: &Registry, doc_kinds: &[DocKind]) -> WireHash {
    let components: Vec<Value> = registry
        .iter()
        .map(|info| json!({ "name": info.name(), "schema": info.schema() }))
        .collect();
    let docs: Vec<Value> = doc_kinds
        .iter()
        .map(|dk| json!({ "kind": dk.kind, "singleton": dk.singleton, "schema": dk.schema }))
        .collect();
    schema::canonical_hash(&schema::strip_inert(
        json!({ "components": components, "docs": docs }),
    ))
}

/// `None` when `saved` was written by this build; otherwise a player-readable reason, the engine
/// version first.
pub(crate) fn stamp_mismatch(saved: &BuildStamp, current: &BuildStamp) -> Option<String> {
    if saved.engine_version != current.engine_version {
        return Some(format!(
            "saved by engine {}; this is {}",
            saved.engine_version, current.engine_version
        ));
    }
    if saved.game_schema != current.game_schema {
        return Some(
            saved
                .components
                .as_ref()
                .zip(current.components.as_ref())
                .and_then(|(saved, current)| changed_components(saved, current))
                .unwrap_or_else(|| {
                    "the component or data schemas changed since this run was saved".to_string()
                }),
        );
    }
    if saved.projectiles != current.projectiles {
        return Some(
            "the game's projectile pool settings changed since this run was saved".to_string(),
        );
    }
    None
}

/// Whether `current` takes a file written by `file`'s build, and whether the two differ. The one
/// place a leniency rule belongs.
pub(crate) fn accept_build(
    file: &BuildStamp,
    current: &BuildStamp,
    drift: DiskDrift,
) -> Result<bool, (RefusalKind, String)> {
    let Some(reason) = crate::run_save::stamp_mismatch(file, current) else {
        return Ok(false);
    };
    if drift == DiskDrift::Migrate && file.engine_version == current.engine_version {
        return Ok(true);
    }
    Err((RefusalKind::OtherBuild, reason))
}

/// A suspended run found on disk (or just written): enough for a menu to offer it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuspendInfo {
    /// The frame the run was suspended at.
    pub frame: FrameIndex,
    /// The suspended scene's `name:`, when it has one.
    pub scene: Option<String>,
    /// What built the run that was saved.
    pub saved_at_build: BuildStamp,
    /// Why the last read refused the file; `None` when it passed or when this session wrote it. A
    /// file that could not be read at a [`resume`](RunSave::resume) keeps the value it had, and a
    /// resume can still refuse.
    pub refusal: Option<RefusalKind>,
}

/// What the last [`RunSave::resume`] did.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResumeOutcome {
    /// The saved run was restored in place.
    Resumed {
        /// The restored snapshot's frame, the frame the resumed run continues from.
        frame: FrameIndex,
    },
    /// The saved run was refused; `reason` is player-readable.
    Refused {
        /// What kind of refusal, for a game's own words; `reason` is prose for diagnostics.
        kind: RefusalKind,
        /// Why the run was not resumed.
        reason: String,
    },
}

/// One run-save request a game system made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunSaveRequest {
    /// [`RunSave::suspend`].
    Suspend,
    /// [`RunSave::discard`].
    Discard,
    /// [`RunSave::resume`].
    Resume,
}

/// One drained run-save request, stamped with the frame during which a system made it — the
/// [`ProfileSaveEntry`](crate::ProfileSaveEntry) mold, in the engine's
/// [run-save log](crate::Engine::run_save_log).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunSaveEntry {
    /// The frame whose systems made the request.
    pub frame: FrameIndex,
    /// What was requested.
    pub request: RunSaveRequest,
}

/// The engine's persistent run-save state: it outlives every world rebuild, and the [`RunSave`]
/// resource is a mirror of it reinstalled after each one.
pub(crate) struct RunSaveState {
    pub(crate) stamp: BuildStamp,
    /// What a run another game build wrote is met with.
    pub(crate) drift: DiskDrift,
    pub(crate) pending: Option<SuspendInfo>,
    pub(crate) last_resume: Option<ResumeOutcome>,
    /// What the last resume migrated; empty after any other one.
    pub(crate) last_migration: Migration,
    /// `Some` while the file at `suspend.json` is refused or unread and has no backup: the next
    /// write or discard backs it up first. Here because a scene load resets the session.
    pub(crate) unsaved_backup: Option<BackupMode>,
    /// The file read at boot, until something looks at it again: the first write or discard over
    /// it checks that it could still load, and backs it up if not.
    pub(crate) unchecked: bool,
    /// The file is a run an earlier session left, which this one neither resumed nor wrote.
    pub(crate) earlier: bool,
    /// The content hash of the `suspend.json` bytes this session last read as good or wrote: a
    /// file holding anything else is backed up before it is replaced or deleted.
    pub(crate) known: Option<u64>,
}

/// The backup due before the file at `path` is replaced or deleted: the one already marked, else
/// a move unless there is no file or it still holds the `known` bytes.
pub(crate) fn backup_due(
    path: &Path,
    marked: Option<BackupMode>,
    known: Option<u64>,
) -> Option<BackupMode> {
    marked.or_else(|| match std::fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Ok(bytes) if known == Some(ludion_assets::content_hash(&bytes)) => None,
        _ => Some(BackupMode::Move),
    })
}

/// What [`RunSave::take_writes`] took.
pub(crate) struct TakenWrites {
    pub(crate) suspend: bool,
    pub(crate) discard: bool,
    pub(crate) resume: bool,
}

/// The suspend/discard/resume handle a game system holds, installed by
/// [`EngineBuilder::run_save`](crate::EngineBuilder::run_save).
///
/// Requests are flags the engine drains at the frame boundary, so several calls in one frame
/// collapse (discard, then suspend, then resume). Like [`Profile`](crate::Profile) it is a resource
/// with no digest, invisible to the `WorldHash`. Only a live host writes the file; a test or replay
/// fills the [log](crate::Engine::run_save_log) and updates [`pending`](RunSave::pending) without
/// touching disk.
///
/// # Example
/// ```
/// use ludion_engine::{Engine, RunSave};
///
/// # let dir = std::env::temp_dir().join(format!("ludion-runsave-doc-{}", std::process::id()));
/// # let _ = std::fs::remove_dir_all(&dir);
/// let engine = Engine::builder()
///     .run_save()
///     .project_root(&dir)
///     .build()
///     .unwrap();
///
/// // No file on disk → no suspended run to offer.
/// assert!(engine.world().resource::<RunSave>().unwrap().pending().is_none());
/// # let _ = std::fs::remove_dir_all(&dir);
/// ```
pub struct RunSave {
    pending: Option<SuspendInfo>,
    last_resume: Option<ResumeOutcome>,
    last_migration: Migration,
    pub(crate) suspend: bool,
    pub(crate) discard: bool,
    pub(crate) resume: bool,
    /// `resume` was kept from a tick that ended in `L4007`.
    pub(crate) resume_kept: bool,
}

impl RunSave {
    /// Requests that the running game be written to `save/suspend.json` at the frame boundary.
    /// A file there that was refused, is not readable, or changed since this session read or
    /// wrote it is backed up beside it first; when that fails nothing is written (`L1400`).
    /// A successful persisting suspend also finalizes an open
    /// [`RunRecording`](crate::RunRecording) as a normal `stop()`: the file covers the run up to
    /// the suspend frame, and the resumed rest of the run is not recorded.
    pub fn suspend(&mut self) {
        self.suspend = true;
    }

    /// Requests that the suspended run be deleted at the frame boundary. A refused, unreadable or
    /// changed file is backed up beside it instead, and kept where it is when that fails
    /// (`L1400`).
    pub fn discard(&mut self) {
        self.discard = true;
    }

    /// Requests that the suspended run be restored at the frame boundary, after any
    /// [`discard`](RunSave::discard) and [`suspend`](RunSave::suspend). A persisting host restores
    /// the world in place with held input cleared and deletes the file; a refusal is reported by
    /// [`last_resume`](RunSave::last_resume). Without persistence the request is only logged.
    /// While the session is recorded the resume is refused (`L1401`) with the save kept: `stop()`
    /// an open [`RunRecording`](crate::RunRecording) first; a `--record` session cannot resume.
    pub fn resume(&mut self) {
        self.resume = true;
    }

    /// The suspended run read at boot, or the one the last [`suspend`](RunSave::suspend) wrote.
    ///
    /// This is disk input a replay never sees: a replay, and an in-place playback, starts with
    /// `None` whatever file is pending live. Read it before
    /// [`RunRecording::start`](crate::RunRecording::start) (on the title screen); a system that
    /// branches on it during a recorded run diverges on replay.
    pub fn pending(&self) -> Option<&SuspendInfo> {
        self.pending.as_ref()
    }

    /// The outcome of the last resume, if there was one.
    pub fn last_resume(&self) -> Option<&ResumeOutcome> {
        self.last_resume.as_ref()
    }

    /// What the last [`resume`](RunSave::resume) changed in a run another build of the game
    /// wrote: fields filled with defaults. Empty after any other resume, and in a replay.
    pub fn last_migration(&self) -> &[RestoreEntry] {
        &self.last_migration.entries
    }

    /// What the same resume filled outside the live world: in what other scenes left behind and in
    /// the checkpoints the run holds. Set and emptied with
    /// [`last_migration`](RunSave::last_migration).
    pub fn last_kept_migration(&self) -> &[KeptMigration] {
        &self.last_migration.kept
    }

    /// `replayed`: the world a replay runs in sees no disk state, as under `--replay-verify`.
    pub(crate) fn mirror(state: &RunSaveState, replayed: bool) -> Self {
        RunSave {
            pending: state.pending.clone().filter(|_| !replayed),
            last_resume: state.last_resume.clone().filter(|_| !replayed),
            last_migration: match replayed {
                true => Migration::default(),
                false => state.last_migration.clone(),
            },
            suspend: false,
            discard: false,
            resume: false,
            resume_kept: false,
        }
    }

    /// Marks a queued `resume` as kept from a tick that ended in `L4007`.
    pub(crate) fn keep_resume(&mut self) {
        self.resume_kept = self.resume;
    }

    /// Takes the requests that write or delete. A `resume` asked beside one goes with it, as it
    /// would restore a run other than the one the game meant; a kept one stays.
    pub(crate) fn take_writes(&mut self) -> TakenWrites {
        let suspend = std::mem::take(&mut self.suspend);
        let discard = std::mem::take(&mut self.discard);
        let resume = (suspend || discard) && !self.resume_kept && std::mem::take(&mut self.resume);
        TakenWrites {
            suspend,
            discard,
            resume,
        }
    }

    /// Updates the mirrored pending run in place.
    pub(crate) fn set_pending(&mut self, pending: Option<SuspendInfo>) {
        self.pending = pending;
    }

    /// Updates the mirrored migration report in place.
    pub(crate) fn set_last_migration(&mut self, migration: Migration) {
        self.last_migration = migration;
    }

    /// Updates the mirrored resume outcome in place.
    pub(crate) fn set_last_resume(&mut self, outcome: Option<ResumeOutcome>) {
        self.last_resume = outcome;
    }
}

/// The on-disk envelope. `snapshot` is the untouched `engine.snapshot` document.
#[derive(Serialize, Deserialize)]
struct RunSaveFile {
    format: u32,
    build: BuildStamp,
    frame: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scene: Option<String>,
    /// The path of the session's scene as the engine holds it, absent without one. A resume does
    /// not use it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scene_path: Option<String>,
    /// The hash of the bytes of `snapshot` as they are on disk; a file without it is not checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    body_hash: Option<WireHash>,
    /// The [`head_hash`] of `frame`, `scene` and `scene_path`; a file without it is not checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    head_hash: Option<WireHash>,
    /// The drawn files already absent at the write, which a load does not ask for; `None` when
    /// the file does not say. Outside `head_hash`.
    #[serde(default, deserialize_with = "crate::save_files::lenient_list")]
    missing_files: Option<Vec<String>>,
    snapshot: Box<RawValue>,
}

impl RunSaveFile {
    fn hash_of_head(&self) -> WireHash {
        // Frozen for a `format`: another list or order needs a new one.
        let frame = self.frame.to_string();
        head_hash([
            ("frame", Some(frame.as_str())),
            ("scene", self.scene.as_deref()),
            ("scene_path", self.scene_path.as_deref()),
        ])
    }
}

/// The checksum of the envelope fields a load uses beside the world. Names and values go in with
/// their length in front, so two fields cannot trade characters; absent and empty differ. An absent
/// field is hashed too, so the byte layout and each caller's field list are frozen for a `format`:
/// changing either needs a new one.
pub(crate) fn head_hash<'a>(
    fields: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
) -> WireHash {
    fn put(bytes: &mut Vec<u8>, text: &str) {
        bytes.extend_from_slice(&(text.len() as u64).to_le_bytes());
        bytes.extend_from_slice(text.as_bytes());
    }
    let mut bytes = Vec::new();
    for (name, value) in fields {
        put(&mut bytes, name);
        bytes.push(u8::from(value.is_some()));
        if let Some(value) = value {
            put(&mut bytes, value);
        }
    }
    WireHash::of_bytes(&bytes)
}

/// The one field read from an envelope that does not parse, to tell a newer format from damage.
#[derive(Deserialize)]
pub(crate) struct FormatProbe {
    pub(crate) format: u64,
}

/// The envelope text for a captured `snapshot` (trailing newline).
pub(crate) fn encode(
    info: &SuspendInfo,
    scene_path: Option<&str>,
    missing_files: Vec<String>,
    snapshot: Value,
) -> String {
    let snapshot = to_raw_value(&snapshot).expect("a JSON value always serializes");
    let mut file = RunSaveFile {
        format: RUN_SAVE_FORMAT,
        build: info.saved_at_build.clone(),
        frame: info.frame.as_u64(),
        scene: info.scene.clone(),
        scene_path: scene_path.map(str::to_string),
        body_hash: Some(WireHash::of_bytes(snapshot.get().as_bytes())),
        head_hash: None,
        missing_files: Some(missing_files),
        snapshot,
    };
    file.head_hash = Some(file.hash_of_head());
    let mut text = serde_json::to_string(&file).expect("a JSON value always serializes");
    text.push('\n');
    text
}

/// Stages the envelope beside `path` and returns it with the hash of its bytes; the error is the
/// `L1400` message, as [`write_failed`] words it.
pub(crate) fn stage(
    path: &Path,
    info: &SuspendInfo,
    scene_path: Option<&str>,
    missing_files: Vec<String>,
    snapshot: Value,
) -> Result<(Staged, u64), String> {
    let text = encode(info, scene_path, missing_files, snapshot);
    let hash = ludion_assets::content_hash(text.as_bytes());
    ludion_core::atomic::stage_durable(path, text)
        .map(|staged| (staged, hash))
        .map_err(|e| write_failed(path, &e))
}

pub(crate) fn write_failed(path: &Path, error: &std::io::Error) -> String {
    format!(
        "the suspended run could not be written to `{}`: {error}",
        path.display()
    )
}

/// Deletes the suspended run; a missing file is success, any other error is the `L1400` message.
pub(crate) fn remove_file(path: &Path, backup: Option<&str>) -> Result<(), String> {
    remove_after_backup(path, backup).map_err(|e| {
        format!(
            "the suspended run `{}` could not be removed: {e}",
            path.display()
        )
    })
}

/// Where a resume parks `path` while it restores: a sibling `suspend.json.resuming`.
pub(crate) fn resuming_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".resuming");
    path.with_file_name(name)
}

/// Consumes the suspended run: renames `path` to its [`resuming_path`] so a failed delete later
/// cannot give a second resume. `Ok(None)` when there is no file; the `Err` is a refusal reason.
pub(crate) fn consume(path: &Path, wait: &mut LockWait) -> Result<Option<PathBuf>, String> {
    consume_with(path, wait, |from, to| std::fs::rename(from, to), pause)
}

fn consume_with(
    path: &Path,
    wait: &mut LockWait,
    mut rename: impl FnMut(&Path, &Path) -> std::io::Result<()>,
    sleep: impl FnMut(),
) -> Result<Option<PathBuf>, String> {
    let parked = resuming_path(path);
    // A link to nothing reads as missing to the backup before this, and a rename would replace it.
    if std::fs::symlink_metadata(&parked).is_ok() && std::fs::symlink_metadata(path).is_ok() {
        return Err(format!(
            "the suspended run could not be set aside for the resume: `{}` is in the way",
            parked.display()
        ));
    }
    let may_pass = |e: &std::io::Error| {
        e.kind() != std::io::ErrorKind::NotFound && std::fs::symlink_metadata(&parked).is_err()
    };
    match wait.retry(|| rename(path, &parked), may_pass, sleep) {
        Ok(()) => Ok(Some(parked)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!(
            "the suspended run could not be set aside for the resume: {e}"
        )),
    }
}

/// Keeps a `suspend.json.resuming` an earlier resume left behind as a backup, so a run the player
/// may still want is never deleted or renamed over.
pub(crate) fn backup_stale_resuming(path: &Path) -> Result<Option<String>, BackupError> {
    backup_file(&resuming_path(path), BackupMode::Move, BackupAt::Write)
}

/// Why [`claim`] did not take the run.
#[derive(Debug)]
pub(crate) enum ClaimError {
    Read(Box<Refusal>),
    /// The file, holding `hash`, could not be set aside; `blocked` is the path in the way.
    Park {
        reason: String,
        blocked: PathBuf,
        hash: u64,
    },
    Changed(Changed),
}

/// What was set aside is not the run that was read.
#[derive(Debug)]
pub(crate) struct Changed {
    pub reason: String,
    /// Where it was left when it could not go back under its name.
    pub left: Option<PathBuf>,
}

/// Reads the run at `path` for a resume and sets it aside, returning it with where it is parked.
/// `Ok(None)` when there is no file. `missing` says why the run cannot load for want of files; such
/// a run is refused before anything moves. `between` runs after the read and before the rename: a
/// test replaces the file there, as a sync program can.
pub(crate) fn claim(
    path: &Path,
    stamp: &BuildStamp,
    drift: DiskDrift,
    wait: &mut LockWait,
    missing: impl FnOnce(&SavedRun) -> Option<String>,
    between: impl FnOnce(),
) -> Result<Option<(SavedRun, PathBuf)>, ClaimError> {
    // Read and checked first, so a file that is not resumed is not moved to find that out.
    let Some(saved) = read(path, stamp, drift, wait).map_err(ClaimError::Read)? else {
        return Ok(None);
    };
    if let Some(reason) = missing(&saved) {
        return Err(ClaimError::Read(Box::new(Refusal {
            info: Some(SuspendInfo {
                refusal: Some(RefusalKind::MissingFiles),
                ..saved.info
            }),
            kind: RefusalKind::MissingFiles,
            reason,
            keep_in_place: true,
        })));
    }
    // Consumed before the restore: a failed delete after it cannot then give a second resume.
    backup_stale_resuming(path).map_err(|error| ClaimError::Park {
        reason: format!(
            "the suspended run was not resumed: the `.resuming` file an earlier resume left could \
             not be backed up: {error}"
        ),
        blocked: error.blocked,
        hash: saved.hash,
    })?;
    between();
    let parked = consume(path, wait).map_err(|reason| {
        let parked = resuming_path(path);
        ClaimError::Park {
            reason,
            blocked: match std::fs::symlink_metadata(&parked) {
                Ok(_) => parked,
                Err(_) => path.to_path_buf(),
            },
            hash: saved.hash,
        }
    })?;
    let Some(parked) = parked else {
        return Ok(None);
    };
    check_parked(path, &parked, saved.hash, wait).map_err(ClaimError::Changed)?;
    Ok(Some((saved, parked)))
}

/// Checks that `parked` holds the bytes hashed `expected`; anything else goes back to `path`.
pub(crate) fn check_parked(
    path: &Path,
    parked: &Path,
    expected: u64,
    wait: &mut LockWait,
) -> Result<(), Changed> {
    let mut reason = "the suspended run changed while it was being resumed".to_string();
    let may_pass = |e: &std::io::Error| e.kind() != std::io::ErrorKind::NotFound;
    match wait.retry(|| std::fs::read(parked), may_pass, pause) {
        Ok(bytes) if ludion_assets::content_hash(&bytes) == expected => return Ok(()),
        Ok(_) => {}
        Err(e) => reason.push_str(&format!(" (it could not be read again: {e})")),
    }
    let left = match put_back(parked, path) {
        Err(e) if std::fs::symlink_metadata(parked).is_ok() => {
            reason.push_str(&format!(
                "; the file set aside could not be put back ({e}), so it was left as `{}`",
                parked.display()
            ));
            Some(parked.to_path_buf())
        }
        _ => None,
    };
    Err(Changed { reason, left })
}

/// Moves `parked` back to `path` without replacing what stands there: a hard link fails on an
/// existing name. Without hard links the name is checked just before a rename.
pub(crate) fn put_back(parked: &Path, path: &Path) -> std::io::Result<()> {
    match std::fs::hard_link(parked, path) {
        Ok(()) => {
            // A name left behind is a copy, which the next boot or resume backs up.
            let _ = std::fs::remove_file(parked);
            Ok(())
        }
        // Not every file system has links, and they do not agree on the error.
        Err(e)
            if e.kind() != std::io::ErrorKind::AlreadyExists
                && std::fs::symlink_metadata(path)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            std::fs::rename(parked, path)
        }
        Err(e) => Err(e),
    }
}

/// A suspended run that passed every check.
#[derive(Debug)]
pub(crate) struct SavedRun {
    pub info: SuspendInfo,
    /// The snapshot's frame, the frame a resumed run continues from.
    pub frame: FrameIndex,
    /// The snapshot with held and pending input removed, so a restore installs an idle input.
    pub snapshot: Value,
    /// The content hash of the whole file.
    pub hash: u64,
    /// The level file the run was in, if the file says.
    pub scene_path: Option<String>,
    /// The drawn files the run was already without when it was written, if the file says.
    pub missing_files: Option<Vec<String>>,
    /// Another game build wrote it, so it loads through the migration.
    pub migrates: bool,
}

/// Why a suspended run is not offered or resumed.
#[derive(Debug)]
pub(crate) struct Refusal {
    /// `None` when the envelope did not parse.
    pub info: Option<SuspendInfo>,
    pub kind: RefusalKind,
    /// Player-readable.
    pub reason: String,
    /// The bytes may be a good run (a newer format, a read that gave none, or files missing beside
    /// it), so a resume leaves the file where it is.
    pub keep_in_place: bool,
}

/// Reads the suspended run at `path`, for a boot or a resume. `Ok(None)` when there is no file.
/// Nothing on disk is moved or changed.
pub(crate) fn read(
    path: &Path,
    current: &BuildStamp,
    drift: DiskDrift,
    wait: &mut LockWait,
) -> Result<Option<SavedRun>, Box<Refusal>> {
    let refusal = |kind, reason: String, keep_in_place| {
        Box::new(Refusal {
            info: None,
            kind,
            reason,
            keep_in_place,
        })
    };
    let unreadable = |e: &dyn std::fmt::Display, keep_in_place| {
        refusal(
            RefusalKind::Unreadable,
            format!("the suspended run file is unreadable: {e}"),
            keep_in_place,
        )
    };
    let newer = || {
        refusal(
            RefusalKind::OtherBuild,
            "the suspended run was written by a newer version".to_string(),
            true,
        )
    };
    let text = match read_player_file(path, wait) {
        PlayerFile::Text(text) => text,
        PlayerFile::Missing => return Ok(None),
        PlayerFile::NotText(e) => return Err(unreadable(&e, false)),
        PlayerFile::Unread(e) => return Err(unreadable(&e, true)),
    };
    let file: RunSaveFile = match serde_json::from_str(&text) {
        Ok(file) => file,
        Err(e) => {
            let probe = serde_json::from_str::<FormatProbe>(&text);
            return Err(match probe {
                Ok(probe) if probe.format > u64::from(RUN_SAVE_FORMAT) => newer(),
                _ => unreadable(&e, false),
            });
        }
    };
    let damaged = file
        .body_hash
        .is_some_and(|hash| hash != WireHash::of_bytes(file.snapshot.get().as_bytes()))
        || file
            .head_hash
            .is_some_and(|hash| hash != file.hash_of_head());
    let info = SuspendInfo {
        frame: FrameIndex::new(file.frame),
        scene: file.scene,
        saved_at_build: file.build,
        refusal: None,
    };
    // Another engine's run is not looked into; a sound run of another game build stays for a
    // build that can load it.
    let same_engine = info.saved_at_build.engine_version == current.engine_version;
    let checked = if file.format > RUN_SAVE_FORMAT {
        Err(newer())
    } else if same_engine && damaged {
        Err(refusal(
            RefusalKind::Unreadable,
            "the suspended run file is damaged: its contents do not match its checksum".to_string(),
            false,
        ))
    } else {
        match accept_build(&info.saved_at_build, current, drift) {
            Err((kind, reason)) => Err(refusal(kind, reason, same_engine)),
            Ok(migrates) => parse_snapshot(&file.snapshot)
                .map(|parsed| (parsed, migrates))
                .map_err(|e| unreadable(&e, false)),
        }
    };
    match checked {
        Ok(((frame, snapshot), migrates)) => Ok(Some(SavedRun {
            migrates,
            info,
            frame,
            snapshot,
            hash: ludion_assets::content_hash(text.as_bytes()),
            scene_path: file.scene_path,
            missing_files: file.missing_files,
        })),
        Err(mut refused) => {
            refused.info = Some(SuspendInfo {
                refusal: Some(refused.kind),
                ..info
            });
            Err(refused)
        }
    }
}

fn parse_snapshot(raw: &RawValue) -> Result<(FrameIndex, Value), String> {
    let mut snapshot: Value = serde_json::from_str(raw.get()).map_err(|e| e.to_string())?;
    let frame = snapshot
        .get("frame")
        .and_then(Value::as_u64)
        .ok_or("its snapshot has no frame")?;
    if let Some(object) = snapshot.as_object_mut() {
        object.remove("input");
        object.remove("pending_input");
        object.remove("actions");
        // No press is left to bind, and a menu waiting for a final result goes on.
        if object
            .remove("input_capture")
            .is_some_and(|capture| capture.get("pending").is_some())
        {
            let ended = serde_json::json!({ "result": "cancelled" });
            object.insert("input_capture".to_owned(), ended);
        }
    }
    Ok((FrameIndex::new(frame), snapshot))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoints::KeptPlace;
    use schemars::JsonSchema;

    fn stamp(version: &str, schema: u64) -> BuildStamp {
        BuildStamp {
            engine_version: version.to_string(),
            game_schema: WireHash::of_bytes(&schema.to_le_bytes()),
            projectiles: None,
            components: None,
        }
    }

    #[test]
    fn a_replayed_world_sees_no_migration() {
        let state = RunSaveState {
            stamp: stamp("0.1.0", 1),
            drift: DiskDrift::Migrate,
            pending: None,
            last_resume: None,
            last_migration: Migration {
                entries: vec![RestoreEntry::SnapshotFieldUnknown {
                    field: "bogus".into(),
                }],
                kept: vec![KeptMigration {
                    place: KeptPlace::Scene("hub".into()),
                    name: None,
                    component: "Gear".into(),
                    filled: vec!["mana".into()],
                }],
            },
            unsaved_backup: None,
            unchecked: false,
            earlier: false,
            known: None,
        };
        assert_eq!(RunSave::mirror(&state, false).last_migration().len(), 1);
        assert!(RunSave::mirror(&state, true).last_migration().is_empty());
        assert_eq!(
            RunSave::mirror(&state, false).last_kept_migration().len(),
            1
        );
        assert!(
            RunSave::mirror(&state, true)
                .last_kept_migration()
                .is_empty()
        );
    }

    #[test]
    fn a_resumed_snapshot_holds_no_input_and_ends_an_open_capture() {
        let resumed = |capture: &str| {
            let text = format!(
                r#"{{"frame":3,"input":{{}},"pending_input":[],"actions":[],"input_capture":{capture},"rng":1}}"#
            );
            parse_snapshot(&RawValue::from_string(text).unwrap())
                .unwrap()
                .1
        };
        assert_eq!(
            resumed(r#"{"result":"bound"}"#),
            serde_json::json!({ "frame": 3, "rng": 1 })
        );
        assert_eq!(
            resumed(r#"{"result":"pending","pending":{}}"#),
            serde_json::json!({ "frame": 3, "rng": 1, "input_capture": { "result": "cancelled" } })
        );
    }

    #[test]
    fn the_projectile_config_is_part_of_the_stamp() {
        let a = stamp("0.1.0", 1);
        let mut pooled = a.clone();
        pooled.projectiles = Some(projectile_config_hash(&crate::ProjectileConfig::default()));
        let reason = stamp_mismatch(&a, &pooled).unwrap();
        assert!(reason.contains("projectile"), "{reason}");
        assert_eq!(stamp_mismatch(&pooled, &pooled.clone()), None);

        // An old file without the field reads as `None`, never a panic.
        let old = r#"{"engine_version":"0.1.0","game_schema":"0000000000000000"}"#;
        let parsed: BuildStamp = serde_json::from_str(old).unwrap();
        assert_eq!(parsed.projectiles, None);
        assert!(stamp_mismatch(&parsed, &pooled).is_some());
    }

    #[test]
    fn consume_parks_the_file_and_a_second_consume_finds_none() {
        let dir =
            std::env::temp_dir().join(format!("ludion-runsave-consume-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("suspend.json");
        assert_eq!(consume(&path, &mut LockWait::default()), Ok(None));
        std::fs::write(&path, "x").unwrap();
        let parked = consume(&path, &mut LockWait::default()).unwrap().unwrap();
        assert!(!path.exists());
        assert_eq!(parked, dir.join("suspend.json.resuming"));
        assert_eq!(std::fs::read_to_string(&parked).unwrap(), "x");
        assert_eq!(consume(&path, &mut LockWait::default()), Ok(None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stamp_mismatch_names_the_engine_first_then_the_schema() {
        let a = stamp("0.1.0", 1);
        assert_eq!(stamp_mismatch(&a, &a.clone()), None);
        let engine = stamp_mismatch(&a, &stamp("0.2.0", 2)).unwrap();
        assert_eq!(engine, "saved by engine 0.1.0; this is 0.2.0");
        let schema = stamp_mismatch(&a, &stamp("0.1.0", 2)).unwrap();
        assert!(schema.contains("schemas changed"), "{schema}");
    }

    /// The baseline component.
    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct Plain {
        hp: u32,
    }

    /// Different prose on the type, and prose on the field.
    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct Prose {
        /// The field's own prose.
        hp: u32,
    }

    /// A field added.
    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct Wider {
        hp: u32,
        mana: u32,
    }

    /// `Plain` with every field information key, on the type and on the field.
    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    #[schemars(extend(
        "x-unit" = "m",
        "x-asset-kind" = "sprite",
        "x-values" = ["a"],
        "x-group" = "Body",
        "x-engine-written" = true
    ))]
    struct Annotated {
        #[schemars(extend(
            "x-unit" = "m",
            "x-asset-kind" = "sprite",
            "x-values" = ["a"],
            "x-group" = "Body",
            "x-engine-written" = true
        ))]
        hp: u32,
    }

    /// `Plain` with a range, which bounds what an editor may write.
    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct Ranged {
        #[schemars(extend("x-ui-range" = [0, 10]))]
        hp: u32,
    }

    fn hash_with<T: ludion_ecs::Component + Clone>() -> WireHash {
        let mut registry = Registry::new();
        registry.register::<T>("Gear").unwrap();
        game_schema_hash(&registry, &[])
    }

    #[test]
    fn the_schema_hash_moves_on_a_field_but_not_on_prose() {
        assert_eq!(hash_with::<Plain>(), hash_with::<Prose>());
        assert_ne!(hash_with::<Plain>(), hash_with::<Wider>());
    }

    #[test]
    fn field_information_moves_no_save_hash() {
        assert_eq!(hash_with::<Plain>(), hash_with::<Annotated>());
        assert_eq!(gear_hash::<Plain>(), gear_hash::<Annotated>());
        assert_ne!(hash_with::<Plain>(), hash_with::<Ranged>());
    }

    /// Calls `visit` on every object node of `schema` that is itself a schema: name maps are
    /// entered by value, and instance data and extension values not at all.
    fn each_schema_node(
        schema: &mut Value,
        visit: &mut impl FnMut(&mut serde_json::Map<String, Value>),
    ) {
        match schema {
            Value::Object(map) => {
                for (key, value) in map.iter_mut() {
                    match key.as_str() {
                        "default" | "examples" | "const" | "enum" => {}
                        key if key.starts_with("x-") => {}
                        "properties" | "$defs" | "definitions" | "patternProperties"
                        | "dependentSchemas" => {
                            if let Value::Object(names) = value {
                                names
                                    .values_mut()
                                    .for_each(|named| each_schema_node(named, visit));
                            }
                        }
                        _ => each_schema_node(value, visit),
                    }
                }
                visit(map);
            }
            Value::Array(items) => items
                .iter_mut()
                .for_each(|item| each_schema_node(item, visit)),
            _ => {}
        }
    }

    #[test]
    fn field_information_moves_no_registered_component() {
        const SHAPE_KEYS: [&str; 4] = [
            "x-ui-range",
            "x-asset-path",
            "x-entity-ref",
            "x-entity-ref-collection",
        ];
        let stripped = |schema: Value| schema::canonical_hash(&schema::strip_inert(schema));
        let engine = crate::Engine::new();
        for info in engine.registry().iter() {
            let mut annotated = info.schema().clone();
            each_schema_node(&mut annotated, &mut |node| {
                for key in node.keys().filter(|key| key.starts_with("x-")) {
                    assert!(
                        schema::FIELD_INFO_KEYS.contains(&key.as_str())
                            || SHAPE_KEYS.contains(&key.as_str()),
                        "`{}` carries `{key}`: a new key refuses players' saves unless it is \
                         listed in FIELD_INFO_KEYS",
                        info.name()
                    );
                }
                // An empty schema is not annotated: with keys alone it reads as `true`.
                if !node.is_empty() {
                    for key in schema::FIELD_INFO_KEYS {
                        node.insert(key.to_string(), json!("info"));
                    }
                }
            });
            assert_ne!(&annotated, info.schema(), "{}", info.name());
            assert_eq!(
                stripped(annotated),
                stripped(info.schema().clone()),
                "{}",
                info.name()
            );
        }
    }

    #[test]
    fn game_schema_hash_reads_the_registry() {
        let empty = Registry::new();
        assert_eq!(game_schema_hash(&empty, &[]), game_schema_hash(&empty, &[]));
        assert_ne!(game_schema_hash(&empty, &[]), hash_with::<Plain>());
    }

    #[test]
    fn read_refuses_each_unreadable_or_foreign_file() {
        let dir = std::env::temp_dir().join(format!("ludion-runsave-read-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("suspend.json");
        let _ = std::fs::remove_file(&path);
        let here = stamp("0.1.0", 1);
        let refused = |current: &BuildStamp| {
            *read(&path, current, DiskDrift::Refuse, &mut LockWait::default()).unwrap_err()
        };
        assert!(matches!(
            read(&path, &here, DiskDrift::Refuse, &mut LockWait::default()),
            Ok(None)
        ));

        std::fs::write(&path, "not json").unwrap();
        let garbled = refused(&here);
        assert!(garbled.reason.contains("unreadable"), "{}", garbled.reason);
        assert_eq!(garbled.kind, RefusalKind::Unreadable);
        assert!(!garbled.keep_in_place && garbled.info.is_none());

        let info = SuspendInfo {
            frame: FrameIndex::new(7),
            scene: Some("hub".into()),
            saved_at_build: here.clone(),
            refusal: None,
        };
        let snapshot = json!({ "frame": 8, "input": {"held": 1}, "pending_input": [1], "rng": 3 });
        std::fs::write(&path, encode(&info, None, Vec::new(), snapshot.clone())).unwrap();
        let saved = read(&path, &here, DiskDrift::Refuse, &mut LockWait::default())
            .unwrap()
            .unwrap();
        assert_eq!(saved.info, info);
        assert_eq!(saved.frame, FrameIndex::new(8));
        assert_eq!(saved.snapshot, json!({ "frame": 8, "rng": 3 }));

        let foreign = refused(&stamp("0.2.0", 1));
        assert!(
            foreign.reason.contains("saved by engine"),
            "{}",
            foreign.reason
        );
        assert_eq!(foreign.kind, RefusalKind::OtherBuild);
        assert!(!foreign.keep_in_place);

        std::fs::write(&path, encode(&info, None, Vec::new(), json!({ "rng": 3 }))).unwrap();
        let reason = refused(&here).reason;
        assert!(reason.contains("no frame"), "{reason}");

        let newer =
            encode(&info, None, Vec::new(), snapshot).replacen("\"format\":1", "\"format\":2", 1);
        std::fs::write(&path, newer).unwrap();
        let newer = refused(&here);
        assert!(newer.reason.contains("newer version"), "{}", newer.reason);
        assert!(newer.keep_in_place);
        assert_eq!(
            newer.info.and_then(|info| info.refusal),
            Some(RefusalKind::OtherBuild)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn head_fields_cannot_trade_characters_and_absent_is_not_empty() {
        let hash = |a, b| head_hash([("a", a), ("b", b)]);
        // The same bytes without the lengths.
        assert_ne!(
            hash(Some("x"), Some("b\u{1}y")),
            hash(Some("xb\u{1}"), Some("y"))
        );
        assert_ne!(hash(None, Some("x")), hash(Some(""), Some("x")));
        assert_ne!(hash(Some("x"), None), hash(None, Some("x")));
    }

    /// A failure here makes every run saved so far read as damaged.
    #[test]
    fn the_head_hash_of_a_run_save_is_pinned() {
        let file = RunSaveFile {
            format: 1,
            build: stamp("0.1.0", 1),
            frame: 40,
            scene: Some("hub".to_string()),
            scene_path: None,
            body_hash: None,
            head_hash: None,
            missing_files: None,
            snapshot: to_raw_value(&json!({})).unwrap(),
        };
        assert_eq!(file.hash_of_head().to_string(), "a8ed7ab252d0af70");
    }

    fn hashes(entries: &[(&str, u64)]) -> BTreeMap<String, WireHash> {
        entries
            .iter()
            .map(|(name, v)| (name.to_string(), WireHash::of_bytes(&v.to_le_bytes())))
            .collect()
    }

    fn named(schema: u64, engine: &[(&str, u64)], game: &[(&str, u64)]) -> BuildStamp {
        BuildStamp {
            components: Some(ComponentHashes {
                engine: hashes(engine),
                game: hashes(game),
            }),
            ..stamp("0.1.0", schema)
        }
    }

    #[test]
    fn a_refusal_names_the_changed_components_and_their_owner() {
        let saved = named(1, &[("CameraRig", 1), ("NavAgent", 1)], &[("Loadout", 1)]);
        let reason = |current: &BuildStamp| stamp_mismatch(&saved, current).unwrap();

        let engine = named(2, &[("CameraRig", 2), ("NavAgent", 1)], &[("Loadout", 1)]);
        assert_eq!(
            reason(&engine),
            "the engine's `CameraRig` changed since this run was saved"
        );
        let game = named(2, &[("CameraRig", 1), ("NavAgent", 1)], &[("Loadout", 2)]);
        assert_eq!(
            reason(&game),
            "the game's `Loadout` changed since this run was saved"
        );
        let both = named(2, &[("CameraRig", 2), ("NavAgent", 1)], &[("Loadout", 2)]);
        assert_eq!(
            reason(&both),
            "the engine's `CameraRig` and the game's `Loadout` changed since this run was saved"
        );
        let added = named(
            2,
            &[("CameraRig", 1), ("NavAgent", 1), ("Rain", 1)],
            &[("Loadout", 1)],
        );
        assert_eq!(
            reason(&added),
            "the engine components in use changed since this run was saved: `Rain`"
        );
        let removed = named(2, &[("CameraRig", 1), ("NavAgent", 1)], &[]);
        assert_eq!(
            reason(&removed),
            "the game's `Loadout` changed since this run was saved"
        );
    }

    #[test]
    fn an_engine_feature_switched_on_or_off_blames_nobody() {
        let plain = named(1, &[("Transform", 1)], &[("Loadout", 1)]);
        let featured = named(
            2,
            &[("Transform", 1), ("AiRate", 1), ("Rain", 1)],
            &[("Loadout", 1)],
        );
        let sentence = "the engine components in use changed since this run was saved: \
                        `AiRate`, `Rain`";
        assert_eq!(stamp_mismatch(&plain, &featured).unwrap(), sentence);
        assert_eq!(stamp_mismatch(&featured, &plain).unwrap(), sentence);

        let with_game = named(
            3,
            &[("Transform", 1), ("AiRate", 1), ("Rain", 1)],
            &[("Loadout", 2)],
        );
        assert_eq!(
            stamp_mismatch(&plain, &with_game).unwrap(),
            "the game's `Loadout` changed since this run was saved; the engine components in \
             use differ too: `AiRate`, `Rain`"
        );
    }

    #[test]
    fn a_component_that_moved_owner_unchanged_is_no_change() {
        let saved = named(1, &[("A", 1), ("B", 1)], &[]);
        let current = named(2, &[("A", 1)], &[("B", 1)]);
        assert_eq!(
            stamp_mismatch(&saved, &current).unwrap(),
            "the component or data schemas changed since this run was saved"
        );
    }

    #[test]
    fn the_components_in_use_list_three_names_then_count() {
        let saved = named(1, &[], &[]);
        let current = named(2, &[("E", 1), ("D", 1), ("C", 1), ("B", 1), ("A", 1)], &[]);
        assert_eq!(
            stamp_mismatch(&saved, &current).unwrap(),
            "the engine components in use changed since this run was saved: `A`, `B`, `C` and 2 more"
        );
    }

    #[test]
    fn a_refusal_lists_three_names_a_side_then_counts() {
        let saved = named(1, &[("E", 1), ("D", 1), ("C", 1), ("B", 1), ("A", 1)], &[]);
        let current = named(
            2,
            &[("E", 2), ("D", 2), ("C", 2), ("B", 2), ("A", 2)],
            &[("z", 1), ("y", 1), ("x", 1), ("w", 1)],
        );
        assert_eq!(
            stamp_mismatch(&saved, &current).unwrap(),
            "the engine's `A`, `B`, `C` and 2 more and the game's `w`, `x`, `y` and 1 more \
             changed since this run was saved"
        );
    }

    #[test]
    fn a_refusal_without_a_named_component_blames_nobody() {
        let current = named(2, &[("CameraRig", 1)], &[("Loadout", 1)]);
        let old = stamp("0.1.0", 1);
        let same_maps = named(1, &[("CameraRig", 1)], &[("Loadout", 1)]);
        for saved in [old, same_maps] {
            assert_eq!(
                stamp_mismatch(&saved, &current).unwrap(),
                "the component or data schemas changed since this run was saved"
            );
        }
    }

    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct Low {
        #[serde(default = "one")]
        hp: u32,
    }

    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct High {
        #[serde(default = "two")]
        hp: u32,
    }

    fn one() -> u32 {
        1
    }

    fn two() -> u32 {
        2
    }

    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct Narrow {
        default: u32,
    }

    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct Signed {
        default: i64,
    }

    fn gear_hash<T: ludion_ecs::Component + Clone>() -> WireHash {
        let mut registry = Registry::new();
        registry.register::<T>("Gear").unwrap();
        component_hashes(&registry).game["Gear"]
    }

    #[test]
    fn a_default_value_is_no_component_change_but_a_property_named_default_is() {
        assert_ne!(hash_with::<Low>(), hash_with::<High>());
        assert_eq!(gear_hash::<Low>(), gear_hash::<High>());
        assert_eq!(gear_hash::<Plain>(), gear_hash::<Prose>());
        assert_ne!(gear_hash::<Narrow>(), gear_hash::<Signed>());
    }

    #[test]
    fn component_hashes_split_engine_from_game() {
        let mut registry = ludion_components::builtin_registry();
        registry.register::<Plain>("Gear").unwrap();
        crate::trail::register(&mut registry).unwrap();
        crate::surface_ribbon::register(&mut registry).unwrap();
        registry
            .register::<crate::dialogue::DialogueLine>("DialogueLine")
            .unwrap();
        // An engine name the game took for its own type is the game's.
        registry.register::<Wider>("SequencePlayer").unwrap();
        let split = component_hashes(&registry);
        let game: Vec<&str> = split.game.keys().map(String::as_str).collect();
        assert_eq!(game, ["Gear", "SequencePlayer"]);
        assert!(split.engine.contains_key("Transform"));
        assert!(split.engine.contains_key("DialogueLine"));
        assert!(split.engine.contains_key("SurfaceRibbon"));
        assert_eq!(
            split.engine.len() + split.game.len(),
            registry.iter().count()
        );
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    enum Probe {
        Root,
    }

    impl ludion_ai::Machine for Probe {
        type Blackboard = ();
        type Event = ();
        const NAME: &'static str = "Probe";
        const ROOT: Self = Probe::Root;
        const ALL: &'static [Self] = &[Probe::Root];
        fn parent(_: Self) -> Option<Self> {
            None
        }
        fn initial(_: Self) -> Option<Self> {
            None
        }
    }

    type Register = fn(&mut Registry) -> Result<(), Diagnostic>;

    /// The engine modules a game opts into by their `register` function.
    const OPT_IN: &[(&str, Register)] = &[
        ("ai_levels", crate::ai_levels::register),
        ("attack_places", crate::attack_places::register),
        ("formation", crate::formation::register),
        ("surface_ribbon", crate::surface_ribbon::register),
        ("target_assist", crate::target_assist::register),
        ("trail", crate::trail::register),
    ];

    #[test]
    fn every_optional_engine_component_is_the_engines() {
        let mut builder = crate::Engine::builder()
            .dialogue(Default::default())
            .sequences()
            .components(ludion_ai::register_machine::<Probe>);
        for (_, register) in OPT_IN {
            builder = builder.components(*register);
        }
        let engine = builder.build().unwrap();
        let split = component_hashes(engine.registry());
        let game: Vec<&str> = split.game.keys().map(String::as_str).collect();
        assert_eq!(game, ["ProbeMind"]);

        // Split so that this file does not match itself.
        let declaration = concat!("pub fn register(", "registry: &mut Registry)");
        let sources = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for entry in std::fs::read_dir(sources).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|extension| extension != "rs")
                || !std::fs::read_to_string(&path)
                    .unwrap()
                    .contains(declaration)
            {
                continue;
            }
            let stem = path.file_stem().unwrap().to_string_lossy();
            assert!(
                OPT_IN.iter().any(|(name, _)| *name == stem),
                "{}: add its `register` to `OPT_IN` here and to `register_optional_components`",
                path.display()
            );
        }
    }

    /// A restore under `Refuse` into `target` fails with `L1401` and leaves the engine as it was.
    fn assert_refused_untouched(target: &mut crate::Engine, snapshot: &Value, why: &str) {
        use crate::snapshot::{DriftPolicy, restore_into};

        let hash = target.world_hash().unwrap();
        let frame = target.frame();
        let error = restore_into(target, snapshot, DriftPolicy::Refuse).unwrap_err();
        assert_eq!(error.code.as_str(), "L1401");
        assert!(error.message.contains(why), "{}", error.message);
        assert_eq!(target.world_hash().unwrap(), hash);
        assert_eq!(target.frame(), frame);
    }

    fn pooled_source(capacity: u32) -> crate::Engine {
        let mut source = crate::Engine::builder()
            .projectiles(crate::ProjectileConfig {
                capacity,
                ..crate::ProjectileConfig::default()
            })
            .build()
            .unwrap();
        source.load_inline_scene("format: 1\nseed: 1\n").unwrap();
        for _ in 0..4 {
            let desc = ludion_projectiles::ProjectileDesc::new([0.0; 3], [1.0, 0.0, 0.0]);
            crate::spawn_projectile(source.world_mut(), desc).unwrap();
        }
        source
    }

    #[test]
    fn a_dropped_projectile_pool_refuses_under_refuse() {
        let snapshot = crate::snapshot::capture(&pooled_source(16)).unwrap();
        let mut bare = crate::Engine::new();
        assert_refused_untouched(&mut bare, &snapshot, "no projectile pool");
    }

    #[test]
    fn a_pool_too_small_for_the_snapshot_refuses_under_refuse() {
        let snapshot = crate::snapshot::capture(&pooled_source(16)).unwrap();
        let mut small = crate::Engine::builder()
            .projectiles(crate::ProjectileConfig {
                capacity: 2,
                ..crate::ProjectileConfig::default()
            })
            .build()
            .unwrap();
        assert_refused_untouched(&mut small, &snapshot, "lose the projectiles");
    }

    #[test]
    fn solver_state_without_settings_refuses_under_refuse() {
        let mut source = crate::Engine::new();
        source
            .load_inline_scene("format: 1\nphysics:\n  space: free\nentities:\n  - name: floor\n    components:\n      Transform:\n        translation:\n          - 0.0\n          - -0.5\n          - 0.0\n      Collider:\n        shape:\n          box:\n            half_extents:\n              - 10.0\n              - 0.5\n              - 10.0\n        body: static\n")
            .unwrap();
        source.advance_live();
        let mut snapshot = crate::snapshot::capture(&source).unwrap();
        assert!(snapshot.get("physics").is_some());
        snapshot.as_object_mut().unwrap().remove("scene_physics");
        let mut target = crate::Engine::new();
        assert_refused_untouched(&mut target, &snapshot, "lose physics");
    }

    #[test]
    fn refusing_drift_leaves_the_engine_untouched() {
        use crate::snapshot::{DriftPolicy, capture, restore_into};

        let mut source = crate::Engine::builder()
            .components(|registry| {
                registry.register::<Plain>("Gear")?;
                Ok(())
            })
            .build()
            .unwrap();
        source
            .load_inline_scene(
                "format: 1\nentities:\n  - name: g\n    components:\n      Gear:\n        hp: 3\n",
            )
            .unwrap();
        let snapshot = capture(&source).unwrap();

        let mut target = crate::Engine::new();
        let hash = target.world_hash().unwrap();
        let frame = target.frame();
        let error = restore_into(&mut target, &snapshot, DriftPolicy::Refuse).unwrap_err();
        assert_eq!(error.code.as_str(), "L1401");
        assert!(error.message.contains("Gear"), "{}", error.message);
        assert_eq!(target.world_hash().unwrap(), hash);
        assert_eq!(target.frame(), frame);

        let report = restore_into(&mut target, &snapshot, DriftPolicy::Migrate).unwrap();
        assert_eq!(report.entries.len(), 1);
    }

    const RUN: &str = "format: 1\nname: hub\nseed: 5\n";

    fn save_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ludion-runsave-claim-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("save")).unwrap();
        dir
    }

    fn live(dir: &Path) -> crate::Engine {
        let mut engine = crate::Engine::builder()
            .run_save()
            .project_root(dir)
            .persist_profile()
            .build()
            .unwrap();
        engine.load_inline_scene(RUN).unwrap();
        engine
    }

    /// Suspends a run `ticks` frames in and returns the file's bytes.
    fn suspend(engine: &mut crate::Engine, dir: &Path, ticks: u64) -> Vec<u8> {
        for _ in 0..ticks {
            engine.advance_live();
        }
        engine
            .world_mut()
            .resource_mut::<RunSave>()
            .unwrap()
            .suspend();
        engine.advance_live();
        std::fs::read(dir.join(RUN_SAVE_PATH)).unwrap()
    }

    /// Two runs of one game: one suspended at `dir`, and a later one not yet written anywhere.
    fn two_runs(dir: &Path, name: &str) -> (Vec<u8>, Vec<u8>) {
        let first = suspend(&mut live(dir), dir, 1);
        let other = save_dir(&format!("{name}-other"));
        let second = suspend(&mut live(&other), &other, 6);
        assert_ne!(first, second);
        let _ = std::fs::remove_dir_all(&other);
        (first, second)
    }

    fn resume(engine: &mut crate::Engine) -> ResumeOutcome {
        engine
            .world_mut()
            .resource_mut::<RunSave>()
            .unwrap()
            .resume();
        engine.advance_live();
        last(engine)
    }

    fn last(engine: &crate::Engine) -> ResumeOutcome {
        let save = engine.world().resource::<RunSave>().unwrap();
        save.last_resume().cloned().expect("a resume was asked")
    }

    /// Resumes with `between` run after the read, and checks the refusal leaves the world alone.
    fn resume_refused_with(engine: &mut crate::Engine, dir: &Path, between: impl FnOnce()) {
        let path = dir.join(RUN_SAVE_PATH);
        let stamp = engine.build_stamp();
        let (hash, frame) = (engine.world_hash().unwrap(), engine.frame());
        engine.resume_run(&path, &stamp, frame, between);
        let ResumeOutcome::Refused { kind, reason } = last(engine) else {
            panic!("expected a refusal, got {:?}", last(engine));
        };
        assert_eq!(kind, RefusalKind::Other, "{reason}");
        assert!(
            reason.contains("changed while it was being resumed"),
            "{reason}"
        );
        assert_eq!(engine.run_save_error().unwrap().code.as_str(), "L1401");
        assert_eq!(engine.world_hash().unwrap(), hash);
        assert_eq!(engine.frame(), frame);
    }

    fn backups(dir: &Path) -> Vec<Vec<u8>> {
        std::fs::read_dir(dir.join("save"))
            .unwrap()
            .map(Result::unwrap)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".bak."))
            .map(|entry| std::fs::read(entry.path()).unwrap())
            .collect()
    }

    #[test]
    fn a_run_replaced_during_a_resume_is_left_for_the_next_one() {
        let dir = save_dir("replaced");
        let (_, second) = two_runs(&dir, "replaced");
        let path = dir.join(RUN_SAVE_PATH);
        let mut engine = live(&dir);

        resume_refused_with(&mut engine, &dir, || {
            std::fs::write(&path, &second).unwrap()
        });
        assert_eq!(std::fs::read(&path).unwrap(), second);
        assert!(!resuming_path(&path).exists());
        assert!(backups(&dir).is_empty());

        assert!(matches!(resume(&mut engine), ResumeOutcome::Resumed { .. }));
        assert_eq!(engine.frame().as_u64(), 7);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_run_replaced_during_a_resume_is_backed_up_before_a_suspend_or_discard() {
        for discard in [false, true] {
            let name = format!("replaced-then-{discard}");
            let dir = save_dir(&name);
            let (_, second) = two_runs(&dir, &name);
            let path = dir.join(RUN_SAVE_PATH);
            let mut engine = live(&dir);
            resume_refused_with(&mut engine, &dir, || {
                std::fs::write(&path, &second).unwrap()
            });

            let save = engine.world_mut().resource_mut::<RunSave>().unwrap();
            if discard {
                save.discard();
            } else {
                save.suspend();
            }
            engine.advance_live();
            assert!(
                engine.run_save_error().is_none(),
                "{:?}",
                engine.run_save_error()
            );
            assert_eq!(backups(&dir), [second]);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn putting_a_run_back_never_replaces_a_newer_file() {
        let dir = save_dir("put-back");
        let path = dir.join(RUN_SAVE_PATH);
        let parked = resuming_path(&path);
        std::fs::write(&parked, "second").unwrap();
        std::fs::write(&path, "third").unwrap();

        let changed = check_parked(
            &path,
            &parked,
            ludion_assets::content_hash(b"first"),
            &mut LockWait::default(),
        )
        .expect_err("not the run that was read");
        assert_eq!(changed.left.as_deref(), Some(parked.as_path()));
        assert!(
            changed.reason.contains(&parked.display().to_string()),
            "{}",
            changed.reason
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"third");
        assert_eq!(std::fs::read(&parked).unwrap(), b"second");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_parked_run_that_cannot_be_read_goes_back_and_resumes_later() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path, bits| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(bits)).unwrap();
        };
        let dir = save_dir("parked-locked");
        let first = suspend(&mut live(&dir), &dir, 1);
        let path = dir.join(RUN_SAVE_PATH);
        let mut probe = live(&dir);
        mode(&path, 0o000);
        let readable = std::fs::read(&path).is_ok();
        mode(&path, 0o600);
        if readable {
            return; // root reads it all the same
        }

        resume_refused_with(&mut probe, &dir, || mode(&path, 0o000));
        mode(&path, 0o600);
        assert_eq!(std::fs::read(&path).unwrap(), first);
        assert!(!resuming_path(&path).exists());
        assert!(matches!(resume(&mut probe), ResumeOutcome::Resumed { .. }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_restore_never_replaces_a_newer_file() {
        let dir = save_dir("restore-newer");
        let first = suspend(&mut live(&dir), &dir, 1);
        let path = dir.join(RUN_SAVE_PATH);
        let mut engine = live(&dir);
        let stamp = engine.build_stamp();
        let saved = read(&path, &stamp, DiskDrift::Refuse, &mut LockWait::default())
            .unwrap()
            .unwrap();
        let parked = consume(&path, &mut LockWait::default()).unwrap().unwrap();
        std::fs::write(&path, "newer").unwrap();

        engine.refuse_restored_run(
            &path,
            &parked,
            "it would not restore".into(),
            saved.info,
            None,
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"newer");
        assert_eq!(std::fs::read(&parked).unwrap(), first);
        assert!(backups(&dir).is_empty());
        let error = engine.run_save_error().unwrap();
        assert_eq!(error.code.as_str(), "L1401");
        assert!(
            error.message.contains(&parked.display().to_string()),
            "{}",
            error.message
        );

        engine
            .world_mut()
            .resource_mut::<RunSave>()
            .unwrap()
            .discard();
        engine.advance_live();
        assert_eq!(backups(&dir), [b"newer".to_vec()]);
        assert_eq!(std::fs::read(&parked).unwrap(), first);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A second window booting during the resume: it keeps the parked file as a backup.
    struct SecondBoot(PathBuf);

    impl crate::restore_observer::RestoreObserver for SecondBoot {
        fn begin(&mut self, phase: crate::restore_observer::RestorePhase) {
            if phase == crate::restore_observer::RestorePhase::Swap {
                backup_stale_resuming(&self.0).unwrap().unwrap();
            }
        }

        fn end(&mut self, _: crate::restore_observer::RestorePhase) {}
    }

    #[test]
    fn a_resume_whose_parked_file_was_taken_reports_nothing() {
        let dir = save_dir("parked-taken");
        let first = suspend(&mut live(&dir), &dir, 1);
        let path = dir.join(RUN_SAVE_PATH);
        let mut engine = live(&dir);
        engine.set_restore_observer(Some(Box::new(SecondBoot(path.clone()))));

        assert!(matches!(resume(&mut engine), ResumeOutcome::Resumed { .. }));
        assert!(engine.run_save_error().is_none());
        assert!(!path.exists() && !resuming_path(&path).exists());
        assert_eq!(backups(&dir), [first]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_restore_of_a_taken_file_does_not_say_where_it_went() {
        let dir = save_dir("restore-taken");
        let first = suspend(&mut live(&dir), &dir, 1);
        let path = dir.join(RUN_SAVE_PATH);
        let mut engine = live(&dir);
        let stamp = engine.build_stamp();
        let saved = read(&path, &stamp, DiskDrift::Refuse, &mut LockWait::default())
            .unwrap()
            .unwrap();
        let parked = consume(&path, &mut LockWait::default()).unwrap().unwrap();
        backup_stale_resuming(&path).unwrap().unwrap();

        engine.refuse_restored_run(
            &path,
            &parked,
            "it would not restore".into(),
            saved.info,
            None,
        );
        let error = engine.run_save_error().unwrap();
        assert_eq!(error.code.as_str(), "L1401");
        let said = format!("{} {}", error.message, error.help.clone().unwrap());
        assert!(said.contains("it would not restore"), "{said}");
        assert!(said.contains("is no longer there"), "{said}");
        assert!(!said.contains("left as"), "{said}");
        assert!(said.contains("suspend.json.resuming.bak."), "{said}");
        assert!(!path.exists() && !parked.exists());
        assert_eq!(backups(&dir), [first]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_resume_names_what_is_in_the_way_at_the_parked_name() {
        let dir = save_dir("parked-link-resume");
        let first = suspend(&mut live(&dir), &dir, 1);
        let path = dir.join(RUN_SAVE_PATH);
        let parked = resuming_path(&path);
        let mut engine = live(&dir);
        std::os::unix::fs::symlink(dir.join("nowhere"), &parked).unwrap();

        assert!(matches!(resume(&mut engine), ResumeOutcome::Refused { .. }));
        let help = engine.run_save_error().unwrap().help.clone().unwrap();
        assert!(
            help.contains(&format!("move `{}` away", parked.display())),
            "{help}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), first);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_nothing_at_the_parked_name_is_not_renamed_over() {
        let dir = save_dir("parked-link");
        let path = dir.join(RUN_SAVE_PATH);
        let parked = resuming_path(&path);
        std::fs::write(&path, "run").unwrap();
        std::os::unix::fs::symlink(dir.join("nowhere"), &parked).unwrap();

        let reason = consume(&path, &mut LockWait::default()).unwrap_err();
        assert!(reason.contains(&parked.display().to_string()), "{reason}");
        assert_eq!(std::fs::read(&path).unwrap(), b"run");
        assert_eq!(std::fs::read_link(&parked).unwrap(), dir.join("nowhere"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rename_held_for_a_moment_still_sets_the_run_aside() {
        let path = save_dir("held-rename").join("suspend.json");
        std::fs::write(&path, b"run").unwrap();
        let (mut wait, mut tried) = (LockWait::default(), 0);
        let rename = |from: &Path, to: &Path| {
            tried += 1;
            match tried {
                1 | 2 => Err(std::io::Error::other("held")),
                _ => std::fs::rename(from, to),
            }
        };
        let parked = consume_with(&path, &mut wait, rename, || {});
        assert_eq!(parked, Ok(Some(resuming_path(&path))));
        assert_eq!(wait.sleeps, 23);
    }

    #[test]
    fn a_rename_that_cannot_work_is_not_repeated() {
        let path = save_dir("blocked-rename").join("suspend.json");
        let held = |_: &Path, _: &Path| Err(std::io::Error::other("held"));
        let gone = |_: &Path, _: &Path| Err(std::io::ErrorKind::NotFound.into());
        let mut wait = LockWait::default();
        std::fs::write(&path, b"run").unwrap();
        assert_eq!(consume_with(&path, &mut wait, gone, || {}), Ok(None));
        std::fs::create_dir(resuming_path(&path)).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(consume_with(&path, &mut wait, held, || {}).is_err());
        assert_eq!(wait.sleeps, 25);
    }

    #[test]
    fn a_suspend_rename_that_fails_puts_the_file_back() {
        use crate::player_profile::rename_fails;
        let dir =
            std::env::temp_dir().join(format!("ludion-suspend-rename-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("save/suspend.json");
        let mut engine = crate::Engine::builder()
            .project_root(&dir)
            .run_save()
            .persist_profile()
            .build()
            .unwrap();
        engine
            .load_inline_scene("format: 1\nentities: []\n")
            .unwrap();
        let suspend = |engine: &mut crate::Engine| {
            engine
                .world_mut()
                .resource_mut::<RunSave>()
                .unwrap()
                .suspend();
            engine.advance_live();
        };
        suspend(&mut engine);
        std::fs::write(&path, b"synced in").unwrap();

        rename_fails::during(rename_fails::plainly, || suspend(&mut engine));

        assert_eq!(std::fs::read(&path).unwrap(), b"synced in");
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
        let pending = engine.world().resource::<RunSave>().unwrap().pending();
        assert!(pending.is_some(), "still offered");
        suspend(&mut engine);
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            2
        );
    }

    #[test]
    fn a_suspend_whose_put_back_fails_names_the_backup() {
        use crate::player_profile::rename_fails;
        let dir = std::env::temp_dir().join(format!("ludion-suspend-gone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("save/suspend.json");
        let mut engine = crate::Engine::builder()
            .project_root(&dir)
            .run_save()
            .persist_profile()
            .build()
            .unwrap();
        engine
            .load_inline_scene("format: 1\nentities: []\n")
            .unwrap();
        let suspend = |engine: &mut crate::Engine| {
            engine
                .world_mut()
                .resource_mut::<RunSave>()
                .unwrap()
                .suspend();
            engine.advance_live();
        };
        suspend(&mut engine);
        std::fs::write(&path, b"synced in").unwrap();

        rename_fails::during(rename_fails::after_the_backup_went, || suspend(&mut engine));

        assert!(!path.exists());
        let pending = engine.world().resource::<RunSave>().unwrap().pending();
        assert!(pending.is_none(), "nothing to resume");
        let error = engine.run_save_error().unwrap();
        assert_eq!(error.code.as_str(), "L1400");
        let help = error.help.clone().unwrap();
        assert!(help.contains("suspend.json.bak."), "{help}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
