//! Disk loads across a game update (`Plan/checkpoints.md`, C2): under `DiskDrift::Migrate` a file
//! another build wrote goes through the snapshot migration, and one that would lose anything is still
//! refused. A "build" here is the set of component shapes and the projectile capacity an engine
//! registers.

use super::checkpoints::{
    Act, Script, checkpoints, edit_file, foreign_build, fresh_dir, full_hash, refused_kind, script,
    snapshot_of,
};
use ludion_core::codes::code;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{
    CheckpointConfig, Checkpoints, DiskDrift, Engine, ProjectileConfig, RefusalKind, RestoreEntry,
    RestoreOutcome, spawn_projectile,
};
use ludion_projectiles::ProjectileDesc;
use ludion_sim::WorldHash;
use ludion_testkit::ScratchDir;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct GearV1 {
    hp: u32,
}

/// [`GearV1`] after an update added a field.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct GearV2 {
    hp: u32,
    #[serde(default)]
    mana: u32,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct Spare {
    tag: u32,
}

/// A component no update touches.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct Label {
    text: String,
}

#[derive(Clone, Copy)]
struct Build {
    mana: bool,
    spare: bool,
    capacity: u32,
    /// Projectiles fired over the first frames.
    shots: u64,
}

const V1: Build = Build {
    mana: false,
    spare: false,
    capacity: 16,
    shots: 0,
};

const V2: Build = Build { mana: true, ..V1 };

/// The scene's Gear values differ by build, so a load is visible.
fn scene(build: Build) -> String {
    let (a, b) = if build.mana { (1, 2) } else { (7, 9) };
    let spare = if build.spare {
        "      Spare:\n        tag: 3\n"
    } else {
        ""
    };
    format!(
        "format: 1\nname: hub\nseed: 5\nentities:\n  - name: a\n    components:\n      Label:\n        \
         text: first\n      Gear:\n        hp: {a}\n  - name: b\n    components:\n      Gear:\n        hp: {b}\n{spare}"
    )
}

fn director(script: Script, shots: u64) -> impl Fn(&mut World, &SystemCtx) + Send + Sync + 'static {
    move |world, ctx| {
        let frame = ctx.frame.as_u64();
        if frame < shots {
            spawn_projectile(world, ProjectileDesc::new([0.0; 3], [1.0, 0.0, 0.0]));
        }
        for (_, act) in script.iter().filter(|(at, _)| *at == frame) {
            if matches!(act, Act::Churn) {
                for (gear,) in world.query::<(&mut GearV1,)>() {
                    gear.hp += 100;
                }
                for (gear,) in world.query::<(&mut GearV2,)>() {
                    gear.hp += 100;
                }
                continue;
            }
            let checkpoints = world.resource_mut::<Checkpoints>().unwrap();
            match act {
                Act::Capture(name) => checkpoints.capture(*name),
                Act::Restore(name) => checkpoints.restore(*name),
                Act::Persist(name) => checkpoints.persist(*name),
                Act::LoadDisk => checkpoints.load_disk(),
                Act::PersistFile(file) => checkpoints.persist_file(*file, *file),
                Act::PersistSlotFile(file, slot) => {
                    checkpoints.persist_slot_file(*file, *slot, *file);
                }
                Act::LoadFile(file) => checkpoints.load_file(*file),
                other => panic!("not scripted here: {other:?}"),
            }
        }
    }
}

fn boot(dir: &Path, build: Build, disk_drift: DiskDrift, acts: &[(u64, Act)]) -> Engine {
    let mut builder = Engine::builder()
        .project_root(dir)
        .persist_profile()
        .checkpoints(CheckpointConfig { max_slots: 4 });
    if disk_drift == DiskDrift::Migrate {
        builder = builder.checkpoint_disk_drift(disk_drift);
    }
    let mut engine = builder
        .projectiles(ProjectileConfig {
            capacity: build.capacity,
            ..ProjectileConfig::default()
        })
        .components(move |registry| {
            registry.register::<Label>("Label")?;
            if build.mana {
                registry.register::<GearV2>("Gear")?;
            } else {
                registry.register::<GearV1>("Gear")?;
            }
            if build.spare {
                registry.register::<Spare>("Spare")?;
            }
            Ok(())
        })
        .system("director", director(script(acts), build.shots))
        .build()
        .expect("boots");
    engine.load_inline_scene(&scene(build)).unwrap();
    engine
}

fn run(engine: &mut Engine, ticks: usize) -> Vec<WorldHash> {
    (0..ticks)
        .map(|_| {
            engine.advance_live();
            full_hash(engine)
        })
        .collect()
}

const CONTINUE: &str = "save/checkpoint.json";
const NAMED: &str = "save/checkpoints/one.json";

/// `build` writes the Continue file (slot `a`) and the named live file `one`, then quits.
fn write_saves(label: &str, build: Build) -> ScratchDir {
    let dir = fresh_dir(label);
    let acts = [
        (5, Act::Capture("a")),
        (6, Act::Persist("a")),
        (10, Act::PersistFile("one")),
    ];
    run(&mut boot(&dir, build, DiskDrift::Refuse, &acts), 12);
    assert!(dir.join(CONTINUE).exists() && dir.join(NAMED).exists());
    dir
}

fn backups(dir: &Path) -> usize {
    [dir.join("save"), dir.join("save/checkpoints")]
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.contains(".bak."))
        .count()
}

/// The `(hp, mana)` of every Gear, in entity order.
fn gears(engine: &mut Engine) -> Vec<(u64, Option<u64>)> {
    snapshot_of(engine)["entities"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entity| entity["components"].get("Gear"))
        .map(|gear| (gear["hp"].as_u64().unwrap(), gear["mana"].as_u64()))
        .collect()
}

fn assert_restored(engine: &Engine, name: &str) {
    assert!(
        matches!(
            checkpoints(engine).last_restore(),
            Some(RestoreOutcome::Restored { name: restored, .. }) if restored == name
        ),
        "{:?}",
        checkpoints(engine).last_restore()
    );
}

/// Loads the written file `relative` (copied in after the boot, so the load is what meets it) and
/// expects an `OtherBuild` refusal with a backup and an untouched world.
fn refused(
    label: &str,
    written: &Path,
    build: Build,
    drift: DiskDrift,
    relative: &str,
    spoil: impl Fn(&Path),
) {
    let load = if relative == CONTINUE {
        Act::LoadDisk
    } else {
        Act::LoadFile("one")
    };
    let dir = fresh_dir(label);
    let mut engine = boot(&dir, build, drift, &[(3, load)]);
    let target = dir.join(relative);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::copy(written.join(relative), &target).unwrap();
    spoil(&target);
    let control_dir = fresh_dir(&format!("{label}-control"));
    let mut control = boot(&control_dir, build, drift, &[]);
    assert_eq!(
        run(&mut engine, 6),
        run(&mut control, 6),
        "{label}: the world is untouched"
    );
    assert_eq!(refused_kind(&engine), RefusalKind::OtherBuild, "{label}");
    assert!(!target.exists(), "{label}: renamed away");
    assert_eq!(backups(&dir), 1, "{label}");
    assert!(checkpoints(&engine).last_migration().is_empty(), "{label}");
    assert!(checkpoints(&engine).slots().is_empty(), "{label}");
}

#[test]
fn checkpoint_disk_drift_without_checkpoints_is_refused_at_build() {
    for drift in [DiskDrift::Refuse, DiskDrift::Migrate] {
        let error = Engine::builder()
            .checkpoint_disk_drift(drift)
            .build()
            .err()
            .expect("refused");
        assert_eq!(error.code, code::CHECKPOINT_CONFIG_INVALID);
    }
}

#[test]
fn an_explicit_refuse_is_the_default() {
    let written = write_saves("drift-explicit", V1);
    let dir = fresh_dir("drift-explicit-load");
    std::fs::create_dir_all(dir.join("save/checkpoints")).unwrap();
    std::fs::copy(written.join(NAMED), dir.join(NAMED)).unwrap();
    let engine = Engine::builder()
        .project_root(dir.path())
        .persist_profile()
        .checkpoints(CheckpointConfig { max_slots: 4 })
        .checkpoint_disk_drift(DiskDrift::Refuse)
        .components(|registry| registry.register::<GearV2>("Gear"))
        .build()
        .expect("boots");
    let row = checkpoints(&engine).file("one").expect("listed");
    assert_eq!(row.refusal, Some(RefusalKind::OtherBuild));
}

#[test]
fn a_strict_load_refuses_another_game_build() {
    let written = write_saves("drift-strict", V1);
    for (label, file) in [("named", NAMED), ("continue", CONTINUE)] {
        let label = format!("drift-strict-{label}");
        refused(&label, &written, V2, DiskDrift::Refuse, file, |_| {});
    }
}

#[test]
fn a_refused_load_names_the_games_component() {
    let written = write_saves("drift-names", V1);
    let dir = fresh_dir("drift-names-load");
    let mut engine = boot(&dir, V2, DiskDrift::Refuse, &[(3, Act::LoadFile("one"))]);
    std::fs::create_dir_all(dir.join("save/checkpoints")).unwrap();
    std::fs::copy(written.join(NAMED), dir.join(NAMED)).unwrap();
    run(&mut engine, 4);
    let Some(RestoreOutcome::Refused { reason, .. }) = checkpoints(&engine).last_restore() else {
        panic!("{:?}", checkpoints(&engine).last_restore());
    };
    assert_eq!(reason, "the game's `Gear` changed since this run was saved");
}

#[test]
fn a_lenient_load_fills_an_added_field_and_reports_it() {
    let dir = write_saves("drift-migrate", V1);
    let mut file: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join(NAMED)).expect("the file v1 wrote"))
            .unwrap();
    let mut engine = boot(&dir, V2, DiskDrift::Migrate, &[(3, Act::LoadFile("one"))]);
    run(&mut engine, 4);
    assert_restored(&engine, "one");
    assert_eq!(gears(&mut engine), [(7, Some(0)), (9, Some(0))]);

    let mut loaded = snapshot_of(&mut engine)["entities"].take();
    for entity in loaded.as_array_mut().unwrap() {
        let gear = entity["components"]["Gear"].as_object_mut().unwrap();
        assert_eq!(gear.remove("mana"), Some(json!(0)));
    }
    assert_eq!(
        loaded,
        file["slot"]["entities"].take(),
        "nothing else moved"
    );

    let report = checkpoints(&engine).last_migration();
    assert_eq!(report.len(), 2, "{report:?}");
    for entry in report {
        assert!(
            matches!(
                entry,
                RestoreEntry::ComponentMigrated { component, filled, removed, .. }
                    if component == "Gear" && *filled == ["mana"] && removed.is_empty()
            ),
            "{entry:?}"
        );
    }
    assert!(dir.join(NAMED).exists(), "a load keeps the file");
    assert_eq!(backups(&dir), 0);
}

#[test]
fn a_migrated_continue_restores_in_memory() {
    let dir = write_saves("drift-then-restore", V1);
    // The load lifts the frame to the slot's, 6.
    let acts = [(3, Act::LoadDisk), (8, Act::Churn), (12, Act::Restore("a"))];
    let mut engine = boot(&dir, V2, DiskDrift::Migrate, &acts);
    run(&mut engine, 4);
    assert_restored(&engine, "a");
    assert_eq!(checkpoints(&engine).last_migration().len(), 2);
    run(&mut engine, 4);
    assert_eq!(gears(&mut engine), [(107, Some(0)), (109, Some(0))]);
    run(&mut engine, 4);
    assert_restored(&engine, "a");
    assert_eq!(gears(&mut engine), [(7, Some(0)), (9, Some(0))]);
    assert!(checkpoints(&engine).last_migration().is_empty());
}

#[test]
fn a_migrated_slot_persists_in_this_builds_shape() {
    let dir = write_saves("drift-repersist", V1);
    let acts = [
        (3, Act::LoadDisk),
        (6, Act::Persist("a")),
        (8, Act::PersistSlotFile("two", "a")),
    ];
    run(&mut boot(&dir, V2, DiskDrift::Migrate, &acts), 10);

    for (load, name) in [(Act::LoadDisk, "a"), (Act::LoadFile("two"), "two")] {
        let mut engine = boot(&dir, V2, DiskDrift::Refuse, &[(3, load)]);
        run(&mut engine, 4);
        assert_restored(&engine, name);
        assert_eq!(gears(&mut engine), [(7, Some(0)), (9, Some(0))]);
        assert_eq!(
            snapshot_of(&mut engine)["entities"][0]["components"]["Label"],
            json!({ "text": "first" })
        );
        assert!(checkpoints(&engine).last_migration().is_empty());
    }
    assert_eq!(backups(&dir), 0);
}

#[test]
fn a_lenient_load_refuses_a_removed_component() {
    let written = write_saves("drift-removed", Build { spare: true, ..V1 });
    for (label, file) in [("named", NAMED), ("continue", CONTINUE)] {
        let label = format!("drift-removed-{label}");
        refused(&label, &written, V1, DiskDrift::Migrate, file, |_| {});
    }
}

#[test]
fn a_lenient_load_refuses_another_engine_version() {
    let written = write_saves("drift-engine", V1);
    for (label, file) in [("named", NAMED), ("continue", CONTINUE)] {
        let label = format!("drift-engine-{label}");
        refused(
            &label,
            &written,
            V2,
            DiskDrift::Migrate,
            file,
            foreign_build,
        );
    }
    // The stamp alone decides it: an otherwise identical build is refused too.
    refused(
        "drift-engine-same",
        &written,
        V1,
        DiskDrift::Migrate,
        NAMED,
        |path| {
            edit_file(path, |file| {
                file["build"]["engine_version"] = json!("0.0.0-old")
            });
        },
    );
}

#[test]
fn a_lenient_load_refuses_a_damaged_file() {
    let written = write_saves("drift-damaged", V1);
    let dir = fresh_dir("drift-damaged-load");
    std::fs::create_dir_all(dir.join("save/checkpoints")).unwrap();
    std::fs::copy(written.join(NAMED), dir.join(NAMED)).unwrap();
    let text = std::fs::read_to_string(dir.join(NAMED)).unwrap();
    let damaged = text.replacen("\"hp\":7", "\"hp\":6", 1);
    assert_ne!(damaged, text);
    std::fs::write(dir.join(NAMED), damaged).unwrap();
    let engine = boot(&dir, V2, DiskDrift::Migrate, &[]);
    let row = checkpoints(&engine).file("one").expect("listed");
    assert_eq!(row.refusal, Some(RefusalKind::Unreadable));
}

#[test]
fn a_lenient_load_refuses_a_projectile_pool_too_small() {
    let written = write_saves("drift-pool", Build { shots: 4, ..V1 });
    let small = Build { capacity: 2, ..V1 };
    for (label, file) in [("named", NAMED), ("continue", CONTINUE)] {
        let label = format!("drift-pool-{label}");
        refused(&label, &written, small, DiskDrift::Migrate, file, |_| {});
    }
}

#[test]
fn the_boot_reads_follow_the_switch() {
    let dir = write_saves("drift-boot", V1);

    let lenient = boot(&dir, V2, DiskDrift::Migrate, &[]);
    let row = checkpoints(&lenient).file("one").expect("listed");
    assert_eq!(row.refusal, None);
    assert!(checkpoints(&lenient).disk().is_some());
    assert_eq!(backups(&dir), 0);
    drop(lenient);

    let strict = boot(&dir, V2, DiskDrift::Refuse, &[]);
    let row = checkpoints(&strict).file("one").expect("listed");
    assert_eq!(row.refusal, Some(RefusalKind::OtherBuild));
    assert!(checkpoints(&strict).disk().is_none());
    assert_eq!(backups(&dir), 1, "the Continue file alone");
}

// A loss that keeps every key: one component, `Shape`, whose type changes between the builds.

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct ItemV1 {
    id: u32,
    #[serde(default)]
    insured: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct ItemV2 {
    id: u32,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct CargoV1 {
    items: Vec<ItemV1>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct CargoV2 {
    items: Vec<ItemV2>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
enum ModeV1 {
    Slow,
    Fast,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
enum ModeV2 {
    Slow,
    #[serde(other)]
    Unknown,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct DriveV1 {
    mode: ModeV1,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct DriveV2 {
    mode: ModeV2,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct RangeV1 {
    reach: f64,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct RangeV2 {
    reach: f32,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct PointV1 {
    x: f32,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct PointV2 {
    x: f32,
    #[serde(default)]
    y: u32,
}

/// An engine whose one component `Shape` is a `T`, on an entity authored as `value`.
fn boot_shape<T>(dir: &Path, value: &str, disk_drift: DiskDrift, acts: &[(u64, Act)]) -> Engine
where
    T: ludion_ecs::Component + Clone + Serialize + serde::de::DeserializeOwned + JsonSchema,
{
    let mut engine = Engine::builder()
        .project_root(dir)
        .persist_profile()
        .checkpoints(CheckpointConfig { max_slots: 4 })
        .checkpoint_disk_drift(disk_drift)
        .components(|registry| registry.register::<T>("Shape"))
        .system("director", director(script(acts), 0))
        .build()
        .expect("boots");
    let fields: String = value
        .lines()
        .map(|line| format!("        {line}\n"))
        .collect();
    engine
        .load_inline_scene(&format!(
            "format: 1\nname: hub\nseed: 5\nentities:\n  - name: a\n    components:\n      \
             Shape:\n{fields}"
        ))
        .unwrap();
    engine
}

/// A `V1` build writes `value` to the named file; a `V2` build refuses to migrate it. Returns the
/// refusal's reason.
fn refused_change<V1T, V2T>(label: &str, value: &str, v2_value: &str) -> String
where
    V1T: ludion_ecs::Component + Clone + Serialize + serde::de::DeserializeOwned + JsonSchema,
    V2T: ludion_ecs::Component + Clone + Serialize + serde::de::DeserializeOwned + JsonSchema,
{
    let written = fresh_dir(label);
    let acts = [(5, Act::PersistFile("one"))];
    run(
        &mut boot_shape::<V1T>(&written, value, DiskDrift::Refuse, &acts),
        7,
    );

    let dir = fresh_dir(&format!("{label}-load"));
    let acts = [(3, Act::LoadFile("one"))];
    let mut engine = boot_shape::<V2T>(&dir, v2_value, DiskDrift::Migrate, &acts);
    let target = dir.join(NAMED);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::copy(written.join(NAMED), &target).unwrap();
    let control_dir = fresh_dir(&format!("{label}-control"));
    let mut control = boot_shape::<V2T>(&control_dir, v2_value, DiskDrift::Migrate, &[]);
    assert_eq!(
        run(&mut engine, 6),
        run(&mut control, 6),
        "{label}: the world is untouched"
    );
    assert_eq!(refused_kind(&engine), RefusalKind::OtherBuild, "{label}");
    assert!(!target.exists(), "{label}: renamed away");
    assert_eq!(backups(&dir), 1, "{label}");
    assert!(checkpoints(&engine).last_migration().is_empty(), "{label}");
    match checkpoints(&engine).last_restore() {
        Some(RestoreOutcome::Refused { reason, .. }) => reason.clone(),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn a_lenient_load_refuses_a_field_dropped_inside_a_list() {
    let reason = refused_change::<CargoV1, CargoV2>(
        "drift-list",
        "items:\n  - id: 1\n    insured: true",
        "items: []",
    );
    assert!(reason.contains(r#"component: "Shape""#), "{reason}");
    assert!(
        reason.contains(r#"removed: ["items[].insured"]"#),
        "{reason}"
    );
}

#[test]
fn a_lenient_load_fills_a_field_gained_inside_a_list() {
    let written = fresh_dir("drift-list-gain");
    let acts = [(5, Act::PersistFile("one"))];
    let value = "items:\n  - id: 4\n  - id: 9";
    run(
        &mut boot_shape::<CargoV2>(&written, value, DiskDrift::Refuse, &acts),
        7,
    );

    let dir = fresh_dir("drift-list-gain-load");
    let acts = [(3, Act::LoadFile("one"))];
    let empty = "items: []";
    let mut engine = boot_shape::<CargoV1>(&dir, empty, DiskDrift::Migrate, &acts);
    std::fs::create_dir_all(dir.join("save/checkpoints")).unwrap();
    std::fs::copy(written.join(NAMED), dir.join(NAMED)).unwrap();
    run(&mut engine, 4);

    assert_restored(&engine, "one");
    assert_eq!(
        snapshot_of(&mut engine)["entities"][0]["components"]["Shape"],
        json!({ "items": [{ "id": 4, "insured": false }, { "id": 9, "insured": false }] })
    );
    let report = checkpoints(&engine).last_migration();
    assert!(
        matches!(
            report,
            [RestoreEntry::ComponentMigrated { filled, removed, .. }]
                if *filled == ["items[].insured"] && removed.is_empty()
        ),
        "{report:?}"
    );
    assert_eq!(backups(&dir), 0);
}

#[test]
fn a_slot_migrated_inside_a_list_is_rewritten_restores_and_persists() {
    let written = fresh_dir("drift-list-slot");
    let acts = [
        (3, Act::Capture("s")),
        (5, Act::PersistSlotFile("one", "s")),
    ];
    let value = "items:\n  - id: 4\n  - id: 9";
    run(
        &mut boot_shape::<CargoV2>(&written, value, DiskDrift::Refuse, &acts),
        7,
    );

    let dir = fresh_dir("drift-list-slot-load");
    let acts = [
        (3, Act::LoadFile("one")),
        (8, Act::Restore("s")),
        (12, Act::PersistSlotFile("two", "s")),
    ];
    let mut engine = boot_shape::<CargoV1>(&dir, "items: []", DiskDrift::Migrate, &acts);
    std::fs::create_dir_all(dir.join("save/checkpoints")).unwrap();
    std::fs::copy(written.join(NAMED), dir.join(NAMED)).unwrap();
    run(&mut engine, 9);
    assert_restored(&engine, "s");
    assert!(
        checkpoints(&engine).last_migration().is_empty(),
        "the slot is in this build's shape"
    );
    run(&mut engine, 5);
    let persisted = std::fs::read_to_string(dir.join("save/checkpoints/two.json")).unwrap();
    assert!(persisted.contains("insured"), "{persisted}");
}

#[test]
fn a_lenient_load_keeps_an_f32_that_is_not_exact_in_binary() {
    let written = fresh_dir("drift-f32");
    let acts = [(5, Act::PersistFile("one"))];
    run(
        &mut boot_shape::<PointV1>(&written, "x: 0.1", DiskDrift::Refuse, &acts),
        7,
    );

    let dir = fresh_dir("drift-f32-load");
    let acts = [(3, Act::LoadFile("one"))];
    let mut engine = boot_shape::<PointV2>(&dir, "x: 0.5", DiskDrift::Migrate, &acts);
    std::fs::create_dir_all(dir.join("save/checkpoints")).unwrap();
    std::fs::copy(written.join(NAMED), dir.join(NAMED)).unwrap();
    run(&mut engine, 4);

    assert_restored(&engine, "one");
    let shape = snapshot_of(&mut engine)["entities"][0]["components"]["Shape"].take();
    assert_eq!(shape["x"].as_f64().unwrap() as f32, 0.1_f32);
    assert_eq!(shape["y"], json!(0));
    let report = checkpoints(&engine).last_migration();
    assert!(
        matches!(
            report,
            [RestoreEntry::ComponentMigrated { filled, removed, .. }]
                if *filled == ["y"] && removed.is_empty()
        ),
        "{report:?}"
    );
}

#[test]
fn a_lenient_load_refuses_an_absorbed_enum_value() {
    let reason = refused_change::<DriveV1, DriveV2>("drift-enum", "mode: Fast", "mode: Slow");
    assert!(reason.contains("Shape on entity"), "{reason}");
}

#[test]
fn a_lenient_load_refuses_a_narrowed_number() {
    // A value exact in `f32`, like 0.5, narrows without loss; this one does not.
    let reason =
        refused_change::<RangeV1, RangeV2>("drift-narrow", "reach: 0.123456789012", "reach: 0.5");
    assert!(reason.contains("Shape on entity"), "{reason}");
}

#[test]
fn a_lenient_load_refuses_a_removed_field() {
    let reason = refused_change::<GearV2, GearV1>("drift-field", "hp: 7\nmana: 3", "hp: 1");
    assert!(reason.contains("ComponentMigrated"), "{reason}");
    assert!(reason.contains(r#"removed: ["mana"]"#), "{reason}");
}

#[test]
fn a_migrated_load_is_deterministic() {
    let written = write_saves("drift-twice", V1);
    let trace = |label: &str| {
        let dir = fresh_dir(label);
        let mut engine = boot(&dir, V2, DiskDrift::Migrate, &[(3, Act::LoadFile("one"))]);
        std::fs::create_dir_all(dir.join("save/checkpoints")).unwrap();
        std::fs::copy(written.join(NAMED), dir.join(NAMED)).unwrap();
        let trace = run(&mut engine, 24);
        assert_restored(&engine, "one");
        trace
    };
    assert_eq!(trace("drift-twice-a"), trace("drift-twice-b"));
}
