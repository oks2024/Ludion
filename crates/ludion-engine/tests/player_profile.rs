//! Player-profile boot tests (Phase 16 / E5, Wave 2): `EngineBuilder::profile::<P>` loads
//! `save/profile.yaml` from the project root into a `Profile<P>` resource at every world build,
//! migrating leniently across schema drift — filling added fields from defaults, dropping removed
//! ones, and backing up + defaulting a save it cannot honor (an `L1121` reset) — never crashing and
//! never destroying a player's bytes. The resource survives `scene.load` and reaches the `WorldHash`
//! only through the components a game derives from it.

use ludion_engine::{
    Engine, EngineBuilder, Profile, ProfileLoad, ReplayPlayback, ReplayPlaybackConfig,
    RunRecording, RunRecordingConfig, SceneSwitch, replay_hashes_with,
};
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::profile::ProfileMigrationEntry;
use ludion_protocol::replay::ReplayReader;
use ludion_protocol::{Command, ResponseBody};
use ludion_testkit::{ScratchDir, Scratched};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The v1 profile type: two fields.
#[derive(Serialize, Deserialize, JsonSchema, Default, Clone, Debug, PartialEq)]
struct SaveV1 {
    unlocked_crossbow: bool,
    runs: u32,
}

/// A v2 with a field **added** (`deaths`) relative to v1 — a v1 file lacks it, so it fills from
/// default. `#[serde(default)]` is the growable-profile contract (decision 3): a field a game adds
/// carries a serde default so an old save that lacks it fills rather than failing to deserialize.
#[derive(Serialize, Deserialize, JsonSchema, Default, Clone, Debug, PartialEq)]
#[serde(default)]
struct SaveAddedField {
    unlocked_crossbow: bool,
    runs: u32,
    deaths: u32,
}

/// A v2 with a field **removed** (`runs` gone) relative to v1 — a v1 file's `runs` is dropped.
#[derive(Serialize, Deserialize, JsonSchema, Default, Clone, Debug, PartialEq)]
struct SaveRemovedField {
    unlocked_crossbow: bool,
}

/// A v2 with a field **retyped** (`runs: u32` → `runs: String`) relative to v1 — a v1 file's numeric
/// `runs` no longer deserializes, so the whole save is backed up and defaulted.
#[derive(Serialize, Deserialize, JsonSchema, Default, Clone, Debug, PartialEq)]
struct SaveRetypedField {
    unlocked_crossbow: bool,
    runs: String,
}

/// A fresh, empty temp directory unique to this process + `name` (removed first, so a re-run starts
/// clean). The project root a builder is pointed at.
fn fresh_dir(name: &str) -> ScratchDir {
    ScratchDir::new(&format!("profile-{name}"))
}

/// Writes `contents` to `root`/`rel`, creating parent directories.
fn write(root: &Path, rel: &str, contents: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

/// A canonical v1 profile with `unlocked_crossbow: true`, `runs: 7`.
const UNLOCKED_V1: &str = "format: 1\nkind: profile\nunlocked_crossbow: true\nruns: 7\n";

#[test]
fn boots_a_valid_file_into_the_profile() {
    let dir = fresh_dir("valid");
    write(&dir, "save/profile.yaml", UNLOCKED_V1);

    let engine = Engine::builder()
        .profile::<SaveV1>()
        .project_root(&*dir)
        .build()
        .expect("a valid profile boots");

    let profile = engine.world().resource::<Profile<SaveV1>>().unwrap();
    assert_eq!(
        profile.get(),
        &SaveV1 {
            unlocked_crossbow: true,
            runs: 7,
        }
    );
    assert!(
        engine.profile_migration().is_clean(),
        "a file matching the type exactly loads cleanly: {:?}",
        engine.profile_migration()
    );
}

#[test]
fn a_missing_file_defaults_silently_and_creates_no_save_dir() {
    let dir = fresh_dir("missing");
    // No save/profile.yaml on disk.

    let engine = Engine::builder()
        .profile::<SaveV1>()
        .project_root(&*dir)
        .build()
        .expect("a missing profile is not an error");

    let profile = engine.world().resource::<Profile<SaveV1>>().unwrap();
    assert_eq!(profile.get(), &SaveV1::default());
    assert!(
        engine.profile_migration().is_clean(),
        "a first boot with no file is a clean default, not a reset: {:?}",
        engine.profile_migration()
    );
    assert!(
        !dir.join("save").exists(),
        "a load-or-default must not write anything, not even the save/ directory"
    );
}

#[test]
fn a_field_added_to_the_type_fills_from_default_and_reports_it() {
    let dir = fresh_dir("added");
    // A v1 file lacks `deaths`, which the current type declares.
    write(&dir, "save/profile.yaml", UNLOCKED_V1);

    let engine = Engine::builder()
        .profile::<SaveAddedField>()
        .project_root(&*dir)
        .build()
        .expect("a drifted-but-loadable profile boots");

    let profile = engine
        .world()
        .resource::<Profile<SaveAddedField>>()
        .unwrap();
    assert_eq!(
        profile.get(),
        &SaveAddedField {
            unlocked_crossbow: true,
            runs: 7,
            deaths: 0,
        }
    );
    let entries = &engine.profile_migration().entries;
    assert_eq!(
        entries.as_slice(),
        [ProfileMigrationEntry::FieldsDefaulted {
            fields: vec!["deaths".to_string()],
        }],
        "the added field is reported as filled-from-default"
    );
}

#[test]
fn a_field_removed_from_the_type_is_dropped_and_reported() {
    let dir = fresh_dir("removed");
    // A v1 file has `runs`, which the current type no longer declares.
    write(&dir, "save/profile.yaml", UNLOCKED_V1);

    let engine = Engine::builder()
        .profile::<SaveRemovedField>()
        .project_root(&*dir)
        .build()
        .expect("a shrunk-type profile boots");

    let profile = engine
        .world()
        .resource::<Profile<SaveRemovedField>>()
        .unwrap();
    assert_eq!(
        profile.get(),
        &SaveRemovedField {
            unlocked_crossbow: true,
        }
    );
    let entries = &engine.profile_migration().entries;
    assert_eq!(
        entries.as_slice(),
        [ProfileMigrationEntry::FieldsDropped {
            fields: vec!["runs".to_string()],
        }],
        "the removed field is reported as dropped"
    );
}

#[test]
fn a_retyped_field_backs_up_the_original_and_defaults() {
    let dir = fresh_dir("retyped");
    // A v1 file's numeric `runs` no longer deserializes into `runs: String`.
    write(&dir, "save/profile.yaml", UNLOCKED_V1);

    let engine = Engine::builder()
        .profile::<SaveRetypedField>()
        .project_root(&*dir)
        .persist_profile()
        .build()
        .expect("an unloadable profile never fails the boot");

    // The profile started from default.
    let profile = engine
        .world()
        .resource::<Profile<SaveRetypedField>>()
        .unwrap();
    assert_eq!(profile.get(), &SaveRetypedField::default());

    // The report is a single L1121 Reset naming the backup.
    let entries = &engine.profile_migration().entries;
    assert_eq!(entries.len(), 1, "{entries:?}");
    let ProfileMigrationEntry::Reset { backup, .. } = &entries[0] else {
        panic!("expected a Reset entry, got {:?}", entries[0]);
    };
    assert_eq!(entries[0].code(), Some("L1121"));

    // The original file was moved aside (not overwritten in place) and holds the ORIGINAL bytes.
    assert!(
        !dir.join("save/profile.yaml").exists(),
        "the unloadable save was renamed away, not left where a new default would clobber it"
    );
    let backup_bytes = std::fs::read_to_string(dir.join("save").join(backup))
        .expect("the backup file exists at the reported name");
    assert_eq!(
        backup_bytes, UNLOCKED_V1,
        "the backup preserves the player's exact original bytes"
    );
}

#[test]
fn corrupt_yaml_backs_up_and_defaults_without_panicking() {
    let dir = fresh_dir("corrupt");
    // Not a valid profile envelope at all.
    let garbage = "this: is: not: valid: profile\n\t bad indentation\n";
    write(&dir, "save/profile.yaml", garbage);

    let engine = Engine::builder()
        .profile::<SaveV1>()
        .project_root(&*dir)
        .persist_profile()
        .build()
        .expect("a corrupt profile never crashes the boot");

    assert_eq!(
        engine.world().resource::<Profile<SaveV1>>().unwrap().get(),
        &SaveV1::default()
    );
    let entries = &engine.profile_migration().entries;
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0].code(), Some("L1121"));
    assert!(
        !dir.join("save/profile.yaml").exists(),
        "the corrupt save was backed up, not left in place"
    );
}

#[test]
fn a_newer_format_backs_up_and_defaults() {
    let dir = fresh_dir("newer-format");
    // A well-formed profile but declaring a format this build does not read.
    write(
        &dir,
        "save/profile.yaml",
        "format: 2\nkind: profile\nunlocked_crossbow: true\nruns: 7\n",
    );

    let engine = Engine::builder()
        .profile::<SaveV1>()
        .project_root(&*dir)
        .persist_profile()
        .build()
        .expect("a newer-format profile never crashes the boot");

    assert_eq!(
        engine.world().resource::<Profile<SaveV1>>().unwrap().get(),
        &SaveV1::default(),
        "an older build must not silently downgrade a newer save"
    );
    let entries = &engine.profile_migration().entries;
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0].code(), Some("L1121"));
}

#[test]
fn the_profile_survives_scene_load() {
    let dir = fresh_dir("scene-load");
    write(&dir, "save/profile.yaml", UNLOCKED_V1);

    let mut engine = Engine::builder()
        .profile::<SaveV1>()
        .project_root(&*dir)
        .build()
        .expect("boots");
    assert_eq!(
        engine
            .world()
            .resource::<Profile<SaveV1>>()
            .unwrap()
            .get()
            .runs,
        7
    );

    // A `scene.load` resets the world (wiping resources); the profile must be carried from the build.
    engine
        .load_inline_scene("format: 1\nentities: []\n")
        .expect("scene loads");

    assert_eq!(
        engine.world().resource::<Profile<SaveV1>>().unwrap().get(),
        &SaveV1 {
            unlocked_crossbow: true,
            runs: 7,
        },
        "the profile is rebuilt after scene.load, not lost to the resource wipe"
    );
}

#[test]
fn an_unloadable_save_is_left_in_place_without_persistence() {
    let dir = fresh_dir("no-persist-corrupt");
    let garbage = "this: is: not: valid: profile\n\t bad indentation\n";
    write(&dir, "save/profile.yaml", garbage);

    let engine = Engine::builder()
        .profile::<SaveV1>()
        .project_root(&*dir)
        .build()
        .expect("a corrupt profile never crashes the boot");

    assert_eq!(
        engine.world().resource::<Profile<SaveV1>>().unwrap().get(),
        &SaveV1::default()
    );
    let entries = &engine.profile_migration().entries;
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0].code(), Some("L1121"));
    let ProfileMigrationEntry::Reset { backup, .. } = &entries[0] else {
        panic!("expected a Reset entry, got {:?}", entries[0]);
    };
    assert!(backup.is_empty(), "nothing was renamed, so no backup name");
    assert_eq!(
        std::fs::read_to_string(dir.join("save/profile.yaml")).unwrap(),
        garbage,
        "a non-persisting engine leaves the developer's save untouched"
    );
    let siblings: Vec<_> = std::fs::read_dir(dir.join("save"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(siblings, ["profile.yaml"], "no `.bak` sibling was created");
}

#[test]
fn a_boot_reset_survives_the_boot_scene_load() {
    let dir = fresh_dir("boot-reset");
    write(&dir, "save/profile.yaml", "this: is: not: valid: profile\n");
    write(&dir, "main.yaml", EMPTY_SCENE);

    // The `ludion::run` path: build (which backs the save up) then the boot `scene.load`.
    let engine = Engine::builder()
        .profile::<SaveV1>()
        .persist_profile()
        .load_scene_file(&dir.join("main.yaml"))
        .expect("the corrupt profile never fails the boot");

    let entries = &engine.profile_migration().entries;
    assert_eq!(entries.len(), 1, "{entries:?}");
    let ProfileMigrationEntry::Reset { backup, .. } = &entries[0] else {
        panic!("expected a Reset entry, got {:?}", entries[0]);
    };
    assert_eq!(entries[0].code(), Some("L1121"));
    assert!(!backup.is_empty(), "the reset names the backup it made");
    assert!(dir.join("save").join(backup).exists());
}

#[test]
fn a_later_scene_load_rereads_the_save() {
    let dir = fresh_dir("later-load");
    write(&dir, "save/profile.yaml", UNLOCKED_V1);

    let mut engine = Engine::builder()
        .profile::<SaveV1>()
        .project_root(&*dir)
        .build()
        .expect("boots");
    engine.load_inline_scene(EMPTY_SCENE).expect("boot load");

    write(
        &dir,
        "save/profile.yaml",
        "format: 1\nkind: profile\nunlocked_crossbow: true\nruns: 99\n",
    );
    engine.load_inline_scene(EMPTY_SCENE).expect("later load");

    assert_eq!(
        engine
            .world()
            .resource::<Profile<SaveV1>>()
            .unwrap()
            .get()
            .runs,
        99,
        "only the boot load carries the build's profile; a later load reads disk"
    );
}

/// A system that projects the profile's `runs` into a component so the profile-at-start reaches the
/// `WorldHash`. `Progress` is a game component; the profile itself never enters the hash directly.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Default)]
struct Progress {
    runs: u32,
}

fn project_profile(world: &mut ludion_ecs::World, _ctx: &ludion_ecs::SystemCtx) {
    // Read the resource out first (ending its borrow) before mutating components.
    let runs = world
        .resource::<Profile<SaveV1>>()
        .map(|p| p.get().runs)
        .unwrap_or(0);
    for (progress,) in world.query::<(&mut Progress,)>() {
        progress.runs = runs;
    }
}

fn progress_game(root: &Path) -> EngineBuilder {
    Engine::builder()
        .components(|reg| reg.register::<Progress>("Progress"))
        .system("project_profile", project_profile)
        .profile::<SaveV1>()
        .project_root(root)
}

const PROGRESS_SCENE: &str =
    "format: 1\nentities:\n  - components:\n      Progress:\n        runs: 0\n";

#[test]
fn two_boots_from_the_same_file_are_hash_identical() {
    let dir = fresh_dir("determinism");
    write(&dir, "save/profile.yaml", UNLOCKED_V1);

    let mut a = progress_game(&dir).build().expect("boots");
    a.load_inline_scene(PROGRESS_SCENE).unwrap();
    let mut b = progress_game(&dir).build().expect("boots");
    b.load_inline_scene(PROGRESS_SCENE).unwrap();

    // Run a tick on each so the projecting system copies the profile into the component.
    a.advance_live();
    b.advance_live();

    assert_eq!(
        a.world_hash().unwrap(),
        b.world_hash().unwrap(),
        "two boots from the same profile file produce an identical WorldHash"
    );
}

#[test]
fn the_profile_at_start_drives_the_hash() {
    let unlocked_dir = fresh_dir("hash-unlocked");
    write(&unlocked_dir, "save/profile.yaml", UNLOCKED_V1);
    let default_dir = fresh_dir("hash-default");
    // No profile file → default (runs = 0).

    let mut unlocked = progress_game(&unlocked_dir).build().expect("boots");
    unlocked.load_inline_scene(PROGRESS_SCENE).unwrap();
    unlocked.advance_live();

    let mut default = progress_game(&default_dir).build().expect("boots");
    default.load_inline_scene(PROGRESS_SCENE).unwrap();
    default.advance_live();

    assert_ne!(
        unlocked.world_hash().unwrap(),
        default.world_hash().unwrap(),
        "a run from a profile with runs=7 diverges from a default-profile run (runs=0)"
    );
}

#[test]
fn a_game_with_both_a_doc_kind_and_a_profile_boots_clean() {
    // The skip-kind proof: a save/profile.yaml under the content root must not fail the data-doc walk
    // that a registered doc kind triggers (it would, as an unregistered `kind: profile`, without the
    // `is_engine_kind` skip). Boots clean, loads both.
    #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
    struct Weapon {
        damage: f32,
    }

    let dir = fresh_dir("doc-plus-profile");
    write(
        &dir,
        "weapons/crossbow.yaml",
        "format: 1\nkind: weapon\ndamage: 12.0\n",
    );
    write(&dir, "save/profile.yaml", UNLOCKED_V1);

    let engine = Engine::builder()
        .doc_kind::<Weapon>("weapon")
        .profile::<SaveV1>()
        .project_root(&*dir)
        .build()
        .expect("a game registering both a doc kind and a profile boots clean");

    // The doc walk skipped save/profile.yaml (no L1119); the profile loaded via its own loader.
    assert_eq!(
        engine
            .world()
            .resource::<ludion_engine::DocStore<Weapon>>()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        engine
            .world()
            .resource::<Profile<SaveV1>>()
            .unwrap()
            .get()
            .runs,
        7
    );
    assert!(engine.profile_migration().is_clean());
}

#[test]
fn no_profile_registered_installs_no_resource() {
    let dir = fresh_dir("no-profile");
    // A save file present but never registered — the loader never runs, byte-identical to before.
    write(&dir, "save/profile.yaml", UNLOCKED_V1);

    let engine = Engine::builder()
        .project_root(&*dir)
        .build()
        .expect("a profile-free game ignores the save file");
    assert!(
        engine.world().resource::<Profile<SaveV1>>().is_none(),
        "no profile registered means no resource and no IO"
    );
    assert!(engine.profile_migration().is_clean());
}

// --- Wave 3: save drain + atomic write + persistence gate + save log --------------------------

const EMPTY_SCENE: &str = "format: 1\nentities: []\n";

/// A system that requests a save only on frame 0, mutating the profile first, and calls `save()`
/// twice — to prove several requests within a frame collapse into one save log entry.
fn save_on_frame_zero(world: &mut ludion_ecs::World, ctx: &ludion_ecs::SystemCtx) {
    if ctx.frame.as_u64() == 0
        && let Some(profile) = world.resource_mut::<Profile<SaveV1>>()
    {
        profile.get_mut().runs += 1;
        profile.save();
        profile.save();
    }
}

/// A system that writes a fixed profile value and requests a save every tick — for the deterministic,
/// byte-idempotent persistence tests (the same value each frame produces identical canonical bytes).
fn save_fixed(world: &mut ludion_ecs::World, _ctx: &ludion_ecs::SystemCtx) {
    if let Some(profile) = world.resource_mut::<Profile<SaveV1>>() {
        let save = profile.get_mut();
        save.unlocked_crossbow = true;
        save.runs = 42;
        profile.save();
    }
}

#[test]
fn a_save_request_produces_one_stamped_entry_and_quiet_frames_produce_none() {
    let dir = fresh_dir("save-log");
    let mut engine = Engine::builder()
        .profile::<SaveV1>()
        .system("save_on_frame_zero", save_on_frame_zero)
        .project_root(&*dir)
        .build()
        .expect("boots");
    engine.load_inline_scene(EMPTY_SCENE).unwrap();

    for _ in 0..3 {
        engine.advance_live();
    }

    let log = engine.profile_save_log();
    assert_eq!(
        log.len(),
        1,
        "two save() calls in frame 0 collapse to one entry"
    );
    assert_eq!(
        log[0].frame.as_u64(),
        0,
        "the entry is stamped with the requesting frame"
    );
}

#[test]
fn persistence_enabled_writes_canonical_idempotent_bytes_that_round_trip() {
    let dir = fresh_dir("persist-write");
    let mut engine = Engine::builder()
        .profile::<SaveV1>()
        .system("save_fixed", save_fixed)
        .project_root(&*dir)
        .persist_profile()
        .build()
        .expect("boots");
    engine.load_inline_scene(EMPTY_SCENE).unwrap();

    engine.advance_live();
    let path = dir.join("save/profile.yaml");
    let first = std::fs::read_to_string(&path).expect("persistence wrote the file");
    assert_eq!(
        without_line_one(&first),
        "format: 1\nkind: profile\nunlocked_crossbow: true\nruns: 42\n",
        "the file holds canonical profile bytes (envelope + schema-order fields)"
    );

    // Writing the same value again produces byte-identical output (emit is deterministic).
    engine.advance_live();
    let second = std::fs::read_to_string(&path).unwrap();
    assert_eq!(first, second, "an unchanged profile writes identical bytes");
    assert_eq!(engine.profile_save_log().len(), 2);
    assert!(engine.profile_save_error().is_none());

    // A fresh boot reads the written file back to the same value (emit_doc -> open_profile round-trip).
    let engine2 = Engine::builder()
        .profile::<SaveV1>()
        .project_root(&*dir)
        .build()
        .expect("boots from the written profile");
    assert_eq!(
        engine2.world().resource::<Profile<SaveV1>>().unwrap().get(),
        &SaveV1 {
            unlocked_crossbow: true,
            runs: 42,
        },
        "the round-tripped profile equals what was written"
    );
    assert!(engine2.profile_migration().is_clean());
}

#[test]
fn persistence_disabled_fills_the_log_but_writes_nothing() {
    let dir = fresh_dir("persist-off");
    let mut engine = Engine::builder()
        .profile::<SaveV1>()
        .system("save_fixed", save_fixed)
        .project_root(&*dir)
        .build()
        .expect("boots");
    // Persistence NOT enabled (the default) — the replay/CI/test posture.
    engine.load_inline_scene(EMPTY_SCENE).unwrap();

    engine.advance_live();
    engine.advance_live();

    assert_eq!(
        engine.profile_save_log().len(),
        2,
        "the log fills regardless of persistence"
    );
    assert!(
        !dir.join("save").exists(),
        "with persistence off, not even the save/ directory is created"
    );
    assert!(engine.profile_save_error().is_none());
}

#[test]
fn a_save_io_failure_surfaces_l1122_without_stopping_the_sim() {
    let dir = fresh_dir("save-io-fail");
    let mut engine = Engine::builder()
        .profile::<SaveV1>()
        .profile_path("blocked/profile.yaml")
        .system("save_fixed", save_fixed)
        .project_root(&*dir)
        .persist_profile()
        .build()
        .expect("boots");
    engine.load_inline_scene(EMPTY_SCENE).unwrap();

    // Make the profile's parent an existing FILE, so create_dir_all (and the write) fail cross-platform.
    std::fs::write(dir.join("blocked"), "not a directory").unwrap();

    let ticked = engine.advance_live();
    assert!(ticked, "the tick still runs despite the save failure");
    let error = engine
        .profile_save_error()
        .expect("a save IO failure is surfaced, not swallowed");
    assert_eq!(error.code.as_str(), "L1122");
    assert_eq!(
        engine.profile_save_log().len(),
        1,
        "the request is still logged; only the disk write failed"
    );

    // The sim keeps ticking past the failure without panicking.
    engine.advance_live();
    assert_eq!(engine.frame().as_u64(), 2);
    assert_eq!(engine.profile_save_log().len(), 2);
}

/// A pid no live writer of this process owns, for debris an earlier process left.
fn other_pid() -> u32 {
    std::process::id() + 1
}

fn boot_for_sweep(dir: &Path, persist: bool) {
    let mut builder = Engine::builder().profile::<SaveV1>().project_root(dir);
    if persist {
        builder = builder.persist_profile();
    }
    builder.build().expect("boots");
}

#[test]
fn a_persisting_boot_sweeps_foreign_temps_only() {
    let dir = fresh_dir("sweep-persist");
    let other = other_pid();
    let own = format!(".profile.yaml.{}.0.tmp", std::process::id());
    let kept = [
        ("save/profile.yaml", UNLOCKED_V1.to_string()),
        (&format!("save/{own}"), "own".to_string()),
        ("save/profile.yaml.bak.abc", "bak".to_string()),
        (
            &format!("save/.notes.yaml.{other}.0.tmp"),
            "notes".to_string(),
        ),
    ];
    for (rel, text) in &kept {
        write(&dir, rel, text);
    }
    let foreign = format!("save/.profile.yaml.{other}.0.tmp");
    write(&dir, &foreign, "debris");
    age(&dir.join(&foreign));

    boot_for_sweep(&dir, true);

    assert!(!dir.join(&foreign).exists(), "the foreign temp is swept");
    for (rel, text) in &kept {
        assert_eq!(
            &std::fs::read_to_string(dir.join(rel)).unwrap(),
            text,
            "{rel}"
        );
    }
}

#[test]
fn a_non_persisting_boot_leaves_temp_debris_alone() {
    let dir = fresh_dir("sweep-off");
    write(&dir, "save/profile.yaml", UNLOCKED_V1);
    let foreign = format!("save/.profile.yaml.{}.0.tmp", other_pid());
    write(&dir, &foreign, "debris");

    boot_for_sweep(&dir, false);

    assert!(dir.join(&foreign).exists());
}

#[test]
fn the_sweep_follows_a_custom_profile_path() {
    let dir = fresh_dir("sweep-custom");
    let foreign = format!("slots/.one.yaml.{}.0.tmp", other_pid());
    write(&dir, &foreign, "debris");
    age(&dir.join(&foreign));

    Engine::builder()
        .profile::<SaveV1>()
        .profile_path("slots/one.yaml")
        .project_root(&*dir)
        .persist_profile()
        .build()
        .expect("boots");

    assert!(!dir.join(&foreign).exists());
}

#[test]
fn a_load_after_a_failed_save_reverts_to_the_disk_copy() {
    let dir = fresh_dir("load-after-fail");
    write(
        &dir,
        "blocked/profile.yaml",
        "format: 1\nkind: profile\nunlocked_crossbow: false\nruns: 5\n",
    );
    let mut engine = Engine::builder()
        .profile::<SaveV1>()
        .profile_path("blocked/profile.yaml")
        .system("save_fixed", save_fixed)
        .project_root(&*dir)
        .persist_profile()
        .build()
        .expect("boots");
    engine.load_inline_scene(EMPTY_SCENE).unwrap();

    let away = dir.join("blocked-away");
    std::fs::rename(dir.join("blocked"), &away).unwrap();
    std::fs::write(dir.join("blocked"), "not a directory").unwrap();
    engine.advance_live();
    assert_eq!(engine.profile_save_error().unwrap().code.as_str(), "L1122");
    assert_eq!(
        engine
            .world()
            .resource::<Profile<SaveV1>>()
            .unwrap()
            .get()
            .runs,
        42
    );

    std::fs::remove_file(dir.join("blocked")).unwrap();
    std::fs::rename(&away, dir.join("blocked")).unwrap();
    engine.load_inline_scene(EMPTY_SCENE).unwrap();

    assert_eq!(
        engine
            .world()
            .resource::<Profile<SaveV1>>()
            .unwrap()
            .get()
            .runs,
        5
    );
    assert!(engine.profile_save_error().is_none());
}

#[test]
fn two_identical_runs_produce_identical_save_streams() {
    let dir = fresh_dir("save-determinism");
    let build = || {
        let mut engine = Engine::builder()
            .profile::<SaveV1>()
            .system("save_on_frame_zero", save_on_frame_zero)
            .project_root(&*dir)
            .build()
            .expect("boots");
        engine.load_inline_scene(EMPTY_SCENE).unwrap();
        for _ in 0..5 {
            engine.advance_live();
        }
        engine
    };
    let a = build();
    let b = build();
    assert_eq!(
        a.profile_save_log(),
        b.profile_save_log(),
        "two identical runs regenerate the identical save-request stream"
    );
    assert_eq!(a.profile_save_log().len(), 1);
}

/// A profile type whose own `format` field collides with the envelope.
#[derive(Serialize, Deserialize, JsonSchema, Default, Clone, Debug, PartialEq)]
struct SaveFormatField {
    format: u32,
}

#[test]
fn a_profile_type_with_a_top_level_format_field_is_refused_at_build() {
    let dir = fresh_dir("format_field");
    let Err(diagnostic) = Engine::builder()
        .profile::<SaveFormatField>()
        .project_root(&*dir)
        .build()
    else {
        panic!("expected the build to fail");
    };
    assert_eq!(diagnostic.code.as_str(), "L1257");
    assert!(
        diagnostic.message.contains("`format`"),
        "{}",
        diagnostic.message
    );
}

/// Saves on every frame, so the log gains an entry per tick.
fn save_every_frame(world: &mut ludion_ecs::World, _ctx: &ludion_ecs::SystemCtx) {
    if let Some(profile) = world.resource_mut::<Profile<SaveV1>>() {
        profile.save();
    }
}

#[test]
fn the_profile_save_log_drops_the_oldest_entries_beyond_its_capacity() {
    let mut engine = Engine::builder()
        .profile::<SaveV1>()
        .system("save_every_frame", save_every_frame)
        .build()
        .expect("boots");
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    let ticks = 4096 + 5;
    for _ in 0..ticks {
        engine.advance_live();
    }
    let log = engine.profile_save_log();
    assert_eq!(log.len(), 4096, "bounded, oldest dropped first");
    assert_eq!(
        log.front().unwrap().frame.as_u64(),
        (ticks - 4096) as u64,
        "the earliest surviving entry is the (extra+1)-th request"
    );
    assert_eq!(log.back().unwrap().frame.as_u64(), (ticks - 1) as u64);
}

// --- A refused save is backed up before anything replaces it ----------------------------------

/// Bytes no text loader can read, on any platform.
const UNREADABLE: &[u8] = b"format: 1\n\xff\xfe";

/// Makes the file at `path` old enough for a boot to treat it as debris.
#[allow(clippy::disallowed_methods)] // a file's modification time, never reaches the sim
pub(super) fn age(path: &Path) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 3600))
        .unwrap();
}

/// Puts a directory where the backup of `path`'s present bytes goes, so making that backup fails on
/// every platform. Removing the directory makes it possible again. Returns the backup's path.
pub(super) fn block_backup(path: &Path) -> PathBuf {
    let bytes = std::fs::read(path).unwrap();
    let name = path.file_name().unwrap().to_string_lossy();
    let hash = ludion_assets::content_hash(&bytes);
    let backup = path.with_file_name(format!("{name}.bak.{hash:016x}"));
    std::fs::create_dir(&backup).unwrap();
    backup
}

fn temp_name(path: &Path, n: u32) -> PathBuf {
    let name = path.file_name().unwrap().to_string_lossy();
    path.with_file_name(format!(".{name}.{}.{n}.tmp", std::process::id()))
}

/// Takes every temp name this process can use for the next writes of `path` with a folder, so no
/// new file can be written beside it.
pub(super) fn block_temps(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    for n in 0..4096 {
        std::fs::create_dir(temp_name(path, n)).unwrap();
    }
}

pub(super) fn unblock_temps(path: &Path) {
    for n in 0..4096 {
        std::fs::remove_dir(temp_name(path, n)).unwrap();
    }
}

/// The temp files, not the blocking folders, in the folder of `path`.
pub(super) fn temp_files(path: &Path) -> Vec<String> {
    std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| entry.file_type().unwrap().is_file())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.ends_with(".tmp"))
        .collect()
}

/// What every backup of `path` holds, sorted.
pub(super) fn backup_contents(path: &Path) -> Vec<Vec<u8>> {
    let mut held: Vec<Vec<u8>> = backups_of(path)
        .into_iter()
        .map(|name| std::fs::read(path.with_file_name(name)).unwrap())
        .collect();
    held.sort();
    held
}

/// Requests a save and ticks once, so the frame boundary drains it.
fn save_now(engine: &mut Engine) {
    engine
        .world_mut()
        .resource_mut::<Profile<SaveV1>>()
        .unwrap()
        .save();
    engine.advance_live();
}

/// A persisting boot over an unreadable save whose backup is blocked. Returns the engine, the save
/// and the backup's path.
fn boot_blocked(dir: &Path) -> (Engine, PathBuf, PathBuf) {
    let file = dir.join("save/profile.yaml");
    std::fs::create_dir_all(dir.join("save")).unwrap();
    std::fs::write(&file, UNREADABLE).unwrap();
    let backup = block_backup(&file);
    let mut engine = Engine::builder()
        .profile::<SaveV1>()
        .project_root(dir)
        .persist_profile()
        .build()
        .expect("an unreadable save never fails the boot");
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    (engine, file, backup)
}

#[test]
fn a_save_over_a_refused_profile_waits_for_its_backup() {
    let dir = fresh_dir("refused-blocked");
    let (mut engine, file, backup) = boot_blocked(&dir);

    save_now(&mut engine);
    assert_eq!(
        std::fs::read(&file).unwrap(),
        UNREADABLE,
        "nothing replaces a save that has no backup"
    );
    let error = engine.profile_save_error().expect("the refusal to write");
    assert_eq!(error.code.as_str(), "L1122");

    std::fs::remove_dir(&backup).unwrap();
    save_now(&mut engine);
    assert_eq!(std::fs::read(&backup).unwrap(), UNREADABLE);
    let written = std::fs::read_to_string(&file).unwrap();
    assert!(
        without_line_one(&written).starts_with("format: 1\nkind: profile\n"),
        "{written}"
    );
    assert!(engine.profile_save_error().is_none());
}

#[test]
fn a_profile_save_that_cannot_be_written_moves_nothing() {
    let dir = fresh_dir("refused-unwritable");
    let (mut engine, file, backup) = boot_blocked(&dir);
    std::fs::remove_dir(&backup).unwrap();
    block_temps(&file);

    save_now(&mut engine);
    assert_eq!(std::fs::read(&file).unwrap(), UNREADABLE, "still in place");
    assert!(!backup.exists(), "nothing moved");
    let error = engine.profile_save_error().expect("the failed write");
    assert_eq!(error.code.as_str(), "L1122");
    let help = error.help.as_deref().unwrap();
    assert!(!help.contains(".bak."), "{help}");
    assert_eq!(temp_files(&file), Vec::<String>::new());

    unblock_temps(&file);
    save_now(&mut engine);
    assert_eq!(std::fs::read(&backup).unwrap(), UNREADABLE);
    assert!(engine.profile_save_error().is_none());
}

#[test]
fn a_reload_of_a_good_profile_drops_the_pending_backup() {
    let dir = fresh_dir("refused-then-good");
    let (mut engine, file, backup) = boot_blocked(&dir);

    std::fs::write(&file, UNLOCKED_V1).unwrap();
    engine.load_inline_scene(EMPTY_SCENE).expect("later load");
    std::fs::remove_dir(&backup).unwrap();
    save_now(&mut engine);

    let written = std::fs::read_to_string(&file).unwrap();
    assert_eq!(without_line_one(&written), UNLOCKED_V1);
    assert!(engine.profile_save_error().is_none());
    let names: Vec<_> = std::fs::read_dir(dir.join("save"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["profile.yaml"], "no backup of a good save");
}

#[test]
fn a_fresh_foreign_temp_survives_a_persisting_boot() {
    let dir = fresh_dir("fresh-temp");
    write(&dir, "save/profile.yaml", UNLOCKED_V1);
    write(
        &dir,
        "save/.profile.yaml.1.2.tmp",
        "another process, mid-save",
    );

    Engine::builder()
        .profile::<SaveV1>()
        .project_root(&*dir)
        .persist_profile()
        .build()
        .expect("boots");

    assert!(dir.join("save/.profile.yaml.1.2.tmp").exists());
}

/// Writes `bytes` to `path` and takes every permission away, so no read of it succeeds (root reads
/// it all the same).
#[cfg(unix)]
pub(super) fn write_locked(path: &Path, bytes: &[u8]) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
}

/// Asserts that one `<name>.bak.*` sibling of `path` holds `bytes`.
#[cfg(unix)]
pub(super) fn assert_backed_up(path: &Path, bytes: &[u8]) {
    use std::os::unix::fs::PermissionsExt;
    let prefix = format!("{}.bak.", path.file_name().unwrap().to_string_lossy());
    let backups: Vec<PathBuf> = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|found| {
            let name = found.file_name().unwrap().to_string_lossy();
            name.starts_with(&prefix)
        })
        .collect();
    assert_eq!(backups.len(), 1, "one backup of {prefix}: {backups:?}");
    std::fs::set_permissions(&backups[0], std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(std::fs::read(&backups[0]).unwrap(), bytes);
}

#[cfg(unix)]
#[test]
fn a_profile_that_cannot_be_read_is_moved_aside_and_saving_goes_on() {
    let dir = fresh_dir("locked");
    let file = dir.join("save/profile.yaml");
    write_locked(&file, UNLOCKED_V1.as_bytes());
    let mut engine = Engine::builder()
        .profile::<SaveV1>()
        .project_root(dir.path())
        .persist_profile()
        .build()
        .expect("an unreadable save never fails the boot");
    engine.load_inline_scene(EMPTY_SCENE).unwrap();

    save_now(&mut engine);
    assert!(engine.profile_save_error().is_none());
    assert_backed_up(&file, UNLOCKED_V1.as_bytes());
    let written = std::fs::read_to_string(&file).unwrap();
    assert!(
        without_line_one(&written).starts_with("format: 1\nkind: profile\n"),
        "{written}"
    );
}

#[test]
fn a_blocked_backup_names_the_path_in_the_way() {
    let dir = fresh_dir("blocked-help");
    let (mut engine, _file, backup) = boot_blocked(&dir);

    save_now(&mut engine);
    let error = engine.profile_save_error().expect("the refusal to write");
    let help = error.help.as_deref().unwrap();
    assert!(help.contains(&backup.display().to_string()), "{help}");
}

/// Gives a [`write_locked`] file its permissions back.
#[cfg(unix)]
pub(super) fn unlock(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
}

/// The names beside `path` that are backups of it.
pub(super) fn backups_of(path: &Path) -> Vec<String> {
    let prefix = format!("{}.bak.", path.file_name().unwrap().to_string_lossy());
    std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(&prefix))
        .collect()
}

#[cfg(unix)]
fn boot_locked(dir: &Path) -> Option<(Engine, PathBuf)> {
    let file = dir.join("save/profile.yaml");
    write_locked(&file, UNLOCKED_V1.as_bytes());
    if std::fs::read(&file).is_ok() {
        return None; // root reads it all the same
    }
    let mut engine = Engine::builder()
        .profile::<SaveV1>()
        .project_root(dir)
        .persist_profile()
        .build()
        .expect("an unreadable save never fails the boot");
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    Some((engine, file))
}

#[cfg(unix)]
#[test]
fn a_profile_that_cannot_be_read_stays_where_it_is_at_boot() {
    let dir = fresh_dir("locked-load");
    let Some((mut engine, file)) = boot_locked(&dir) else {
        return;
    };
    assert!(file.exists(), "nothing moves at load");
    assert_eq!(backups_of(&file), Vec::<String>::new());
    let report = format!("{:?}", engine.profile_migration());
    assert!(report.contains("left in place"), "{report}");
    assert!(!report.contains("move `"), "{report}");

    unlock(&file);
    engine.load_inline_scene(EMPTY_SCENE).expect("later load");
    let profile = engine.world().resource::<Profile<SaveV1>>().unwrap();
    assert_eq!(profile.get().runs, 7);
    assert_eq!(backups_of(&file), Vec::<String>::new());
}

#[cfg(unix)]
#[test]
fn a_profile_readable_again_at_the_save_is_backed_up_by_hash() {
    let dir = fresh_dir("locked-then-open");
    let Some((mut engine, file)) = boot_locked(&dir) else {
        return;
    };
    unlock(&file);
    save_now(&mut engine);
    let hash = ludion_assets::content_hash(UNLOCKED_V1.as_bytes());
    assert_eq!(backups_of(&file), [format!("profile.yaml.bak.{hash:016x}")]);
    assert_backed_up(&file, UNLOCKED_V1.as_bytes());
}

#[test]
fn a_profile_path_that_names_a_folder_is_never_renamed() {
    let dir = fresh_dir("folder");
    write(&dir, "save/slot/held", "OLD");
    let folder = dir.join("save/slot");
    let mut engine = Engine::builder()
        .profile::<SaveV1>()
        .profile_path("save/slot")
        .project_root(&*dir)
        .persist_profile()
        .build()
        .expect("an unreadable save never fails the boot");
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    save_now(&mut engine);

    assert_eq!(std::fs::read(folder.join("held")).unwrap(), b"OLD");
    assert_eq!(backups_of(&folder), Vec::<String>::new());
    let error = engine.profile_save_error().expect("the refusal to write");
    assert_eq!(error.code.as_str(), "L1122");
    let help = error.help.as_deref().unwrap();
    assert!(help.contains(&folder.display().to_string()), "{help}");
}

#[derive(Serialize, Deserialize, JsonSchema, Default)]
#[serde(default)]
struct WeaponRank {
    name: String,
    rank: u32,
}

#[derive(Serialize, Deserialize, JsonSchema, Default)]
#[serde(default)]
struct ArsenalRank {
    weapons: Vec<WeaponRank>,
}

#[derive(Serialize, Deserialize, JsonSchema, Default)]
#[serde(default)]
struct SaveRenamed {
    unlocked_crossbow: bool,
    run_count: u32,
}

#[derive(Serialize, Deserialize, JsonSchema, Default)]
#[serde(default)]
struct SaveAliased {
    unlocked_crossbow: bool,
    #[serde(alias = "runs")]
    run_count: u32,
}

const ARSENAL: &str = "format: 1\nkind: profile\nweapons:\n  - name: bow\n    level: 1\n  - name: axe\n    level: 2\n  - name: sling\n    level: 3\n";

/// A persisting boot of `P` over `text`, with the scene loaded.
fn boot_saved<P>(name: &str, text: &str) -> (Scratched<Engine>, PathBuf)
where
    P: Serialize + serde::de::DeserializeOwned + JsonSchema + Default + Send + Sync + 'static,
{
    let dir = fresh_dir(name);
    write(&dir, "save/profile.yaml", text);
    let mut engine = Engine::builder()
        .profile::<P>()
        .project_root(&*dir)
        .persist_profile()
        .build()
        .unwrap();
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    let file = dir.join("save/profile.yaml");
    (dir.holding(engine), file)
}

fn request_save<P: Send + Sync + 'static>(engine: &mut Engine) {
    engine
        .world_mut()
        .resource_mut::<Profile<P>>()
        .unwrap()
        .save();
    engine.advance_live();
}

/// The bytes of every backup beside `file`.
fn kept_copies(file: &Path) -> Vec<String> {
    std::fs::read_dir(file.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains(".bak."))
        .map(|path| std::fs::read_to_string(path).unwrap())
        .collect()
}

#[test]
fn a_renamed_field_inside_a_list_is_reported_once_per_path() {
    let (engine, _) = boot_saved::<ArsenalRank>("list-rename", ARSENAL);
    assert_eq!(
        engine.profile_migration().entries,
        [
            ProfileMigrationEntry::FieldsDefaulted {
                fields: vec!["weapons[].rank".to_string()],
            },
            ProfileMigrationEntry::FieldsDropped {
                fields: vec!["weapons[].level".to_string()],
            },
        ]
    );
}

#[derive(Serialize, Deserialize, JsonSchema, PartialEq, Eq, PartialOrd, Ord)]
struct Owned {
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    level: Option<u32>,
}

#[derive(Serialize, Deserialize, JsonSchema, Default)]
#[serde(default)]
struct OwnedSet {
    weapons: BTreeSet<Owned>,
}

#[test]
fn a_set_that_comes_back_in_another_order_is_no_loss() {
    let text = "format: 1\nkind: profile\nweapons:\n  - name: sword\n  - name: axe\n    level: 2\n";
    let (mut engine, file) = boot_saved::<OwnedSet>("set-order", text);
    assert_eq!(engine.profile_migration().entries, []);
    request_save::<OwnedSet>(&mut engine);
    assert_eq!(kept_copies(&file), Vec::<String>::new());
}

fn one_more<'de, D: serde::Deserializer<'de>>(source: D) -> Result<Vec<WeaponRank>, D::Error> {
    let mut weapons = Vec::<WeaponRank>::deserialize(source)?;
    weapons.push(WeaponRank::default());
    Ok(weapons)
}

#[derive(Serialize, Deserialize, JsonSchema, Default)]
#[serde(default)]
struct GrownArsenal {
    #[serde(deserialize_with = "one_more")]
    weapons: Vec<WeaponRank>,
}

#[test]
fn a_list_that_grows_on_load_still_reports_a_lost_field() {
    let (mut engine, file) = boot_saved::<GrownArsenal>("list-grown", ARSENAL);
    assert_eq!(
        engine.profile_migration().entries,
        [ProfileMigrationEntry::FieldsDropped {
            fields: vec!["weapons[].level".to_string()],
        }]
    );
    request_save::<GrownArsenal>(&mut engine);
    assert_eq!(kept_copies(&file), [ARSENAL]);
}

fn move_the_level<'de, D: serde::Deserializer<'de>>(source: D) -> Result<Vec<Owned>, D::Error> {
    let mut weapons = Vec::<Owned>::deserialize(source)?;
    weapons[1].level = weapons[0].level.take();
    Ok(weapons)
}

#[derive(Serialize, Deserialize, JsonSchema, Default)]
#[serde(default)]
struct MovedLevel {
    #[serde(deserialize_with = "move_the_level")]
    weapons: Vec<Owned>,
}

#[test]
fn a_level_that_moves_to_another_weapon_copies_the_file_first() {
    let text = "format: 1\nkind: profile\nweapons:\n  - name: bow\n    level: 1\n  - name: axe\n";
    let (mut engine, file) = boot_saved::<MovedLevel>("level-moved", text);
    assert_eq!(
        engine.profile_migration().entries,
        [ProfileMigrationEntry::FieldsDropped {
            fields: vec!["weapons[].level".to_string()],
        }]
    );
    request_save::<MovedLevel>(&mut engine);
    assert_eq!(kept_copies(&file), [text]);
}

#[derive(Serialize, Deserialize, JsonSchema, Default)]
struct Bag {
    items: Vec<u32>,
}

fn reversed_bags<'de, D: serde::Deserializer<'de>>(source: D) -> Result<Vec<Bag>, D::Error> {
    let mut bags = Vec::<Bag>::deserialize(source)?;
    bags.reverse();
    Ok(bags)
}

#[derive(Serialize, Deserialize, JsonSchema, Default)]
#[serde(default)]
struct ReversedBags {
    #[serde(deserialize_with = "reversed_bags")]
    slots: Vec<Bag>,
}

#[test]
fn an_empty_bag_that_moves_behind_a_full_one_is_no_loss() {
    let text = "format: 1\nkind: profile\nslots:\n  - items: []\n  - items:\n      - 1\n";
    let (mut engine, file) = boot_saved::<ReversedBags>("bags-reversed", text);
    assert_eq!(engine.profile_migration().entries, []);
    request_save::<ReversedBags>(&mut engine);
    assert_eq!(kept_copies(&file), Vec::<String>::new());
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct Grip {
    q: u32,
}

fn no_grip<'de, D: serde::Deserializer<'de>>(source: D) -> Result<Option<Grip>, D::Error> {
    Option::<Grip>::deserialize(source)?;
    Ok(None)
}

#[derive(Serialize, Deserialize, JsonSchema, Default)]
#[serde(default)]
struct LosingGrip {
    #[serde(deserialize_with = "no_grip")]
    grip: Option<Grip>,
}

#[test]
fn an_object_that_loads_as_nothing_copies_the_file_first() {
    let text = "format: 1\nkind: profile\ngrip:\n  q: 1\n";
    let (mut engine, file) = boot_saved::<LosingGrip>("grip-lost", text);
    let entries = engine.profile_migration().entries.clone();
    request_save::<LosingGrip>(&mut engine);
    assert_eq!(
        (entries, kept_copies(&file)),
        (
            vec![ProfileMigrationEntry::FieldsDropped {
                fields: vec!["grip".to_string()],
            }],
            vec![text.to_string()],
        )
    );
}

fn copies_before_the_first_save<P>(name: &str, text: &str)
where
    P: Serialize + serde::de::DeserializeOwned + JsonSchema + Default + Send + Sync + 'static,
{
    let (mut engine, file) = boot_saved::<P>(name, text);
    assert!(kept_copies(&file).is_empty(), "the load copies nothing");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);

    request_save::<P>(&mut engine);
    assert_eq!(kept_copies(&file), [text]);
    assert_ne!(std::fs::read_to_string(&file).unwrap(), text);
    assert!(engine.profile_save_error().is_none());

    request_save::<P>(&mut engine);
    assert_eq!(kept_copies(&file), [text], "one backup");
}

#[test]
fn a_save_after_a_dropped_field_copies_the_file_first() {
    copies_before_the_first_save::<SaveRenamed>("copy-top", UNLOCKED_V1);
    copies_before_the_first_save::<ArsenalRank>("copy-list", ARSENAL);
}

#[test]
fn a_blocked_copy_writes_nothing_until_it_is_unblocked() {
    let (mut engine, file) = boot_saved::<SaveRenamed>("copy-blocked", UNLOCKED_V1);
    let backup = block_backup(&file);

    request_save::<SaveRenamed>(&mut engine);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), UNLOCKED_V1);
    let error = engine.profile_save_error().expect("the refusal to write");
    assert_eq!(error.code.as_str(), "L1122");
    assert!(
        format!("{error}").contains(&backup.display().to_string()),
        "{error}"
    );

    std::fs::remove_dir(&backup).unwrap();
    request_save::<SaveRenamed>(&mut engine);
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), UNLOCKED_V1);
    assert_ne!(std::fs::read_to_string(&file).unwrap(), UNLOCKED_V1);
    assert!(engine.profile_save_error().is_none());
}

#[test]
fn an_aliased_rename_keeps_the_value_and_still_copies() {
    let (mut engine, file) = boot_saved::<SaveAliased>("alias", UNLOCKED_V1);
    let profile = engine.world().resource::<Profile<SaveAliased>>().unwrap();
    assert_eq!(profile.get().run_count, 7);
    request_save::<SaveAliased>(&mut engine);
    assert_eq!(kept_copies(&file), [UNLOCKED_V1]);
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .contains("run_count: 7")
    );
}

fn snapshot(engine: &mut Engine) -> serde_json::Value {
    match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    }
}

fn restore(engine: &mut Engine, snapshot: serde_json::Value) {
    engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
}

#[derive(Serialize, Deserialize, JsonSchema, Default)]
enum Difficulty {
    #[default]
    Easy,
    Hard,
}

#[derive(Serialize, Deserialize, JsonSchema, Default)]
#[serde(default)]
struct SaveDifficulty {
    difficulty: Difficulty,
}

/// What a system saw through `ProfileLoad`, one entry count per tick.
type Seen = std::sync::Arc<std::sync::Mutex<Vec<usize>>>;

fn watching(dir: &Path, seen: &Seen) -> EngineBuilder {
    let seen = seen.clone();
    Engine::builder()
        .profile::<SaveDifficulty>()
        .project_root(dir)
        .save_root(dir)
        .system(
            "watch",
            move |world: &mut ludion_ecs::World, _: &ludion_ecs::SystemCtx| {
                let load = world.resource::<ProfileLoad>().expect("installed");
                seen.lock().unwrap().push(load.migration().entries.len());
            },
        )
}

/// A save naming a variant the type no longer has.
fn old_variant(name: &str) -> ScratchDir {
    let dir = fresh_dir(name);
    write(
        &dir,
        "save/profile.yaml",
        "format: 1\nkind: profile\ndifficulty: Normal\n",
    );
    dir
}

fn last(seen: &Seen) -> usize {
    *seen.lock().unwrap().last().expect("a tick ran")
}

fn disk_report(engine: &Engine) -> Vec<ProfileMigrationEntry> {
    engine
        .world()
        .resource::<ProfileLoad>()
        .unwrap()
        .migration()
        .entries
        .clone()
}

#[test]
fn a_system_reads_the_reset_and_a_switch_or_restore_keeps_it() {
    let dir = old_variant("load-report");
    std::fs::write(dir.join("next.yaml"), "format: 1\nseed: 1\nentities: []\n").unwrap();
    let seen = Seen::default();
    let mut engine = watching(&dir, &seen).build().unwrap();
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    engine.advance_live();
    assert_eq!(last(&seen), 1);
    let report = disk_report(&engine);
    assert!(matches!(report[..], [ProfileMigrationEntry::Reset { .. }]));

    let snapshot = snapshot(&mut engine);
    engine
        .world_mut()
        .resource_mut::<SceneSwitch>()
        .unwrap()
        .request("next.yaml".to_string(), String::new(), Vec::new());
    engine.advance_live();
    engine.advance_live();
    assert_eq!(disk_report(&engine), report, "after a switch");

    restore(&mut engine, snapshot);
    assert_eq!(disk_report(&engine), report, "after a restore");
}

#[test]
fn a_replay_sees_an_empty_profile_load() {
    let dir = old_variant("load-report-replay");
    let seen = Seen::default();
    let mut engine = watching(&dir, &seen).build().unwrap();
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    let path = dir.join("session.lrp");
    engine
        .set_recording(std::fs::File::create(&path).unwrap())
        .unwrap();
    for _ in 0..3 {
        engine.advance_live();
    }
    engine.stop_recording().unwrap();
    assert_eq!(last(&seen), 1);

    seen.lock().unwrap().clear();
    let bytes = std::fs::read(&path).unwrap();
    replay_hashes_with(watching(&dir, &seen), &bytes, &dir).unwrap();
    assert_eq!(last(&seen), 0);
    assert!(seen.lock().unwrap().iter().all(|entries| *entries == 0));
}

#[test]
fn in_place_playback_sees_an_empty_profile_load() {
    let dir = old_variant("load-report-playback");
    let hub = "format: 1\nname: hub\nseed: 5\nentities: []\n";
    std::fs::write(dir.join("hub.yaml"), hub).unwrap();
    let seen = Seen::default();
    let mut engine = watching(&dir, &seen)
        .persist_profile()
        .run_recordings(RunRecordingConfig::default())
        .replay_playback(ReplayPlaybackConfig::default())
        .build()
        .unwrap();
    engine.load_inline_scene(hub).unwrap();
    engine.advance_live();
    engine
        .world_mut()
        .resource_mut::<RunRecording>()
        .unwrap()
        .start("p");
    for _ in 0..10 {
        engine.advance_live();
    }
    engine
        .world_mut()
        .resource_mut::<RunRecording>()
        .unwrap()
        .stop();
    engine.advance_live();

    engine
        .world_mut()
        .resource_mut::<ReplayPlayback>()
        .unwrap()
        .play("p", "hub.yaml");
    for _ in 0..4 {
        engine.advance_live();
    }
    assert_eq!(engine.playing(), Some("p"));
    assert_eq!(last(&seen), 0);
    assert!(disk_report(&engine).is_empty());

    engine.stop_playback();
    assert_eq!(disk_report(&engine).len(), 1, "back after the playback");
}

// --- A file that appears after the start -------------------------------------------------------

fn persisting_profile(dir: &Path) -> Engine {
    let mut engine = Engine::builder()
        .profile::<SaveV1>()
        .project_root(dir)
        .persist_profile()
        .build()
        .expect("boots");
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    engine
}

#[test]
fn a_profile_that_appears_after_the_start_is_backed_up_before_the_first_save() {
    let dir = fresh_dir("late");
    let file = dir.join("save/profile.yaml");
    let mut engine = persisting_profile(&dir);
    write(&dir, "save/profile.yaml", UNLOCKED_V1);

    save_now(&mut engine);
    assert_eq!(backup_contents(&file), [UNLOCKED_V1.as_bytes()]);
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(saved.contains("runs: 0"), "{saved}");
}

#[test]
fn a_profile_that_appears_after_a_bad_one_was_moved_aside_is_backed_up() {
    let dir = fresh_dir("late-after-reset");
    let file = dir.join("save/profile.yaml");
    std::fs::create_dir_all(dir.join("save")).unwrap();
    std::fs::write(&file, UNREADABLE).unwrap();
    let mut engine = persisting_profile(&dir);
    assert!(!file.exists(), "moved aside");
    write(&dir, "save/profile.yaml", UNLOCKED_V1);

    save_now(&mut engine);
    let mut both = [UNREADABLE.to_vec(), UNLOCKED_V1.as_bytes().to_vec()];
    both.sort();
    assert_eq!(backup_contents(&file), both);
}

#[test]
fn a_profile_that_appears_after_a_failed_first_save_is_backed_up() {
    let dir = fresh_dir("late-after-failure");
    let file = dir.join("save/profile.yaml");
    let mut engine = persisting_profile(&dir);
    block_temps(&file);
    save_now(&mut engine);
    assert!(engine.profile_save_error().is_some());
    unblock_temps(&file);
    write(&dir, "save/profile.yaml", UNLOCKED_V1);

    save_now(&mut engine);
    assert_eq!(backup_contents(&file), [UNLOCKED_V1.as_bytes()]);
}

#[test]
fn a_first_start_makes_no_backup_of_its_own_profile() {
    let dir = fresh_dir("late-own");
    let mut engine = persisting_profile(&dir);
    save_now(&mut engine);
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    save_now(&mut engine);
    save_now(&mut engine);
    assert!(backups_of(&dir.join("save/profile.yaml")).is_empty());
}

#[test]
fn two_engines_on_one_empty_folder_move_the_profile_a_bounded_number_of_times() {
    let dir = fresh_dir("late-two");
    let file = dir.join("save/profile.yaml");
    let mut a = persisting_profile(&dir);
    let mut b = persisting_profile(&dir);
    let save = |engine: &mut Engine, runs: u32| {
        let profile = engine.world_mut().resource_mut::<Profile<SaveV1>>();
        profile.unwrap().get_mut().runs = runs;
        save_now(engine);
    };
    for round in 0..3 {
        save(&mut a, 2 * round + 1);
        save(&mut b, 2 * round + 2);
    }
    // One for the file that arrived under `b`, then one replaced file for each.
    assert_eq!(backups_of(&file).len(), 3);
    let left = std::fs::read_to_string(&file).unwrap();
    assert!(left.contains("runs: 6"), "the last writer stands: {left}");
}

#[test]
fn a_host_that_keeps_no_saves_leaves_a_late_profile_alone() {
    let dir = fresh_dir("late-no-persist");
    let file = dir.join("save/profile.yaml");
    let mut engine = Engine::builder()
        .profile::<SaveV1>()
        .project_root(dir.path())
        .build()
        .expect("boots");
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    write(&dir, "save/profile.yaml", UNLOCKED_V1);

    save_now(&mut engine);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), UNLOCKED_V1);
    assert!(backups_of(&file).is_empty());
}

/// Replaces `path` behind the session's back and saves, twice: the first file is kept, the second
/// is not.
pub(super) fn keeps_one_replaced_file(path: &Path, save: &mut dyn FnMut()) {
    assert!(backup_contents(path).is_empty(), "no backup yet");
    std::fs::write(path, b"first replacement").unwrap();
    save();
    assert_eq!(backup_contents(path), [b"first replacement".to_vec()]);
    let ours = std::fs::read(path).unwrap();
    assert_ne!(ours, b"first replacement", "ours is in place");
    std::fs::write(path, b"second replacement").unwrap();
    save();
    assert_eq!(
        backup_contents(path),
        [b"first replacement".to_vec()],
        "one per session and file"
    );
    assert_ne!(std::fs::read(path).unwrap(), b"second replacement");
}

#[test]
fn a_profile_replaced_after_the_load_is_kept_once() {
    let (mut engine, file) = boot_saved::<SaveV1>("replaced-loaded", UNLOCKED_V1);
    keeps_one_replaced_file(&file, &mut || request_save::<SaveV1>(&mut engine));
    assert!(engine.profile_save_error().is_none());
}

#[test]
fn a_profile_replaced_after_our_save_is_kept_once() {
    let (mut engine, file) = boot_saved::<SaveV1>("replaced-saved", UNLOCKED_V1);
    request_save::<SaveV1>(&mut engine);
    engine
        .world_mut()
        .resource_mut::<Profile<SaveV1>>()
        .unwrap()
        .get_mut()
        .runs += 1;
    request_save::<SaveV1>(&mut engine);
    assert!(backup_contents(&file).is_empty(), "own saves keep nothing");
    keeps_one_replaced_file(&file, &mut || request_save::<SaveV1>(&mut engine));
}

#[test]
fn a_reread_knows_the_new_file_and_keeps_its_one_backup() {
    let (mut engine, file) = boot_saved::<SaveV1>("replaced-reread", UNLOCKED_V1);
    let synced =
        |runs: u32| format!("format: 1\nkind: profile\nruns: {runs}\nunlocked_crossbow: true\n");
    std::fs::write(&file, synced(20)).unwrap();
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    request_save::<SaveV1>(&mut engine);
    assert!(backup_contents(&file).is_empty(), "the reread accepted it");

    std::fs::write(&file, synced(30)).unwrap();
    request_save::<SaveV1>(&mut engine);
    assert_eq!(backup_contents(&file), [synced(30).into_bytes()]);

    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    std::fs::write(&file, synced(40)).unwrap();
    request_save::<SaveV1>(&mut engine);
    assert_eq!(backup_contents(&file), [synced(30).into_bytes()]);
}

#[test]
fn two_sessions_saving_in_turn_keep_one_file_each() {
    let (mut one, file) = boot_saved::<SaveV1>("two-sessions", UNLOCKED_V1);
    let mut two = Engine::builder()
        .profile::<SaveV1>()
        .project_root(file.parent().unwrap().parent().unwrap())
        .persist_profile()
        .build()
        .unwrap();
    two.load_inline_scene(EMPTY_SCENE).unwrap();
    for turn in 0..10 {
        for (engine, base) in [(&mut *one, 100), (&mut two, 200)] {
            engine
                .world_mut()
                .resource_mut::<Profile<SaveV1>>()
                .unwrap()
                .get_mut()
                .runs = base + turn;
            request_save::<SaveV1>(engine);
        }
    }
    assert_eq!(backup_contents(&file).len(), 2);
}

/// Holds `path` from another thread for `held`, so that nothing else can open it, as a scanner does.
#[cfg(windows)]
pub(super) fn hold(path: &Path, held: std::time::Duration) -> std::thread::JoinHandle<()> {
    use std::os::windows::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(path)
        .unwrap();
    std::thread::spawn(move || {
        std::thread::sleep(held);
        drop(file);
    })
}

#[cfg(windows)]
pub(super) const BRIEFLY: std::time::Duration = std::time::Duration::from_millis(100);

#[cfg(windows)]
#[test]
fn a_start_waits_out_a_short_lock_on_the_profile() {
    let dir = fresh_dir("held-briefly");
    write(&dir, "save/profile.yaml", UNLOCKED_V1);
    let file = dir.join("save/profile.yaml");
    let holder = hold(&file, BRIEFLY);
    let engine = Engine::builder()
        .profile::<SaveV1>()
        .project_root(dir.path())
        .persist_profile()
        .build()
        .unwrap();
    holder.join().unwrap();
    assert_eq!(
        engine
            .world()
            .resource::<Profile<SaveV1>>()
            .unwrap()
            .get()
            .runs,
        7
    );
    assert!(engine.profile_migration().entries.is_empty());
    assert!(backup_contents(&file).is_empty());
}

#[cfg(windows)]
#[test]
fn a_start_gives_up_on_a_lock_that_stays_and_leaves_the_file() {
    let dir = fresh_dir("held-long");
    write(&dir, "save/profile.yaml", UNLOCKED_V1);
    let file = dir.join("save/profile.yaml");
    let holder = hold(&file, std::time::Duration::from_secs(3));
    let engine = Engine::builder()
        .profile::<SaveV1>()
        .project_root(dir.path())
        .persist_profile()
        .build()
        .unwrap();
    assert_eq!(
        engine
            .world()
            .resource::<Profile<SaveV1>>()
            .unwrap()
            .get()
            .runs,
        0
    );
    assert!(!engine.profile_migration().entries.is_empty());
    holder.join().unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), UNLOCKED_V1);
    assert!(backup_contents(&file).is_empty());
}

// --- The checksum line -------------------------------------------------------------------------

/// The cuts of `full` at `path` that load without a report, or whose bytes the next save loses.
/// `load_and_save` boots on the file, saves once and says whether anything was reported.
pub(super) fn assert_no_silent_cut(
    path: &Path,
    full: &[u8],
    mut load_and_save: impl FnMut() -> bool,
) {
    let mut silent = Vec::new();
    for len in 0..full.len() {
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, &full[..len]).unwrap();
        let reported = load_and_save();
        if !reported
            || !backup_contents(path)
                .iter()
                .any(|held| held == &full[..len])
        {
            silent.push(len);
        }
    }
    assert!(
        silent.is_empty(),
        "{} of {} cuts are silent, after bytes {silent:?}",
        silent.len(),
        full.len()
    );
}

/// The samples a previous build reads: the file as written, and without its first line.
pub(super) fn without_line_one(text: &str) -> &str {
    let (first, rest) = text.split_once('\n').unwrap();
    assert!(first.starts_with("# checksum: "), "{text}");
    rest
}

#[derive(Serialize, Deserialize, JsonSchema, Default, Clone, Debug, PartialEq)]
#[serde(default)]
struct Audio {
    volume: u32,
    muted: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Default, Clone, Debug, PartialEq)]
#[serde(default)]
struct Sample {
    runs: u32,
    coins: u64,
    title: String,
    audio: Audio,
    deaths: u32,
}

fn sample() -> Sample {
    Sample {
        runs: 133,
        coins: 90210,
        title: "Diver of the deep".into(),
        audio: Audio {
            volume: 85,
            muted: true,
        },
        deaths: 47,
    }
}

fn sample_game(root: &Path, persist: bool) -> Engine {
    let builder = Engine::builder().profile::<Sample>().project_root(root);
    let builder = if persist {
        builder.persist_profile()
    } else {
        builder
    };
    builder.build().expect("boots")
}

fn held(engine: &Engine) -> Sample {
    engine
        .world()
        .resource::<Profile<Sample>>()
        .unwrap()
        .get()
        .clone()
}

fn save_sample(engine: &mut Engine) {
    engine
        .world_mut()
        .resource_mut::<Profile<Sample>>()
        .unwrap()
        .save();
    engine.advance_live();
}

/// Writes the sample through the engine and returns the file's text.
fn written_sample(dir: &Path) -> String {
    let mut engine = sample_game(dir, true);
    *engine
        .world_mut()
        .resource_mut::<Profile<Sample>>()
        .unwrap()
        .get_mut() = sample();
    save_sample(&mut engine);
    std::fs::read_to_string(dir.join("save/profile.yaml")).unwrap()
}

/// The report's entry kinds, as serialized.
fn kinds(engine: &Engine) -> Vec<String> {
    let value = serde_json::to_value(engine.profile_migration()).unwrap();
    let entries = value["entries"].as_array().cloned().unwrap_or_default();
    entries
        .iter()
        .map(|entry| entry["kind"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn no_cut_of_a_profile_is_silent() {
    let dir = fresh_dir("cuts");
    let full = written_sample(&dir);
    assert_no_silent_cut(&dir.join("save/profile.yaml"), full.as_bytes(), || {
        let mut engine = sample_game(&dir, true);
        let reported = !engine.profile_migration().is_clean();
        save_sample(&mut engine);
        reported
    });
}

#[test]
fn a_profile_without_a_good_checksum_line_is_never_refused() {
    let dir = fresh_dir("sum-lines");
    let full = written_sample(&dir);
    let body = without_line_one(&full);
    let path = dir.join("save/profile.yaml");
    for (text, want) in [
        (full.clone(), &[][..]),
        (full.replace('\n', "\r\n"), &[]),
        (body.to_string(), &[]),
        (format!("# a note\n{body}"), &[]),
        (
            format!("# checksum: nonsense\n{body}"),
            &["checksum_mismatch"],
        ),
        (format!("# checksum:\n{body}"), &["checksum_mismatch"]),
    ] {
        std::fs::write(&path, &text).unwrap();
        let engine = sample_game(&dir, true);
        assert_eq!(held(&engine), sample(), "{text}");
        assert_eq!(kinds(&engine), want, "{text}");
    }
}

#[test]
fn a_hand_edited_profile_is_reported_once_loads_and_is_copied_at_the_save() {
    let dir = fresh_dir("sum-edit");
    let edited = written_sample(&dir).replace("runs: 133", "runs: 400");
    let path = dir.join("save/profile.yaml");
    std::fs::write(&path, &edited).unwrap();

    let mut reader = sample_game(&dir, false);
    assert_eq!(kinds(&reader), ["checksum_mismatch"]);
    save_sample(&mut reader);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);
    assert!(backup_contents(&path).is_empty(), "it writes nothing");

    let mut engine = sample_game(&dir, true);
    assert_eq!(kinds(&engine), ["checksum_mismatch"]);
    assert_eq!(held(&engine).runs, 400);
    assert!(backup_contents(&path).is_empty(), "nothing moves at load");
    save_sample(&mut engine);
    save_sample(&mut engine);
    assert_eq!(backup_contents(&path), [edited.into_bytes()]);

    let engine = sample_game(&dir, true);
    assert!(kinds(&engine).is_empty(), "{:?}", kinds(&engine));
    assert_eq!(held(&engine).runs, 400);
}

#[test]
fn a_recording_and_a_snapshot_hold_the_profile_text_without_the_line() {
    let dir = fresh_dir("sum-embedded");
    written_sample(&dir);
    let mut engine = sample_game(&dir, true);
    engine.load_inline_scene(EMPTY_SCENE).unwrap();
    let replay = dir.join("run.lrp");
    engine
        .set_recording(std::fs::File::create(&replay).unwrap())
        .unwrap();
    engine.advance_live();
    engine.stop_recording().unwrap();
    let bytes = std::fs::read(&replay).unwrap();
    let header = ReplayReader::new(&bytes).unwrap().header().clone();
    let carried = header.profile.expect("carried");
    assert!(carried.starts_with("format: 1\n"), "{carried}");
    let snapshot = match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    let text = snapshot["profile"].as_str().expect("the profile text");
    assert!(text.starts_with("format: 1\n"), "{text}");
}

#[test]
fn the_previous_reader_takes_a_profile_with_the_line() {
    let dir = fresh_dir("sum-reader");
    let full = written_sample(&dir);
    let read = |text: &str| ludion_scene::open_profile(text).expect("parses").fields;
    assert_eq!(read(&full), read(without_line_one(&full)));
}
