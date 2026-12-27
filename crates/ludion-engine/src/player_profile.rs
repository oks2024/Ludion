//! Player profiles: a game registers one serde save-state type ([`EngineBuilder::profile`]) and gets
//! a [`Profile<P>`] resource that boot loads from `save/profile.yaml`, migrates leniently across
//! schema drift, and persists back to disk (Phase 16 / E5, `Plan/phase-16-profile.md`).
//!
//! This is the singleton analog of the [`DocKind`](crate::docs)/[`DocStore`](crate::DocStore)
//! machinery: where a data-doc kind loads a *collection* of authored `*.yaml` under the content root
//! into a `DocStore<T>`, a profile loads *one* `save/profile.yaml` into a `Profile<P>` resource that
//! the sim mutates. The two diverge in one crucial way — a data-doc is authored content an agent must
//! fix, so [`ludion_scene::check_doc`] hard-rejects any drift; a profile is a *player's* accumulated
//! save, so it must **migrate**, not reject. The lenient load ([`ProfileKind::load`]) fills fields the
//! game added from serde defaults, drops fields the game removed, and, when the file cannot be honored
//! at all (a bad envelope, a retyped field, a newer-than-engine `format`), **backs it up** and starts
//! a fresh default — never a crash, never a hard reject, never a destroyed save. The changes are
//! returned as a [`ProfileMigration`] the host prints and tests inspect.
//!
//! Like [`DocKind`](crate::docs), a [`ProfileKind`] is `(schema + monomorphized fn pointers)` held
//! persistently on the [`Engine`](crate::Engine) and re-run after every world reset (the
//! `install_audio_queue` mold), so `ludion-scene`/the engine core never name the concrete `P` — this
//! module owns the one place `P`'s fields are known.
//!
//! [`EngineBuilder::profile`]: crate::EngineBuilder::profile

use std::any::Any;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::time::FrameIndex;
use ludion_ecs::World;
use ludion_protocol::hash::WireHash;
use ludion_protocol::profile::{ProfileMigration, ProfileMigrationEntry};
use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// The profile document `format:` version this engine build reads and writes. A file declaring a
/// **newer** format than this is defaulted, and backed up by a persisting engine (an older build must
/// not silently downgrade a save a newer build wrote).
const PROFILE_FORMAT: u64 = 1;

/// The default save location, resolved relative to the save root (default: the project root — the
/// scene's directory). Overridable with
/// [`EngineBuilder::profile_path`](crate::EngineBuilder::profile_path).
const DEFAULT_PROFILE_PATH: &str = "save/profile.yaml";

/// A younger temp may belong to a process that is still writing it.
const STALE_TEMP_AGE: Duration = Duration::from_secs(60 * 60);

/// Removes another process's temp once it is older than [`STALE_TEMP_AGE`]; an unreadable or future
/// modification time counts as fresh. A failure only leaves debris, so it reports nothing.
pub(crate) fn remove_stale_temp(temp: &Path) {
    // The age of debris beside a save; never reaches the sim or a hash.
    #[allow(clippy::disallowed_methods)]
    let now = SystemTime::now();
    let stale = std::fs::metadata(temp)
        .and_then(|metadata| metadata.modified())
        .is_ok_and(|modified| {
            now.duration_since(modified)
                .is_ok_and(|age| age > STALE_TEMP_AGE)
        });
    if stale {
        let _ = std::fs::remove_file(temp);
    }
}

/// Removes the stale temps of other processes' interrupted saves beside `path`; not recursive.
pub(crate) fn sweep_temps(path: &Path) {
    let (Some(file_name), Some(parent)) = (path.file_name(), path.parent()) else {
        return;
    };
    let file_name = file_name.to_string_lossy();
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if ludion_core::atomic::is_foreign_temp_name_for(&name.to_string_lossy(), &file_name) {
            remove_stale_temp(&entry.path());
        }
    }
}

/// The default profile path (`save/profile.yaml`) as a [`PathBuf`], for the builder to fall back on.
pub(crate) fn default_profile_rel_path() -> PathBuf {
    PathBuf::from(DEFAULT_PROFILE_PATH)
}

/// A game's persistent player save state, held as a world resource: the `P` value plus a `dirty`
/// flag a game sets by calling [`save`](Profile::save).
///
/// A resource, not a component: like [`DocStore`](crate::DocStore) it never enters the `WorldHash`
/// and trips no drift gate — its numbers reach the hash only through the components a game's systems
/// derive from it (an unlock spawning a different starting entity), which is exactly why the
/// profile-at-start must travel in a replay for reproducibility. A game reads it with
/// `world.resource::<Profile<P>>()` and mutates it with `world.resource_mut::<Profile<P>>()`.
///
/// The `dirty` flag is the save request: a system that changes the profile and wants it persisted
/// calls [`save`](Profile::save); the engine drains the flag at the frame boundary and (when
/// persistence is enabled) writes the file crash-durably.
///
/// # Example
/// ```
/// use ludion_engine::{Engine, Profile};
/// use schemars::JsonSchema;
/// use serde::{Deserialize, Serialize};
///
/// #[derive(Serialize, Deserialize, JsonSchema, Default)]
/// struct Save {
///     unlocked_crossbow: bool,
///     runs: u32,
/// }
///
/// # let dir = std::env::temp_dir().join(format!("ludion-profile-doc-{}", std::process::id()));
/// # let _ = std::fs::remove_dir_all(&dir);
/// let mut engine = Engine::builder()
///     .profile::<Save>()
///     .project_root(&dir)
///     .build()
///     .unwrap();
///
/// // No file on disk yet → the profile starts from `Default`, and the load is clean.
/// let save = engine.world().resource::<Profile<Save>>().unwrap();
/// assert_eq!(save.get().runs, 0);
/// assert!(engine.profile_migration().is_clean());
/// # let _ = std::fs::remove_dir_all(&dir);
/// ```
pub struct Profile<P> {
    value: P,
    /// Whether a game system has requested this profile be saved since the last drain. Taken and
    /// cleared by the engine's frame-boundary save drain.
    pub(crate) dirty: bool,
}

impl<P> Profile<P> {
    /// A fresh, not-yet-dirty profile wrapping `value`.
    pub(crate) fn new(value: P) -> Self {
        Profile {
            value,
            dirty: false,
        }
    }

    /// The saved state, for reading.
    pub fn get(&self) -> &P {
        &self.value
    }

    /// The saved state, for mutation. Changing it does **not** by itself request a save — call
    /// [`save`](Profile::save) to mark the profile for persistence at the next frame boundary.
    pub fn get_mut(&mut self) -> &mut P {
        &mut self.value
    }

    /// Requests that this profile be persisted: sets the `dirty` flag the engine drains at the frame
    /// boundary. Idempotent within a frame — several `save()` calls collapse into one write.
    pub fn save(&mut self) {
        self.dirty = true;
    }
}

/// What the last load of the profile from disk did to it, so a game can tell the player. A
/// resource, installed beside [`Profile`] by every world build; never hashed or snapshotted. A
/// restore or a scene switch keeps the last disk report.
///
/// A replay and an in-place playback see an empty report, so read it before a recording starts: a
/// system that acts on it during one makes a replay that diverges.
///
/// # Example
/// ```
/// use ludion_ecs::World;
/// use ludion_engine::{ProfileLoad, ProfileMigrationEntry};
///
/// /// Whether the save could not be honored and the game started fresh.
/// fn was_reset(world: &World) -> bool {
///     world.resource::<ProfileLoad>().is_some_and(|load| {
///         load.migration()
///             .entries
///             .iter()
///             .any(|entry| matches!(entry, ProfileMigrationEntry::Reset { .. }))
///     })
/// }
/// ```
pub struct ProfileLoad {
    migration: ProfileMigration,
}

impl ProfileLoad {
    /// `replayed`: the world a replay runs in sees no disk state.
    pub(crate) fn mirror(disk: &ProfileMigration, replayed: bool) -> Self {
        ProfileLoad {
            migration: if replayed {
                ProfileMigration::default()
            } else {
                disk.clone()
            },
        }
    }

    /// The fields filled or dropped, or the reset, of the last load from disk. Empty for a first
    /// boot or a lossless load.
    pub fn migration(&self) -> &ProfileMigration {
        &self.migration
    }
}

/// One drained profile-save request, stamped with the frame during which a game system called
/// [`Profile::save`].
///
/// The engine's [profile save log](crate::Engine::profile_save_log) is a bounded `VecDeque` of these, in request
/// order — the [`AudioLogEntry`](crate::AudioLogEntry) mold. Like audio, a save request is a pure
/// function of the sim, so a replay regenerates the identical stream and it is never recorded; several
/// `save()` calls within one frame collapse into a single entry (one drain per frame boundary).
#[derive(Clone, Debug, PartialEq)]
pub struct ProfileSaveEntry {
    /// The frame whose systems requested the save.
    pub frame: FrameIndex,
}

/// What the non-generic file resolution decided the monomorphized installer should do — the seam
/// between the P-agnostic IO ([`resolve_profile_source`]) and the P-typed install
/// ([`install_profile_resource`]).
enum ProfileSource {
    /// No file on disk (first boot) — load `P::default()`, a clean report. Not an error, not a reset.
    Default,
    /// The file existed and its `format`/`kind` envelope parsed with an acceptable version — hand its
    /// stripped field map to serde. A `from_value` failure here (a retyped field) triggers the
    /// installer's own backup. `damaged` is a file that does not match its checksum.
    Fields { fields: Value, damaged: bool },
    /// The file could not be honored at all (a bad envelope, an unreadable file, or a newer-than-
    /// engine `format`) and has already been backed up (or left in place with an empty `backup`) —
    /// load `P::default()` and report the reset.
    Reset {
        backup: String,
        reason: String,
        pending: Option<BackupMode>,
    },
}

/// A profile kind's monomorphized installer: build a `Profile<P>` from the resolved source (or
/// `P::default()`), insert it into the world, and return the migration report and the backup the
/// file still needs. The `bool` is whether the file may be backed up (a persisting engine).
type ProfileInstaller =
    fn(&mut World, &Path, ProfileSource, bool) -> (ProfileMigration, Option<BackupMode>);

/// A profile kind's monomorphized install-from-text path: parse engine-emitted canonical profile
/// `text` and build a `Profile<P>` from it (or `P::default()` on any failure), never touching disk —
/// the replay-header / snapshot-keyframe continuation seam ([`install_profile_from_text_resource`]).
type ProfileTextInstaller = fn(&mut World, &str) -> (ProfileMigration, Option<Vec<String>>);

/// A profile kind's monomorphized emitter: read the live `Profile<P>` and render it to canonical text
/// via [`ludion_scene::emit_doc`] with `kind: profile`. The frame-boundary save drain's renderer.
type ProfileEmitter = fn(&World, &Value) -> Option<String>;

/// A profile kind's monomorphized dirty-flag drain: clear the live `Profile<P>`'s save-request flag
/// and report whether a save was requested since the last drain (false if the resource is absent).
/// The seam the engine's [`drain_profile`](crate::Engine) reads without naming `P`.
type ProfileDirtyTaker = fn(&mut World) -> bool;

/// A `Profile<P>` out of its world, on the way to another.
pub(crate) type CarriedProfile = Box<dyn Any + Send + Sync>;

/// The one registered profile type, held persistently on the [`Engine`](crate::Engine): its captured
/// schema and monomorphized `fn` pointers. The singleton analog of [`DocKind`](crate::docs::DocKind)
/// — a `fn` pointer is `Copy`, so the registration survives the `SimDriver` resource wipe and the
/// engine re-runs it after every world reset.
///
/// A profile type with a top-level `format` or `kind` field is refused when the engine is built
/// (`L1257`): it would collide with the envelope.
pub(crate) struct ProfileKind {
    /// The captured `schema_for!(P)`, used by [`emit`](ProfileKind::emit) to write fields in schema
    /// order.
    schema: Value,
    install: ProfileInstaller,
    install_text: ProfileTextInstaller,
    emit: ProfileEmitter,
    take_dirty: ProfileDirtyTaker,
    unfit: fn(&World) -> Vec<(String, f64)>,
    default_unfit: fn() -> Vec<(String, f64)>,
    take: fn(&mut World) -> Option<CarriedProfile>,
    put: fn(&mut World, CarriedProfile),
}

impl ProfileKind {
    /// The captured `schema_for!(P)`.
    pub(crate) fn schema(&self) -> &Value {
        &self.schema
    }

    /// Captures a profile type's `(schema, monomorphized installer/emitter)` — the value
    /// [`EngineBuilder::profile`](crate::EngineBuilder::profile) records.
    pub(crate) fn new<P>() -> Self
    where
        P: Serialize + DeserializeOwned + JsonSchema + Default + Send + Sync + 'static,
    {
        ProfileKind {
            schema: serde_json::to_value(schemars::schema_for!(P))
                .expect("a schemars JSON Schema always serializes to a JSON value"),
            install: install_profile_resource::<P>,
            install_text: install_profile_from_text_resource::<P>,
            emit: emit_profile::<P>,
            take_dirty: take_profile_dirty::<P>,
            unfit: profile_unfit::<P>,
            default_unfit: default_unfit::<P>,
            take: take_profile::<P>,
            put: put_profile::<P>,
        }
    }

    /// Loads the profile at `path` into `world`, returning the lenient migration report. A missing
    /// file is a silent load-or-default (first boot, clean report); an unloadable one is defaulted (an
    /// `L1121` [`Reset`](ProfileMigrationEntry::Reset) entry). A *persisting* engine (`backup`) also
    /// renames the file aside; any other engine leaves it in place and reports an empty `backup`, so
    /// a test or replay never moves the developer's save. Never panics on file contents.
    ///
    /// The [`BackupMode`] is `Some` when [`settle_backup`] must succeed before anything replaces
    /// what is at `path`. Persisting only: nothing there has been read (no file, or a bad one that
    /// was moved aside or could not be), or fields were dropped, which a save would rewrite without,
    /// so the file is copied first.
    pub(crate) fn load(
        &self,
        path: &Path,
        world: &mut World,
        backup: bool,
        seen: &mut Seen,
        wait: &mut LockWait,
    ) -> (ProfileMigration, Option<BackupMode>) {
        let source = resolve_profile_source(path, backup, seen, wait);
        (self.install)(world, path, source, backup)
    }

    /// Installs the clean first-boot default at `path`, never reading disk: what a replay gets when
    /// its recording carries no profile text.
    pub(crate) fn load_default(&self, path: &Path, world: &mut World) -> ProfileMigration {
        (self.install)(world, path, ProfileSource::Default, false).0
    }

    /// Installs the profile directly from engine-emitted canonical `text` (a replay header's or a
    /// snapshot keyframe's embedded profile-at-start), never reading disk. The text normally
    /// round-trips exactly, so the report is usually clean; a build whose `P` drifted from the embedded
    /// text still migrates leniently (filled/dropped fields reported), and unparseable text falls back
    /// to `P::default()` with an `L1121` [`Reset`](ProfileMigrationEntry::Reset) carrying an empty
    /// `backup` (there is no on-disk file to preserve). Never panics on the text's contents.
    ///
    /// Also returns `Some` when a value of the text was given up for a default, so that the file
    /// is to be copied before it is next written: the fields that did, which the report lists among
    /// those it filled, or none for a profile reset whole.
    pub(crate) fn load_text(
        &self,
        text: &str,
        world: &mut World,
    ) -> (ProfileMigration, Option<Vec<String>>) {
        (self.install_text)(world, text)
    }

    /// Renders the live `Profile<P>` to canonical profile text (`kind: profile`), or `None` if no
    /// profile resource is installed. The frame-boundary save drain's renderer.
    pub(crate) fn emit(&self, world: &World) -> Option<String> {
        (self.emit)(world, &self.schema)
    }

    /// The live profile's infinite floats and NaNs that its text does not keep.
    pub(crate) fn unfit(&self, world: &World) -> Vec<(String, f64)> {
        (self.unfit)(world)
    }

    /// [`unfit`](ProfileKind::unfit) of `P::default()`, which the build refuses.
    pub(crate) fn default_unfit(&self) -> Vec<(String, f64)> {
        (self.default_unfit)()
    }

    /// Takes the profile out of `world`, as the value it is.
    pub(crate) fn take(&self, world: &mut World) -> Option<CarriedProfile> {
        (self.take)(world)
    }

    /// Puts a [`take`](ProfileKind::take)n profile into `world`, with no save pending, as a load
    /// leaves it.
    pub(crate) fn put(&self, world: &mut World, profile: CarriedProfile) {
        (self.put)(world, profile);
    }

    /// Clears the live `Profile<P>`'s save-request flag, returning whether a save was requested since
    /// the last drain (false with no profile resource). The frame-boundary save drain's seam.
    pub(crate) fn take_dirty(&self, world: &mut World) -> bool {
        (self.take_dirty)(world)
    }
}

/// Resolves the on-disk profile at `path` into the installer's [`ProfileSource`] — the P-agnostic
/// half of the load. A missing file is [`Default`](ProfileSource::Default) (first boot); a bad
/// envelope, an unreadable file, or a newer-than-engine `format` is backed up (when `backup`) and
/// reported as a [`Reset`](ProfileSource::Reset); a well-formed envelope hands its stripped fields to
/// the installer.
fn resolve_profile_source(
    path: &Path,
    backup: bool,
    seen: &mut Seen,
    wait: &mut LockWait,
) -> ProfileSource {
    seen.read(None);
    let text = match read_player_file(path, wait) {
        PlayerFile::Text(text) => text,
        // A missing file is the common first-boot case: load-or-default silently, no reset.
        PlayerFile::Missing => return ProfileSource::Default,
        // Invalid UTF-8 is bytes that can be kept; a failed read leaves the file alone.
        PlayerFile::NotText(error) => {
            return reset_by_backup(path, unreadable_profile(&error), backup, None);
        }
        PlayerFile::Unread(error) => {
            return reset_by_backup(path, unreadable_profile(&error), backup, Some(error));
        }
    };
    match ludion_scene::open_profile(&text) {
        Err(diagnostics) => reset_by_backup(path, join_reasons(&diagnostics), backup, None),
        Ok(envelope) if envelope.format > PROFILE_FORMAT => reset_by_backup(
            path,
            format!(
                "the profile declares `format: {}`, newer than this build reads (format {PROFILE_FORMAT}); \
                 an older build must not overwrite a newer save",
                envelope.format
            ),
            backup,
            None,
        ),
        Ok(envelope) => {
            // A value the type then rejects is marked, and a due mark wins.
            seen.read(Some(text.as_bytes()));
            ProfileSource::Fields {
                fields: envelope.fields,
                damaged: check_checksum(&text) == Checksum::Mismatch,
            }
        }
    }
}

fn unreadable_profile(error: &io::Error) -> String {
    format!("the profile file could not be read: {error}")
}

/// The [`Reset`](ProfileSource::Reset) source for an unloadable file at `path`: see [`back_up_or_keep`].
fn reset_by_backup(
    path: &Path,
    reason: String,
    backup: bool,
    unread: Option<io::Error>,
) -> ProfileSource {
    let (backup, reason, pending) = back_up_or_keep(path, reason, backup, unread);
    ProfileSource::Reset {
        backup,
        reason,
        pending,
    }
}

/// Backs up the file at `path` when `backup` is set, returning the name and reason a
/// [`Reset`](ProfileMigrationEntry::Reset) carries, plus the backup still pending. Without `backup`
/// (an engine that does not persist) the file is left in place with an empty name. A failed backup
/// also leaves it in place: the game boots on a default profile and the next save retries.
/// `unread` is the error of a load that could not read the file.
fn back_up_or_keep(
    path: &Path,
    reason: String,
    backup: bool,
    unread: Option<io::Error>,
) -> (String, String, Option<BackupMode>) {
    if !backup {
        return (
            String::new(),
            format!("{reason}; profile persistence is off, so the file was left in place"),
            None,
        );
    }
    // Moved aside, gone or still there: nothing at `path` has been read, so the mark stays.
    let pending = Some(BackupMode::Move);
    match backup_at_load(path, &mut pending.clone(), unread) {
        Ok(name) => (name.unwrap_or_default(), reason, pending),
        Err(error) if error.deferred => (
            String::new(),
            format!(
                "{reason}; it was left in place, and the next `profile.save()` moves it aside \
                 before writing"
            ),
            pending,
        ),
        Err(error) => (
            String::new(),
            format!(
                "{reason}; the original could not be backed up ({error}), so it was left in place; \
                 move `{}` away and the next `profile.save()` retries the backup; check the save \
                 location is writable",
                error.blocked.display()
            ),
            pending,
        ),
    }
}

/// How [`backup_file`] keeps a player file that the next save would destroy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BackupMode {
    /// The file is unusable: move it aside.
    Move,
    /// The file is usable but a save would drop part of it: leave it and copy it.
    Copy,
}

/// When a backup is made. It matters for a file that cannot be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BackupAt {
    /// While loading: the file stays where it is, so a passing error costs nothing.
    Load,
    /// Before the file is replaced or deleted: the last chance to keep it.
    Write,
}

/// Keeps the bytes at `path` in a content-hashed sibling `<name>.bak.<hash>` (e.g.
/// `profile.yaml.bak.3f9a…`) and returns the backup file name, or `Ok(None)` when there is no file
/// at `path`. The hash is [`ludion_assets::content_hash`] (xxh3) of the file's bytes, so the same
/// corrupt save always backs up to the same name (no timestamp non-determinism) and two distinct
/// corrupt saves never collide. A file that cannot be read has no hash: [`BackupMode::Move`] at
/// [`BackupAt::Write`] moves it to the first free `<name>.bak.unread-<n>`, and every other request
/// fails. A file another process takes before it is moved is no failure: `path` is looked at again,
/// up to [`BACKUP_ROUNDS`] times.
pub(crate) fn backup_file(
    path: &Path,
    mode: BackupMode,
    at: BackupAt,
) -> Result<Option<String>, BackupError> {
    backup_file_with(path, mode, at, |from, to| std::fs::rename(from, to))
}

/// [`backup_file`] with the rename that moves the file aside: a test takes or replaces the file
/// there, as another process can.
fn backup_file_with(
    path: &Path,
    mode: BackupMode,
    at: BackupAt,
    mut rename: impl FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<Option<String>, BackupError> {
    let mut round = 1;
    loop {
        match back_up_once(path, mode, at, &mut rename) {
            Err(error) if error.taken && round < BACKUP_ROUNDS => round += 1,
            made => return made,
        }
    }
}

const BACKUP_ROUNDS: u32 = 4;

fn back_up_once(
    path: &Path,
    mode: BackupMode,
    at: BackupAt,
    rename: &mut impl FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<Option<String>, BackupError> {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("save");
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return match (mode, at) {
                (BackupMode::Move, BackupAt::Write) => {
                    move_unread(path, file_name, rename).map(Some)
                }
                (BackupMode::Move, BackupAt::Load) => Err(BackupError::unread(path, error)),
                (BackupMode::Copy, _) => Err(BackupError::new(path, None, error)),
            };
        }
    };
    let backup_name = backup_name(file_name, &bytes);
    let backup = path.with_file_name(&backup_name);
    let made = match mode {
        BackupMode::Move => rename(path, &backup),
        BackupMode::Copy => write_copy(&backup, &bytes),
    };
    let made = made.or_else(|error| {
        // The copy exists, so the write over the file loses nothing.
        if at == BackupAt::Write && std::fs::read(&backup).is_ok_and(|held| held == bytes) {
            Ok(())
        } else {
            Err(error)
        }
    });
    made.map_err(|error| match mode {
        BackupMode::Move => BackupError::rename(path, &backup, error),
        BackupMode::Copy => BackupError::new(path, Some(&backup), error),
    })?;
    Ok(Some(backup_name))
}

/// Writes the copy unless it is already there whole.
fn write_copy(backup: &Path, bytes: &[u8]) -> io::Result<()> {
    if std::fs::read(backup).is_ok_and(|held| held == bytes) {
        return Ok(());
    }
    ludion_core::atomic::write_durable(backup, bytes)
}

/// [`BackupMode::Copy`] of the bytes at `from`, under the name a backup of `of` would have: for a
/// file set aside under another name. Returns the backup's file name.
pub(crate) fn copy_backup_of(from: &Path, of: &Path) -> Result<String, BackupError> {
    let file_name = of
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("save");
    let bytes = std::fs::read(from).map_err(|error| BackupError::new(from, None, error))?;
    let name = backup_name(file_name, &bytes);
    let backup = of.with_file_name(&name);
    write_copy(&backup, &bytes).map_err(|error| BackupError::new(of, Some(&backup), error))?;
    Ok(name)
}

fn backup_name(file_name: &str, bytes: &[u8]) -> String {
    let hash = ludion_assets::content_hash(bytes);
    format!("{file_name}.bak.{hash:016x}")
}

/// Deletes the player file at `path` after the backup step answered `backup`. A backup moves the
/// file, so what stands there after one is deleted only while it holds the copy's bytes (the copy
/// already stood there and the rename failed): anything else has not been read, and stays.
pub(crate) fn remove_after_backup(path: &Path, backup: Option<&str>) -> io::Result<()> {
    if let Some(backup) = backup {
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("save");
        if !std::fs::read(path).is_ok_and(|bytes| backup_name(file_name, &bytes) == backup) {
            return Ok(());
        }
    }
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Renames the file at `path` to the first `<file_name>.bak.unread-<n>` nothing stands at. A folder
/// is refused: it is not a player file.
fn move_unread(
    path: &Path,
    file_name: &str,
    rename: &mut impl FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<String, BackupError> {
    if is_folder(path) {
        let error = io::Error::from(io::ErrorKind::IsADirectory);
        return Err(BackupError::new(path, None, error));
    }
    let mut n = 1u32;
    loop {
        let name = format!("{file_name}.bak.unread-{n}");
        let backup = path.with_file_name(&name);
        match std::fs::symlink_metadata(&backup) {
            Ok(_) => n += 1,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return match rename(path, &backup) {
                    Ok(()) => Ok(name),
                    Err(error) => Err(BackupError::rename(path, &backup, error)),
                };
            }
            Err(error) => return Err(BackupError::new(path, None, error)),
        }
    }
}

/// A backup that failed. It displays as the IO error.
#[derive(Debug)]
pub(crate) struct BackupError {
    /// What to move away so that a retry can succeed: the backup path when something stands there,
    /// else the player's file.
    pub blocked: PathBuf,
    /// Nothing was tried: a load could not read the file, and the next write moves it aside.
    pub deferred: bool,
    /// The rename found no file, so another process may have taken it.
    taken: bool,
    error: io::Error,
}

impl BackupError {
    fn new(file: &Path, backup: Option<&Path>, error: io::Error) -> Self {
        let blocked = backup
            .filter(|path| std::fs::symlink_metadata(path).is_ok())
            .unwrap_or(file)
            .to_path_buf();
        BackupError {
            blocked,
            deferred: false,
            taken: false,
            error,
        }
    }

    fn rename(file: &Path, backup: &Path, error: io::Error) -> Self {
        BackupError {
            taken: error.kind() == io::ErrorKind::NotFound,
            ..Self::new(file, Some(backup), error)
        }
    }

    /// The load-time answer for a file that cannot be read. A folder is in the way of the next
    /// write too, so nothing is put off.
    fn unread(file: &Path, error: io::Error) -> Self {
        BackupError {
            deferred: !is_folder(file),
            ..Self::new(file, None, error)
        }
    }
}

fn is_folder(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|found| found.is_dir())
}

impl std::fmt::Display for BackupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}

/// Makes the backup `pending` asks for and clears it, returning the name of the backup made. `Err`:
/// nothing may be written to `path`, and `pending` stays for the next write to retry.
pub(crate) fn settle_backup(
    path: &Path,
    pending: &mut Option<BackupMode>,
    at: BackupAt,
) -> Result<Option<String>, BackupError> {
    let Some(mode) = *pending else {
        return Ok(None);
    };
    let name = backup_file(path, mode, at)?;
    *pending = None;
    Ok(name)
}

/// What this session last read as good or wrote at a player file's path, so that a file another
/// program put there is kept before it is destroyed: once per session and file.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Seen {
    /// The content hash of those bytes.
    pub known: Option<u64>,
    /// A replaced file was already kept.
    kept: bool,
}

impl Seen {
    /// A load accepted `bytes`, or found nothing it could accept.
    pub fn read(&mut self, bytes: Option<&[u8]>) {
        self.known = bytes.map(ludion_assets::content_hash);
    }

    /// [`settle_backup`] before `path` is replaced or deleted. With no backup `pending`, a file
    /// that is no longer the one seen is moved aside; one that cannot be read is not.
    pub fn settle(
        &mut self,
        path: &Path,
        pending: &mut Option<BackupMode>,
    ) -> Result<Option<String>, BackupError> {
        if pending.is_some() {
            return settle_backup(path, pending, BackupAt::Write);
        }
        let replaced = !self.kept
            && self.known.is_some_and(|known| {
                std::fs::read(path).is_ok_and(|bytes| ludion_assets::content_hash(&bytes) != known)
            });
        if !replaced {
            return Ok(None);
        }
        let name = backup_file(path, BackupMode::Move, BackupAt::Write)?;
        self.kept = name.is_some();
        Ok(name)
    }

    /// After a write of the bytes hashed `hash`. A write can fail with them in place (the
    /// directory sync), and they are then ours.
    pub fn wrote(&mut self, path: &Path, hash: u64, failed: bool) {
        if !failed
            || std::fs::read(path).is_ok_and(|bytes| ludion_assets::content_hash(&bytes) == hash)
        {
            self.known = Some(hash);
        }
    }
}

pub(crate) fn is_absent(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

/// After a failed write: with nothing at `path`, whatever appears there has not been read.
pub(crate) fn mark_if_absent(path: &Path, pending: &mut Option<BackupMode>) {
    if is_absent(path) {
        *pending = Some(BackupMode::Move);
    }
}

/// [`mark_if_absent`] after a failed rename. With no `known` hash, a file at `path` has not been
/// read either: ours would have set one.
pub(crate) fn mark_if_unread(path: &Path, known: Option<u64>, pending: &mut Option<BackupMode>) {
    mark_if_absent(path, pending);
    if known.is_none() && path.is_file() {
        *pending = Some(BackupMode::Move);
    }
}

/// A rename over the target that failed.
pub(crate) struct CommitFailed {
    pub error: io::Error,
    /// The file the backup had moved is under its own name again.
    pub put_back: bool,
}

/// [`commit`] after the backup step answered `backup`. When it fails and that backup had taken the
/// file away, the file is moved back, unless something stands at `path` by then.
pub(crate) fn commit_or_put_back(
    staged: ludion_core::atomic::Staged,
    path: &Path,
    backup: Option<&str>,
) -> Result<(), CommitFailed> {
    // A copy, or one that already stood there, leaves the file in place.
    let moved = backup.filter(|_| is_absent(path));
    commit(staged, path).map_err(|error| CommitFailed {
        error,
        put_back: moved.is_some_and(|name| {
            crate::run_save::put_back(&path.with_file_name(name), path).is_ok()
        }),
    })
}

/// [`settle_backup`] for a file being loaded. `unread` is the load's own read error: the file is
/// then not read again, since a second read that succeeded would move a good save aside.
pub(crate) fn backup_at_load(
    path: &Path,
    pending: &mut Option<BackupMode>,
    unread: Option<io::Error>,
) -> Result<Option<String>, BackupError> {
    match unread {
        Some(error) => Err(BackupError::unread(path, error)),
        None => settle_backup(path, pending, BackupAt::Load),
    }
}

/// The words that differ between the player files in a failed write's message and help.
pub(crate) struct SaveWording<'a> {
    /// The file, e.g. `player settings`.
    pub what: &'a str,
    /// Its subject and verb, `it was` or `they were`.
    pub was: &'a str,
    /// The help when the backup failed, after the path to move away.
    pub retry_backup: &'a str,
    /// What stays on disk when the write failed and no backup was made.
    pub untouched: &'a str,
    /// What follows the kept file in a failed write's help.
    pub retry_write: &'a str,
}

#[cfg(test)]
thread_local! {
    /// Runs on the target between the backup and the rename over it, so a test can make that
    /// rename fail.
    pub(crate) static BEFORE_COMMIT: std::cell::Cell<Option<fn(&Path)>> =
        const { std::cell::Cell::new(None) };
}

/// [`Staged::commit`](ludion_core::atomic::Staged::commit) of the write staged for `path`.
#[cfg_attr(not(test), expect(unused_variables))]
pub(crate) fn commit(staged: ludion_core::atomic::Staged, path: &Path) -> io::Result<()> {
    #[cfg(test)]
    if let Some(hook) = BEFORE_COMMIT.get() {
        hook(path);
    }
    staged.commit()
}

/// The hooks of [`BEFORE_COMMIT`].
#[cfg(test)]
pub(crate) mod rename_fails {
    use std::path::Path;

    fn siblings(path: &Path, part: &str) -> Vec<std::path::PathBuf> {
        std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|found| found.to_string_lossy().contains(part))
            .collect()
    }

    /// The staged bytes are gone, so the rename finds nothing.
    pub(crate) fn plainly(path: &Path) {
        for temp in siblings(path, ".tmp") {
            std::fs::remove_file(temp).unwrap();
        }
    }

    /// [`plainly`], and another program writes the path first.
    pub(crate) fn after_a_file_arrived(path: &Path) {
        plainly(path);
        std::fs::write(path, b"arrived").unwrap();
    }

    /// [`plainly`], and the backup is gone, so it cannot be put back.
    pub(crate) fn after_the_backup_went(path: &Path) {
        plainly(path);
        for backup in siblings(path, ".bak.") {
            std::fs::remove_file(backup).unwrap();
        }
    }

    /// Runs `write` with `hook` at its commit.
    pub(crate) fn during<T>(hook: fn(&Path), write: impl FnOnce() -> T) -> T {
        super::BEFORE_COMMIT.set(Some(hook));
        let made = write();
        super::BEFORE_COMMIT.set(None);
        made
    }
}

/// The start of the first line of a player YAML file. It is a comment, so a reader without it
/// loads the file all the same, and any cut inside it leaves no document.
const CHECKSUM_PREFIX: &str = "# checksum:";

/// What a player file's first line says of the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Checksum {
    /// Another first line: not checked.
    Absent,
    Match,
    Mismatch,
}

fn checksum_of(body: &str) -> WireHash {
    WireHash::of_bytes(body.replace("\r\n", "\n").as_bytes())
}

/// `text` as it goes to disk, under its checksum line.
pub(crate) fn with_checksum(text: &str) -> String {
    format!("{CHECKSUM_PREFIX} {}\n{text}", checksum_of(text))
}

pub(crate) fn check_checksum(text: &str) -> Checksum {
    let (first, body) = text.split_once('\n').unwrap_or((text, ""));
    let Some(claimed) = first.strip_prefix(CHECKSUM_PREFIX) else {
        return Checksum::Absent;
    };
    if WireHash::parse(claimed.trim()) == Some(checksum_of(body)) {
        Checksum::Match
    } else {
        Checksum::Mismatch
    }
}

/// The report of a player file that loaded although it does not match its checksum.
#[doc(hidden)]
pub fn checksum_diagnostic(file: &str) -> Diagnostic {
    Diagnostic::new(
        code::PLAYER_SAVE_CHECKSUM_MISMATCH,
        format!(
            "`{file}` does not match its checksum: it was edited, cut short or damaged; what could \
             be read was loaded, and the next save first keeps a copy; a host that keeps no saves writes \
             nothing"
        ),
    )
    .with_path(file)
    .with_help("to edit by hand without this report, delete the first line")
}

/// Writes `text` under its [checksum line](with_checksum) over `path` crash-durably, after
/// [`Seen::settle`]. The new file is on disk before anything moves, so a write that cannot be made
/// leaves the old one in place, and a rename that fails after the backup puts it back. A failure is
/// returned as its diagnostic's message and help.
pub(crate) fn write_player_file(
    path: &Path,
    pending: &mut Option<BackupMode>,
    seen: &mut Seen,
    text: &str,
    wording: &SaveWording<'_>,
) -> Option<(String, String)> {
    let SaveWording {
        what,
        was,
        retry_backup,
        untouched,
        retry_write,
    } = wording;
    let failed = |error: io::Error, previous: String| {
        (
            format!(
                "the {what} could not be written to `{}`: {error}",
                path.display()
            ),
            format!("{previous}{retry_write}"),
        )
    };
    let bytes = with_checksum(text);
    let hash = ludion_assets::content_hash(bytes.as_bytes());
    let staged = match ludion_core::atomic::stage_durable(path, bytes) {
        Ok(staged) => staged,
        Err(error) => {
            mark_if_absent(path, pending);
            return Some(failed(error, (*untouched).to_string()));
        }
    };
    let (due, seen_before) = (*pending, *seen);
    match seen.settle(path, pending) {
        Err(error) => Some((
            format!(
                "the {what} at `{}` could not be backed up before being replaced, so {was} left \
                 in place: {error}",
                path.display()
            ),
            format!(
                "nothing was written; move `{}` away, then {retry_backup}",
                error.blocked.display()
            ),
        )),
        Ok(backup) => {
            let Err(CommitFailed { error, put_back }) =
                commit_or_put_back(staged, path, backup.as_deref())
            else {
                seen.wrote(path, hash, false);
                return None;
            };
            let previous = if put_back {
                (*pending, *seen) = (due, seen_before);
                "the previous file is still in place".to_string()
            } else {
                // The old file is gone: whatever stands here but our bytes is unread.
                if backup.is_some() {
                    seen.known = None;
                }
                seen.wrote(path, hash, true);
                mark_if_unread(path, seen.known, pending);
                match backup {
                    Some(backup) => format!("the previous file is kept as `{backup}`"),
                    None => (*untouched).to_string(),
                }
            };
            Some(failed(error, previous))
        }
    }
}

/// The sleeps a start, or one later load, may spend on files another program holds (a scanner, a
/// sync client): about 250 ms. It counts them and reads no clock.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LockWait {
    pub sleeps: u32,
}

impl Default for LockWait {
    fn default() -> Self {
        LockWait { sleeps: 25 }
    }
}

impl LockWait {
    /// Repeats `attempt` after a `sleep` while its error `may_pass` and sleeps are left. When it
    /// never works the first error is returned.
    pub fn retry<T, E>(
        &mut self,
        mut attempt: impl FnMut() -> Result<T, E>,
        may_pass: impl Fn(&E) -> bool,
        mut sleep: impl FnMut(),
    ) -> Result<T, E> {
        let first = match attempt() {
            Err(error) if may_pass(&error) => error,
            done => return done,
        };
        while self.sleeps > 0 {
            self.sleeps -= 1;
            sleep();
            match attempt() {
                Err(error) if may_pass(&error) => {}
                done => return done,
            }
        }
        Err(first)
    }
}

#[cfg(test)]
thread_local! {
    /// The [`pause`]s this thread made.
    pub(crate) static SLEPT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// One sleep of a [`LockWait`].
pub(crate) fn pause() {
    #[cfg(test)]
    SLEPT.set(SLEPT.get() + 1);
    std::thread::sleep(Duration::from_millis(10));
}

/// What is at a player file's path.
pub(crate) enum PlayerFile {
    Missing,
    Text(String),
    /// Read, and not UTF-8.
    NotText(io::Error),
    /// Present, or not provably absent, and the read failed.
    Unread(io::Error),
}

/// Reads a player's file for a load, waiting out a lock another program holds on it.
pub(crate) fn read_player_file(path: &Path, wait: &mut LockWait) -> PlayerFile {
    read_player_file_with(path, wait, || std::fs::read_to_string(path), pause)
}

fn read_player_file_with(
    path: &Path,
    wait: &mut LockWait,
    attempt: impl FnMut() -> io::Result<String>,
    sleep: impl FnMut(),
) -> PlayerFile {
    // A folder is refused as "access denied" on Windows, and waiting changes nothing.
    let may_pass = |error: &io::Error| {
        !matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::InvalidData
        ) && !is_folder(path)
    };
    match wait.retry(attempt, may_pass, sleep) {
        Ok(text) => PlayerFile::Text(text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => PlayerFile::Missing,
        Err(error) if error.kind() == io::ErrorKind::InvalidData => PlayerFile::NotText(error),
        Err(error) => PlayerFile::Unread(error),
    }
}

/// Collapses a `Vec<Diagnostic>` (an `open_profile` envelope failure) into one reason string for a
/// [`Reset`](ProfileMigrationEntry::Reset) entry, joining each diagnostic's message.
fn join_reasons(diagnostics: &[ludion_core::diagnostics::Diagnostic]) -> String {
    diagnostics
        .iter()
        .map(|diagnostic| diagnostic.message.clone())
        .collect::<Vec<_>>()
        .join("; ")
}

/// The monomorphized body of every [`ProfileKind::install`]: build a `Profile<P>` from `source` and
/// insert it, returning the migration report. On a [`Fields`](ProfileSource::Fields) source whose
/// value no longer deserializes into `P` (a retyped field), the file is backed up here and a fresh
/// `P::default()` starts — the one place the from-value outcome (which needs `P`) meets the backup.
fn install_profile_resource<P>(
    world: &mut World,
    path: &Path,
    source: ProfileSource,
    backup: bool,
) -> (ProfileMigration, Option<BackupMode>)
where
    P: Serialize + DeserializeOwned + Default + Send + Sync + 'static,
{
    match source {
        ProfileSource::Default => {
            world.insert_resource(Profile::new(P::default()));
            // A file that appears later (a synced folder still arriving) has not been read.
            (
                ProfileMigration::default(),
                backup.then_some(BackupMode::Move),
            )
        }
        ProfileSource::Reset {
            backup,
            reason,
            pending,
        } => {
            world.insert_resource(Profile::new(P::default()));
            (reset_report(backup, reason), pending)
        }
        ProfileSource::Fields { fields, damaged } => {
            match crate::non_finite::read::<P>(&fields) {
                Ok((value, filled)) => {
                    // Diff the file's keys against the reserialized value's: keys only in the reserialized
                    // form were filled from defaults (the type grew); keys only in the file were dropped
                    // (the type shrank). `field_diff::diff_fields`.
                    let reserialized = serde_json::to_value(&value).unwrap_or(Value::Null);
                    let mut report = field_drift_report(&fields, &reserialized);
                    let gave_up = !filled.is_empty();
                    report_defaulted(&mut report, filled);
                    if damaged {
                        report.entries.push(ProfileMigrationEntry::ChecksumMismatch);
                    }
                    world.insert_resource(Profile::new(value));
                    // A save would lose what these report.
                    let loses = gave_up
                        || report.entries.iter().any(|entry| {
                            matches!(
                                entry,
                                ProfileMigrationEntry::FieldsDropped { .. }
                                    | ProfileMigrationEntry::ChecksumMismatch
                            )
                        });
                    (report, (backup && loses).then_some(BackupMode::Copy))
                }
                // A retyped field: serde is all-or-nothing on a struct, so the whole value is unloadable.
                // Back it up (preserving the player's bytes) and start a fresh default.
                Err(error) => {
                    world.insert_resource(Profile::new(P::default()));
                    let (backup, reason, pending) = back_up_or_keep(
                        path,
                        format!(
                            "the saved profile no longer deserializes into the profile type: {error}"
                        ),
                        backup,
                        None,
                    );
                    (reset_report(backup, reason), pending)
                }
            }
        }
    }
}

/// The monomorphized body of every [`ProfileKind::load_text`]: parse engine-emitted canonical profile
/// `text`, build a `Profile<P>` from its stripped fields, and insert it — **never touching disk**.
///
/// The text is normally this build's own `emit_profile` output, so it round-trips exactly and the
/// report is clean; the lenient path is still honored for the dev-reload case (a snapshot from a build
/// whose `P` differs): added fields fill from defaults and removed fields drop, both reported. Any
/// failure to honor the text at all — a bad envelope, a value that no longer deserializes, or a
/// newer-than-engine `format` — backs off to `P::default()` with an `L1121` reset whose `backup` is
/// empty (there is no file to back up; the reason names the embedded-text failure).
fn install_profile_from_text_resource<P>(
    world: &mut World,
    text: &str,
) -> (ProfileMigration, Option<Vec<String>>)
where
    P: Serialize + DeserializeOwned + Default + Send + Sync + 'static,
{
    match ludion_scene::open_profile(text) {
        Ok(envelope) if envelope.format <= PROFILE_FORMAT => {
            match crate::non_finite::read::<P>(&envelope.fields) {
                Ok((value, filled)) => {
                    let reserialized = serde_json::to_value(&value).unwrap_or(Value::Null);
                    let mut report = field_drift_report(&envelope.fields, &reserialized);
                    let gave_up = (!filled.is_empty()).then(|| filled.clone());
                    report_defaulted(&mut report, filled);
                    world.insert_resource(Profile::new(value));
                    (report, gave_up)
                }
                Err(error) => reset_to_default::<P>(
                    world,
                    format!(
                        "the embedded profile no longer deserializes into the profile type: {error}"
                    ),
                ),
            }
        }
        Ok(envelope) => reset_to_default::<P>(
            world,
            format!(
                "the embedded profile declares `format: {}`, newer than this build reads (format \
                 {PROFILE_FORMAT})",
                envelope.format
            ),
        ),
        Err(diagnostics) => reset_to_default::<P>(world, join_reasons(&diagnostics)),
    }
}

/// Inserts a fresh `P::default()` profile and returns a single-entry `L1121`
/// [`Reset`](ProfileMigrationEntry::Reset) with an **empty** backup — the failure shape for the
/// off-disk install path, where there is no file to preserve (unlike the disk load, which backs the
/// file up first).
fn reset_to_default<P>(world: &mut World, reason: String) -> (ProfileMigration, Option<Vec<String>>)
where
    P: Default + Send + Sync + 'static,
{
    world.insert_resource(Profile::new(P::default()));
    (reset_report(String::new(), reason), Some(Vec::new()))
}

/// The monomorphized body of every [`ProfileKind::emit`]: read the live `Profile<P>` and render it to
/// canonical text with `kind: profile`, or `None` if the resource is absent.
fn emit_profile<P>(world: &World, schema: &Value) -> Option<String>
where
    P: Serialize + 'static,
{
    let profile = world.resource::<Profile<P>>()?;
    let value = serde_json::to_value(profile.get()).ok()?;
    Some(ludion_scene::emit_doc("profile", &value, schema))
}

/// The monomorphized body of every [`ProfileKind::take_dirty`]: clear the live `Profile<P>`'s `dirty`
/// flag and report whether a save was requested since the last drain. `false` if the resource is
/// absent (a world reset before the reinstall, or no registered profile).
fn take_profile_dirty<P>(world: &mut World) -> bool
where
    P: 'static + Send + Sync,
{
    match world.resource_mut::<Profile<P>>() {
        Some(profile) => std::mem::take(&mut profile.dirty),
        None => false,
    }
}

fn profile_unfit<P>(world: &World) -> Vec<(String, f64)>
where
    P: Serialize + DeserializeOwned + Send + Sync + 'static,
{
    let profile = world.resource::<Profile<P>>();
    profile.map_or_else(Vec::new, |profile| crate::non_finite::unfit(profile.get()))
}

fn default_unfit<P: Serialize + DeserializeOwned + Default>() -> Vec<(String, f64)> {
    crate::non_finite::unfit(&P::default())
}

fn take_profile<P: Send + Sync + 'static>(world: &mut World) -> Option<CarriedProfile> {
    let profile = world.remove_resource::<Profile<P>>()?;
    Some(Box::new(profile))
}

fn put_profile<P: Send + Sync + 'static>(world: &mut World, profile: CarriedProfile) {
    if let Ok(mut profile) = profile.downcast::<Profile<P>>() {
        profile.dirty = false;
        world.insert_resource(*profile);
    }
}

/// Adds `names` to the fields `report` says were filled from the default.
fn report_defaulted(report: &mut ProfileMigration, names: Vec<String>) {
    if names.is_empty() {
        return;
    }
    let filled = report.entries.iter_mut().find_map(|entry| match entry {
        ProfileMigrationEntry::FieldsDefaulted { fields } => Some(fields),
        _ => None,
    });
    match filled {
        Some(fields) => {
            fields.extend(names);
            fields.sort();
            fields.dedup();
        }
        None => report
            .entries
            .insert(0, ProfileMigrationEntry::FieldsDefaulted { fields: names }),
    }
}

/// A single-entry [`ProfileMigration`] carrying a [`Reset`](ProfileMigrationEntry::Reset).
fn reset_report(backup: String, reason: String) -> ProfileMigration {
    ProfileMigration {
        entries: vec![ProfileMigrationEntry::Reset { backup, reason }],
    }
}

/// A [`ProfileMigration`] reporting the field drift between the file's `fields` and the reserialized
/// value `reserialized`: keys only in `reserialized` were filled from defaults, keys only in `fields`
/// were dropped. An empty report (no drift) is a clean load.
fn field_drift_report(fields: &Value, reserialized: &Value) -> ProfileMigration {
    let (filled, dropped) = crate::field_diff::diff_fields(fields, reserialized);
    let mut entries = Vec::new();
    if !filled.is_empty() {
        entries.push(ProfileMigrationEntry::FieldsDefaulted { fields: filled });
    }
    if !dropped.is_empty() {
        entries.push(ProfileMigrationEntry::FieldsDropped { fields: dropped });
    }
    ProfileMigration { entries }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch directory unique to this process + `name`, removed first so a re-run starts clean.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ludion-atomic-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A file holding `OLD` and the path its backup takes.
    fn old_save(name: &str) -> (PathBuf, PathBuf) {
        let dir = scratch(name);
        let file = dir.join("profile.yaml");
        std::fs::write(&file, "OLD").unwrap();
        let hash = ludion_assets::content_hash(b"OLD");
        (file, dir.join(format!("profile.yaml.bak.{hash:016x}")))
    }

    /// A failure here makes every player file saved so far read as damaged.
    #[test]
    fn the_checksum_line_is_pinned() {
        assert_eq!(
            with_checksum("format: 1\nkind: profile\nruns: 7\n"),
            "# checksum: dd55b07f56adbe2a\nformat: 1\nkind: profile\nruns: 7\n"
        );
    }

    #[test]
    fn a_copy_backup_leaves_the_original_and_repeats_as_a_no_op() {
        let (file, backup) = old_save("copy");
        for _ in 0..2 {
            let mut pending = Some(BackupMode::Copy);
            let name = settle_backup(&file, &mut pending, BackupAt::Write)
                .unwrap()
                .unwrap();
            assert_eq!(pending, None);
            assert_eq!(backup.file_name().unwrap(), name.as_str());
            assert_eq!(std::fs::read(&file).unwrap(), b"OLD");
            assert_eq!(std::fs::read(&backup).unwrap(), b"OLD");
        }
    }

    #[test]
    fn a_blocked_backup_stays_pending_and_keeps_the_original() {
        for mode in [BackupMode::Copy, BackupMode::Move] {
            let (file, backup) = old_save("blocked-backup");
            std::fs::create_dir(&backup).unwrap();
            let mut pending = Some(mode);
            assert!(
                settle_backup(&file, &mut pending, BackupAt::Write).is_err(),
                "{mode:?}"
            );
            assert_eq!(pending, Some(mode));
            assert_eq!(std::fs::read(&file).unwrap(), b"OLD", "{mode:?}");
        }
    }

    #[test]
    fn a_move_backup_takes_the_original_away_and_a_missing_file_needs_none() {
        let (file, backup) = old_save("move");
        let mut pending = Some(BackupMode::Move);
        assert!(
            settle_backup(&file, &mut pending, BackupAt::Write)
                .unwrap()
                .is_some()
        );
        assert!(!file.exists());
        assert_eq!(std::fs::read(&backup).unwrap(), b"OLD");

        for mode in [BackupMode::Move, BackupMode::Copy] {
            assert_eq!(
                backup_file(&file, mode, BackupAt::Write).unwrap(),
                None,
                "{mode:?}"
            );
        }
    }

    #[test]
    fn an_unread_file_takes_the_next_free_name() {
        let (file, _) = old_save("unread");
        let taken = file.with_file_name("profile.yaml.bak.unread-1");
        std::fs::write(&taken, "EARLIER").unwrap();

        let mut rename = |from: &Path, to: &Path| std::fs::rename(from, to);
        let name = move_unread(&file, "profile.yaml", &mut rename).unwrap();

        assert_eq!(name, "profile.yaml.bak.unread-2");
        assert_eq!(std::fs::read(file.with_file_name(name)).unwrap(), b"OLD");
        assert_eq!(std::fs::read(&taken).unwrap(), b"EARLIER");
        assert!(!file.exists());
    }

    /// What another process does: the file is gone before the rename reaches it.
    fn taken(from: &Path, to: &Path) -> io::Result<()> {
        std::fs::remove_file(from).unwrap();
        std::fs::rename(from, to)
    }

    #[test]
    fn a_file_taken_before_the_rename_is_no_failed_backup() {
        let (file, backup) = old_save("taken");
        let made = backup_file_with(&file, BackupMode::Move, BackupAt::Load, taken);
        assert_eq!(made.map_err(|error| error.to_string()), Ok(None));
        assert!(!file.exists() && !backup.exists());
    }

    #[cfg(unix)]
    #[test]
    fn an_unread_file_taken_before_the_rename_is_no_failed_backup() {
        use std::os::unix::fs::PermissionsExt;
        let (file, _) = old_save("taken-unread");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&file).is_ok() {
            return; // root reads it all the same
        }
        let made = backup_file_with(&file, BackupMode::Move, BackupAt::Write, taken);
        assert_eq!(made.map_err(|error| error.to_string()), Ok(None));
        assert!(!file.exists());
    }

    #[test]
    fn a_file_replaced_before_the_rename_ends_in_the_backup() {
        let (file, _) = old_save("replaced-before");
        let replaced = |from: &Path, to: &Path| {
            std::fs::write(from, "NEW").unwrap();
            std::fs::rename(from, to)
        };
        let name = backup_file_with(&file, BackupMode::Move, BackupAt::Write, replaced)
            .unwrap()
            .unwrap();
        assert_eq!(std::fs::read(file.with_file_name(name)).unwrap(), b"NEW");
        assert!(!file.exists());
    }

    #[test]
    fn a_file_that_arrives_after_the_one_read_was_taken_is_backed_up_too() {
        let (file, _) = old_save("arrived");
        let mut calls = 0;
        let name = backup_file_with(&file, BackupMode::Move, BackupAt::Write, |from, to| {
            calls += 1;
            if calls > 1 {
                return std::fs::rename(from, to);
            }
            let gone = taken(from, to);
            std::fs::write(from, "NEW").unwrap();
            gone
        })
        .unwrap()
        .unwrap();
        let hash = ludion_assets::content_hash(b"NEW");
        assert_eq!(name, format!("profile.yaml.bak.{hash:016x}"));
        assert_eq!(std::fs::read(file.with_file_name(name)).unwrap(), b"NEW");
        assert!(!file.exists());
    }

    #[test]
    fn a_file_taken_in_every_round_is_an_error_and_nothing_is_lost() {
        let (file, backup) = old_save("every-round");
        let mut calls = 0;
        let mut pending = Some(BackupMode::Move);
        let error = backup_file_with(&file, BackupMode::Move, BackupAt::Write, |_, _| {
            calls += 1;
            Err(io::ErrorKind::NotFound.into())
        })
        .unwrap_err();
        assert!(calls > 1 && calls < 10, "{calls}");
        assert_eq!(error.blocked, file);
        assert_eq!(std::fs::read(&file).unwrap(), b"OLD");
        assert!(!backup.exists());
        assert!(settle_backup(&file, &mut pending, BackupAt::Write).is_ok());
    }

    #[test]
    fn a_rename_that_fails_for_another_reason_is_not_retried() {
        let (file, backup) = old_save("denied");
        let mut calls = 0;
        let error = backup_file_with(&file, BackupMode::Move, BackupAt::Write, |_, _| {
            calls += 1;
            Err(io::ErrorKind::PermissionDenied.into())
        })
        .unwrap_err();
        assert_eq!(calls, 1);
        assert_eq!(error.blocked, file);
        assert_eq!(std::fs::read(&file).unwrap(), b"OLD");
        assert!(!backup.exists());
    }

    #[test]
    fn a_folder_is_never_renamed() {
        let folder = scratch("folder").join("profile.yaml");
        std::fs::create_dir(&folder).unwrap();
        for at in [BackupAt::Load, BackupAt::Write] {
            let error = backup_file(&folder, BackupMode::Move, at).unwrap_err();
            assert_eq!(error.blocked, folder, "{at:?}");
            assert!(!error.deferred, "{at:?}");
            assert!(folder.is_dir(), "{at:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_load_leaves_a_file_it_cannot_read_until_the_write() {
        use std::os::unix::fs::PermissionsExt;
        let (file, _) = old_save("unread-at-load");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&file).is_ok() {
            return; // root reads it all the same
        }
        let mut pending = Some(BackupMode::Move);
        let error = settle_backup(&file, &mut pending, BackupAt::Load).unwrap_err();
        assert!(error.deferred);
        assert_eq!(pending, Some(BackupMode::Move));
        assert!(file.exists());

        let name = settle_backup(&file, &mut pending, BackupAt::Write).unwrap();
        assert_eq!(name.as_deref(), Some("profile.yaml.bak.unread-1"));
        assert!(!file.exists());
    }

    #[test]
    fn atomic_write_never_exposes_a_partial_dest() {
        // Drive `write_atomic`'s two steps by hand to observe the intermediate state a crash would
        // leave: after the temp is staged but before the rename, `dest` must still hold the OLD bytes.
        let dir = scratch("partial");
        let dest = dir.join("profile.yaml");
        std::fs::write(&dest, "OLD").unwrap();

        let tmp = ludion_core::atomic::temp_sibling(&dest);
        std::fs::write(&tmp, "NEW").unwrap();
        assert_eq!(
            std::fs::read_to_string(&dest).unwrap(),
            "OLD",
            "before the rename, the destination still holds the complete previous save"
        );
        assert!(tmp.exists());

        std::fs::rename(&tmp, &dest).unwrap();
        assert_eq!(
            std::fs::read_to_string(&dest).unwrap(),
            "NEW",
            "after the rename, the destination is the complete new save"
        );
        assert!(!tmp.exists(), "the temp is consumed by the rename");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_atomic_creates_parent_dirs_and_replaces_in_place() {
        let dir = scratch("replace");
        let dest = dir.join("save").join("profile.yaml");
        ludion_core::atomic::write_atomic(&dest, "first")
            .expect("creates the missing save/ directory and writes");
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "first");

        ludion_core::atomic::write_atomic(&dest, "second").expect("replaces in place");
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "second");
        assert!(
            !ludion_core::atomic::temp_sibling(&dest).exists(),
            "no temp is left behind after a successful write"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_copy_already_at_the_backup_name_counts_when_the_rename_fails() {
        let denied = |_: &Path, _: &Path| Err(io::Error::from(io::ErrorKind::PermissionDenied));
        let dir =
            std::env::temp_dir().join(format!("ludion-player-file-held-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("save.yaml");
        std::fs::write(&file, "mine").unwrap();
        let name = format!(
            "save.yaml.bak.{:016x}",
            ludion_assets::content_hash(b"mine")
        );
        let backup = dir.join(&name);
        let try_at = |at| backup_file_with(&file, BackupMode::Move, at, denied);

        std::fs::write(&backup, "other").unwrap();
        assert!(try_at(BackupAt::Write).is_err(), "other bytes block");
        std::fs::remove_file(&backup).unwrap();
        std::fs::create_dir(&backup).unwrap();
        assert!(try_at(BackupAt::Write).is_err(), "a folder blocks");
        std::fs::remove_dir(&backup).unwrap();
        std::fs::write(&backup, "mine").unwrap();
        assert!(try_at(BackupAt::Load).is_err(), "a load leaves the mark");
        assert_eq!(try_at(BackupAt::Write).unwrap(), Some(name));
    }

    /// A read that fails `failures` times as a locked file does, then works.
    fn locked(failures: u32) -> impl FnMut() -> io::Result<String> {
        let mut tried = 0;
        move || {
            tried += 1;
            if tried > failures {
                Ok("text".to_string())
            } else {
                Err(io::Error::other(format!("held {tried}")))
            }
        }
    }

    #[test]
    fn a_read_waits_for_a_short_lock() {
        let mut wait = LockWait::default();
        let mut sleeps = 0;
        let read = read_player_file_with(Path::new("x"), &mut wait, locked(2), || sleeps += 1);
        assert!(matches!(read, PlayerFile::Text(_)));
        assert_eq!((sleeps, wait.sleeps), (2, 23));
    }

    #[test]
    fn five_files_that_stay_locked_share_one_allowance_and_report_their_first_error() {
        let mut wait = LockWait::default();
        let (mut sleeps, mut attempts) = (0, 0);
        for _ in 0..5 {
            let mut held = locked(u32::MAX);
            let attempt = || {
                attempts += 1;
                held()
            };
            let read = read_player_file_with(Path::new("x"), &mut wait, attempt, || sleeps += 1);
            assert!(matches!(read, PlayerFile::Unread(e) if e.to_string() == "held 1"));
        }
        assert_eq!((sleeps, attempts), (25, 30));
    }

    #[test]
    fn a_missing_file_a_folder_and_bytes_that_are_no_text_are_not_waited_for() {
        let dir =
            std::env::temp_dir().join(format!("ludion-player-file-nowait-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        std::fs::write(dir.join("bytes"), [0xff, 0xfe]).unwrap();
        let mut wait = LockWait::default();
        let mut read = |name: &str| read_player_file(&dir.join(name), &mut wait);
        assert!(matches!(read("none"), PlayerFile::Missing));
        assert!(matches!(read("folder"), PlayerFile::Unread(_)));
        assert!(matches!(read("bytes"), PlayerFile::NotText(_)));
        assert_eq!(wait.sleeps, 25);
    }

    #[test]
    fn a_discard_deletes_only_what_its_backup_copied() {
        let dir =
            std::env::temp_dir().join(format!("ludion-player-file-discard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("save.yaml");
        let discard = |rename: fn(&Path, &Path) -> io::Result<()>| {
            std::fs::write(&file, "mine").unwrap();
            let name = backup_file_with(&file, BackupMode::Move, BackupAt::Write, rename).unwrap();
            remove_after_backup(&file, name.as_deref()).unwrap();
            std::fs::read_to_string(&file).ok()
        };
        let another_arrives = |from: &Path, to: &Path| {
            std::fs::rename(from, to)?;
            std::fs::write(from, "theirs")
        };
        assert_eq!(discard(another_arrives).as_deref(), Some("theirs"));
        // The copy the first discard made now stands at the backup's name.
        let denied = |_: &Path, _: &Path| Err(io::ErrorKind::PermissionDenied.into());
        assert_eq!(discard(denied), None);
    }

    fn write(
        path: &Path,
        pending: &mut Option<BackupMode>,
        seen: &mut Seen,
    ) -> Option<(String, String)> {
        let wording = SaveWording {
            what: "player profile",
            was: "it was",
            retry_backup: "retry",
            untouched: "a whole save stays on disk",
            retry_write: "; retry",
        };
        write_player_file(path, pending, seen, "NEW", &wording)
    }

    #[test]
    fn a_rename_that_fails_after_a_backup_puts_the_file_back() {
        let (file, backup) = old_save("put-back");
        let (mut pending, mut seen) = (Some(BackupMode::Move), Seen::default());

        let failure = rename_fails::during(rename_fails::plainly, || {
            write(&file, &mut pending, &mut seen)
        });

        let (_, help) = failure.expect("the write failed");
        assert_eq!(std::fs::read(&file).unwrap(), b"OLD");
        assert!(!backup.exists());
        assert_eq!(pending, Some(BackupMode::Move), "due again");
        assert!(help.contains("still in place"), "{help}");

        assert_eq!(write(&file, &mut pending, &mut seen), None);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            with_checksum("NEW")
        );
        assert_eq!(std::fs::read(&backup).unwrap(), b"OLD");
    }

    #[test]
    fn a_file_that_appeared_before_the_put_back_is_not_replaced() {
        let (file, backup) = old_save("put-back-arrived");
        let (mut pending, mut seen) = (Some(BackupMode::Move), Seen::default());

        let failure = rename_fails::during(rename_fails::after_a_file_arrived, || {
            write(&file, &mut pending, &mut seen)
        });

        let (_, help) = failure.expect("the write failed");
        assert_eq!(std::fs::read(&file).unwrap(), b"arrived");
        assert_eq!(std::fs::read(&backup).unwrap(), b"OLD");
        assert!(help.contains("profile.yaml.bak."), "{help}");
    }

    #[test]
    fn a_put_back_that_fails_names_the_backup() {
        let (file, _) = old_save("put-back-gone");
        let (mut pending, mut seen) = (Some(BackupMode::Move), Seen::default());

        let failure = rename_fails::during(rename_fails::after_the_backup_went, || {
            write(&file, &mut pending, &mut seen)
        });

        let (_, help) = failure.expect("the write failed");
        assert!(!file.exists());
        assert!(help.contains("profile.yaml.bak."), "{help}");
        assert_eq!(pending, Some(BackupMode::Move), "nothing stands there");
    }

    #[test]
    fn a_replaced_file_put_back_is_still_to_be_kept() {
        let (file, backup) = old_save("put-back-replaced");
        let mut pending = None;
        let mut seen = Seen::default();
        seen.read(Some(b"what was loaded"));

        rename_fails::during(rename_fails::plainly, || {
            write(&file, &mut pending, &mut seen)
        });
        assert_eq!(std::fs::read(&file).unwrap(), b"OLD");
        assert_eq!(pending, None);

        assert_eq!(write(&file, &mut pending, &mut seen), None);
        assert_eq!(std::fs::read(&backup).unwrap(), b"OLD");
    }

    #[test]
    fn a_file_nobody_read_at_the_path_after_a_failed_rename_is_backed_up_next() {
        let (file, _) = old_save("put-back-unread-mark");
        let (mut pending, mut seen) = (Some(BackupMode::Move), Seen::default());

        rename_fails::during(rename_fails::after_a_file_arrived, || {
            write(&file, &mut pending, &mut seen)
        });

        assert_eq!(pending, Some(BackupMode::Move));
    }

    #[test]
    fn a_file_that_arrived_over_a_replaced_one_is_backed_up_too() {
        let (file, backup) = old_save("put-back-third");
        let mut pending = None;
        let mut seen = Seen::default();
        seen.read(Some(b"what was loaded"));

        rename_fails::during(rename_fails::after_a_file_arrived, || {
            write(&file, &mut pending, &mut seen)
        });
        assert_eq!(write(&file, &mut pending, &mut seen), None);

        let hash = ludion_assets::content_hash(b"arrived");
        let second = file.with_file_name(format!("profile.yaml.bak.{hash:016x}"));
        assert_eq!(std::fs::read(&backup).unwrap(), b"OLD");
        assert_eq!(std::fs::read(&second).unwrap(), b"arrived");
    }
}
