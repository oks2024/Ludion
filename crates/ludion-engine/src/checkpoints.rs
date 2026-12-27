//! In-memory checkpoints: a game system captures the whole world into a named slot and later
//! restores it, both at the frame boundary.
//!
//! A slot is the engine's state plus a little metadata: in memory a [`StructuredSnapshot`] (a typed
//! document and one cloned column per component, with no JSON), on disk the
//! [`engine.snapshot`](crate::Engine) document in a JSON envelope. A restore is a
//! sim event inside the session: the world rolls back to the slot, while the sim frame, held input,
//! the live profile, `carry_resource` resources and an open [`RunRecording`](crate::RunRecording)
//! continue, and the [`GameClock`](ludion_core::time::GameClock) is rebased so every `started` stamp
//! in the slot stays valid. Requests come from hashed state, so a replay regenerates the slots and
//! needs no record kind of its own (`Plan/checkpoints.md`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ludion_core::codes::code;
use ludion_core::collections::StableSet;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::time::{FrameIndex, GameClock};
use ludion_protocol::event::{Event, SceneChangeKind, SceneChangedData};
use ludion_protocol::hash::WireHash;
use ludion_protocol::restore::RestoreEntry;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::{RawValue, to_raw_value};
use xxhash_rust::xxh3::Xxh3;

use crate::engine::{Engine, PreparedWorld, Rebuild, RestoredWorld};
use crate::perf_live::{CheckpointKey, CheckpointSample, Span};
use crate::player_profile::{
    BackupError, BackupMode, CommitFailed, LockWait, PlayerFile, Seen, backup_at_load,
    commit_or_put_back, is_absent, mark_if_absent, mark_if_unread, read_player_file,
    remove_after_backup,
};
use crate::restore_observer::RestorePhase;
use crate::run_save::{BuildStamp, FormatProbe, accept_build, head_hash};
use crate::snapshot::{DriftPolicy, StructuredSnapshot};

/// The disk slot's path under the save root.
pub(crate) const CHECKPOINT_PATH: &str = "save/checkpoint.json";

/// The directory of the named checkpoint files under the save root.
const CHECKPOINT_DIR: &str = "save/checkpoints";

/// The envelope's `format`; a file with a larger one is refused on a load and reads as no disk slot.
const CHECKPOINT_FORMAT: u32 = 1;

/// The name a refusal reports when the disk slot's own name is unknown. Not a valid slot name.
const DISK_REFUSAL_NAME: &str = "<disk>";

/// The most slots a [`CheckpointConfig`] may ask for.
const MAX_SLOTS_LIMIT: u32 = 64;

/// The longest checkpoint name.
const MAX_NAME_LEN: usize = 64;

/// The most UTF-8 bytes a named file's summary may hold: the boot scan keeps every one in memory.
const MAX_SUMMARY_BYTES: usize = 256;

/// Where a [`KeptMigration`] was filled.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum KeptPlace {
    /// What the scene of this name left behind.
    Scene(String),
    /// A checkpoint held inside a suspended run.
    Checkpoint {
        /// The checkpoint's name.
        name: String,
        /// The scene, for a record the checkpoint keeps for one; `None` for an entity it holds.
        scene: Option<String>,
    },
}

/// A component a disk load filled with defaults where there is no live entity to name. A live
/// entity's is a [`RestoreEntry`] in `last_migration()`; this is `last_kept_migration()`, on
/// [`Checkpoints`] and [`RunSave`](crate::RunSave).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct KeptMigration {
    /// Where it is kept.
    pub place: KeptPlace,
    /// The `Name` of the entity or record, if it has one.
    pub name: Option<String>,
    /// The component's registry name.
    pub component: String,
    /// The fields filled from their defaults.
    pub filled: Vec<String>,
}

/// What one disk load migrated: the live world's entries, then what is kept outside it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Migration {
    pub(crate) entries: Vec<RestoreEntry>,
    pub(crate) kept: Vec<KeptMigration>,
}

/// What [`EngineBuilder::checkpoints`](crate::EngineBuilder::checkpoints) configures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheckpointConfig {
    /// How many named slots are held at once, 1 to 64. A capture of a new name past it is refused
    /// (`L4201`); the oldest slot is never evicted silently.
    pub max_slots: u32,
}

/// What [`load_disk`](Checkpoints::load_disk), [`load_file`](Checkpoints::load_file) and
/// [`RunSave::resume`](crate::RunSave::resume) do with a file whose game schema or projectile
/// config differs from this build's. An engine version or format difference is refused either way.
/// The boot reads apply the same switch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiskDrift {
    /// Refuse the file as [`RefusalKind::OtherBuild`], even when nothing in it would be lost. A
    /// checkpoint file is backed up; a suspended run keeps its name until the next write.
    Refuse,
    /// The default: load it through the snapshot migration: added fields fill from their serde
    /// defaults and [`last_migration`](Checkpoints::last_migration) reports them. A component must
    /// restore value for value apart from those fields. A file that would lose anything (a
    /// component or field gone or unreadable, in a live entity or in what another scene left
    /// behind, a list entry, enum value or number that would change, a projectile pool gone or too
    /// small) is refused as [`RefusalKind::OtherBuild`], which only the load can find out. It keeps
    /// its name and stays on offer, and the next write to it backs it up. The checkpoints a
    /// suspended run holds are converted with it, and one that would lose something refuses the
    /// whole run.
    #[default]
    Migrate,
}

impl Default for CheckpointConfig {
    fn default() -> Self {
        CheckpointConfig { max_slots: 4 }
    }
}

impl CheckpointConfig {
    /// # Errors
    /// `L1560` when `max_slots` is 0 or above 64.
    pub(crate) fn validate(&self) -> Result<(), Diagnostic> {
        if self.max_slots == 0 || self.max_slots > MAX_SLOTS_LIMIT {
            return Err(Diagnostic::new(
                code::CHECKPOINT_CONFIG_INVALID,
                format!(
                    "checkpoints: `max_slots` is {}, outside 1..={MAX_SLOTS_LIMIT}",
                    self.max_slots
                ),
            )
            .with_help("use a slot count from 1 to 64; the default is 4"));
        }
        Ok(())
    }
}

/// What a game can read about one held slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckpointInfo {
    /// The slot's name.
    pub name: String,
    /// The sim frame the slot was captured at.
    pub frame: FrameIndex,
    /// The same frame in gameplay time (the slot's [`GameClock`] applied).
    pub game_frame: FrameIndex,
    /// The captured scene's `name:`, when it has one.
    pub scene: Option<String>,
}

/// What a game can read about one named checkpoint file.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckpointFileInfo {
    /// The file's name, without directory or `.json`.
    pub name: String,
    /// Why the file is refused, or `None` when it passed the boot read; a load can still refuse.
    pub refusal: Option<RefusalKind>,
    /// What the file says about itself; `None` when its envelope did not parse.
    pub header: Option<CheckpointFileHeader>,
}

/// The descriptive part of a named checkpoint file.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckpointFileHeader {
    /// The sim frame the world was captured at.
    pub frame: FrameIndex,
    /// The same frame in gameplay time.
    pub game_frame: FrameIndex,
    /// The captured scene's `name:`, when it has one.
    pub scene: Option<String>,
    /// The held slot the file was written from, `None` for a write of the live world.
    pub slot: Option<String>,
    /// The game's own text, as passed to the write.
    pub summary: String,
    /// The build that wrote the file, without the per-component hashes (`components` is `None`):
    /// the header is held for every listed file.
    pub build: BuildStamp,
}

/// Why a restore was refused.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalKind {
    /// The save was made by another build, or by a newer format.
    OtherBuild,
    /// The save is missing, garbled or unreadable.
    Unreadable,
    /// This host keeps no saves.
    NoHost,
    /// A replay recording is open.
    Recording,
    /// Files the saved world needs are not there or do not read; the save is kept.
    MissingFiles,
    /// Any other refusal, such as an unknown slot or full slots.
    #[default]
    Other,
}

/// What the last [`Checkpoints::restore`] did.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RestoreOutcome {
    /// The world became the slot's.
    Restored {
        /// The slot restored.
        name: String,
        /// The sim frame the slot was captured at (the live frame did not move back).
        frame: FrameIndex,
    },
    /// The restore was refused and the world is untouched; `reason` is readable.
    Refused {
        /// The slot asked for.
        name: String,
        /// What kind of refusal, for a game's own words; `reason` is prose for diagnostics.
        kind: RefusalKind,
        /// Why nothing was restored.
        reason: String,
    },
}

/// What a slot holds. Either body is shared, so a restore does not copy it.
#[derive(Clone, Debug)]
pub(crate) enum SlotBody {
    /// A capture in this session: typed and column-copied, rendered as a document only to persist.
    Structured(Arc<StructuredSnapshot>),
    /// A slot read from the disk file: the snapshot document as written.
    Document(Arc<Value>),
}

/// One held slot.
#[derive(Clone, Debug)]
pub(crate) struct Slot {
    pub(crate) info: CheckpointInfo,
    pub(crate) body: SlotBody,
    pub(crate) clock: GameClock,
    pub(crate) scene_path: Option<String>,
    pub(crate) authored_names: StableSet<String>,
    /// The engine's `scene_from_save` when the slot was made. In memory only.
    pub(crate) from_save: bool,
    /// [`Engine::base_unedited_mark`] when the slot was captured. In memory only.
    pub(crate) base_unedited: Option<String>,
    /// The key of the scene file the world came from when the slot was captured: that of its
    /// `base:` record, else a plain scene's. In memory only.
    pub(crate) base_scene: Option<String>,
}

/// How filing a disk file's slot went.
enum Filed {
    Restored(Migration),
    /// Every slot is held; already reported, the file is kept.
    Full,
    /// The restore refused, with its reason. `loses` says the file is sound and this build would
    /// drop something it holds.
    Failed {
        reason: String,
        loses: bool,
    },
    /// A load from disk failed on content that does not read: the file is sound and kept.
    Unusable(String),
}

/// What a world rebuild does to the checkpoint store.
pub(crate) enum StoreRow {
    /// A scene load starts a fresh session with no slots.
    Clear,
    /// An `engine.restore` installs the snapshot's store; a snapshot without one has none.
    Replace(Option<RestoredStore>),
    /// A scene switch and a checkpoint restore stay in the session.
    Keep,
}

/// The engine's persistent checkpoint state: it outlives every world rebuild, and the
/// [`Checkpoints`] resource is a mirror of it reinstalled after each one.
pub(crate) struct CheckpointState {
    pub(crate) config: CheckpointConfig,
    pub(crate) slots: BTreeMap<String, Slot>,
    pub(crate) last_restore: Option<RestoreOutcome>,
    /// The restore requested this boundary, between the two drains.
    pub(crate) pending_restore: Option<RestoreRequest>,
    /// The disk slot read at a persisting boot or last written.
    pub(crate) disk: Option<CheckpointInfo>,
    /// The last disk write or load failure.
    pub(crate) disk_error: Option<Diagnostic>,
    /// The kind of the `L4209` in `disk_error`.
    pub(crate) disk_refusal: Option<RefusalKind>,
    /// `Some` while what is at the disk slot's path has not been read: a write or a discard backs
    /// it up first. A named file's row says the same through its `refusal`, or by its absence.
    disk_backup: Option<BackupMode>,
    /// What was read or written at each disk file.
    seen: BTreeMap<PathBuf, Seen>,
    /// What the last disk load migrated.
    last_migration: Migration,
    /// What a disk load does with another build's file.
    disk_drift: DiskDrift,
    /// The named files read at a persisting boot or since, by name.
    files: BTreeMap<String, CheckpointFileInfo>,
    /// The named files that another build wrote, or whose load a recording refused, with no load
    /// or write since: the next write backs them up. The disk slot's mark is `disk_backup`.
    unproven: BTreeSet<String>,
    /// The disk files read at boot, until a load or a write: the first write over one checks that
    /// it could still load, and marks it if not.
    unchecked: BTreeSet<PathBuf>,
    pub(crate) stamp: BuildStamp,
    /// Timed boundary captures and in-memory restores while an offline profiler is armed; `None`
    /// is disarmed, one `Option` test per operation. Host state, never hashed or snapshotted. Disk
    /// loads, persists and discards are not timed.
    pub(crate) timing: Option<Vec<CheckpointSample>>,
    /// The solver buffer of the last replaced structured slot, so a recapture allocates nothing.
    physics_spare: Vec<u8>,
}

/// What a restore request asks for; the last one in a frame wins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RestoreRequest {
    /// [`Checkpoints::restore`].
    Slot(String),
    /// [`Checkpoints::load_disk`].
    Disk,
    /// [`Checkpoints::load_file`].
    File(String),
}

/// One requested write of a named file.
pub(crate) struct FileWrite {
    file: String,
    /// The held slot to write, `None` for the live world.
    slot: Option<String>,
    summary: String,
}

/// The help when a disk file's backup failed; `blocked` is what stands in its way.
fn left_in_place(blocked: &Path) -> String {
    format!(
        "the file was left in place; move `{}` away, then the next write to it retries the backup \
         and writes nothing until that succeeds; check the save location is writable",
        blocked.display()
    )
}

/// Which disk file an operation is about: the Continue slot or a named file.
enum DiskTarget {
    Continue,
    File(String),
}

impl DiskTarget {
    fn path(&self, save_root: &Path) -> PathBuf {
        match self {
            DiskTarget::Continue => save_root.join(CHECKPOINT_PATH),
            DiskTarget::File(name) => save_root.join(CHECKPOINT_DIR).join(format!("{name}.json")),
        }
    }

    /// The file's name in a message.
    fn label(&self) -> String {
        match self {
            DiskTarget::Continue => "the disk checkpoint".to_string(),
            DiskTarget::File(name) => format!("the checkpoint file `{name}`"),
        }
    }
}

/// The capture/restore/discard handle a game system holds, installed by
/// [`EngineBuilder::checkpoints`](crate::EngineBuilder::checkpoints).
///
/// Requests are drained at the frame boundary, never mid-tick, so no system observes a half-restored
/// world. Within one boundary: every `discard` runs first, then every `capture` in call order, then
/// the last `restore` called. A capture and a restore of one name in one frame restore what was
/// just captured. A restore wins over a scene switch requested the same frame (`L4205`). The disk
/// slot rides the same boundary: `discard_disk` runs before `persist`, and `persist` after the
/// captures, so it writes this frame's capture. `load_disk` is a restore request and shares the
/// last-wins rule. Named files (`save/checkpoints/<name>.json`, one whole world each) follow the
/// same boundary: every `discard_file` runs after `discard_disk`, and every `persist_file` and
/// `persist_slot_file` after `persist`, in call order; `load_file` is a restore request too. A live
/// write therefore writes the world before a same-frame restore. While a slot is held the
/// `WorldHash` folds in the store's slot metadata (names, frames, scene, clock; never the bodies),
/// an empty store adds nothing.
///
/// # Example
/// ```
/// use ludion_engine::{CheckpointConfig, Checkpoints, Engine};
///
/// let engine = Engine::builder()
///     .checkpoints(CheckpointConfig::default())
///     .build()
///     .unwrap();
///
/// let checkpoints = engine.world().resource::<Checkpoints>().unwrap();
/// assert!(checkpoints.slots().is_empty());
/// assert!(checkpoints.last_restore().is_none());
/// // Named files are read at a persisting boot; this host keeps none.
/// assert!(checkpoints.files().is_empty());
/// ```
pub struct Checkpoints {
    slots: Vec<CheckpointInfo>,
    last_restore: Option<RestoreOutcome>,
    pub(crate) captures: Vec<String>,
    pub(crate) discards: Vec<String>,
    pub(crate) restore: Option<RestoreRequest>,
    /// `restore` was kept from a tick that ended in `L4007`.
    pub(crate) restore_kept: bool,
    disk: Option<CheckpointInfo>,
    disk_error: Option<Diagnostic>,
    disk_refusal: Option<RefusalKind>,
    pub(crate) persist: Option<String>,
    pub(crate) discard_disk: bool,
    pub(crate) file_writes: Vec<FileWrite>,
    pub(crate) file_discards: Vec<String>,
    files: Vec<CheckpointFileInfo>,
    last_migration: Migration,
    /// The `WorldHash` term of the held slots' metadata, `None` for an empty store.
    pub(crate) digest: Option<u64>,
}

impl Checkpoints {
    /// Requests that the world be captured into slot `name` at the frame boundary, replacing the
    /// slot's previous capture. A name that is empty, over 64 characters or outside
    /// `[A-Za-z0-9_.-]` is refused (`L4202`); a new name past `max_slots` is refused (`L4201`).
    pub fn capture(&mut self, name: impl Into<String>) {
        self.captures.push(name.into());
    }

    /// Requests that the world become slot `name`'s at the frame boundary. The slot is kept, so the
    /// same checkpoint restores any number of times. An unknown name is refused (`L4200`) and
    /// [`last_restore`](Checkpoints::last_restore) reports it. The sim frame, held input, the live
    /// profile, `carry_resource` resources and an open recording continue; the RNG, the scene and
    /// its residue rewind. A later call in the same frame replaces this one.
    pub fn restore(&mut self, name: impl Into<String>) {
        self.restore = Some(RestoreRequest::Slot(name.into()));
    }

    /// Requests that held slot `name` be written to `save/checkpoint.json` at the frame boundary,
    /// after this frame's captures; the last call in a frame wins. An unknown name is refused
    /// (`L4200`) and nothing is written. A persisting host writes the file crash-durably (a failure
    /// is `L4208`, the previous file stays or is in its backup); any other host only updates [`disk`](Checkpoints::disk).
    /// Persisting is output, so it is safe under a recording.
    pub fn persist(&mut self, name: impl Into<String>) {
        self.persist = Some(name.into());
    }

    /// Requests that the disk slot be deleted at the frame boundary, before any
    /// [`persist`](Checkpoints::persist). No file is success.
    pub fn discard_disk(&mut self) {
        self.discard_disk = true;
    }

    /// Requests a Continue: the world becomes the disk slot's at the frame boundary, as
    /// [`restore`](Checkpoints::restore) does, and the file is kept. The slot also lands in the
    /// store, so a later `restore(name)` works. The frame never moves back: a slot ahead of the live
    /// frame advances it. [`last_restore`](Checkpoints::last_restore) reports it. A refusal leaves
    /// the world untouched: a host that keeps no saves, a missing file, a store full of other
    /// names (`L4201`), and while a recording is open (`L4209`, the file kept). A garbled file, one
    /// from another build, or one that no longer restores cleanly is `L4209` too, and the file is
    /// renamed to `checkpoint.json.bak.<hash>`, or left in place until a later write can back it
    /// up. A file of a newer format is `L4209` and keeps its name; the next
    /// [`persist`](Checkpoints::persist) or [`discard_disk`](Checkpoints::discard_disk) moves it to
    /// that backup first. The last `restore`/`load_disk`/`load_file` in a frame wins.
    pub fn load_disk(&mut self) {
        self.restore = Some(RestoreRequest::Disk);
    }

    /// The disk slot read at a persisting boot or last written, or `None`: no file, a refused one,
    /// and always in a replay or playback.
    ///
    /// This is disk input a replay never sees, the [`RunSave::pending`](crate::RunSave::pending)
    /// rule: read it on the title screen, before a recording starts.
    pub fn disk(&self) -> Option<&CheckpointInfo> {
        self.disk.as_ref()
    }

    /// The last write or load failure of any disk file, the disk slot or a named one (`L4208`,
    /// `L4209`), until a request succeeds. A named file refused at boot is not one: see
    /// [`files`](Checkpoints::files).
    pub fn disk_error(&self) -> Option<&Diagnostic> {
        self.disk_error.as_ref()
    }

    /// The kind of the `L4209` that [`disk_error`](Checkpoints::disk_error) holds, for any disk
    /// file; `None` with no error or a write failure (`L4208`).
    pub fn disk_refusal(&self) -> Option<RefusalKind> {
        self.disk_refusal
    }

    /// Requests that the **live world** be written to `save/checkpoints/<file>.json` at the frame
    /// boundary, with the game's own `summary` text. No held slot is involved and `max_slots` does
    /// not apply. Refused with `L4202`: an invalid `file` name (the slot-name rule, and no Windows
    /// device name such as `nul` or `com1`), one that differs only by case from a listed file, and
    /// a `summary` over 256 bytes. A persisting host writes crash-durably (a failure is `L4208`,
    /// the previous file stays) and backs up a refused file of that name first; any other host only
    /// updates [`files`](Checkpoints::files). Writing is output, so it is safe under a recording.
    pub fn persist_file(&mut self, file: impl Into<String>, summary: impl Into<String>) {
        self.file_writes.push(FileWrite {
            file: file.into(),
            slot: None,
            summary: summary.into(),
        });
    }

    /// Requests that held slot `slot` be written to `save/checkpoints/<file>.json`, after this
    /// frame's captures. An unknown slot is refused (`L4200`); otherwise the rules of
    /// [`persist_file`](Checkpoints::persist_file).
    pub fn persist_slot_file(
        &mut self,
        file: impl Into<String>,
        slot: impl Into<String>,
        summary: impl Into<String>,
    ) {
        self.file_writes.push(FileWrite {
            file: file.into(),
            slot: Some(slot.into()),
            summary: summary.into(),
        });
    }

    /// Requests that the world become the named file's at the frame boundary; the file is kept and
    /// the frame never moves back. A file written from a held slot also lands in the store under
    /// that slot's name (`L4201` when full); a file of the live world leaves the store alone.
    /// Refusals follow [`load_disk`](Checkpoints::load_disk), with a backup named
    /// `<file>.json.bak.<hash>`, and [`last_restore`](Checkpoints::last_restore) names the file.
    /// A file of a newer format stays listed under its name; the next write to it backs it up.
    /// The last `restore`/`load_disk`/`load_file` in a frame wins.
    pub fn load_file(&mut self, file: impl Into<String>) {
        self.restore = Some(RestoreRequest::File(file.into()));
    }

    /// Requests that the named file be deleted at the frame boundary, before any write. An unknown
    /// name is not an error. A file there that [`files`](Checkpoints::files) does not list is
    /// backed up first, and a failed backup stops the discard (`L4208`).
    pub fn discard_file(&mut self, file: impl Into<String>) {
        self.file_discards.push(file.into());
    }

    /// Every named file read at a persisting boot or written since, sorted by name, refused ones
    /// included. Empty in a replay or playback.
    ///
    /// Like [`disk`](Checkpoints::disk) this is disk input a replay never sees: read it in a menu,
    /// not in the simulation of a recorded run.
    pub fn files(&self) -> &[CheckpointFileInfo] {
        &self.files
    }

    /// The named file `name`'s row, if listed.
    pub fn file(&self, name: &str) -> Option<&CheckpointFileInfo> {
        self.files.iter().find(|info| info.name == name)
    }

    /// What the last successful disk load migrated over under [`DiskDrift::Migrate`]: empty for a
    /// file of this build, after an in-memory restore, and in a replay or playback.
    pub fn last_migration(&self) -> &[RestoreEntry] {
        &self.last_migration.entries
    }

    /// What the same load filled outside the live world: in what other scenes left behind. Set and
    /// emptied with [`last_migration`](Checkpoints::last_migration).
    pub fn last_kept_migration(&self) -> &[KeptMigration] {
        &self.last_migration.kept
    }

    /// Requests that slot `name` be dropped at the frame boundary, before any capture. An unknown
    /// name is ignored.
    pub fn discard(&mut self, name: impl Into<String>) {
        self.discards.push(name.into());
    }

    /// Marks a queued restore as kept from a tick that ended in `L4007`.
    pub(crate) fn keep_restore(&mut self) {
        self.restore_kept = self.restore.is_some();
    }

    /// Takes every request that writes or deletes and names each in `dropped`. The restore stays,
    /// and is named in the return when one of the taken requests would have changed what it reads.
    pub(crate) fn take_writes(&mut self, dropped: &mut Vec<String>) -> Option<String> {
        let discards = std::mem::take(&mut self.discards);
        let captures = std::mem::take(&mut self.captures);
        let persist = self.persist.take();
        let discard_disk = std::mem::take(&mut self.discard_disk);
        let file_discards = std::mem::take(&mut self.file_discards);
        let file_writes = std::mem::take(&mut self.file_writes);
        let stale = match &self.restore {
            Some(RestoreRequest::Slot(name)) => (captures.contains(name)
                || discards.contains(name))
            .then(|| format!("slot `{name}`")),
            Some(RestoreRequest::Disk) => {
                (persist.is_some() || discard_disk).then(|| "the disk slot".to_string())
            }
            Some(RestoreRequest::File(file)) => (file_discards.contains(file)
                || file_writes.iter().any(|write| write.file == *file))
            .then(|| format!("checkpoint file `{file}`")),
            None => None,
        };
        let stale = stale.map(|read| match self.restore_kept {
            true => format!("the pending restore of {read}"),
            false => format!("the restore of {read} asked on the same tick"),
        });
        dropped.extend(
            discards
                .iter()
                .map(|name| format!("discard of slot `{name}`")),
        );
        dropped.extend(
            captures
                .iter()
                .map(|name| format!("capture of slot `{name}`")),
        );
        if discard_disk {
            dropped.push("deletion of the disk slot".to_string());
        }
        dropped.extend(
            file_discards
                .iter()
                .map(|file| format!("deletion of checkpoint file `{file}`")),
        );
        dropped.extend(persist.map(|name| format!("write of the disk slot from `{name}`")));
        dropped.extend(
            file_writes
                .iter()
                .map(|write| format!("write of checkpoint file `{}`", write.file)),
        );
        stale
    }

    /// The held slots, sorted by name.
    pub fn slots(&self) -> &[CheckpointInfo] {
        &self.slots
    }

    /// The slot named `name`, if held.
    pub fn slot(&self, name: &str) -> Option<&CheckpointInfo> {
        self.slots.iter().find(|info| info.name == name)
    }

    /// The outcome of the last restore request, or `None` before the first one (and after a scene
    /// load or an `engine.restore`, which start a fresh session).
    pub fn last_restore(&self) -> Option<&RestoreOutcome> {
        self.last_restore.as_ref()
    }

    /// `replayed`: the world a replay runs in sees no disk state. `off_disk`: a replay or playback,
    /// which sees no named files and no migration report.
    pub(crate) fn mirror(state: &CheckpointState, replayed: bool, off_disk: bool) -> Self {
        Checkpoints {
            slots: state.slots.values().map(|slot| slot.info.clone()).collect(),
            last_restore: state.last_restore.clone(),
            captures: Vec::new(),
            discards: Vec::new(),
            restore: None,
            restore_kept: false,
            disk: state.disk.clone().filter(|_| !replayed),
            disk_error: state.disk_error.clone().filter(|_| !replayed),
            disk_refusal: state.disk_refusal.filter(|_| !replayed),
            persist: None,
            discard_disk: false,
            file_writes: Vec::new(),
            file_discards: Vec::new(),
            files: if replayed || off_disk {
                Vec::new()
            } else {
                state.files.values().cloned().collect()
            },
            last_migration: if replayed || off_disk {
                Migration::default()
            } else {
                state.last_migration.clone()
            },
            digest: slots_digest(&state.slots),
        }
    }
}

/// The store's `WorldHash` term: XXH3 over each slot's metadata in name order, `None` when empty.
/// The body is left out on purpose: it is a function of hashed state at the capture frame, it must
/// hash the same as a structured slot and as the document a keyframe restore turns it into, and
/// hashing a whole world would break the capture budget.
fn slots_digest(slots: &BTreeMap<String, Slot>) -> Option<u64> {
    if slots.is_empty() {
        return None;
    }
    let mut hasher = Xxh3::new();
    hasher.update(&(slots.len() as u64).to_le_bytes());
    for slot in slots.values() {
        hasher.update(b"S");
        update_str(&mut hasher, &slot.info.name);
        hasher.update(&slot.info.frame.as_u64().to_le_bytes());
        hasher.update(&slot.info.game_frame.as_u64().to_le_bytes());
        update_opt_str(&mut hasher, slot.info.scene.as_deref());
        update_opt_str(&mut hasher, slot.scene_path.as_deref());
        hasher.update(&(slot.authored_names.len() as u64).to_le_bytes());
        for name in slot.authored_names.iter() {
            update_str(&mut hasher, name);
        }
        let clock = &slot.clock;
        hasher.update(&clock.held().to_le_bytes());
        hasher.update(&[u8::from(clock.is_holding())]);
        hasher.update(&clock.slowed_q16().to_le_bytes());
        hasher.update(&clock.pending_q16().map_or([0; 5], |q| {
            let b = q.to_le_bytes();
            [1, b[0], b[1], b[2], b[3]]
        }));
        hasher.update(&clock.step_q16().to_le_bytes());
    }
    Some(hasher.digest())
}

fn update_str(hasher: &mut Xxh3, text: &str) {
    hasher.update(&(text.len() as u64).to_le_bytes());
    hasher.update(text.as_bytes());
}

fn update_opt_str(hasher: &mut Xxh3, text: Option<&str>) {
    match text {
        Some(text) => {
            hasher.update(&[1]);
            update_str(hasher, text);
        }
        None => {
            hasher.update(&[0]);
        }
    }
}

/// The on-disk envelope; `slot` is the untouched capture document.
#[derive(Serialize, Deserialize)]
struct Envelope<S> {
    format: u32,
    build: BuildStamp,
    name: String,
    frame: u64,
    game_frame: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scene: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scene_path: Option<String>,
    authored_names: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    summary: String,
    /// The live world, not a held slot: loading it files nothing in the store.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    live: bool,
    /// The hash of the bytes of `slot` as they are on disk; a file without it is not checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    body_hash: Option<WireHash>,
    /// The hash of the other fields a load uses; a file without it is not checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    head_hash: Option<WireHash>,
    /// The drawn files already absent at the write, which a load does not ask for; `None` when
    /// the file does not say. Outside `head_hash`.
    #[serde(default, deserialize_with = "crate::save_files::lenient_list")]
    missing_files: Option<Vec<String>>,
    slot: S,
}

impl<S> Envelope<S> {
    /// `game_frame` and `summary` are left out: a load uses neither. The list and its order are
    /// frozen for a `format`: changing either needs a new one.
    fn hash_of_head(&self) -> WireHash {
        let frame = self.frame.to_string();
        let count = self.authored_names.len().to_string();
        let live = self.live.to_string();
        let fields = [
            ("name", Some(self.name.as_str())),
            ("frame", Some(frame.as_str())),
            ("scene", self.scene.as_deref()),
            ("scene_path", self.scene_path.as_deref()),
            ("live", Some(live.as_str())),
            ("authored_names", Some(count.as_str())),
        ];
        let names = self.authored_names.iter();
        head_hash(
            fields
                .into_iter()
                .chain(names.map(|name| ("authored_name", Some(name.as_str())))),
        )
    }
}

/// The envelope text for `slot`, whose snapshot document is `doc` (trailing newline).
fn encode(
    slot: &Slot,
    doc: &Value,
    build: &BuildStamp,
    summary: &str,
    live: bool,
    missing_files: Vec<String>,
) -> String {
    let doc = to_raw_value(doc).expect("a JSON value always serializes");
    let mut file = Envelope {
        format: CHECKPOINT_FORMAT,
        build: build.clone(),
        name: slot.info.name.clone(),
        frame: slot.info.frame.as_u64(),
        game_frame: slot.info.game_frame.as_u64(),
        scene: slot.info.scene.clone(),
        scene_path: slot.scene_path.clone(),
        authored_names: slot.authored_names.iter().cloned().collect(),
        summary: summary.to_string(),
        live,
        body_hash: Some(WireHash::of_bytes(doc.get().as_bytes())),
        head_hash: None,
        missing_files: Some(missing_files),
        slot: doc,
    };
    file.head_hash = Some(file.hash_of_head());
    let mut text = serde_json::to_string(&file).expect("a JSON value always serializes");
    text.push('\n');
    text
}

/// The `L4208` message of a write that failed.
fn write_failed(target: &DiskTarget, slot: &str, path: &Path, error: &std::io::Error) -> String {
    let subject = match target {
        DiskTarget::Continue => format!("checkpoint `{slot}`"),
        DiskTarget::File(_) => target.label(),
    };
    format!(
        "{subject} could not be written to `{}`: {error}",
        path.display()
    )
}

/// Deletes a disk file; a missing one is success, any other error is the `L4208` message.
fn remove_file(save_root: &Path, target: &DiskTarget, backup: Option<&str>) -> Result<(), String> {
    let path = target.path(save_root);
    remove_after_backup(&path, backup).map_err(|e| {
        format!(
            "{} `{}` could not be removed: {e}",
            target.label(),
            path.display()
        )
    })
}

/// How a disk file's slot restores, and what a failure to restore says about the file.
fn load_rules(migrates: bool) -> (DriftPolicy, RefusalKind) {
    if migrates {
        (DriftPolicy::Lossless, RefusalKind::OtherBuild)
    } else {
        (DriftPolicy::Refuse, RefusalKind::Unreadable)
    }
}

/// A disk file that reads and would restore.
struct DiskSlot {
    slot: Slot,
    header: CheckpointFileHeader,
    live: bool,
    /// Another game build wrote it, so it loads through the migration.
    migrates: bool,
    /// The content hash of the file read.
    hash: u64,
    /// The drawn files the world was already without when it was written, if the file says.
    missing_files: Option<Vec<String>>,
}

/// Why a disk file was not taken; `header` is set when its envelope parsed.
struct DiskRefusal {
    kind: RefusalKind,
    reason: String,
    header: Option<CheckpointFileHeader>,
    /// The error of a read that gave no bytes.
    unread: Option<std::io::Error>,
    /// The format is a newer version's: that version reads the file again if it keeps its name.
    newer: bool,
}

impl DiskRefusal {
    /// What a load does with the refused file.
    fn backup(self) -> DiskBackup {
        if self.newer {
            return DiskBackup::Defer;
        }
        self.unread.map_or(DiskBackup::Make, DiskBackup::Unread)
    }
}

/// What [`reject_disk_file`](Engine::reject_disk_file) does with the refused file.
enum DiskBackup {
    /// Nothing: the file is not at fault.
    Keep,
    Make,
    /// A newer version's file keeps its name: the next write to it backs it up.
    Defer,
    /// As [`Defer`](DiskBackup::Defer), for a file that loading would lose something from: the disk
    /// slot also stays on offer.
    Lossy,
    /// The file could not be read: the next write to it backs it up.
    Unread(std::io::Error),
}

fn unreadable(reason: String) -> Box<DiskRefusal> {
    Box::new(DiskRefusal {
        kind: RefusalKind::Unreadable,
        reason,
        header: None,
        unread: None,
        newer: false,
    })
}

/// An envelope and the content hash of the file it was read from.
type HashedEnvelope = (Envelope<Box<RawValue>>, u64);

/// A disk file's envelope, `None` when there is no file. The world stays unparsed.
fn read_envelope(
    save_root: &Path,
    target: &DiskTarget,
    wait: &mut LockWait,
) -> Result<Option<HashedEnvelope>, Box<DiskRefusal>> {
    let label = target.label();
    let unread = |error: std::io::Error, kept: bool| {
        let mut refusal = unreadable(format!("{label} is unreadable: {error}"));
        refusal.unread = kept.then_some(error);
        refusal
    };
    let text = match read_player_file(&target.path(save_root), wait) {
        PlayerFile::Text(text) => text,
        PlayerFile::Missing => return Ok(None),
        PlayerFile::NotText(error) => return Err(unread(error, false)),
        PlayerFile::Unread(error) => return Err(unread(error, true)),
    };
    let hash = ludion_assets::content_hash(text.as_bytes());
    let parsed = serde_json::from_str(&text).map(|file| Some((file, hash)));
    parsed.map_err(|e| match serde_json::from_str::<FormatProbe>(&text) {
        Ok(probe) if probe.format > u64::from(CHECKPOINT_FORMAT) => Box::new(DiskRefusal {
            kind: RefusalKind::OtherBuild,
            reason: newer(&label),
            header: None,
            unread: None,
            newer: true,
        }),
        _ => unreadable(format!("{label} is unreadable: {e}")),
    })
}

fn newer(label: &str) -> String {
    format!("{label} was written by a newer version")
}

/// The stamp a [`CheckpointFileHeader`] holds: component hashes are large, and the store is cloned
/// at every world build.
fn header_build(build: &BuildStamp) -> BuildStamp {
    BuildStamp {
        components: None,
        ..build.clone()
    }
}

/// The checks every read makes on the envelope (format, build, name, checksum), with the header it
/// describes and whether the file's build differs.
fn check_envelope(
    file: &Envelope<Box<RawValue>>,
    target: &DiskTarget,
    current: &BuildStamp,
    drift: DiskDrift,
) -> Result<(CheckpointFileHeader, bool), Box<DiskRefusal>> {
    let label = target.label();
    let header = CheckpointFileHeader {
        frame: FrameIndex::new(file.frame),
        game_frame: FrameIndex::new(file.game_frame),
        scene: file.scene.clone(),
        slot: (!file.live).then(|| file.name.clone()),
        summary: file.summary.clone(),
        build: header_build(&file.build),
    };
    let from_newer = file.format > CHECKPOINT_FORMAT;
    let refusal = if from_newer {
        Err((RefusalKind::OtherBuild, newer(&label)))
    } else {
        accept_build(&file.build, current, drift).and_then(|differs| {
            validate_name(&file.name).map_err(|reason| {
                let reason = format!("{label} has an invalid name: {reason}");
                (RefusalKind::Unreadable, reason)
            })?;
            let damaged = file
                .body_hash
                .is_some_and(|hash| hash != WireHash::of_bytes(file.slot.get().as_bytes()))
                || file
                    .head_hash
                    .is_some_and(|hash| hash != file.hash_of_head());
            if damaged {
                let reason = format!("{label} is damaged: its contents do not match its checksum");
                return Err((RefusalKind::Unreadable, reason));
            }
            Ok(differs)
        })
    };
    match refusal {
        Ok(differs) => Ok((header, differs)),
        Err((kind, reason)) => Err(Box::new(DiskRefusal {
            kind,
            reason,
            header: Some(header),
            unread: None,
            newer: from_newer,
        })),
    }
}

/// Reads a named file's envelope for the boot scan, leaving the world unparsed.
fn read_header(
    save_root: &Path,
    target: &DiskTarget,
    current: &BuildStamp,
    drift: DiskDrift,
    wait: &mut LockWait,
) -> Result<Option<(CheckpointFileHeader, u64, bool)>, Box<DiskRefusal>> {
    read_envelope(save_root, target, wait)?
        .map(|(file, hash)| {
            check_envelope(&file, target, current, drift)
                .map(|(header, migrates)| (header, hash, migrates))
        })
        .transpose()
}

/// Reads a disk file strictly, for a Continue boot or a load. `Ok(None)` when there is no file; the
/// `Err` carries the refusal's kind and player-readable reason (unreadable, garbled, newer format,
/// another build, bad name).
fn read_slot(
    save_root: &Path,
    target: &DiskTarget,
    current: &BuildStamp,
    drift: DiskDrift,
    wait: &mut LockWait,
) -> Result<Option<DiskSlot>, Box<DiskRefusal>> {
    let Some((file, hash)) = read_envelope(save_root, target, wait)? else {
        return Ok(None);
    };
    let (mut header, migrates) = check_envelope(&file, target, current, drift)?;
    let live = file.live;
    let parsed = serde_json::from_str(file.slot.get())
        .map_err(|e| e.to_string())
        .and_then(|document| {
            slot_from_parts(SlotParts {
                name: file.name,
                frame: file.frame,
                scene: file.scene,
                scene_path: file.scene_path,
                authored_names: file.authored_names,
                document,
                from_save: true,
            })
            .map_err(|e| e.to_string())
        });
    match parsed {
        Ok(slot) => {
            header.game_frame = slot.info.game_frame;
            Ok(Some(DiskSlot {
                slot,
                header,
                live,
                migrates,
                hash,
                missing_files: file.missing_files,
            }))
        }
        Err(e) => Err(Box::new(DiskRefusal {
            kind: RefusalKind::Unreadable,
            reason: format!("{} is unreadable: {e}", target.label()),
            header: Some(header),
            unread: None,
            newer: false,
        })),
    }
}

/// `document` with each component `migration` filled written as `world` holds it; `None` when it
/// filled none. An accepted component holds everything the file's value does, so nothing else
/// differs.
pub(crate) fn rewrite_document(
    registry: &ludion_ecs::Registry,
    world: &ludion_ecs::World,
    document: &Value,
    migration: &[RestoreEntry],
) -> Option<Value> {
    const RANGES: [&str; 2] = ["entities", "presentation"];
    // Where each entity is listed: every filled component looks its own up.
    let mut at = BTreeMap::new();
    for range in RANGES {
        for (position, listed) in document[range].as_array().into_iter().flatten().enumerate() {
            let id = (listed["index"].as_u64(), listed["generation"].as_u64());
            at.entry(id).or_insert((range, position));
        }
    }
    let mut rewritten = None;
    for entry in migration {
        let RestoreEntry::ComponentMigrated {
            entity, component, ..
        } = entry
        else {
            continue;
        };
        let Ok(Some(value)) = registry.serialize(component, world, *entity) else {
            continue;
        };
        let id = (
            Some(entity.index().into()),
            Some(entity.generation().into()),
        );
        if let Some(&(range, position)) = at.get(&id) {
            let document = rewritten.get_or_insert_with(|| document.clone());
            document[range][position]["components"][component.as_str()] = value;
        }
    }
    rewritten
}

/// The fields a slot is rebuilt from, whether read off the disk envelope or a snapshot.
struct SlotParts {
    name: String,
    frame: u64,
    scene: Option<String>,
    scene_path: Option<String>,
    authored_names: Vec<String>,
    document: Value,
    from_save: bool,
}

/// A document-bodied [`Slot`]: the clock is the document's own and `game_frame` is recomputed from
/// it, so no stored copy can disagree.
fn slot_from_parts(parts: SlotParts) -> Result<Slot, String> {
    let clock = match parts.document.get("game_clock") {
        Some(value) => {
            serde_json::from_value(value.clone()).map_err(|e| format!("its clock: {e}"))?
        }
        None => GameClock::default(),
    };
    let frame = FrameIndex::new(parts.frame);
    Ok(Slot {
        info: CheckpointInfo {
            name: parts.name,
            frame,
            game_frame: clock.game_frame(frame),
            scene: parts.scene,
        },
        body: SlotBody::Document(Arc::new(parts.document)),
        clock,
        scene_path: parts.scene_path,
        authored_names: parts.authored_names.into_iter().collect(),
        from_save: parts.from_save,
        base_unedited: None,
        base_scene: None,
    })
}

/// One held slot as a snapshot carries it: the disk envelope's slot fields.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub(crate) struct SlotDoc {
    name: String,
    frame: u64,
    game_frame: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scene: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scene_path: Option<String>,
    authored_names: Vec<String>,
    /// The slot's own snapshot document.
    slot: Value,
}

/// [`RestoreOutcome`] as a snapshot carries it.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(crate) enum RestoreOutcomeDoc {
    Restored {
        name: String,
        frame: u64,
    },
    Refused {
        name: String,
        // Outside the typed schema, so it moves no replay hash.
        #[serde(default)]
        #[schemars(skip)]
        kind: RefusalKind,
        reason: String,
    },
}

/// The checkpoint store as an engine snapshot carries it: the held slots and what the last restore
/// did, which a game reads to reseed after one. The disk slot and its error are host facts and stay
/// out.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub(crate) struct CheckpointsDoc {
    slots: Vec<SlotDoc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_restore: Option<RestoreOutcomeDoc>,
}

/// A restored store: the slots and the last outcome, installed over the engine's own.
pub(crate) type RestoredStore = (BTreeMap<String, Slot>, Option<RestoreOutcome>);

impl CheckpointsDoc {
    /// The store a restore installs; `from_save` when the snapshot is a save file's.
    ///
    /// # Errors
    /// The reason a slot is unusable: an invalid or repeated name, or an unreadable clock.
    pub(crate) fn into_store(self, from_save: bool) -> Result<RestoredStore, String> {
        let mut slots = BTreeMap::new();
        for doc in self.slots {
            validate_name(&doc.name).map_err(|reason| {
                format!(
                    "the snapshot's checkpoint {:?} is invalid: {reason}",
                    doc.name
                )
            })?;
            let name = doc.name.clone();
            let slot = slot_from_parts(SlotParts {
                name: doc.name,
                frame: doc.frame,
                scene: doc.scene,
                scene_path: doc.scene_path,
                authored_names: doc.authored_names,
                document: doc.slot,
                from_save,
            })
            .map_err(|e| format!("the snapshot's checkpoint {name:?} is unreadable: {e}"))?;
            if slots.insert(name.clone(), slot).is_some() {
                return Err(format!("the snapshot holds checkpoint {name:?} twice"));
            }
        }
        let last_restore = self.last_restore.map(|outcome| match outcome {
            RestoreOutcomeDoc::Restored { name, frame } => RestoreOutcome::Restored {
                name,
                frame: FrameIndex::new(frame),
            },
            RestoreOutcomeDoc::Refused { name, kind, reason } => {
                RestoreOutcome::Refused { name, kind, reason }
            }
        });
        Ok((slots, last_restore))
    }
}

/// The slots, disk slot and last restore outcome a `checkpoint.*` reply reports.
pub(crate) type CheckpointView = (
    Vec<CheckpointInfo>,
    Option<CheckpointInfo>,
    Option<RestoreOutcome>,
);

/// The refusal for a `checkpoint.*` command on an engine built without checkpoints.
fn not_enabled() -> Diagnostic {
    Diagnostic::new(
        code::CHECKPOINTS_NOT_ENABLED,
        "checkpoints are not enabled on this engine",
    )
    .with_help("build the engine with `.checkpoints(CheckpointConfig::default())`")
}

/// `Ok` for a usable checkpoint name, else the reason.
fn invalid_name_diagnostic(name: &str, reason: &str) -> Diagnostic {
    Diagnostic::new(
        code::CHECKPOINT_NAME_INVALID,
        format!("checkpoint name {name:?} is invalid: {reason}"),
    )
    .with_help("use a short name such as `b_to_c`: 1 to 64 of letters, digits, `_`, `.`, `-`")
}

fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("the name is empty".to_string());
    }
    if name.chars().count() > MAX_NAME_LEN {
        return Err(format!("the name is longer than {MAX_NAME_LEN} characters"));
    }
    if let Some(bad) = name
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')))
    {
        return Err(format!(
            "the name holds `{bad}`; use only letters, digits, `_`, `.` and `-`"
        ));
    }
    Ok(())
}

/// [`validate_name`] plus what a file name must also avoid: a Windows device name, which the
/// platform opens as the device whatever extension follows.
fn validate_file_name(name: &str) -> Result<(), String> {
    validate_name(name)?;
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    let numbered = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|n| matches!(n.as_bytes(), [b'1'..=b'9']));
    if numbered || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return Err(format!("`{stem}` is a Windows device name"));
    }
    Ok(())
}

/// Whether `name` is an atomic-write temp (`.{stem}.{pid}.{n}.tmp`) some other process left.
fn is_foreign_temp(name: &str) -> bool {
    ludion_core::atomic::is_temp_name(name)
        && name.rsplit('.').nth(2) != Some(std::process::id().to_string().as_str())
}

impl Engine {
    /// Installs the checkpoint state; called once at build when
    /// [`checkpoints`](crate::EngineBuilder::checkpoints) is on.
    pub(crate) fn init_checkpoints(&mut self, config: CheckpointConfig, drift: DiskDrift) {
        let stamp = self.build_stamp();
        let mut read = Ok(None);
        if self.persisting() {
            crate::player_profile::sweep_temps(&DiskTarget::Continue.path(self.save_root()));
            let mut wait = self.lock_wait();
            let root = self.save_root();
            read = read_slot(root, &DiskTarget::Continue, &stamp, drift, &mut wait);
            self.keep_lock_wait(wait);
        }
        self.checkpoints = Some(CheckpointState {
            config,
            slots: BTreeMap::new(),
            last_restore: None,
            pending_restore: None,
            disk: None,
            disk_error: None,
            disk_refusal: None,
            disk_backup: None,
            seen: BTreeMap::new(),
            last_migration: Migration::default(),
            disk_drift: drift,
            files: BTreeMap::new(),
            unproven: BTreeSet::new(),
            unchecked: BTreeSet::new(),
            stamp,
            timing: None,
            physics_spare: Vec::new(),
        });
        match read {
            Ok(Some(found)) => {
                self.saw(&DiskTarget::Continue, found.hash);
                if let Some(state) = self.checkpoints.as_mut() {
                    state.disk = Some(found.slot.info);
                    // Only a load shows that this build reads all of it.
                    if found.migrates {
                        state.disk_backup = Some(BackupMode::Move);
                    }
                }
                self.seen_at_boot(&DiskTarget::Continue);
            }
            Ok(None) => {
                if self.persisting()
                    && let Some(state) = self.checkpoints.as_mut()
                {
                    state.disk_backup = Some(BackupMode::Move);
                }
            }
            Err(refusal) => {
                let (kind, reason) = (refusal.kind, refusal.reason.clone());
                self.reject_disk_file(&DiskTarget::Continue, kind, reason, refusal.backup());
            }
        }
        if self.persisting() {
            self.scan_checkpoint_files();
        }
        self.install_checkpoints(StoreRow::Keep);
    }

    /// Lists every named file at boot. A refused one stays on disk and listed with its refusal, so
    /// a game can show it.
    fn scan_checkpoint_files(&mut self) {
        let Some(state) = self.checkpoints.as_ref() else {
            return;
        };
        let (stamp, drift) = (state.stamp.clone(), state.disk_drift);
        let Ok(entries) = std::fs::read_dir(self.save_root().join(CHECKPOINT_DIR)) else {
            return;
        };
        // `read_dir` order is the platform's; the reports below follow name order.
        let mut names = BTreeSet::new();
        for entry in entries.flatten() {
            let Ok(file) = entry.file_name().into_string() else {
                continue;
            };
            // A crashed first write leaves a temp with no file beside it, so sweep by shape.
            if is_foreign_temp(&file) {
                crate::player_profile::remove_stale_temp(&entry.path());
            } else if let Some(name) = file.strip_suffix(".json")
                && validate_file_name(name).is_ok()
            {
                names.insert(name.to_string());
            }
        }
        for name in names {
            let target = DiskTarget::File(name.clone());
            let mut wait = self.lock_wait();
            let read = read_header(self.save_root(), &target, &stamp, drift, &mut wait);
            self.keep_lock_wait(wait);
            let (refusal, header) = match read {
                Ok(Some((header, hash, migrates))) => {
                    self.saw(&target, hash);
                    self.seen_at_boot(&target);
                    if migrates && let Some(state) = self.checkpoints.as_mut() {
                        state.unproven.insert(name.clone());
                    }
                    (None, Some(header))
                }
                Ok(None) => continue,
                Err(refused) => {
                    let diagnostic = Diagnostic::new(
                        code::CHECKPOINT_DISK_LOAD_REFUSED,
                        format!("{} was not loaded: {}", target.label(), refused.reason),
                    )
                    .with_help(if refused.newer {
                        "the file is kept; `discard_file` removes it, and the next write to it \
                         moves it aside first"
                    } else {
                        "the file is kept; `discard_file` removes it, and `load_file` backs it up"
                    });
                    self.announce(diagnostic);
                    (Some(refused.kind), refused.header)
                }
            };
            if let Some(state) = self.checkpoints.as_mut() {
                let info = CheckpointFileInfo {
                    name: name.clone(),
                    refusal,
                    header,
                };
                state.files.insert(name, info);
            }
        }
    }

    /// (Re)installs the [`Checkpoints`] resource from the engine's state; a no-op without
    /// [`checkpoints`](crate::EngineBuilder::checkpoints). Called after every world (re)build; `row`
    /// says what happens to the store first.
    pub(crate) fn install_checkpoints(&mut self, row: StoreRow) {
        let replayed = self.is_playback();
        let off_disk = self.profile_off_disk;
        let Some(state) = self.checkpoints.as_mut() else {
            return;
        };
        let mut stashed = None;
        match row {
            StoreRow::Keep => {}
            StoreRow::Clear => {
                state.slots.clear();
                state.last_restore = None;
                state.last_migration = Migration::default();
                stashed = state.pending_restore.take();
            }
            StoreRow::Replace(store) => {
                (state.slots, state.last_restore) = store.unwrap_or_default();
                state.last_migration = Migration::default();
                stashed = state.pending_restore.take();
            }
        }
        let mirror = Checkpoints::mirror(state, replayed, off_disk);
        self.world_mut().insert_resource(mirror);
        // A restore stashed this boundary asked for a world that is gone: it happened first, so
        // its refusal is the later outcome and replaces the installed `last_restore`.
        if let Some(request) = stashed {
            let name = match request {
                RestoreRequest::Slot(name) | RestoreRequest::File(name) => name,
                RestoreRequest::Disk => self.disk_refusal_name(),
            };
            let reason = "a run resume or engine restore replaced the world the same frame";
            self.refuse_restore(name.clone(), RefusalKind::Other, reason.to_string());
            let frame = self.frame();
            let diagnostic = Diagnostic::new(
                code::CHECKPOINT_RESTORE_FAILED,
                format!("checkpoint `{name}` could not be restored: {reason}"),
            )
            .with_help("request the restore on a later frame; the world is untouched by it");
            self.report_checkpoint(format!("{name}@{}", frame.as_u64()), diagnostic);
        }
    }

    /// The store as an engine snapshot carries it: `None` with no slot and no last restore, so a
    /// checkpoint-free snapshot is unchanged. A structured slot is rendered once and cached.
    ///
    /// # Errors
    /// `L0007` for a slot holding a non-finite float, which JSON cannot store.
    pub(crate) fn checkpoints_doc(&self) -> Result<Option<CheckpointsDoc>, Diagnostic> {
        let Some(state) = self.checkpoints.as_ref() else {
            return Ok(None);
        };
        if state.slots.is_empty() && state.last_restore.is_none() {
            return Ok(None);
        }
        let mut slots = Vec::with_capacity(state.slots.len());
        for slot in state.slots.values() {
            let document = self.slot_document(slot)?;
            slots.push(SlotDoc {
                name: slot.info.name.clone(),
                frame: slot.info.frame.as_u64(),
                game_frame: slot.info.game_frame.as_u64(),
                scene: slot.info.scene.clone(),
                scene_path: slot.scene_path.clone(),
                authored_names: slot.authored_names.iter().cloned().collect(),
                slot: Value::clone(&document),
            });
        }
        let last_restore = state.last_restore.as_ref().map(|outcome| match outcome {
            RestoreOutcome::Restored { name, frame } => RestoreOutcomeDoc::Restored {
                name: name.clone(),
                frame: frame.as_u64(),
            },
            RestoreOutcome::Refused { name, kind, reason } => RestoreOutcomeDoc::Refused {
                name: name.clone(),
                // Outside this list a snapshot says no more than `Other`.
                kind: match kind {
                    RefusalKind::MissingFiles => RefusalKind::Other,
                    kind => *kind,
                },
                reason: reason.clone(),
            },
        });
        Ok(Some(CheckpointsDoc {
            slots,
            last_restore,
        }))
    }

    /// Re-syncs the mirrored slot list, outcome and disk slot into the live resource, keeping its
    /// requests.
    fn refresh_checkpoints_mirror(&mut self) {
        let replayed = self.is_playback();
        let off_disk = self.profile_off_disk;
        let Some(state) = self.checkpoints.as_ref() else {
            return;
        };
        let fresh = Checkpoints::mirror(state, replayed, off_disk);
        if let Some(resource) = self.world_mut().resource_mut::<Checkpoints>() {
            resource.slots = fresh.slots;
            resource.last_restore = fresh.last_restore;
            resource.disk = fresh.disk;
            resource.disk_error = fresh.disk_error;
            resource.disk_refusal = fresh.disk_refusal;
            resource.files = fresh.files;
            resource.last_migration = fresh.last_migration;
            resource.digest = fresh.digest;
        }
    }

    /// Reports a checkpoint warning on both sinks now, latched on `key`: the next world swap would
    /// drop it from a queue.
    fn report_checkpoint(&mut self, key: String, diagnostic: Diagnostic) {
        crate::diagnostics::report_full(self.world_mut(), key, diagnostic);
        self.emit_pending_diagnostics();
    }

    /// Drains the capture and discard requests and stashes the last restore, right after the
    /// profile drain. Every request is taken off the resource first.
    pub(crate) fn drain_checkpoints(&mut self, frame: FrameIndex) {
        let Some(state) = self.checkpoints.as_mut() else {
            return;
        };
        state.pending_restore = None;
        let Some(resource) = self.world_mut().resource_mut::<Checkpoints>() else {
            return;
        };
        let discards = std::mem::take(&mut resource.discards);
        let captures = std::mem::take(&mut resource.captures);
        let restore = resource.restore.take();
        let persist = resource.persist.take();
        let discard_disk = std::mem::take(&mut resource.discard_disk);
        let file_discards = std::mem::take(&mut resource.file_discards);
        let file_writes = std::mem::take(&mut resource.file_writes);
        if discards.is_empty()
            && captures.is_empty()
            && restore.is_none()
            && persist.is_none()
            && !discard_disk
            && file_discards.is_empty()
            && file_writes.is_empty()
        {
            return;
        }
        for name in discards {
            if let Some(state) = self.checkpoints.as_mut() {
                state.slots.remove(&name);
            }
        }
        for name in captures {
            let span = self.checkpoint_span();
            // Reported by `capture_slot` itself; nothing more to do on a refusal.
            if self.capture_slot(&name, frame).is_ok() {
                self.file_checkpoint_sample(CheckpointKey::Capture, span, frame);
            }
        }
        if discard_disk {
            self.discard_disk_slot();
        }
        for file in file_discards {
            self.discard_file_slot(&file, frame);
        }
        if let Some(name) = persist {
            self.persist_slot(&name, frame);
        }
        for request in file_writes {
            self.persist_file_slot(request, frame);
        }
        match restore {
            Some(RestoreRequest::Slot(name)) => match validate_name(&name) {
                Ok(()) => {
                    if let Some(state) = self.checkpoints.as_mut() {
                        state.pending_restore = Some(RestoreRequest::Slot(name));
                    }
                }
                Err(reason) => {
                    self.invalid_name(&name, &reason, frame);
                }
            },
            Some(RestoreRequest::Disk) => {
                if let Some(state) = self.checkpoints.as_mut() {
                    state.pending_restore = Some(RestoreRequest::Disk);
                }
            }
            Some(RestoreRequest::File(file)) => match validate_file_name(&file) {
                Ok(()) => {
                    if let Some(state) = self.checkpoints.as_mut() {
                        state.pending_restore = Some(RestoreRequest::File(file));
                    }
                }
                Err(reason) => {
                    self.invalid_name(&file, &reason, frame);
                }
            },
            None => {}
        }
        self.refresh_checkpoints_mirror();
    }

    /// Reports an `L4208`/`L4209` on both sinks (stderr and the `log` channel) and keeps it as the
    /// last disk error.
    fn report_disk(&mut self, diagnostic: Diagnostic, refusal: Option<RefusalKind>) {
        self.announce(diagnostic.clone());
        // The disk state is the live run's: a playback reports, but leaves it as it found it.
        if !self.is_playback()
            && let Some(state) = self.checkpoints.as_mut()
        {
            state.disk_error = Some(diagnostic);
            state.disk_refusal = refusal;
        }
    }

    fn disk_write_failed(&mut self, target: &DiskTarget, message: String) {
        let help = match target {
            DiskTarget::Continue => {
                "the previous whole `checkpoint.json` stays on disk and the next request retries; \
                 check the save location is writable"
            }
            DiskTarget::File(_) => {
                "the previous whole file, if any, stays on disk; check the save location is \
                 writable"
            }
        };
        self.report_write_failure(message, help.to_string());
    }

    fn report_write_failure(&mut self, message: String, help: String) {
        let diagnostic =
            Diagnostic::new(code::CHECKPOINT_DISK_WRITE_FAILED, message).with_help(help);
        self.report_disk(diagnostic, None);
    }

    fn clear_disk_error(&mut self) {
        if !self.is_playback()
            && let Some(state) = self.checkpoints.as_mut()
        {
            state.disk_error = None;
            state.disk_refusal = None;
        }
    }

    /// Lists `info` among the named files. A replay or playback leaves the host's list alone.
    fn set_file_row(&mut self, info: CheckpointFileInfo) {
        if self.profile_off_disk {
            return;
        }
        if let Some(state) = self.checkpoints.as_mut() {
            state.files.insert(info.name.clone(), info);
        }
    }

    fn remove_file_row(&mut self, name: &str) {
        if self.profile_off_disk {
            return;
        }
        if let Some(state) = self.checkpoints.as_mut() {
            state.files.remove(name);
            state.unproven.remove(name);
        }
    }

    fn seen_at_boot(&mut self, target: &DiskTarget) {
        let path = target.path(self.save_root());
        if let Some(state) = self.checkpoints.as_mut() {
            state.unchecked.insert(path);
        }
    }

    /// A load took `target`, or it is gone: nothing is left to check.
    fn forget_boot(&mut self, target: &DiskTarget) {
        let path = target.path(self.save_root());
        if let Some(state) = self.checkpoints.as_mut() {
            state.unchecked.remove(&path);
        }
    }

    /// Once, before the first write over a file only the boot has read: one that would not load
    /// now, for want of files or otherwise, is marked for backup. Another build's file is marked
    /// already.
    fn check_boot_file(&mut self, target: &DiskTarget) {
        let path = target.path(self.save_root());
        let Some(state) = self.checkpoints.as_mut() else {
            return;
        };
        if !state.unchecked.remove(&path) {
            return;
        }
        let marked = match target {
            DiskTarget::Continue => state.disk_backup.is_some(),
            DiskTarget::File(name) => state.unproven.contains(name),
        };
        // A file replaced since the boot is the replaced-file rule's, which keeps one a session.
        let replaced = state
            .seen
            .get(&path)
            .and_then(|seen| seen.known)
            .is_some_and(|known| {
                std::fs::read(&path).is_ok_and(|bytes| ludion_assets::content_hash(&bytes) != known)
            });
        if marked || replaced {
            return;
        }
        let (stamp, drift) = (state.stamp.clone(), state.disk_drift);
        let mut wait = self.lock_wait();
        let read = read_slot(self.save_root(), target, &stamp, drift, &mut wait);
        self.keep_lock_wait(wait);
        let lost = match read {
            Ok(Some(found)) => self.unusable_content(&found).is_some(),
            Ok(None) => false,
            Err(_) => true,
        };
        if lost && let Some(state) = self.checkpoints.as_mut() {
            match target {
                DiskTarget::Continue => state.disk_backup = Some(BackupMode::Move),
                DiskTarget::File(name) => {
                    state.unproven.insert(name.clone());
                }
            }
        }
    }

    /// The load that read `target` accepted the bytes hashed `hash`.
    fn saw(&mut self, target: &DiskTarget, hash: u64) {
        let path = target.path(self.save_root());
        if let Some(state) = self.checkpoints.as_mut() {
            state.seen.entry(path).or_default().known = Some(hash);
        }
    }

    /// [`Seen::settle`] for a disk file.
    fn settle_disk_file(
        &mut self,
        path: &Path,
        pending: &mut Option<BackupMode>,
    ) -> Result<Option<String>, BackupError> {
        let Some(state) = self.checkpoints.as_mut() else {
            return Ok(None);
        };
        state
            .seen
            .entry(path.to_path_buf())
            .or_default()
            .settle(path, pending)
    }

    /// Deletes the disk slot (a persisting host only) and clears `disk`.
    fn discard_disk_slot(&mut self) {
        let persisting = self.persisting();
        if persisting {
            // Unread bytes are the only copy until their backup is made.
            let path = DiskTarget::Continue.path(self.save_root());
            self.check_boot_file(&DiskTarget::Continue);
            let mut pending = self.checkpoints.as_ref().and_then(|s| s.disk_backup);
            pending = pending.or_else(|| self.backup_after_panic(&path));
            let backup = match self.settle_disk_file(&path, &mut pending) {
                Ok(backup) => backup,
                Err(error) => {
                    let message = format!(
                        "the disk checkpoint was not discarded: the file there could not be \
                         backed up: {error}"
                    );
                    self.report_write_failure(message, left_in_place(&error.blocked));
                    return;
                }
            };
            let removed = remove_file(self.save_root(), &DiskTarget::Continue, backup.as_deref());
            if let Err(message) = removed {
                self.disk_write_failed(&DiskTarget::Continue, message);
                return;
            }
            self.wrote_after_panic(&path);
        }
        if !self.is_playback()
            && let Some(state) = self.checkpoints.as_mut()
        {
            state.disk = None;
            // A host that deletes nothing keeps what it had to back up.
            if persisting {
                state.disk_backup = Some(BackupMode::Move);
            }
        }
        self.clear_disk_error();
    }

    /// Deletes the named file (a persisting host only) and its row.
    fn discard_file_slot(&mut self, file: &str, frame: FrameIndex) {
        if let Err(reason) = validate_file_name(file) {
            self.invalid_name(file, &reason, frame);
            return;
        }
        let file = &self.resolve_file_name(file);
        let target = DiskTarget::File(file.clone());
        if self.persisting() {
            // A listed file is the game's to discard, refused or not; an unlisted one has not
            // been read.
            let listed = self
                .checkpoints
                .as_ref()
                .is_some_and(|state| state.files.contains_key(file));
            let mut pending = (!listed).then_some(BackupMode::Move);
            let path = target.path(self.save_root());
            pending = pending.or_else(|| self.backup_after_panic(&path));
            let backup = match self.settle_disk_file(&path, &mut pending) {
                Ok(backup) => backup,
                Err(error) => {
                    let message = format!(
                        "{} was not discarded: the file there could not be backed up: {error}",
                        target.label()
                    );
                    self.report_write_failure(message, left_in_place(&error.blocked));
                    return;
                }
            };
            if let Err(message) = remove_file(self.save_root(), &target, backup.as_deref()) {
                self.disk_write_failed(&target, message);
                return;
            }
            self.wrote_after_panic(&path);
        }
        self.forget_boot(&target);
        self.remove_file_row(file);
        self.clear_disk_error();
    }

    /// The listed name `file` refers to: itself, else its case-only twin. On a case-insensitive
    /// filesystem both spellings are one file.
    fn resolve_file_name(&self, file: &str) -> String {
        let Some(state) = self.checkpoints.as_ref() else {
            return file.to_string();
        };
        if state.files.contains_key(file) {
            return file.to_string();
        }
        state
            .files
            .keys()
            .find(|name| name.eq_ignore_ascii_case(file))
            .map_or_else(|| file.to_string(), Clone::clone)
    }

    /// The held slot a persist request names, or `None` after reporting `L4200`.
    fn slot_to_persist(&mut self, name: &str, frame: FrameIndex) -> Option<Slot> {
        let slot = self.checkpoints.as_ref()?.slots.get(name).cloned();
        if slot.is_none() {
            let diagnostic = Diagnostic::new(
                code::CHECKPOINT_NO_SLOT,
                format!("checkpoint `{name}` cannot be persisted: no such slot"),
            )
            .with_help("capture it first; nothing was written");
            self.report_checkpoint(format!("persist {name}@{}", frame.as_u64()), diagnostic);
        }
        slot
    }

    /// Writes `slot` to `target` (a persisting host only). A refused file there that is not backed
    /// up yet, or a named file the list does not hold, is backed up first. `false` after reporting
    /// `L4208`.
    fn write_slot(&mut self, target: &DiskTarget, slot: &Slot, summary: &str, live: bool) -> bool {
        if !self.persisting() {
            return true;
        }
        let Some(stamp) = self.checkpoints.as_ref().map(|state| state.stamp.clone()) else {
            return false;
        };
        let doc = match self.slot_document(slot) {
            Ok(doc) => doc,
            Err(error) => {
                let subject = match target {
                    DiskTarget::Continue => format!("checkpoint `{}`", slot.info.name),
                    DiskTarget::File(_) => target.label(),
                };
                let message = format!(
                    "{subject} could not be written ({}): {}",
                    error.code, error.message
                );
                self.disk_write_failed(target, message);
                return false;
            }
        };
        let missing = self.absent_drawn_files(&doc);
        let text = encode(slot, &doc, &stamp, summary, live, missing);
        let path = target.path(self.save_root());
        self.check_boot_file(target);
        let mut pending = self.checkpoints.as_ref().and_then(|state| match target {
            DiskTarget::Continue => state.disk_backup,
            DiskTarget::File(name) => (state.unproven.contains(name)
                || state
                    .files
                    .get(name)
                    .is_none_or(|row| row.refusal.is_some()))
            .then_some(BackupMode::Move),
        });
        // The new file is on disk before the old one moves.
        let hash = ludion_assets::content_hash(text.as_bytes());
        let staged = match ludion_core::atomic::stage_durable(&path, text) {
            Ok(staged) => staged,
            Err(error) => {
                let message = write_failed(target, &slot.info.name, &path, &error);
                self.mark_disk_slot_if_absent(target, &path);
                self.disk_write_failed(target, message);
                return false;
            }
        };
        let due = pending;
        pending = pending.or_else(|| self.backup_after_panic(&path));
        let seen_before = self
            .checkpoints
            .as_ref()
            .and_then(|state| state.seen.get(&path).copied())
            .unwrap_or_default();
        let backup = match self.settle_disk_file(&path, &mut pending) {
            Ok(backup) => backup,
            Err(error) => {
                let message = format!(
                    "{} could not be written: the file already there could not be backed up: \
                     {error}",
                    target.label()
                );
                self.report_write_failure(message, left_in_place(&error.blocked));
                return false;
            }
        };
        if let (DiskTarget::Continue, Some(state)) = (target, self.checkpoints.as_mut()) {
            state.disk_backup = pending;
        }
        let Err(CommitFailed { error, put_back }) =
            commit_or_put_back(staged, &path, backup.as_deref())
        else {
            if let Some(state) = self.checkpoints.as_mut() {
                let seen = state.seen.entry(path.clone()).or_default();
                seen.wrote(&path, hash, false);
                if let DiskTarget::File(name) = target {
                    state.unproven.remove(name);
                }
            }
            self.wrote_after_panic(&path);
            return true;
        };
        let message = write_failed(target, &slot.info.name, &path, &error);
        if put_back {
            // As before the request: the row, `disk()`, and what was due.
            if let Some(state) = self.checkpoints.as_mut() {
                state.seen.insert(path, seen_before);
                if let DiskTarget::Continue = target {
                    state.disk_backup = due;
                }
            }
            let help = "the previous file is still in place; check the save location is writable";
            self.report_write_failure(message, help.to_string());
            return false;
        }
        let playback = self.is_playback();
        if let Some(state) = self.checkpoints.as_mut() {
            let seen = state.seen.entry(path.clone()).or_default();
            // The old file is gone: whatever stands here but our bytes is unread.
            if backup.is_some() {
                seen.known = None;
            }
            seen.wrote(&path, hash, true);
            if let DiskTarget::Continue = target {
                mark_if_unread(&path, seen.known, &mut state.disk_backup);
                // A menu would offer a Continue that fails.
                if !playback && is_absent(&path) {
                    state.disk = None;
                }
            }
        }
        match backup {
            // The refused file has moved to its backup, so its row describes nothing.
            Some(backup) => {
                if let DiskTarget::File(name) = target {
                    self.remove_file_row(name);
                }
                let help = format!(
                    "the previous file was moved to `{backup}`; check the save location is \
                     writable"
                );
                self.report_write_failure(message, help);
            }
            None => self.disk_write_failed(target, message),
        }
        false
    }

    /// [`mark_if_absent`] for a failed write of the disk slot.
    fn mark_disk_slot_if_absent(&mut self, target: &DiskTarget, path: &Path) {
        if let (DiskTarget::Continue, Some(state)) = (target, self.checkpoints.as_mut()) {
            mark_if_absent(path, &mut state.disk_backup);
        }
    }

    /// Writes held slot `name` to the disk slot (a persisting host only) and updates `disk`.
    fn persist_slot(&mut self, name: &str, frame: FrameIndex) {
        let Some(slot) = self.slot_to_persist(name, frame) else {
            return;
        };
        if !self.write_slot(&DiskTarget::Continue, &slot, "", false) {
            return;
        }
        if !self.is_playback()
            && let Some(state) = self.checkpoints.as_mut()
        {
            state.disk = Some(slot.info);
        }
        self.clear_disk_error();
    }

    /// Writes a named file (a persisting host only) and updates its row. A live write builds a
    /// transient slot that never enters the store.
    fn persist_file_slot(&mut self, request: FileWrite, frame: FrameIndex) {
        let FileWrite {
            file,
            slot: held,
            summary,
        } = request;
        if let Err(reason) = validate_file_name(&file) {
            self.invalid_name(&file, &reason, frame);
            return;
        }
        if summary.len() > MAX_SUMMARY_BYTES {
            self.summary_too_long(&file, summary.len(), frame);
            return;
        }
        let Some(state) = self.checkpoints.as_ref() else {
            return;
        };
        // On a case-insensitive filesystem the two names are one file. A listed exact name means
        // the disk keeps both.
        if !state.files.contains_key(&file)
            && let Some(other) = state
                .files
                .keys()
                .find(|name| name.eq_ignore_ascii_case(&file))
        {
            let other = other.clone();
            self.case_collision(&file, &other);
            return;
        }
        let build = header_build(&state.stamp);
        let target = DiskTarget::File(file.clone());
        let slot = match &held {
            Some(name) => match self.slot_to_persist(name, frame) {
                Some(slot) => Some(slot),
                None => return,
            },
            // Only a host that writes the file pays for a capture.
            None if !self.persisting() => None,
            None => match self.build_slot(&file, Vec::new()) {
                Ok(slot) => Some(slot),
                Err(error) => {
                    let message = format!(
                        "{} could not be written ({}): {}",
                        target.label(),
                        error.code,
                        error.message
                    );
                    self.disk_write_failed(&target, message);
                    return;
                }
            },
        };
        let info = match slot {
            Some(slot) => {
                if !self.write_slot(&target, &slot, &summary, held.is_none()) {
                    return;
                }
                slot.info
            }
            None => self.live_info(&file),
        };
        self.set_file_row(CheckpointFileInfo {
            name: file,
            refusal: None,
            header: Some(CheckpointFileHeader {
                frame: info.frame,
                game_frame: info.game_frame,
                scene: info.scene,
                slot: held,
                summary,
                build,
            }),
        });
        self.clear_disk_error();
    }

    fn summary_too_long(&mut self, file: &str, bytes: usize, frame: FrameIndex) {
        let diagnostic = Diagnostic::new(
            code::CHECKPOINT_NAME_INVALID,
            format!(
                "checkpoint file `{file}` was not written: the summary is {bytes} bytes, over \
                 {MAX_SUMMARY_BYTES}"
            ),
        )
        .with_help("shorten the summary; keep anything longer in the world itself");
        self.report_checkpoint(format!("{file}@{}", frame.as_u64()), diagnostic);
    }

    /// Depends on the host's file list, which a replay lacks, so it stays off the world's
    /// `Diagnostics`.
    fn case_collision(&mut self, file: &str, other: &str) {
        let reason = format!("it differs only by case from the listed file `{other}`");
        self.report_disk(invalid_name_diagnostic(file, &reason), None);
    }

    fn invalid_name(&mut self, name: &str, reason: &str, frame: FrameIndex) -> Diagnostic {
        let diagnostic = invalid_name_diagnostic(name, reason);
        self.report_checkpoint(format!("{name}@{}", frame.as_u64()), diagnostic.clone());
        diagnostic
    }

    /// Captures the world into slot `name`.
    ///
    /// # Errors
    /// The diagnostic already reported for a refusal: `L4202`, `L4201` or `L4203`.
    fn capture_slot(&mut self, name: &str, frame: FrameIndex) -> Result<(), Diagnostic> {
        if let Err(reason) = validate_name(name) {
            return Err(self.invalid_name(name, &reason, frame));
        }
        let Some(state) = self.checkpoints.as_ref() else {
            return Err(not_enabled());
        };
        if !state.slots.contains_key(name) && state.slots.len() >= state.config.max_slots as usize {
            let max = state.config.max_slots;
            let diagnostic = Diagnostic::new(
                code::CHECKPOINT_SLOTS_FULL,
                format!("checkpoint `{name}` was not captured: all {max} slots are held"),
            )
            .with_help(
                "`discard` a slot first, or raise `CheckpointConfig::max_slots` (at most 64)",
            );
            self.report_checkpoint(format!("{name}@{}", frame.as_u64()), diagnostic.clone());
            return Err(diagnostic);
        }
        let spare = self
            .checkpoints
            .as_mut()
            .map(|state| std::mem::take(&mut state.physics_spare))
            .unwrap_or_default();
        match self.build_slot(name, spare) {
            Ok(slot) => {
                if let Some(state) = self.checkpoints.as_mut()
                    && let Some(replaced) = state.slots.insert(name.to_string(), slot)
                    && let SlotBody::Structured(body) = replaced.body
                    && let Some(buffer) =
                        Arc::into_inner(body).and_then(StructuredSnapshot::into_physics_buffer)
                {
                    state.physics_spare = buffer;
                }
                Ok(())
            }
            Err(error) => {
                let diagnostic = Diagnostic::new(
                    code::CHECKPOINT_CAPTURE_FAILED,
                    format!(
                        "checkpoint `{name}` was not captured ({}): {}",
                        error.code, error.message
                    ),
                )
                .with_help("the previous slot of that name, if any, is kept");
                self.report_checkpoint(format!("{name}@{}", frame.as_u64()), diagnostic.clone());
                Err(diagnostic)
            }
        }
    }

    /// The snapshot document of `slot`: a disk slot's own, a structured slot rendered from its
    /// columns (byte-identical to `snapshot::capture` at the capture frame).
    ///
    /// # Errors
    /// `L0007` for a component holding a non-finite float, which JSON cannot store.
    pub(crate) fn slot_document(&self, slot: &Slot) -> Result<Arc<Value>, Diagnostic> {
        match &slot.body {
            SlotBody::Document(doc) => Ok(Arc::clone(doc)),
            SlotBody::Structured(s) => {
                s.rendered_or_else(|| crate::snapshot::structured_document(self, s).map(Arc::new))
            }
        }
    }

    fn live_clock(&self) -> GameClock {
        self.world()
            .resource::<GameClock>()
            .copied()
            .unwrap_or_default()
    }

    /// What a capture of the live world would say about itself.
    fn live_info(&self, name: &str) -> CheckpointInfo {
        let frame = self.frame();
        CheckpointInfo {
            name: name.to_string(),
            frame,
            game_frame: self.live_clock().game_frame(frame),
            scene: self.scene_name().map(str::to_string),
        }
    }

    fn build_slot(&mut self, name: &str, physics_buffer: Vec<u8>) -> Result<Slot, Diagnostic> {
        self.report_unsnapshotted_settings();
        let snapshot = crate::snapshot::capture_structured(self, physics_buffer)?;
        // A restore a game asked for leaves the record to rebuild: the slot names the rebuilt one.
        if self.base_record_due() {
            self.rebuild_base_record();
        }
        Ok(Slot {
            info: self.live_info(name),
            body: SlotBody::Structured(Arc::new(snapshot)),
            clock: self.live_clock(),
            scene_path: self.current_scene_path().map(str::to_string),
            authored_names: self.authored_names().into_owned(),
            from_save: self.scene_from_save(),
            base_unedited: self.base_unedited_mark(),
            base_scene: self.named_scene(),
        })
    }

    /// Arms or disarms the offline profiler's checkpoint timing; a no-op without a store. Arming
    /// starts from an empty sample list.
    pub(crate) fn set_checkpoint_timing(&mut self, armed: bool) {
        if let Some(state) = self.checkpoints.as_mut() {
            state.timing = armed.then(Vec::new);
        }
    }

    /// Takes the samples gathered since arming, leaving the timing armed and empty.
    pub(crate) fn take_checkpoint_samples(&mut self) -> Vec<CheckpointSample> {
        self.checkpoints
            .as_mut()
            .and_then(|state| state.timing.as_mut())
            .map(std::mem::take)
            .unwrap_or_default()
    }

    /// Opens the span a timed operation closes, when either profiler is armed: no clock is read
    /// otherwise.
    fn checkpoint_span(&self) -> Option<Span> {
        let offline = self
            .checkpoints
            .as_ref()
            .is_some_and(|state| state.timing.is_some());
        (offline || self.perf.is_some()).then(Span::start)
    }

    /// Files the operation `span` timed with whichever profilers are armed.
    fn file_checkpoint_sample(
        &mut self,
        key: CheckpointKey,
        span: Option<Span>,
        frame: FrameIndex,
    ) {
        let Some(span) = span else {
            return;
        };
        let ms = span.ms();
        if let Some(timing) = self
            .checkpoints
            .as_mut()
            .and_then(|state| state.timing.as_mut())
        {
            timing.push(CheckpointSample { key, ms, frame });
        }
        if let Some(perf) = self.perf.as_mut() {
            perf.record_checkpoint(frame, key, ms);
        }
    }

    /// Performs the restore stashed by [`drain_checkpoints`](Engine::drain_checkpoints), or refuses
    /// it. Returns whether the world was replaced, so the boundary skips the scene switch: a restore
    /// wins over one requested the same frame.
    pub(crate) fn drain_checkpoint_restore(&mut self, frame: FrameIndex) -> bool {
        let Some(request) = self
            .checkpoints
            .as_mut()
            .and_then(|state| state.pending_restore.take())
        else {
            return false;
        };
        match request {
            RestoreRequest::Slot(name) => {
                let span = self.checkpoint_span();
                let restored = self.restore_named(name, frame).is_ok();
                if restored {
                    self.file_checkpoint_sample(CheckpointKey::Restore, span, frame);
                }
                restored
            }
            RestoreRequest::Disk => self.load_disk_slot(frame),
            RestoreRequest::File(file) => self.load_file_slot(file, frame),
        }
    }

    /// Restores held slot `name`, or refuses it.
    ///
    /// # Errors
    /// The diagnostic already reported for a refusal (`L4200`, `L4204`); the world is untouched.
    fn restore_named(&mut self, name: String, frame: FrameIndex) -> Result<(), Diagnostic> {
        self.restore_begin(RestorePhase::Lookup);
        let slot = self
            .checkpoints
            .as_ref()
            .and_then(|state| state.slots.get(&name))
            .cloned();
        self.restore_end(RestorePhase::Lookup);
        let Some(slot) = slot else {
            let diagnostic = Diagnostic::new(
                code::CHECKPOINT_NO_SLOT,
                format!("checkpoint `{name}` cannot be restored: no such slot"),
            )
            .with_help("capture it first; a scene load, `engine.restore` or run-save resume clears every slot");
            let reason = format!("no slot named `{name}`");
            let key = format!("{name}@{}", frame.as_u64());
            self.refuse_restore(name, RefusalKind::Other, reason);
            self.report_checkpoint(key, diagnostic.clone());
            return Err(diagnostic);
        };
        self.restore_slot(name, &slot, frame, DriftPolicy::Refuse, false)
            .map_err(|(diagnostic, _)| diagnostic)?;
        if let Some(state) = self.checkpoints.as_mut() {
            state.last_migration = Migration::default();
        }
        self.refresh_checkpoints_mirror();
        Ok(())
    }

    /// Makes the world `slot`'s, reporting the outcome under `name`.
    ///
    /// # Errors
    /// The diagnostic already reported for a refusal (`L4204`), and whether `policy` refused it as
    /// a migration that would lose state; the world is untouched.
    fn restore_slot(
        &mut self,
        name: String,
        slot: &Slot,
        frame: FrameIndex,
        policy: DriftPolicy,
        from_disk: bool,
    ) -> Result<Migration, (Diagnostic, bool)> {
        let key = format!("{name}@{}", frame.as_u64());
        let switch_pending = self
            .world()
            .resource::<crate::transition::SceneSwitch>()
            .is_some_and(crate::transition::SceneSwitch::is_pending);
        // Before the rebuild: it mirrors this outcome into the fresh world.
        if let Some(state) = self.checkpoints.as_mut() {
            state.last_restore = Some(RestoreOutcome::Restored {
                name: name.clone(),
                frame: slot.info.frame,
            });
        }
        let (report, kept) = match crate::snapshot::restore_checkpoint(self, slot, policy) {
            Ok(report) => report,
            Err(error) => {
                // The restore read the documents: a broken one is what failed it, and the load
                // says that in place of the `L4204`.
                if from_disk && let Some(reason) = self.broken_documents() {
                    self.refuse_restore(name, RefusalKind::MissingFiles, reason);
                    return Err((error, false));
                }
                let diagnostic = Diagnostic::new(
                    code::CHECKPOINT_RESTORE_FAILED,
                    format!(
                        "checkpoint `{name}` could not be restored ({}): {}",
                        error.code, error.message
                    ),
                )
                .with_help(match error.help.as_deref() {
                    Some(rule) if rule == crate::snapshot::FIELD_RULE => {
                        format!("the world is untouched; {rule}")
                    }
                    _ => "the world is untouched".to_string(),
                });
                // A number this build's field cannot hold is a loss too: another build reads it.
                let loses = policy == DriftPolicy::Lossless
                    && [
                        code::RUN_SAVE_RESUME_REFUSED,
                        code::SCENE_COMPONENT_MISMATCH,
                    ]
                    .contains(&error.code);
                self.refuse_restore(name, RefusalKind::Other, error.message);
                self.report_checkpoint(key, diagnostic.clone());
                return Err((diagnostic, loses));
            }
        };
        self.set_current_scene_path(slot.scene_path.clone());
        self.set_scene_from_save(slot.from_save);
        self.restore_base_mark(
            slot.base_unedited.clone(),
            slot.base_scene.clone().map(Value::String),
        );
        self.defer_base_record();
        self.push_event(Event::SceneChanged(SceneChangedData {
            kind: SceneChangeKind::CheckpointRestore,
            path: slot.scene_path.clone(),
            request_id: self.current_request(),
        }));
        if switch_pending {
            let diagnostic = Diagnostic::new(
                code::CHECKPOINT_SWITCH_DROPPED,
                format!("a scene switch requested with the restore of `{name}` was dropped"),
            )
            .with_help("request the switch on a later frame, or restore without switching");
            self.report_checkpoint(key, diagnostic);
        }
        Ok(Migration {
            entries: report.entries,
            kept,
        })
    }

    /// Loads the disk slot: reads it strictly, files it in the store and restores it. Every refusal
    /// leaves the world and the store as they were.
    fn load_disk_slot(&mut self, frame: FrameIndex) -> bool {
        if !self.persisting() {
            self.refuse_restore(
                self.disk_refusal_name(),
                RefusalKind::NoHost,
                "this host keeps no saves".to_string(),
            );
            return false;
        }
        if self.is_recording() {
            self.refuse_disk(
                RefusalKind::Recording,
                "a recording is open: stop it before load_disk()".to_string(),
                DiskBackup::Keep,
            );
            // Nothing has loaded it, so the next write or discard over it backs it up.
            if !self.is_playback()
                && let Some(state) = self.checkpoints.as_mut()
            {
                state.disk_backup = Some(BackupMode::Move);
            }
            return false;
        }
        let Some(state) = self.checkpoints.as_ref() else {
            return false;
        };
        let (stamp, drift) = (state.stamp.clone(), state.disk_drift);
        let mut wait = LockWait::default();
        let root = self.save_root();
        let found = match read_slot(root, &DiskTarget::Continue, &stamp, drift, &mut wait) {
            Ok(Some(found)) => found,
            Ok(None) => {
                if let Some(state) = self.checkpoints.as_mut() {
                    state.disk = None;
                    state.disk_backup = Some(BackupMode::Move);
                }
                self.refuse_restore(
                    DISK_REFUSAL_NAME.to_string(),
                    RefusalKind::Unreadable,
                    "there is no disk checkpoint".to_string(),
                );
                return false;
            }
            Err(refusal) => {
                let (kind, reason) = (refusal.kind, refusal.reason.clone());
                self.refuse_disk(kind, reason, refusal.backup());
                return false;
            }
        };
        let unusable = self.unusable_content(&found);
        let DiskSlot {
            slot,
            migrates,
            hash,
            ..
        } = found;
        let name = slot.info.name.clone();
        let info = slot.info.clone();
        let offered = slot.info.clone();
        if let Some(reason) = unusable {
            if let Some(state) = self.checkpoints.as_mut() {
                state.disk = Some(offered);
            }
            self.refuse_disk(RefusalKind::MissingFiles, reason, DiskBackup::Lossy);
            return false;
        }
        let subject = format!("the disk checkpoint `{name}`");
        let (policy, failed_kind) = load_rules(migrates);
        match self.file_and_restore(&name, &subject, slot, frame, policy) {
            Filed::Restored(migration) => {
                self.saw(&DiskTarget::Continue, hash);
                self.forget_boot(&DiskTarget::Continue);
                if let Some(state) = self.checkpoints.as_mut() {
                    state.disk = Some(info);
                    state.disk_backup = None;
                    state.last_migration = migration;
                }
                self.clear_disk_error();
                self.refresh_checkpoints_mirror();
                true
            }
            Filed::Full => false,
            Filed::Unusable(reason) => {
                if let Some(state) = self.checkpoints.as_mut() {
                    state.disk = Some(offered);
                }
                self.refuse_disk(RefusalKind::MissingFiles, reason, DiskBackup::Lossy);
                false
            }
            // Otherwise a file that reads but no longer restores is damaged, unlike an in-memory
            // slot.
            Filed::Failed { reason, loses } => {
                if loses && let Some(state) = self.checkpoints.as_mut() {
                    state.disk = Some(offered);
                }
                let backup = if loses {
                    DiskBackup::Lossy
                } else {
                    DiskBackup::Make
                };
                self.refuse_disk(failed_kind, reason, backup);
                false
            }
        }
    }

    /// Why a disk file's world cannot be loaded for want of files.
    fn missing_from(&self, found: &DiskSlot) -> Option<String> {
        match &found.slot.body {
            SlotBody::Document(document) => {
                self.missing_files(document, found.missing_files.as_deref())
            }
            SlotBody::Structured(_) => None,
        }
    }

    /// Why a load cannot take a disk file's world, for what the game's files are now.
    fn unusable_content(&self, found: &DiskSlot) -> Option<String> {
        self.missing_from(found).or_else(|| match &found.slot.body {
            SlotBody::Document(document) => self.broken_ground(document),
            SlotBody::Structured(_) => None,
        })
    }

    /// Loads a named file: [`load_disk_slot`](Engine::load_disk_slot)'s order and refusals, except
    /// that a file of the live world restores without entering the store.
    fn load_file_slot(&mut self, file: String, frame: FrameIndex) -> bool {
        if !self.persisting() {
            let reason = "this host keeps no saves".to_string();
            self.refuse_restore(file, RefusalKind::NoHost, reason);
            return false;
        }
        if self.is_recording() {
            let reason = "a recording is open: stop it before load_file()".to_string();
            let named = self.resolve_file_name(&file);
            self.refuse_file(file, RefusalKind::Recording, reason, DiskBackup::Keep);
            if let Some(state) = self.checkpoints.as_mut() {
                state.unproven.insert(named);
            }
            return false;
        }
        // Below the refusals above: a replay has no file list, so they must name what was asked.
        let file = self.resolve_file_name(&file);
        let target = DiskTarget::File(file.clone());
        let Some(state) = self.checkpoints.as_ref() else {
            return false;
        };
        let (stamp, drift) = (state.stamp.clone(), state.disk_drift);
        let mut wait = LockWait::default();
        let found = match read_slot(self.save_root(), &target, &stamp, drift, &mut wait) {
            Ok(Some(found)) => found,
            Ok(None) => {
                self.remove_file_row(&file);
                let reason = format!("there is no checkpoint file `{file}`");
                self.refuse_restore(file, RefusalKind::Unreadable, reason);
                return false;
            }
            Err(refusal) => {
                let (kind, reason) = (refusal.kind, refusal.reason.clone());
                self.refuse_file(file, kind, reason, refusal.backup());
                return false;
            }
        };
        if let Some(reason) = self.unusable_content(&found) {
            // A file that arrived after the boot has no row to keep its header.
            self.set_file_row(CheckpointFileInfo {
                name: file.clone(),
                refusal: None,
                header: Some(found.header),
            });
            self.refuse_file(file, RefusalKind::MissingFiles, reason, DiskBackup::Lossy);
            return false;
        }
        let (policy, failed_kind) = load_rules(found.migrates);
        let outcome = if found.live {
            match self.restore_slot(file.clone(), &found.slot, frame, policy, true) {
                Ok(migration) => Filed::Restored(migration),
                Err((_, loses)) => self.failed_restore(loses),
            }
        } else {
            self.file_and_restore(&file, &target.label(), found.slot, frame, policy)
        };
        match outcome {
            Filed::Restored(migration) => {
                self.saw(&target, found.hash);
                self.forget_boot(&target);
                if let Some(state) = self.checkpoints.as_mut() {
                    state.last_migration = migration;
                    state.unproven.remove(&file);
                }
                self.set_file_row(CheckpointFileInfo {
                    name: file,
                    refusal: None,
                    header: Some(found.header),
                });
                self.clear_disk_error();
                self.refresh_checkpoints_mirror();
                true
            }
            Filed::Full => false,
            Filed::Unusable(reason) => {
                self.set_file_row(CheckpointFileInfo {
                    name: file.clone(),
                    refusal: None,
                    header: Some(found.header),
                });
                self.refuse_file(file, RefusalKind::MissingFiles, reason, DiskBackup::Lossy);
                false
            }
            Filed::Failed { reason, loses } => {
                let backup = if loses {
                    // A file that arrived after the boot has no row to keep its header.
                    self.set_file_row(CheckpointFileInfo {
                        name: file.clone(),
                        refusal: None,
                        header: Some(found.header),
                    });
                    DiskBackup::Lossy
                } else {
                    DiskBackup::Make
                };
                self.refuse_file(file, failed_kind, reason, backup);
                false
            }
        }
    }

    /// Files a disk file's `slot` in the store under its own name and restores it, reporting the
    /// outcome under `outcome_name`. A failed restore leaves the store as it was.
    fn file_and_restore(
        &mut self,
        outcome_name: &str,
        subject: &str,
        slot: Slot,
        frame: FrameIndex,
        policy: DriftPolicy,
    ) -> Filed {
        let name = slot.info.name.clone();
        let Some(state) = self.checkpoints.as_mut() else {
            return Filed::Full;
        };
        if !state.slots.contains_key(&name) && state.slots.len() >= state.config.max_slots as usize
        {
            let max = state.config.max_slots;
            let diagnostic = Diagnostic::new(
                code::CHECKPOINT_SLOTS_FULL,
                format!("{subject} was not loaded: all {max} slots are held"),
            )
            .with_help(
                "`discard` a slot first, or raise `CheckpointConfig::max_slots`; the file is kept",
            );
            let reason = format!("all {max} slots are held");
            self.refuse_restore(outcome_name.to_string(), RefusalKind::Other, reason);
            self.report_checkpoint(format!("{outcome_name}@{}", frame.as_u64()), diagnostic);
            return Filed::Full;
        }
        let replaced = state.slots.insert(name.clone(), slot.clone());
        let loses = match self.restore_slot(outcome_name.to_string(), &slot, frame, policy, true) {
            Ok(migration) => {
                self.rewrite_migrated_slot(&name, &slot, &migration.entries);
                return Filed::Restored(migration);
            }
            Err((_, loses)) => loses,
        };
        // The restore refused (already reported as `L4204`): the store goes back as it was.
        if let Some(state) = self.checkpoints.as_mut() {
            match replaced {
                Some(previous) => state.slots.insert(name, previous),
                None => state.slots.remove(&name),
            };
        }
        self.failed_restore(loses)
    }

    /// What a load from disk makes of the restore that was just refused.
    fn failed_restore(&self, loses: bool) -> Filed {
        let outcome = self
            .checkpoints
            .as_ref()
            .and_then(|s| s.last_restore.as_ref());
        match outcome {
            Some(RestoreOutcome::Refused {
                kind: RefusalKind::MissingFiles,
                reason,
                ..
            }) => Filed::Unusable(reason.clone()),
            _ => Filed::Failed {
                reason: self.restore_refusal_reason(),
                loses,
            },
        }
    }

    /// Brings the filed slot's document to this build's component shapes, from the world just
    /// restored from it. The old shapes would fail a strict in-memory restore, and a persist would
    /// write them under this build's stamp, which the next load refuses.
    ///
    /// An accepted component holds everything the file's value does. One that gained a field, inside
    /// a list too, has a `ComponentMigrated` entry and is rewritten.
    fn rewrite_migrated_slot(&mut self, name: &str, slot: &Slot, migration: &[RestoreEntry]) {
        let SlotBody::Document(document) = &slot.body else {
            return;
        };
        let Some(document) = rewrite_document(self.registry(), self.world(), document, migration)
        else {
            return;
        };
        if let Some(held) = self
            .checkpoints
            .as_mut()
            .and_then(|state| state.slots.get_mut(name))
        {
            held.body = SlotBody::Document(Arc::new(document));
        }
    }

    /// The reason the last restore was refused.
    fn restore_refusal_reason(&self) -> String {
        match self
            .checkpoints
            .as_ref()
            .and_then(|s| s.last_restore.as_ref())
        {
            Some(RestoreOutcome::Refused { reason, .. }) => reason.clone(),
            _ => "the checkpoint could not be restored".to_string(),
        }
    }

    /// The name a disk refusal reports: the disk slot's own when known. A playback sees no disk
    /// slot, as a replay engine holds none.
    fn disk_refusal_name(&self) -> String {
        self.checkpoints
            .as_ref()
            .filter(|_| !self.is_playback())
            .and_then(|state| state.disk.as_ref())
            .map_or_else(|| DISK_REFUSAL_NAME.to_string(), |info| info.name.clone())
    }

    /// Refuses a `load_disk`: the file's [`reject_disk_file`](Engine::reject_disk_file) plus the
    /// refused restore it answers.
    fn refuse_disk(&mut self, kind: RefusalKind, reason: String, backup: DiskBackup) {
        // Read first: a backup clears `disk`, which names the refusal.
        let name = self.disk_refusal_name();
        let reason = self.reject_disk_file(&DiskTarget::Continue, kind, reason, backup);
        self.refuse_restore(name, kind, reason);
    }

    /// [`refuse_disk`](Engine::refuse_disk) for a `load_file`.
    fn refuse_file(&mut self, file: String, kind: RefusalKind, reason: String, backup: DiskBackup) {
        let target = DiskTarget::File(file.clone());
        let reason = self.reject_disk_file(&target, kind, reason, backup);
        self.refuse_restore(file, kind, reason);
    }

    /// Reports a disk file that cannot be used as an `L4209` on both sinks. With
    /// [`DiskBackup::Make`] it is renamed to `<file>.bak.<hash>` and leaves `disk()` or `files()`;
    /// when that fails, the file could not be read, or with [`DiskBackup::Defer`] or
    /// [`DiskBackup::Lossy`], it is left in place, a named file stays listed with its refusal, and
    /// the next write backs it up.
    /// [`DiskBackup::Keep`] keeps the file. Returns the reason, which says so when the file was
    /// left unbacked.
    fn reject_disk_file(
        &mut self,
        target: &DiskTarget,
        kind: RefusalKind,
        reason: String,
        backup: DiskBackup,
    ) -> String {
        let mut reason = reason;
        let defer = matches!(backup, DiskBackup::Defer | DiskBackup::Lossy);
        let lossy = matches!(backup, DiskBackup::Lossy);
        let (mut pending, unread) = match backup {
            DiskBackup::Keep => (None, None),
            DiskBackup::Make | DiskBackup::Defer | DiskBackup::Lossy => {
                (Some(BackupMode::Move), None)
            }
            DiskBackup::Unread(error) => (Some(BackupMode::Move), Some(error)),
        };
        let wanted = pending.is_some();
        let mut kept = None;
        let mut blocked = None;
        let mut deferred = false;
        if wanted {
            if defer {
                deferred = true;
                let next = match target {
                    DiskTarget::Continue => "persist or discard",
                    DiskTarget::File(_) => "write to it",
                };
                reason =
                    format!("{reason}; it was left in place; the next {next} moves it aside first");
            } else {
                let path = target.path(self.save_root());
                match backup_at_load(&path, &mut pending, unread) {
                    Ok(name) => kept = name,
                    Err(error) if error.deferred => {
                        deferred = true;
                        reason = format!(
                            "{reason}; it was left in place, and the next write to it moves it \
                             aside before writing"
                        );
                    }
                    Err(error) => {
                        reason = format!(
                            "{reason}; the file could not be backed up ({error}), so it was left \
                             in place"
                        );
                        blocked = Some(error.blocked);
                    }
                }
            }
            match target {
                DiskTarget::Continue => {
                    if !self.is_playback()
                        && let Some(state) = self.checkpoints.as_mut()
                    {
                        if !lossy {
                            state.disk = None;
                        }
                        // Moved aside or not, what is at the path is unread.
                        state.disk_backup = Some(BackupMode::Move);
                    }
                }
                DiskTarget::File(name) if pending.is_none() => self.remove_file_row(name),
                DiskTarget::File(name) => {
                    let mut row = self
                        .checkpoints
                        .as_ref()
                        .and_then(|state| state.files.get(name).cloned())
                        .unwrap_or_else(|| CheckpointFileInfo {
                            name: name.clone(),
                            refusal: None,
                            header: None,
                        });
                    row.refusal = Some(kind);
                    self.set_file_row(row);
                }
            }
        }
        let kept = kept.map_or_else(
            || "there was no file left to keep".to_string(),
            |name| format!("the original is kept as `{name}` beside it"),
        );
        let help = match (blocked, target, wanted) {
            (Some(blocked), ..) => left_in_place(&blocked),
            (None, ..) if kind == RefusalKind::MissingFiles => {
                let load = match target {
                    DiskTarget::Continue => "load_disk()",
                    DiskTarget::File(_) => "load_file()",
                };
                format!(
                    "put the named files back or repair them (reinstall or repair the game), \
                     then `{load}` again; the file is kept"
                )
            }
            (None, ..) if deferred => {
                "nothing is required: the next write to it moves it aside before writing"
                    .to_string()
            }
            (None, DiskTarget::Continue, true) => format!("start a new game; {kept}"),
            (None, DiskTarget::Continue, false) => {
                "the file is kept; stop the recording, then `load_disk()` again".to_string()
            }
            (None, DiskTarget::File(_), true) => kept,
            (None, DiskTarget::File(_), false) => {
                "the file is kept; stop the recording, then `load_file()` again".to_string()
            }
        };
        let diagnostic = Diagnostic::new(
            code::CHECKPOINT_DISK_LOAD_REFUSED,
            format!("{} was not loaded: {reason}", target.label()),
        )
        .with_help(help);
        self.report_disk(diagnostic, Some(kind));
        reason
    }

    /// Records a refused restore and re-syncs the resource.
    fn refuse_restore(&mut self, name: String, kind: RefusalKind, reason: String) {
        if let Some(state) = self.checkpoints.as_mut() {
            state.last_restore = Some(RestoreOutcome::Refused { name, kind, reason });
        }
        self.refresh_checkpoints_mirror();
    }

    /// `checkpoint.capture`: captures slot `name` at the current frame, through the code the
    /// `Checkpoints` request drain runs.
    ///
    /// # Errors
    /// `L4210` without checkpoints; else the refusal `capture_slot` reported.
    pub(crate) fn wire_capture(&mut self, name: &str) -> Result<(), Diagnostic> {
        self.require_checkpoints()?;
        let frame = self.frame();
        self.capture_slot(name, frame)?;
        self.refresh_checkpoints_mirror();
        Ok(())
    }

    /// `checkpoint.restore`: restores slot `name` now; the world is replaced before this returns.
    ///
    /// # Errors
    /// `L4210` without checkpoints; `L4202`, `L4200` or `L4204` for a refusal (reported too).
    pub(crate) fn wire_restore(&mut self, name: &str) -> Result<(), Diagnostic> {
        self.require_checkpoints()?;
        let frame = self.frame();
        if let Err(reason) = validate_name(name) {
            return Err(self.invalid_name(name, &reason, frame));
        }
        self.restore_named(name.to_string(), frame)?;
        self.refresh_checkpoints_mirror();
        Ok(())
    }

    /// `checkpoint.discard`: drops slot `name`; an unknown name is ignored.
    ///
    /// # Errors
    /// `L4210` without checkpoints.
    pub(crate) fn wire_discard(&mut self, name: &str) -> Result<(), Diagnostic> {
        self.require_checkpoints()?;
        if let Some(state) = self.checkpoints.as_mut() {
            state.slots.remove(name);
        }
        self.refresh_checkpoints_mirror();
        Ok(())
    }

    /// The store as `checkpoint.*` replies report it: the slots by name, the disk slot a replay does
    /// not see, and the last restore outcome.
    ///
    /// # Errors
    /// `L4210` without checkpoints.
    pub(crate) fn checkpoint_view(&self) -> Result<CheckpointView, Diagnostic> {
        let state = self.checkpoints.as_ref().ok_or_else(not_enabled)?;
        let slots = state.slots.values().map(|slot| slot.info.clone()).collect();
        let disk = state.disk.clone().filter(|_| !self.is_playback());
        Ok((slots, disk, state.last_restore.clone()))
    }

    fn require_checkpoints(&self) -> Result<(), Diagnostic> {
        if self.checkpoints.is_some() {
            Ok(())
        } else {
            Err(not_enabled())
        }
    }

    /// Installs a world rebuilt by [`crate::snapshot::restore_checkpoint`]: the
    /// [`install_restored`](Engine::install_restored) twin that keeps the live session.
    ///
    /// # Errors
    /// Every diagnostic the content-root doc walk collected; the engine is untouched on failure.
    pub(crate) fn install_checkpoint(
        &mut self,
        mut restored: RestoredWorld,
        slot: &Slot,
    ) -> Result<(), Vec<Diagnostic>> {
        self.restore_begin(RestorePhase::Docs);
        let doc_reloads = self.session_doc_reloads().clone();
        let docs = self.prepare_docs_for(restored.driver.world_mut(), &doc_reloads)?;
        // The frame does not move back: the clock gives up the frames since the capture. A slot
        // ahead of the live frame (a disk slot at boot) lifts the driver to it, so none elapse.
        let elapsed = self
            .frame()
            .as_u64()
            .saturating_sub(slot.info.frame.as_u64());
        let game_clock = slot.clock.rebased(elapsed);
        if let Some(physics) = restored
            .driver
            .world_mut()
            .resource_mut::<ludion_physics::PhysicsWorld>()
        {
            physics.skip_frames(elapsed);
        }
        // The replaced library's unrecorded reads must reach the recording: its successor holds
        // those texts and never logs them again.
        self.drain_prefab_texts();
        let prefab_library =
            self.restored_prefab_library(restored.scene_physics.clone(), restored.driver.frame());
        self.restore_end(RestorePhase::Docs);
        self.commit_world(PreparedWorld {
            driver: restored.driver,
            seed: restored.seed,
            scene: restored.scene,
            scene_name: restored.scene_name,
            scene_physics: restored.scene_physics,
            docs,
            prefab_library: Some(prefab_library),
            prefab_placements: Vec::new(),
            base_provenance: None,
            kind: Rebuild::Checkpoint {
                residue: restored.residue,
                authored_names: slot.authored_names.clone(),
                game_clock,
                arrived_by_restart: restored.arrived_by_restart,
                configs: Box::new(restored.configs),
            },
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;
    use crate::player_profile::rename_fails;

    #[test]
    fn names_validate() {
        for ok in ["b_to_c", "A.1-x", &"a".repeat(64)] {
            assert!(validate_name(ok).is_ok(), "{ok}");
        }
        for bad in ["", "a b", "a/b", "é", &"a".repeat(65)] {
            assert!(validate_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn file_names_also_refuse_windows_devices() {
        for bad in ["con", "PRN", "aux", "nul", "Com3.x", "LPT1.a"] {
            assert!(validate_file_name(bad).is_err(), "{bad}");
            assert!(
                validate_name(bad).is_ok(),
                "slot names are unchanged: {bad}"
            );
        }
        for ok in ["com", "com0", "com10", "console", "a.nul"] {
            assert!(validate_file_name(ok).is_ok(), "{ok}");
        }
    }

    fn stamp(version: &str) -> BuildStamp {
        BuildStamp {
            engine_version: version.to_string(),
            game_schema: ludion_protocol::hash::WireHash::of_bytes(b"schema"),
            projectiles: None,
            components: None,
        }
    }

    fn slot() -> Slot {
        let clock = GameClock::default().rebased(3);
        let frame = FrameIndex::new(40);
        Slot {
            info: CheckpointInfo {
                name: "b_to_c".to_string(),
                frame,
                game_frame: clock.game_frame(frame),
                scene: Some("hub".to_string()),
            },
            body: SlotBody::Document(Arc::new(
                serde_json::json!({ "frame": 40, "rng": 3, "game_clock": clock }),
            )),
            clock,
            scene_path: Some("scenes/hub.yaml".to_string()),
            authored_names: ["b".to_string(), "a".to_string()].into_iter().collect(),
            from_save: false,
            base_unedited: None,
            base_scene: None,
        }
    }

    fn document(slot: &Slot) -> Value {
        match &slot.body {
            SlotBody::Document(doc) => (**doc).clone(),
            SlotBody::Structured(_) => panic!("a fixture slot holds a document"),
        }
    }

    /// An empty save root and the disk slot's path under it.
    fn temp_root(label: &str) -> (PathBuf, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("ludion-checkpoint-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("save")).unwrap();
        let path = DiskTarget::Continue.path(&dir);
        (dir, path)
    }

    fn read(root: &Path, version: &str) -> Result<Option<DiskSlot>, Box<DiskRefusal>> {
        read_slot(
            root,
            &DiskTarget::Continue,
            &stamp(version),
            DiskDrift::Refuse,
            &mut LockWait::default(),
        )
    }

    fn refusal(root: &Path, version: &str) -> (RefusalKind, String) {
        let refused = read(root, version).err().expect("refused");
        (refused.kind, refused.reason)
    }

    #[test]
    fn the_envelope_round_trips() {
        let (root, path) = temp_root("round");
        let held = slot();
        let text = encode(
            &held,
            &document(&held),
            &stamp("0.1.0"),
            "",
            false,
            Vec::new(),
        );
        ludion_core::atomic::write_durable(&path, text).unwrap();
        let found = read(&root, "0.1.0").ok().flatten().unwrap().slot;
        assert_eq!(found.info, held.info);
        assert_eq!(document(&found), document(&held));
        assert_eq!(found.scene_path, held.scene_path);
        assert_eq!(found.authored_names, held.authored_names);
        // Written sorted, so the file is canonical.
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("\"authored_names\":[\"a\",\"b\"]")
        );
        remove_file(&root, &DiskTarget::Continue, None).unwrap();
        assert!(matches!(read(&root, "0.1.0"), Ok(None)));
        remove_file(&root, &DiskTarget::Continue, None).unwrap();
    }

    /// The Continue file's bytes: no `summary` and no `live` key.
    #[test]
    fn the_disk_slot_envelope_is_pinned() {
        let held = slot();
        let build = stamp("0.1.0");
        let expected = format!(
            concat!(
                r#"{{"format":1,"build":{{"engine_version":"0.1.0","game_schema":{schema},"#,
                r#""projectiles":null}},"name":"b_to_c","frame":40,"game_frame":{game_frame},"#,
                r#""scene":"hub","scene_path":"scenes/hub.yaml","authored_names":["a","b"],"#,
                r#""body_hash":{body_hash},"head_hash":{head_hash},"missing_files":[],"slot":{slot}}}"#,
                "\n"
            ),
            schema = serde_json::to_string(&build.game_schema).unwrap(),
            game_frame = held.info.game_frame.as_u64(),
            body_hash =
                serde_json::to_string(&WireHash::of_bytes(document(&held).to_string().as_bytes()))
                    .unwrap(),
            head_hash = serde_json::to_string(&head_hash([
                ("name", Some("b_to_c")),
                ("frame", Some("40")),
                ("scene", Some("hub")),
                ("scene_path", Some("scenes/hub.yaml")),
                ("live", Some("false")),
                ("authored_names", Some("2")),
                ("authored_name", Some("a")),
                ("authored_name", Some("b")),
            ]))
            .unwrap(),
            slot = document(&held),
        );
        assert_eq!(
            encode(&held, &document(&held), &build, "", false, Vec::new()),
            expected
        );
    }

    /// A failure here makes every checkpoint saved so far read as damaged.
    #[test]
    fn the_head_hash_of_a_checkpoint_is_pinned() {
        let file = Envelope {
            format: 1,
            build: stamp("0.1.0"),
            name: "b_to_c".to_string(),
            frame: 40,
            game_frame: 37,
            scene: Some("hub".to_string()),
            scene_path: None,
            authored_names: vec!["a".to_string(), "b".to_string()],
            summary: String::new(),
            live: false,
            body_hash: None,
            head_hash: None,
            missing_files: None,
            slot: (),
        };
        assert_eq!(file.hash_of_head().to_string(), "12f2c0956af8d254");
    }

    #[test]
    fn a_garbled_file_is_unreadable() {
        let (root, path) = temp_root("garbled");
        assert!(matches!(read(&root, "0.1.0"), Ok(None)));
        std::fs::write(&path, "not json").unwrap();
        let (kind, err) = refusal(&root, "0.1.0");
        assert_eq!(kind, RefusalKind::Unreadable);
        assert!(err.contains("unreadable"), "{err}");
    }

    #[test]
    fn a_strict_read_refuses_a_newer_format_and_a_foreign_build() {
        let (root, path) = temp_root("strict");
        let text = encode(
            &slot(),
            &document(&slot()),
            &stamp("0.1.0"),
            "",
            false,
            Vec::new(),
        );
        let newer = text.replacen("\"format\":1", "\"format\":2", 1);
        std::fs::write(&path, newer).unwrap();
        let (kind, err) = refusal(&root, "0.1.0");
        assert_eq!(kind, RefusalKind::OtherBuild);
        assert!(err.contains("newer version"), "{err}");

        std::fs::write(&path, text).unwrap();
        let (kind, err) = refusal(&root, "0.2.0");
        assert_eq!(kind, RefusalKind::OtherBuild);
        assert!(err.contains("saved by engine"), "{err}");
    }

    const PHYSICS_SCENE: &str = "\
format: 1
name: unit
seed: 9
physics:
  space: free
entities:
  - name: floor
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 0.0
      Collider:
        shape:
          box:
            half_extents:
              - 6.0
              - 0.5
              - 6.0
        body: static
  - name: crate
    components:
      Transform:
        translation:
          - 0.0
          - 3.0
          - 0.0
      Collider:
        shape:
          box:
            half_extents:
              - 0.5
              - 0.5
              - 0.5
        body:
          rigid:
            mass: 1.0
            friction: 0.5
            restitution: 0.25
  - name: spare
    components:
      Transform:
        translation:
          - 1.0
          - 1.0
          - 1.0
";

    /// The structured slot renders exactly the document `snapshot::capture` takes, and so the same
    /// persisted bytes: physics bodies, a recycled slot and presentation entities included.
    #[test]
    fn a_structured_slot_renders_the_document_capture_takes() {
        let mut engine = Engine::builder().build().expect("boots");
        engine.load_inline_scene(PHYSICS_SCENE).unwrap();
        let spare = engine.world().entities().last().unwrap();
        engine.world_mut().despawn(spare).unwrap();
        for _ in 0..25 {
            engine.advance_live();
        }
        let a = engine.world_mut().spawn();
        engine
            .world_mut()
            .insert(a, ludion_components::Transform::default())
            .unwrap();
        for _ in 0..2 {
            let p = engine.world_mut().spawn_presentation();
            engine
                .world_mut()
                .insert(p, ludion_components::Transform::default())
                .unwrap();
        }

        let structured = crate::snapshot::capture_structured(&engine, Vec::new()).unwrap();
        let rendered = crate::snapshot::structured_document(&engine, &structured).unwrap();
        let captured = crate::snapshot::capture(&engine).unwrap();
        assert_eq!(rendered, captured);
        assert_eq!(rendered.to_string(), captured.to_string());
        assert!(
            captured["physics"].is_string() && captured["presentation"].is_array(),
            "the fixture exercises the solver and the presentation range"
        );

        let slot = Slot {
            body: SlotBody::Structured(Arc::new(structured)),
            ..slot()
        };
        let doc = engine.slot_document(&slot).unwrap();
        assert_eq!(
            encode(&slot, &doc, &stamp("0.1.0"), "", false, Vec::new()),
            encode(&slot, &captured, &stamp("0.1.0"), "", false, Vec::new()),
            "the persisted envelope is byte-identical"
        );
    }

    #[test]
    fn config_bounds() {
        assert!(CheckpointConfig::default().validate().is_ok());
        for max_slots in [0, 65] {
            let error = CheckpointConfig { max_slots }.validate().unwrap_err();
            assert_eq!(error.code, code::CHECKPOINT_CONFIG_INVALID);
        }
        assert!(CheckpointConfig { max_slots: 64 }.validate().is_ok());
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ludion-checkpoint-rename-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn persisting(dir: &Path) -> Engine {
        let mut engine = Engine::builder()
            .project_root(dir)
            .checkpoints(CheckpointConfig::default())
            .persist_profile()
            .build()
            .unwrap();
        engine
            .load_inline_scene("format: 1\nentities: []\n")
            .unwrap();
        ask(&mut engine, |c| c.capture("a"));
        engine
    }

    fn ask(engine: &mut Engine, request: impl FnOnce(&mut Checkpoints)) {
        request(engine.world_mut().resource_mut::<Checkpoints>().unwrap());
        engine.advance_live();
    }

    fn resource(engine: &Engine) -> &Checkpoints {
        engine.world().resource::<Checkpoints>().unwrap()
    }

    /// The contents of the backups beside `path`.
    fn backups(path: &Path) -> Vec<Vec<u8>> {
        let mut found: Vec<Vec<u8>> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|found| found.to_string_lossy().contains(".bak."))
            .map(|found| std::fs::read(found).unwrap())
            .collect();
        found.sort();
        found
    }

    fn arrived(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"synced in").unwrap();
    }

    #[test]
    fn a_disk_slot_rename_that_fails_puts_the_file_back() {
        let dir = scratch("slot");
        let path = dir.join("save/checkpoint.json");
        arrived(&path);
        // A backup blocked at the start is still due at the first persist.
        let hash = ludion_assets::content_hash(b"synced in");
        let block = path.with_file_name(format!("checkpoint.json.bak.{hash:016x}"));
        std::fs::create_dir(&block).unwrap();
        let mut engine = persisting(&dir);
        std::fs::remove_dir(&block).unwrap();

        rename_fails::during(rename_fails::plainly, || {
            ask(&mut engine, |c| c.persist("a"));
        });
        assert_eq!(std::fs::read(&path).unwrap(), b"synced in");
        assert!(backups(&path).is_empty());
        let error = resource(&engine).disk_error().expect("the failed write");
        assert!(format!("{error:?}").contains("still in place"), "{error:?}");

        ask(&mut engine, |c| c.persist("a"));
        assert_eq!(backups(&path), [b"synced in".to_vec()]);
    }

    #[test]
    fn a_named_file_rename_that_fails_puts_the_file_back() {
        let dir = scratch("named");
        let path = dir.join("save/checkpoints/one.json");
        let mut engine = persisting(&dir);
        ask(&mut engine, |c| c.persist_file("one", "one"));
        std::fs::write(&path, b"synced in").unwrap();
        ask(&mut engine, |c| c.load_file("one"));
        assert!(resource(&engine).file("one").is_none(), "refused and moved");
        std::fs::write(&path, b"synced in again").unwrap();

        rename_fails::during(rename_fails::plainly, || {
            ask(&mut engine, |c| c.persist_file("one", "one"));
        });
        assert_eq!(std::fs::read(&path).unwrap(), b"synced in again");
        assert_eq!(backups(&path), [b"synced in".to_vec()]);
    }

    #[test]
    fn a_replaced_disk_slot_that_cannot_be_put_back_is_no_longer_offered() {
        let dir = scratch("slot-gone");
        let path = dir.join("save/checkpoint.json");
        let mut engine = persisting(&dir);
        ask(&mut engine, |c| c.persist("a"));
        std::fs::write(&path, b"synced in").unwrap();

        rename_fails::during(rename_fails::after_the_backup_went, || {
            ask(&mut engine, |c| c.persist("a"));
        });

        assert!(!path.exists());
        assert!(resource(&engine).disk().is_none());
    }

    /// Writes `file` as this build does, then gives it another build's stamp. Returns its bytes.
    fn written_by_another_build(
        dir: &Path,
        file: &Path,
        write: impl FnOnce(&mut Checkpoints),
    ) -> Vec<u8> {
        ask(&mut persisting(dir), write);
        let text = std::fs::read_to_string(file).unwrap();
        let envelope: Value = serde_json::from_str(&text).unwrap();
        let own = envelope["build"]["game_schema"].to_string();
        let other = serde_json::to_string(&WireHash::of_bytes(b"older")).unwrap();
        std::fs::write(file, text.replacen(&own, &other, 1)).unwrap();
        std::fs::read(file).unwrap()
    }

    #[test]
    fn a_failed_write_over_another_builds_file_leaves_its_backup_due() {
        type Write = fn(&mut Checkpoints);
        let cases: [(&str, &str, Write); 2] = [
            ("unproven-slot", "save/checkpoint.json", |c| c.persist("a")),
            ("unproven-named", "save/checkpoints/one.json", |c| {
                c.persist_file("one", "one");
            }),
        ];
        for (label, relative, write) in cases {
            let dir = ludion_testkit::ScratchDir::new(&format!("checkpoint-{label}"));
            let path = dir.join(relative);
            let old = written_by_another_build(&dir, &path, write);
            let mut engine = Engine::builder()
                .project_root(dir.path())
                .checkpoints(CheckpointConfig::default())
                .checkpoint_disk_drift(DiskDrift::Migrate)
                .persist_profile()
                .build()
                .unwrap();
            engine
                .load_inline_scene("format: 1\nentities: []\n")
                .unwrap();
            ask(&mut engine, |c| c.capture("a"));

            rename_fails::during(rename_fails::plainly, || ask(&mut engine, write));
            assert_eq!(std::fs::read(&path).unwrap(), old, "{label}");
            assert!(backups(&path).is_empty(), "{label}");

            ask(&mut engine, write);
            assert_eq!(backups(&path), [old], "{label}");
        }
    }

    #[test]
    fn a_disk_slot_that_arrived_during_a_failed_rename_is_backed_up_next() {
        let dir = scratch("slot-arrived");
        let path = dir.join("save/checkpoint.json");
        let mut engine = persisting(&dir);
        arrived(&path);

        rename_fails::during(rename_fails::after_a_file_arrived, || {
            ask(&mut engine, |c| c.persist("a"));
        });
        assert_eq!(std::fs::read(&path).unwrap(), b"arrived");
        ask(&mut engine, |c| c.persist("a"));

        assert_eq!(backups(&path), [b"arrived".to_vec(), b"synced in".to_vec()]);
    }

    #[test]
    fn a_disk_slot_that_arrived_over_a_replaced_one_is_backed_up_too() {
        let dir = scratch("slot-third");
        let path = dir.join("save/checkpoint.json");
        let mut engine = persisting(&dir);
        ask(&mut engine, |c| c.persist("a"));
        std::fs::write(&path, b"synced in").unwrap();

        rename_fails::during(rename_fails::after_a_file_arrived, || {
            ask(&mut engine, |c| c.persist("a"));
        });
        ask(&mut engine, |c| c.persist("a"));

        assert_eq!(backups(&path), [b"arrived".to_vec(), b"synced in".to_vec()]);
    }

    #[test]
    fn a_rewritten_slot_body_moves_no_digest() {
        let slot = |hp: u32| {
            let parts = SlotParts {
                name: "a".into(),
                frame: 7,
                scene: Some("hub".into()),
                scene_path: Some("hub.yaml".into()),
                authored_names: vec!["door".into()],
                document: serde_json::json!({ "entities": [{ "hp": hp }] }),
                from_save: true,
            };
            BTreeMap::from([("a".to_string(), slot_from_parts(parts).unwrap())])
        };
        assert_eq!(slots_digest(&slot(1)), slots_digest(&slot(2)));
    }
}
