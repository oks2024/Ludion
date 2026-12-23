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

use ludion_core::diagnostics::Diagnostic;
use ludion_core::time::FrameIndex;
use ludion_ecs::Registry;
use ludion_protocol::hash::WireHash;
use ludion_protocol::schema;
use serde::{Deserialize, Serialize};
use serde_json::value::{RawValue, to_raw_value};
use serde_json::{Value, json};

use crate::checkpoints::RefusalKind;
use crate::docs::DocKind;
use crate::player_profile::{
    BackupAt, BackupError, BackupMode, PlayerFile, backup_file, read_player_file,
};

/// The suspended run's path under the save root.
pub(crate) const RUN_SAVE_PATH: &str = "save/suspend.json";

/// The envelope's `format`; a file with a larger one is refused and left where it is.
const RUN_SAVE_FORMAT: u32 = 1;

/// What built the run that was saved: the engine version and a hash of the registered component and
/// data-doc schemas, engine built-ins included (prose stripped). A saved run is only offered back to the build that wrote it.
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
    use crate::sequences::{SequenceBinding, SequenceBound, SequencePlayer};

    registry.register::<DialogueLine>("DialogueLine")?;
    registry.register::<DialogueControl>("DialogueControl")?;
    registry.register::<crate::localization::LocaleState>("LocaleState")?;
    registry.register::<SequencePlayer>("SequencePlayer")?;
    registry.register::<SequenceBinding>("SequenceBinding")?;
    registry.register::<SequenceBound>("SequenceBound")?;
    crate::trail::register(registry)?;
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
        let schema = strip_defaults(schema::strip_prose(info.schema().clone()));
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
    schema::canonical_hash(&schema::strip_prose(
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
    pub(crate) pending: Option<SuspendInfo>,
    pub(crate) last_resume: Option<ResumeOutcome>,
    /// `Some` while the file at `suspend.json` is refused or unread and has no backup: the next
    /// write or discard backs it up first. Here because a scene load resets the session.
    pub(crate) unsaved_backup: Option<BackupMode>,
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
    pub(crate) suspend: bool,
    pub(crate) discard: bool,
    pub(crate) resume: bool,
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
    /// While a [`RunRecording`](crate::RunRecording) is open the resume is refused (`L1401`) with
    /// the save kept: `stop()` the recording first.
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

    /// `replayed`: the world a replay runs in sees no disk state, as under `--replay-verify`.
    pub(crate) fn mirror(state: &RunSaveState, replayed: bool) -> Self {
        RunSave {
            pending: state.pending.clone().filter(|_| !replayed),
            last_resume: state.last_resume.clone().filter(|_| !replayed),
            suspend: false,
            discard: false,
            resume: false,
        }
    }

    /// Updates the mirrored pending run in place.
    pub(crate) fn set_pending(&mut self, pending: Option<SuspendInfo>) {
        self.pending = pending;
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
    /// The hash of the bytes of `snapshot` as they are on disk; a file without it is not checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    body_hash: Option<WireHash>,
    snapshot: Box<RawValue>,
}

/// The one field read from an envelope that does not parse, to tell a newer format from damage.
#[derive(Deserialize)]
pub(crate) struct FormatProbe {
    pub(crate) format: u64,
}

/// The envelope text for a captured `snapshot` (trailing newline).
pub(crate) fn encode(info: &SuspendInfo, snapshot: Value) -> String {
    let snapshot = to_raw_value(&snapshot).expect("a JSON value always serializes");
    let file = RunSaveFile {
        format: RUN_SAVE_FORMAT,
        build: info.saved_at_build.clone(),
        frame: info.frame.as_u64(),
        scene: info.scene.clone(),
        body_hash: Some(WireHash::of_bytes(snapshot.get().as_bytes())),
        snapshot,
    };
    let mut text = serde_json::to_string(&file).expect("a JSON value always serializes");
    text.push('\n');
    text
}

/// Writes the envelope crash-durably and returns the hash of the bytes written; the error is the
/// `L1400` message.
pub(crate) fn write(path: &Path, info: &SuspendInfo, snapshot: Value) -> Result<u64, String> {
    let text = encode(info, snapshot);
    let hash = ludion_assets::content_hash(text.as_bytes());
    ludion_core::atomic::write_durable(path, text)
        .map(|()| hash)
        .map_err(|e| {
            format!(
                "the suspended run could not be written to `{}`: {e}",
                path.display()
            )
        })
}

/// Deletes the suspended run; a missing file is success, any other error is the `L1400` message.
pub(crate) fn remove_file(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!(
            "the suspended run `{}` could not be removed: {e}",
            path.display()
        )),
        _ => Ok(()),
    }
}

/// Where a resume parks `path` while it restores: a sibling `suspend.json.resuming`.
pub(crate) fn resuming_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".resuming");
    path.with_file_name(name)
}

/// Consumes the suspended run: renames `path` to its [`resuming_path`] so a failed delete later
/// cannot give a second resume. `Ok(None)` when there is no file; the `Err` is a refusal reason.
pub(crate) fn consume(path: &Path) -> Result<Option<PathBuf>, String> {
    let parked = resuming_path(path);
    match std::fs::rename(path, &parked) {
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
}

/// Why a suspended run is not offered or resumed.
#[derive(Debug)]
pub(crate) struct Refusal {
    /// `None` when the envelope did not parse.
    pub info: Option<SuspendInfo>,
    pub kind: RefusalKind,
    /// Player-readable.
    pub reason: String,
    /// The bytes may be a good run (a newer format, or a read that gave none), so a resume leaves
    /// the file where it is.
    pub keep_in_place: bool,
}

/// Reads the suspended run at `path`, for a boot or a resume. `Ok(None)` when there is no file.
/// Nothing on disk is moved or changed.
pub(crate) fn read(path: &Path, current: &BuildStamp) -> Result<Option<SavedRun>, Box<Refusal>> {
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
    let text = match read_player_file(path) {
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
    let info = SuspendInfo {
        frame: FrameIndex::new(file.frame),
        scene: file.scene,
        saved_at_build: file.build,
        refusal: None,
    };
    let checked = if file.format > RUN_SAVE_FORMAT {
        Err(newer())
    } else if let Some(reason) = stamp_mismatch(&info.saved_at_build, current) {
        Err(refusal(RefusalKind::OtherBuild, reason, false))
    } else if file
        .body_hash
        .is_some_and(|hash| hash != WireHash::of_bytes(file.snapshot.get().as_bytes()))
    {
        Err(refusal(
            RefusalKind::Unreadable,
            "the suspended run file is damaged: its contents do not match its checksum".to_string(),
            false,
        ))
    } else {
        parse_snapshot(&file.snapshot).map_err(|e| unreadable(&e, false))
    };
    match checked {
        Ok((frame, snapshot)) => Ok(Some(SavedRun {
            info,
            frame,
            snapshot,
            hash: ludion_assets::content_hash(text.as_bytes()),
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
    }
    Ok((FrameIndex::new(frame), snapshot))
}

#[cfg(test)]
mod tests {
    use super::*;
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
        assert_eq!(consume(&path), Ok(None));
        std::fs::write(&path, "x").unwrap();
        let parked = consume(&path).unwrap().unwrap();
        assert!(!path.exists());
        assert_eq!(parked, dir.join("suspend.json.resuming"));
        assert_eq!(std::fs::read_to_string(&parked).unwrap(), "x");
        assert_eq!(consume(&path), Ok(None));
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
        let refused = |current: &BuildStamp| *read(&path, current).unwrap_err();
        assert!(matches!(read(&path, &here), Ok(None)));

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
        std::fs::write(&path, encode(&info, snapshot.clone())).unwrap();
        let saved = read(&path, &here).unwrap().unwrap();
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

        std::fs::write(&path, encode(&info, json!({ "rng": 3 }))).unwrap();
        let reason = refused(&here).reason;
        assert!(reason.contains("no frame"), "{reason}");

        let newer = encode(&info, snapshot).replacen("\"format\":1", "\"format\":2", 1);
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
        assert_eq!(
            split.engine.len() + split.game.len(),
            registry.iter().count()
        );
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
}
