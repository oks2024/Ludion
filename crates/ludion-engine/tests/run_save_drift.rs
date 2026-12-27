//! A suspended run across a game update: `checkpoint_disk_drift` covers `save/suspend.json` too.
//! A "build" here is the set of component shapes an engine registers.

use super::checkpoints::{checkpoints, edit_file, refused_kind, snapshot_of};
use super::impulse::log_lines_after;
use super::player_profile::{block_backup, block_temps, unblock_temps};
use super::run_save::{
    HERO, SPRITE, boot_tally, needing_game, refused_until_back, suspended_needing,
};
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_ecs::{EntityRefSchema, Registry, SystemCtx, World};
use ludion_engine::{
    CheckpointConfig, CheckpointInfo, Checkpoints, DiskDrift, Engine, KeptMigration, KeptPlace,
    Profile, ProjectileConfig, RefusalKind, RestoreEntry, RestoreOutcome, ResumeOutcome,
    RunRecording, RunRecordingConfig, RunSave, SceneSwitch, spawn_projectile,
};
use ludion_projectiles::ProjectileDesc;
use ludion_protocol::Command;
use ludion_protocol::command::{AssetReloadParams, EngineRestoreParams};
use ludion_testkit::ScratchDir;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct GearV1 {
    hp: u32,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct Spare {
    tag: u32,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct Label {
    text: String,
}

/// [`GearV1`] after an update added a field.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct GearV2 {
    hp: u32,
    #[serde(default)]
    mana: u32,
}

type Shape = fn(&mut Registry) -> Result<(), Diagnostic>;

fn v1(registry: &mut Registry) -> Result<(), Diagnostic> {
    registry.register::<Label>("Label")?;
    registry.register::<GearV1>("Gear")
}

/// [`v1`] after an update added a component.
fn with_spare(registry: &mut Registry) -> Result<(), Diagnostic> {
    v1(registry)?;
    registry.register::<Spare>("Spare")
}

fn v2(registry: &mut Registry) -> Result<(), Diagnostic> {
    registry.register::<Label>("Label")?;
    registry.register::<GearV2>("Gear")
}

const SAVED: &str = "format: 1\nname: hub\nseed: 5\nentities:\n  - name: a\n    components:\n      \
                     Label:\n        text: first\n      Gear:\n        hp: 7\n  - name: b\n    \
                     components:\n      Gear:\n        hp: 9\n";

/// What a later boot holds before it resumes, so a load is visible.
const FRESH: &str = "format: 1\nname: menu\nseed: 1\nentities:\n  - name: menu\n    components:\n      \
     Label:\n        text: menu\n";

/// [`FRESH`] for a build without `Label`.
const BARE: &str = "format: 1\nname: menu\nseed: 1\nentities:\n  - name: menu\n";

const RUN: &str = "save/suspend.json";
const SLOT: &str = "save/checkpoints/one.json";

/// `drift` of `None` never tells the builder.
fn boot(dir: &Path, shape: Shape, drift: impl Into<Option<DiskDrift>>, scene: &str) -> Engine {
    let mut builder = Engine::builder()
        .project_root(dir)
        .persist_profile()
        .run_save();
    if let Some(drift) = drift.into() {
        builder = builder.checkpoint_disk_drift(drift);
    }
    let mut engine = builder.components(shape).build().expect("boots");
    engine.load_inline_scene(scene).unwrap();
    engine
}

fn suspend(engine: &mut Engine) {
    engine
        .world_mut()
        .resource_mut::<RunSave>()
        .unwrap()
        .suspend();
    engine.advance_live();
}

fn resume(engine: &mut Engine) -> ResumeOutcome {
    engine
        .world_mut()
        .resource_mut::<RunSave>()
        .unwrap()
        .resume();
    engine.advance_live();
    engine
        .world()
        .resource::<RunSave>()
        .unwrap()
        .last_resume()
        .cloned()
        .expect("an outcome")
}

/// The build of `shape` suspends `scene` and quits.
fn written(label: &str, shape: Shape, scene: &str) -> ScratchDir {
    let dir = ScratchDir::new(&format!("run-drift-{label}"));
    let mut engine = boot(&dir, shape, DiskDrift::Refuse, scene);
    engine.advance_live();
    suspend(&mut engine);
    assert!(dir.join(RUN).exists(), "{label}");
    dir
}

fn bytes(dir: &Path) -> Vec<u8> {
    std::fs::read(dir.join(RUN)).unwrap()
}

/// The backups' contents.
fn backups(dir: &Path) -> Vec<Vec<u8>> {
    std::fs::read_dir(dir.join("save"))
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("suspend.json.bak.")
        })
        .map(|entry| std::fs::read(entry.path()).unwrap())
        .collect()
}

fn pending_refusal(engine: &Engine) -> Option<RefusalKind> {
    engine
        .world()
        .resource::<RunSave>()
        .unwrap()
        .pending()
        .expect("a pending run")
        .refusal
}

fn replace_once(dir: &Path, from: &str, to: &str) {
    let text = std::fs::read_to_string(dir.join(RUN)).unwrap();
    assert!(text.contains(from), "{from} in {text}");
    std::fs::write(dir.join(RUN), text.replacen(from, to, 1)).unwrap();
}

#[track_caller]
fn refused(outcome: &ResumeOutcome) -> (RefusalKind, &str) {
    match outcome {
        ResumeOutcome::Refused { kind, reason } => (*kind, reason),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn under_migrate_another_game_build_is_not_refused_at_boot() {
    let dir = written("boot", v1, SAVED);
    let engine = boot(&dir, with_spare, DiskDrift::Migrate, FRESH);
    assert_eq!(pending_refusal(&engine), None);
}

#[test]
fn under_refuse_another_game_builds_run_keeps_its_file() {
    let dir = written("strict", v1, SAVED);
    let before = bytes(&dir);
    let mut engine = boot(&dir, with_spare, DiskDrift::Refuse, FRESH);
    let outcome = resume(&mut engine);
    assert_eq!(refused(&outcome).0, RefusalKind::OtherBuild);
    assert_eq!(bytes(&dir), before);
    assert!(backups(&dir).is_empty());
}

#[test]
fn another_engine_version_is_refused_as_before() {
    for drift in [DiskDrift::Refuse, DiskDrift::Migrate] {
        let dir = written("engine", v1, SAVED);
        edit_file(&dir.join(RUN), |file| {
            file["build"]["engine_version"] = json!("0.0.0-old");
        });
        let before = bytes(&dir);
        let mut engine = boot(&dir, v1, drift, FRESH);
        assert_eq!(pending_refusal(&engine), Some(RefusalKind::OtherBuild));
        let outcome = resume(&mut engine);
        assert_eq!(refused(&outcome).0, RefusalKind::OtherBuild);
        assert!(!dir.join(RUN).exists());
        assert_eq!(backups(&dir), [before]);
    }
}

#[test]
fn another_game_builds_run_without_checksums_loads() {
    let dir = written("unsummed", v1, SAVED);
    edit_file(&dir.join(RUN), |file| {
        let file = file.as_object_mut().unwrap();
        file.remove("body_hash");
        file.remove("head_hash");
    });
    let mut engine = boot(&dir, with_spare, DiskDrift::Migrate, FRESH);
    let outcome = resume(&mut engine);
    assert!(
        matches!(outcome, ResumeOutcome::Resumed { .. }),
        "{outcome:?}"
    );
}

#[test]
fn a_damaged_run_of_another_game_build_is_backed_up() {
    for drift in [DiskDrift::Refuse, DiskDrift::Migrate] {
        for (from, to) in [
            ("\"hp\":7", "\"hp\":6"),
            ("\"scene\":\"hub\"", "\"scene\":\"hux\""),
        ] {
            let dir = written("damaged", v1, SAVED);
            replace_once(&dir, from, to);
            let before = bytes(&dir);
            let mut engine = boot(&dir, with_spare, drift, FRESH);
            assert_eq!(
                pending_refusal(&engine),
                Some(RefusalKind::Unreadable),
                "{from} {drift:?}"
            );
            let outcome = resume(&mut engine);
            assert_eq!(refused(&outcome).0, RefusalKind::Unreadable);
            assert_eq!(backups(&dir), [before], "{from} {drift:?}");
            assert!(!dir.join(RUN).exists());
        }
    }
}

#[test]
fn an_unreadable_value_of_another_builds_run_without_checksums_is_kept() {
    let dir = written("wrong-type", v1, SAVED);
    replace_once(&dir, "\"hp\":7", "\"hp\":\"seven\"");
    edit_file(&dir.join(RUN), |file| {
        let file = file.as_object_mut().unwrap();
        file.remove("body_hash");
        file.remove("head_hash");
    });
    let before = bytes(&dir);
    let mut engine = boot(&dir, with_spare, DiskDrift::Refuse, FRESH);
    let outcome = resume(&mut engine);
    assert_eq!(refused(&outcome).0, RefusalKind::OtherBuild);
    assert_eq!(bytes(&dir), before);
    assert!(backups(&dir).is_empty());
}

#[test]
fn another_builds_run_that_is_broken_json_is_backed_up() {
    for drift in [DiskDrift::Refuse, DiskDrift::Migrate] {
        let dir = written("broken", v1, SAVED);
        std::fs::write(dir.join(RUN), "{ not json").unwrap();
        let mut engine = boot(&dir, with_spare, drift, FRESH);
        let outcome = resume(&mut engine);
        assert_eq!(refused(&outcome).0, RefusalKind::Unreadable);
        assert!(!dir.join(RUN).exists());
        assert_eq!(backups(&dir).len(), 1);
    }
}

// ───────────────────────────── an unproven run is backed up first ──────────────────────────────

#[test]
fn a_suspend_over_a_run_not_resumed_backs_it_up() {
    let dir = written("unproven", v1, SAVED);
    let before = bytes(&dir);
    let mut engine = boot(&dir, with_spare, DiskDrift::Migrate, FRESH);
    suspend(&mut engine);
    assert_ne!(bytes(&dir), before, "the new run is written");
    assert_eq!(backups(&dir), [before]);
}

// ───────────────────────────── a lossless resume ───────────────────────────────────────────────

fn saved_entities(dir: &Path) -> Value {
    let file: Value = serde_json::from_slice(&bytes(dir)).unwrap();
    file["snapshot"]["entities"].clone()
}

/// Resumes `dir`'s run on `shape` and returns the saved entities and the resumed ones.
#[track_caller]
fn resumed(dir: &Path, shape: Shape) -> (Value, Value) {
    let saved = saved_entities(dir);
    let mut engine = boot(dir, shape, DiskDrift::Migrate, FRESH);
    let outcome = resume(&mut engine);
    assert!(
        matches!(outcome, ResumeOutcome::Resumed { .. }),
        "{outcome:?}"
    );
    (saved, snapshot_of(&mut engine)["entities"].clone())
}

#[test]
fn a_run_resumes_on_a_build_with_one_more_component() {
    let dir = written("more", v1, SAVED);
    let (saved, resumed) = resumed(&dir, with_spare);
    assert_eq!(resumed, saved);
}

#[test]
fn a_run_resumes_with_an_added_field_filled_in() {
    let dir = written("field", v1, SAVED);
    let (mut saved, resumed) = resumed(&dir, v2);
    for entity in saved.as_array_mut().unwrap() {
        entity["components"]["Gear"]["mana"] = json!(0);
    }
    assert_eq!(resumed, saved);
}

#[test]
fn a_run_resumes_on_a_build_without_a_component_no_entity_has() {
    let dir = written("less", with_spare, SAVED);
    let (saved, resumed) = resumed(&dir, v1);
    assert_eq!(resumed, saved);
}

/// The names beside `suspend.json` that start with it.
fn run_files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir.join("save"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with("suspend.json"))
        .collect();
    names.sort();
    names
}

#[test]
fn a_load_never_rewrites_the_file_and_a_good_resume_takes_it() {
    for (label, shape) in [("same-build", v1 as Shape), ("migrated", v2)] {
        let dir = written(label, v1, SAVED);
        let before = bytes(&dir);
        for _restart in 0..2 {
            let mut engine = boot(&dir, shape, DiskDrift::Migrate, FRESH);
            engine.advance_live();
            assert_eq!(bytes(&dir), before, "{label}");
        }
        let mut engine = boot(&dir, shape, DiskDrift::Migrate, FRESH);
        let outcome = resume(&mut engine);
        assert!(
            matches!(outcome, ResumeOutcome::Resumed { .. }),
            "{outcome:?}"
        );
        assert_eq!(run_files(&dir), Vec::<String>::new(), "{label}");
        suspend(&mut engine);
        assert_eq!(run_files(&dir), ["suspend.json"], "{label}: no backup");
    }
}

// ───────────────────────────── shapes of a real game, two builds ───────────────────────────────

/// One component of several kinds of field, as each update leaves it.
macro_rules! hero {
    ($stance:ident [$($variant:ident),+], $($(#[$meta:meta])* $field:ident: $ty:ty),+) => {
        #[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug)]
        #[serde(rename_all = "snake_case")]
        pub(super) enum $stance {
            $($variant),+
        }

        #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
        pub(super) struct Item {
            name: String,
            count: u32,
        }

        #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
        pub(super) struct Hero {
            $($(#[$meta])* pub(super) $field: $ty,)+
            pack: Vec<Item>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[schemars(with = "Option<EntityRefSchema>")]
            target: Option<EntityId>,
        }
    };
}

macro_rules! heroes {
    ($($module:ident { $($body:tt)+ })+) => {
        $(mod $module {
            use super::*;
            hero!($($body)+);
        })+
    };
}

heroes! {
    hero_v1 { Stance[Stand, Crouch, Prone], hp: u64, speed: f64, stance: Stance }
    hero_default { Stance[Stand, Crouch, Prone], hp: u64, speed: f64, stance: Stance,
                   #[serde(default)] mana: u32 }
    hero_required { Stance[Stand, Crouch, Prone], hp: u64, speed: f64, stance: Stance, rank: u32 }
    hero_renamed { Stance[Stand, Crouch, Prone], #[serde(default)] health: u64, speed: f64,
                   stance: Stance }
    hero_aliased { Stance[Stand, Crouch, Prone], #[serde(alias = "hp")] health: u64, speed: f64,
                   stance: Stance }
    hero_float { Stance[Stand, Crouch, Prone], hp: f64, speed: f64, stance: Stance }
    hero_narrow { Stance[Stand, Crouch, Prone], hp: u32, speed: f32, stance: Stance }
    hero_no_prone { Stance[Stand, Crouch], hp: u64, speed: f64, stance: Stance }
    hero_no_stand { Stance[Crouch, Prone], hp: u64, speed: f64, stance: Stance }
}

macro_rules! hero_shape {
    ($($name:ident => $module:ident),+) => {
        $(fn $name(registry: &mut Registry) -> Result<(), Diagnostic> {
            registry.register::<Label>("Label")?;
            registry.register::<$module::Hero>("Hero")
        })+
    };
}

hero_shape!(
    old_hero => hero_v1,
    default_hero => hero_default,
    required_hero => hero_required,
    renamed_hero => hero_renamed,
    aliased_hero => hero_aliased,
    float_hero => hero_float,
    narrow_hero => hero_narrow,
    no_prone_hero => hero_no_prone,
    no_stand_hero => hero_no_stand
);

fn hero_and_spare(registry: &mut Registry) -> Result<(), Diagnostic> {
    old_hero(registry)?;
    registry.register::<Spare>("Spare")
}

fn hero_alone(registry: &mut Registry) -> Result<(), Diagnostic> {
    registry.register::<hero_v1::Hero>("Hero")
}

#[derive(Clone, Copy)]
enum Outcome {
    Loads,
    /// Refused with a reason holding each of `says`; `rule`: the help names the field rule.
    Kept {
        says: &'static [&'static str],
        rule: bool,
    },
}

#[derive(Clone, Copy)]
struct Row {
    label: &'static str,
    shape: Shape,
    hp: &'static str,
    speed: &'static str,
    outcome: Outcome,
}

const fn row(label: &'static str, shape: Shape, outcome: Outcome) -> Row {
    Row {
        label,
        shape,
        hp: "7",
        speed: "0.5",
        outcome,
    }
}

const fn kept(says: &'static [&'static str]) -> Outcome {
    Outcome::Kept { says, rule: false }
}

const fn kept_by_rule(says: &'static [&'static str]) -> Outcome {
    Outcome::Kept { says, rule: true }
}

const ADDED_COMPONENT: Row = row("added-component", hero_and_spare, Outcome::Loads);
const ADDED_DEFAULT: Row = row("added-default", default_hero, Outcome::Loads);
const ADDED_REQUIRED: Row = row("added-required", required_hero, kept(&["Hero", "rank"]));
const RENAMED: Row = row("renamed", renamed_hero, kept_by_rule(&["Hero", "hp"]));
const ALIASED: Row = row("aliased", aliased_hero, kept_by_rule(&["Hero", "hp"]));
const FLOATED: Row = row("floated", float_hero, kept_by_rule(&["Hero"]));
const REMOVED_COMPONENT: Row = row("removed-component", hero_alone, kept(&["Label"]));
const REMOVED_VALUE: Row = row("removed-value", no_prone_hero, kept(&["Hero", "prone"]));
const REMOVED_UNUSED_VALUE: Row = row("removed-unused-value", no_stand_hero, Outcome::Loads);
const NARROWED: Row = row("narrowed", narrow_hero, Outcome::Loads);
const NARROWED_INTEGER: Row = Row {
    hp: "5000000000",
    ..row(
        "narrowed-integer",
        narrow_hero,
        kept(&["Hero", "5000000000"]),
    )
};
const NARROWED_ROUNDS: Row = Row {
    speed: "0.1",
    ..row("narrowed-rounds", narrow_hero, kept_by_rule(&["Hero"]))
};
const NARROWED_RANGE: Row = Row {
    speed: "1.0e300",
    ..row(
        "narrowed-range",
        narrow_hero,
        kept(&["Hero", "f32 range", "/components/Hero/speed"]),
    )
};

fn hero_scene(row: Row) -> String {
    format!(
        "format: 1\nname: hub\nseed: 5\nentities:\n  - name: hero\n    components:\n      Label:\n        \
         text: first\n      Hero:\n        hp: {}\n        speed: {}\n        stance: prone\n        \
         pack:\n          - name: rope\n            count: 2\n        target:\n          index: 1\n          generation: 0\n  - name: foe\n    \
         components:\n      Label:\n        text: second\n",
        row.hp, row.speed
    )
}

/// Every saved value of every component is in the resumed entities.
#[track_caller]
fn holds_saved(resumed: &Value, saved: &Value, label: &str) {
    let saved = saved.as_array().unwrap();
    assert_eq!(resumed.as_array().unwrap().len(), saved.len(), "{label}");
    for (saved, resumed) in saved.iter().zip(resumed.as_array().unwrap()) {
        for (name, value) in saved["components"].as_object().unwrap() {
            let resumed = &resumed["components"][name];
            match value.as_object() {
                Some(fields) => {
                    for (field, value) in fields {
                        assert_eq!(resumed[field], *value, "{label}: {name}.{field}");
                    }
                }
                None => assert_eq!(resumed, value, "{label}: {name}"),
            }
        }
    }
}

const KEPT_HELP: &str = "the run is kept";
const FIELD_RULE: &str = "serde alias";

/// Resumes the run in `dir` on `boot_on` twice: each try is refused and nothing moves.
#[track_caller]
fn resume_keeps(
    dir: &Path,
    label: &str,
    says: &[&str],
    rule: bool,
    boot_on: &dyn Fn(&Path) -> Engine,
) {
    let before = bytes(dir);
    let twin_dir = ScratchDir::new(&format!("run-drift-{label}-twin"));
    let mut twin = boot_on(&twin_dir);
    let mut engine = boot_on(dir);
    assert_eq!(
        pending_refusal(&engine),
        None,
        "{label}: found at the resume"
    );
    for attempt in ["a first try", "a second try"] {
        let outcome = resume(&mut engine);
        twin.advance_live();
        let (kind, reason) = refused(&outcome);
        assert_eq!(kind, RefusalKind::OtherBuild, "{label} {attempt}: {reason}");
        for said in says {
            assert!(reason.contains(said), "{label}: {said} in {reason}");
        }
        let error = engine.run_save_error().unwrap();
        assert_eq!(error.code.as_str(), "L1401", "{label}");
        let help = error.help.as_deref().unwrap();
        assert!(help.starts_with(KEPT_HELP), "{label}: {help}");
        assert_eq!(help.contains(FIELD_RULE), rule, "{label}: {help}");
        assert_eq!(bytes(dir), before, "{label} {attempt}");
        assert_eq!(run_files(dir), ["suspend.json"], "{label} {attempt}");
        assert_eq!(
            pending_refusal(&engine),
            Some(RefusalKind::OtherBuild),
            "{label}"
        );
        assert_eq!(
            engine.world_hash().unwrap(),
            twin.world_hash().unwrap(),
            "{label}: the world is untouched"
        );
    }
    suspend(&mut engine);
    assert_eq!(backups(dir), [before], "{label}: the next write keeps it");
}

#[track_caller]
fn run_row(row: Row) {
    let label = row.label;
    let dir = written(label, old_hero, &hero_scene(row));
    match row.outcome {
        Outcome::Loads => {
            let (saved, resumed) = resumed(&dir, row.shape);
            holds_saved(&resumed, &saved, label);
        }
        Outcome::Kept { says, rule } => resume_keeps(&dir, label, says, rule, &|dir| {
            let fresh = if says == ["Label"] { BARE } else { FRESH };
            boot(dir, row.shape, DiskDrift::Migrate, fresh)
        }),
    }
}

#[test]
fn row_an_added_component_loads() {
    run_row(ADDED_COMPONENT);
}

#[test]
fn row_an_added_field_with_a_default_loads() {
    run_row(ADDED_DEFAULT);
}

#[test]
fn row_an_added_field_without_a_default_keeps_the_run() {
    run_row(ADDED_REQUIRED);
}

#[test]
fn row_a_renamed_field_keeps_the_run() {
    run_row(RENAMED);
}

#[test]
fn row_a_renamed_field_with_a_serde_alias_keeps_the_run() {
    run_row(ALIASED);
}

#[test]
fn row_an_integer_turned_into_a_float_keeps_the_run() {
    run_row(FLOATED);
}

#[test]
fn row_a_removed_component_in_use_keeps_the_run() {
    run_row(REMOVED_COMPONENT);
}

#[test]
fn row_a_removed_enum_value_in_use_keeps_the_run() {
    run_row(REMOVED_VALUE);
}

#[test]
fn row_a_removed_enum_value_no_save_holds_loads() {
    run_row(REMOVED_UNUSED_VALUE);
}

#[test]
fn row_a_narrowed_number_that_fits_loads() {
    run_row(NARROWED);
}

#[test]
fn row_a_narrowed_integer_that_does_not_fit_keeps_the_run() {
    run_row(NARROWED_INTEGER);
}

#[test]
fn row_a_narrowed_number_that_rounds_keeps_the_run() {
    run_row(NARROWED_ROUNDS);
}

#[test]
fn row_a_number_above_the_f32_range_keeps_the_run() {
    run_row(NARROWED_RANGE);
}

#[test]
fn row_an_unknown_snapshot_field_keeps_the_run() {
    let dir = written("unknown-field", v1, SAVED);
    edit_file(&dir.join(RUN), |file| {
        file["snapshot"]["bogus"] = json!(1);
        file.as_object_mut().unwrap().remove("body_hash");
    });
    resume_keeps(&dir, "unknown-field", &["bogus"], false, &|dir| {
        boot(dir, with_spare, DiskDrift::Migrate, FRESH)
    });
}

fn shoot(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() < 3 {
        spawn_projectile(world, ProjectileDesc::new([0.0; 3], [1.0, 0.0, 0.0]));
    }
}

fn pooled(dir: &Path, capacity: Option<u32>) -> Engine {
    let mut builder = Engine::builder()
        .project_root(dir)
        .persist_profile()
        .run_save()
        .checkpoint_disk_drift(DiskDrift::Migrate)
        .components(v1)
        .system("shoot", shoot);
    if let Some(capacity) = capacity {
        builder = builder.projectiles(ProjectileConfig {
            capacity,
            ..ProjectileConfig::default()
        });
    }
    let mut engine = builder.build().expect("boots");
    engine.load_inline_scene(FRESH).unwrap();
    engine
}

#[test]
fn row_a_projectile_pool_gone_or_too_small_keeps_the_run() {
    for (label, capacity) in [("pool-gone", None), ("pool-small", Some(2))] {
        let dir = ScratchDir::new(&format!("run-drift-{label}"));
        let mut engine = pooled(&dir, Some(16));
        for _ in 0..5 {
            engine.advance_live();
        }
        suspend(&mut engine);
        // The twin's director shoots too, and the resume tries come after its shots.
        let before = bytes(&dir);
        let mut engine = pooled(&dir, capacity);
        for attempt in 0..2 {
            let outcome = resume(&mut engine);
            let (kind, reason) = refused(&outcome);
            assert_eq!(kind, RefusalKind::OtherBuild, "{label}: {reason}");
            assert!(reason.contains("projectile"), "{label}: {reason}");
            assert_eq!(bytes(&dir), before, "{label} {attempt}");
            assert_eq!(run_files(&dir), ["suspend.json"], "{label}");
        }
        suspend(&mut engine);
        assert_eq!(backups(&dir), [before], "{label}: the next write keeps it");
    }
}

// ───────────────────────────── a record kept for another scene ─────────────────────────────────

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct DoorV1 {
    open: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct DoorRenamed {
    #[serde(default)]
    ajar: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct DoorRetyped {
    open: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Doors {
    V1,
    Renamed,
    Retyped,
    Gone,
    Added,
}

const DISTRICT_A: &str = "format: 1\nname: district-a\nseed: 1\nentities:\n  - name: door\n    \
                          components:\n      Residue: {}\n      Door:\n        open: false\n  - \
                          name: gate-from-b\n    components:\n      Transform: {}\n";
const DISTRICT_B: &str = "format: 1\nname: district-b\nseed: 2\nentities:\n  - name: \
                          gate-from-a\n    components:\n      Transform: {}\n";

/// The writer opens the door in A, then leaves for B, which keeps it as a record.
fn district(dir: &Path, doors: Doors, writer: bool) -> Engine {
    district_with(dir, doors, writer, false)
}

fn district_with(dir: &Path, doors: Doors, writer: bool, holding: bool) -> Engine {
    std::fs::write(dir.join("a.yaml"), DISTRICT_A).unwrap();
    std::fs::write(dir.join("b.yaml"), DISTRICT_B).unwrap();
    let mut builder = Engine::builder()
        .project_root(dir)
        .persist_profile()
        .run_save()
        .checkpoint_disk_drift(DiskDrift::Migrate);
    if holding {
        builder = builder.checkpoints(CheckpointConfig { max_slots: 4 });
    }
    let mut engine = builder
        .components(move |registry| match doors {
            Doors::V1 => registry.register::<DoorV1>("Door"),
            Doors::Renamed => registry.register::<DoorRenamed>("Door"),
            Doors::Retyped => registry.register::<DoorRetyped>("Door"),
            Doors::Gone => Ok(()),
            Doors::Added => registry.register::<DoorAdded>("Door"),
        })
        .system("travel", move |world: &mut World, ctx: &SystemCtx| {
            if writer && ctx.frame.as_u64() == 2 {
                for (door,) in world.query::<(&mut DoorV1,)>() {
                    door.open = true;
                }
            }
            if writer
                && ctx.frame.as_u64() == 3
                && let Some(switch) = world.resource_mut::<SceneSwitch>()
            {
                switch.request("b.yaml", "gate-from-a", Vec::new());
            }
        })
        .build()
        .expect("boots");
    let start = if writer { DISTRICT_A } else { DISTRICT_B };
    engine.load_inline_scene(start).unwrap();
    engine
}

#[test]
fn row_a_residue_record_that_would_lose_something_keeps_the_run() {
    for (label, doors, rule) in [
        ("residue-renamed", Doors::Renamed, true),
        ("residue-retyped", Doors::Retyped, false),
        ("residue-gone", Doors::Gone, false),
    ] {
        let dir = ScratchDir::new(&format!("run-drift-{label}"));
        let mut engine = district(&dir, Doors::V1, true);
        for _ in 0..6 {
            engine.advance_live();
        }
        suspend(&mut engine);
        let saved = std::fs::read_to_string(dir.join(RUN)).unwrap();
        assert!(saved.contains(r#""open":true"#), "{saved}");
        resume_keeps(&dir, label, &["Door", "district-a"], rule, &|dir| {
            district(dir, doors, false)
        });
    }
}

// ───────────────────────────── a file the run needs ────────────────────────────────────────────

#[test]
fn row_a_missing_file_keeps_another_builds_run_until_it_is_back() {
    let dir = suspended_needing("drift-missing", SPRITE, &[HERO]);
    refused_until_back(&dir, HERO, &|| {
        boot_tally(
            needing_game(&dir)
                .components(|registry| registry.register::<Spare>("Spare"))
                .checkpoint_disk_drift(DiskDrift::Migrate),
        )
    });
}

// ───────────────────────────── after a refusal ─────────────────────────────────────────────────

/// A run refused on [`required_hero`], with the engine that was refused.
fn refused_run(label: &str) -> (ScratchDir, Engine, Vec<u8>) {
    let dir = written(label, old_hero, &hero_scene(ADDED_REQUIRED));
    let before = bytes(&dir);
    let mut engine = boot(&dir, required_hero, DiskDrift::Migrate, FRESH);
    refused(&resume(&mut engine));
    (dir, engine, before)
}

#[test]
fn a_refused_run_is_offered_again_and_a_suspend_then_backs_it_up() {
    let (dir, engine, before) = refused_run("again");
    drop(engine);
    let mut engine = boot(&dir, required_hero, DiskDrift::Migrate, FRESH);
    assert_eq!(pending_refusal(&engine), None);
    refused(&resume(&mut engine));
    assert_eq!(bytes(&dir), before);
    assert!(backups(&dir).is_empty());
    suspend(&mut engine);
    assert_eq!(backups(&dir), [before]);
}

#[test]
fn a_new_run_after_a_refusal_backs_up_the_refused_one_once() {
    let (dir, mut engine, before) = refused_run("new-run");
    suspend(&mut engine);
    assert_ne!(bytes(&dir), before);
    assert_eq!(backups(&dir), std::slice::from_ref(&before));
    assert_eq!(pending_refusal(&engine), None);
    suspend(&mut engine);
    assert_eq!(backups(&dir), [before]);
}

#[test]
fn a_discard_of_an_unproven_run_moves_it_aside() {
    let dir = written("discard", old_hero, &hero_scene(ADDED_REQUIRED));
    let before = bytes(&dir);
    let mut engine = boot(&dir, required_hero, DiskDrift::Migrate, FRESH);
    engine
        .world_mut()
        .resource_mut::<RunSave>()
        .unwrap()
        .discard();
    engine.advance_live();
    assert!(!dir.join(RUN).exists());
    assert_eq!(backups(&dir), [before]);
}

#[test]
fn a_suspend_after_a_good_migrating_resume_makes_no_backup() {
    let dir = written("good", old_hero, &hero_scene(ADDED_DEFAULT));
    let mut engine = boot(&dir, default_hero, DiskDrift::Migrate, FRESH);
    let outcome = resume(&mut engine);
    assert!(
        matches!(outcome, ResumeOutcome::Resumed { .. }),
        "{outcome:?}"
    );
    suspend(&mut engine);
    assert!(backups(&dir).is_empty());
}

#[test]
fn a_later_build_or_the_first_one_loads_a_refused_run() {
    for (label, shape) in [
        ("later", default_hero as Shape),
        ("back", old_hero as Shape),
    ] {
        let (dir, engine, before) = refused_run(label);
        drop(engine);
        assert_eq!(bytes(&dir), before);
        let (saved, resumed) = resumed(&dir, shape);
        holds_saved(&resumed, &saved, label);
    }
}

// ───────────────────────────── checkpoints ─────────────────────────────────────────────────────

const CONTINUE: &str = "save/checkpoint.json";
const NAMED: &str = "save/checkpoints/one.json";

fn boot_holding(
    dir: &Path,
    shape: Shape,
    drift: impl Into<Option<DiskDrift>>,
    scene: &str,
) -> Engine {
    let mut builder = Engine::builder()
        .project_root(dir)
        .persist_profile()
        .run_save()
        .checkpoints(CheckpointConfig { max_slots: 4 });
    if let Some(drift) = drift.into() {
        builder = builder.checkpoint_disk_drift(drift);
    }
    let mut engine = builder.components(shape).build().expect("boots");
    engine.load_inline_scene(scene).unwrap();
    engine
}

fn ask(engine: &mut Engine, ask: impl FnOnce(&mut Checkpoints)) {
    ask(engine.world_mut().resource_mut::<Checkpoints>().unwrap());
    engine.advance_live();
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Run,
    Named,
    Continue,
    /// A checkpoint held inside `suspend.json`.
    Held,
}

impl Kind {
    fn file(self) -> &'static str {
        match self {
            Kind::Run | Kind::Held => RUN,
            Kind::Named => NAMED,
            Kind::Continue => CONTINUE,
        }
    }

    fn load(self, engine: &mut Engine) {
        match self {
            Kind::Run | Kind::Held => engine
                .world_mut()
                .resource_mut::<RunSave>()
                .unwrap()
                .resume(),
            Kind::Named => {
                let checkpoints = engine.world_mut().resource_mut::<Checkpoints>().unwrap();
                checkpoints.load_file("one");
            }
            Kind::Continue => {
                let checkpoints = engine.world_mut().resource_mut::<Checkpoints>().unwrap();
                checkpoints.load_disk();
            }
        }
    }
}

/// [`old_hero`] writes the file of `kind`; returns it with the entities it holds.
fn written_as(kind: Kind, row: Row) -> (ScratchDir, Value) {
    let dir = ScratchDir::new(&format!("run-drift-{kind:?}-{}", row.label));
    let scene = hero_scene(row);
    let saved = if kind == Kind::Run {
        let mut engine = boot(&dir, old_hero, DiskDrift::Refuse, &scene);
        engine.advance_live();
        let saved = snapshot_of(&mut engine)["entities"].clone();
        suspend(&mut engine);
        saved
    } else if kind == Kind::Held {
        let mut engine = boot_holding(&dir, old_hero, DiskDrift::Refuse, &scene);
        engine.advance_live();
        let saved = snapshot_of(&mut engine)["entities"].clone();
        ask(&mut engine, |c| c.capture("a"));
        // The run itself holds nothing, so only the checkpoint can be at fault.
        let held: Vec<EntityId> = engine.world().entities().collect();
        for id in held {
            engine.world_mut().despawn(id).unwrap();
        }
        suspend(&mut engine);
        saved
    } else {
        let mut engine = boot_holding(&dir, old_hero, DiskDrift::Refuse, &scene);
        engine.advance_live();
        let saved = snapshot_of(&mut engine)["entities"].clone();
        ask(&mut engine, |c| c.capture("a"));
        ask(&mut engine, |c| c.persist("a"));
        ask(&mut engine, |c| c.persist_file("one", "one"));
        saved
    };
    assert!(dir.join(kind.file()).exists(), "{kind:?} {}", row.label);
    (dir, saved)
}

fn boot_for(kind: Kind, dir: &Path, row: Row, drift: Option<DiskDrift>) -> Engine {
    let fresh = match row.outcome {
        Outcome::Kept { says, .. } if says == ["Label"] => BARE,
        _ => FRESH,
    };
    if kind == Kind::Run {
        boot(dir, row.shape, drift, fresh)
    } else {
        boot_holding(dir, row.shape, drift, fresh)
    }
}

#[test]
fn real_game_shapes() {
    real_game_shapes_under(Some(DiskDrift::Migrate));
}

#[test]
fn real_game_shapes_of_a_game_that_says_nothing() {
    real_game_shapes_under(None);
}

fn real_game_shapes_under(drift: Option<DiskDrift>) {
    let rows = [
        ADDED_COMPONENT,
        ADDED_DEFAULT,
        RENAMED,
        ALIASED,
        FLOATED,
        REMOVED_COMPONENT,
        REMOVED_VALUE,
        NARROWED,
        NARROWED_INTEGER,
        NARROWED_ROUNDS,
        NARROWED_RANGE,
    ];
    for row in rows {
        for kind in [Kind::Run, Kind::Named, Kind::Continue, Kind::Held] {
            let in_run = matches!(kind, Kind::Run | Kind::Held);
            let label = format!("{kind:?} {}", row.label);
            let (dir, saved) = written_as(kind, row);
            let path = dir.join(kind.file());
            let before = std::fs::read(&path).unwrap();
            let mut engine = boot_for(kind, &dir, row, drift);
            kind.load(&mut engine);
            engine.advance_live();
            let Outcome::Kept { says, rule } = row.outcome else {
                if kind == Kind::Held {
                    ask(&mut engine, |c| c.restore("a"));
                }
                holds_saved(&snapshot_of(&mut engine)["entities"], &saved, &label);
                continue;
            };
            assert_eq!(std::fs::read(&path).expect(&label), before, "{label}");
            let reason = if in_run {
                let resume = engine.world().resource::<RunSave>().unwrap().last_resume();
                refused(resume.unwrap()).1.to_string()
            } else {
                match checkpoints(&engine).last_restore() {
                    Some(RestoreOutcome::Refused { reason, .. }) => reason.clone(),
                    other => panic!("{label}: expected a refusal, got {other:?}"),
                }
            };
            // A checkpoint refusal's reason carries no JSON pointer.
            for said in says.iter().filter(|said| in_run || !said.starts_with('/')) {
                assert!(reason.contains(said), "{label}: {said} in {reason}");
            }
            if kind == Kind::Held {
                assert!(
                    reason.contains("checkpoint `a` held in the run"),
                    "{reason}"
                );
            }
            if in_run {
                let help = engine.run_save_error().unwrap().help.clone().unwrap();
                assert_eq!(help.contains(FIELD_RULE), rule, "{label}: {help}");
            } else {
                // A checkpoint refusal's help reaches the log only.
                let mut engine = boot_for(kind, &dir, row, drift);
                kind.load(&mut engine);
                let holder = ScratchDir::new(&format!("run-drift-log-{kind:?}-{}", row.label));
                let lines = log_lines_after(holder.holding(engine), 2);
                let helps: Vec<String> = lines
                    .iter()
                    .filter_map(|line| line.diagnostic.as_ref())
                    .filter(|diagnostic| diagnostic.code.as_str() == "L4204")
                    .filter_map(|diagnostic| diagnostic.help.clone())
                    .collect();
                assert!(!helps.is_empty(), "{label}: {lines:?}");
                assert!(
                    helps.iter().all(|help| help.contains(FIELD_RULE) == rule),
                    "{label}: {helps:?}"
                );
                // The next write over the refused file keeps its bytes.
                let mut engine = boot_for(kind, &dir, row, drift);
                kind.load(&mut engine);
                engine.advance_live();
                ask(&mut engine, |c| c.capture("b"));
                match kind {
                    Kind::Named => ask(&mut engine, |c| c.persist_file("one", "one")),
                    _ => ask(&mut engine, |c| c.persist("b")),
                }
                let folder = path.parent().unwrap();
                assert!(
                    std::fs::read_dir(folder)
                        .unwrap()
                        .map(|entry| entry.unwrap().path())
                        .filter(|path| path.to_string_lossy().contains(".bak."))
                        .any(|path| std::fs::read(path).unwrap() == before),
                    "{label}: the next write keeps it"
                );
            }
        }
    }
}

// ───────────────────────────── what a migrating resume reports ─────────────────────────────────

fn migration(engine: &Engine) -> Vec<RestoreEntry> {
    engine
        .world()
        .resource::<RunSave>()
        .unwrap()
        .last_migration()
        .to_vec()
}

#[test]
fn a_migrating_resume_says_what_it_changed_and_any_other_says_nothing() {
    let dir = written("report", old_hero, &hero_scene(ADDED_DEFAULT));
    let mut engine = boot(&dir, default_hero, DiskDrift::Migrate, FRESH);
    assert!(migration(&engine).is_empty());
    resume(&mut engine);
    assert!(
        migration(&engine).iter().any(|entry| matches!(
            entry,
            RestoreEntry::ComponentMigrated { component, filled, .. }
                if component == "Hero" && filled.iter().any(|field| field.contains("mana"))
        )),
        "{:?}",
        migration(&engine)
    );

    // A run this build wrote itself.
    suspend(&mut engine);
    resume(&mut engine);
    assert!(migration(&engine).is_empty());

    // A refused resume empties it too.
    let dir = written("report-refused", old_hero, &hero_scene(ADDED_DEFAULT));
    let mut engine = boot(&dir, default_hero, DiskDrift::Migrate, FRESH);
    resume(&mut engine);
    refused(&resume(&mut engine));
    assert!(migration(&engine).is_empty());
}

// ───────────────────────────── a load asked for never costs the file ───────────────────────────

#[test]
fn a_run_missing_a_file_survives_the_next_write() {
    let dir = suspended_needing("drift-missing-write", SPRITE, &[HERO]);
    std::fs::remove_file(dir.join(HERO)).unwrap();
    let before = bytes(&dir);
    let mut engine = boot_tally(needing_game(&dir).checkpoint_disk_drift(DiskDrift::Migrate));
    assert_eq!(refused(&resume(&mut engine)).0, RefusalKind::MissingFiles);
    suspend(&mut engine);
    assert_eq!(backups(&dir), [before]);
}

#[test]
fn a_run_whose_backup_fails_at_the_resume_survives_the_next_write() {
    // A damaged run is backed up by the resume, a run that would lose something by the write.
    for (label, damaged) in [("blocked-damaged", true), ("blocked-kept", false)] {
        let dir = written(label, old_hero, &hero_scene(ADDED_REQUIRED));
        if damaged {
            replace_once(&dir, "\"hp\":7", "\"hp\":6");
        }
        let before = bytes(&dir);
        let blocker = block_backup(&dir.join(RUN));
        let mut engine = boot(&dir, required_hero, DiskDrift::Migrate, FRESH);
        refused(&resume(&mut engine));
        suspend(&mut engine);
        assert_eq!(bytes(&dir), before, "{label}: nothing written over it");
        std::fs::remove_dir(blocker).unwrap();
        suspend(&mut engine);
        assert_eq!(backups(&dir), [before], "{label}");
    }
}

#[test]
fn a_run_not_resumed_because_the_suspend_failed_survives_the_next_write() {
    let dir = written("suspend-failed", v1, SAVED);
    let before = bytes(&dir);
    let mut engine = boot(&dir, v1, DiskDrift::Migrate, FRESH);
    block_temps(&dir.join(RUN));
    let run = engine.world_mut().resource_mut::<RunSave>().unwrap();
    run.suspend();
    run.resume();
    engine.advance_live();
    assert_eq!(bytes(&dir), before);
    unblock_temps(&dir.join(RUN));
    suspend(&mut engine);
    assert_eq!(backups(&dir), [before]);
}

// ───────────────────────────── a load that reports nothing changed nothing ─────────────────────

macro_rules! kit {
    ($($module:ident { $($(#[$meta:meta])* $field:ident),* })+) => {
        $(mod $module {
            use super::*;

            #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
            pub(super) struct Piece {
                count: u32,
                $($(#[$meta])* $field: u32,)*
            }

            #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
            pub(super) struct Kit {
                main: Piece,
                spare: Vec<Piece>,
            }

            #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
            pub(super) struct Belt(Vec<Piece>);

            pub(super) fn register(registry: &mut Registry) -> Result<(), Diagnostic> {
                registry.register::<Kit>("Kit")?;
                registry.register::<Belt>("Belt")
            }
        })+
    };
}

kit! {
    kit_v1 {}
    kit_v2 { #[serde(default)] wear }
}

const KITTED: &str = "format: 1\nname: hub\nseed: 5\nentities:\n  - name: a\n    components:\n      \
                      Kit:\n        main:\n          count: 1\n        spare:\n          \
                      - count: 2\n      Belt:\n        - count: 3\n";

#[test]
fn a_default_filled_in_a_struct_or_a_list_is_reported() {
    let dir = written("kit", kit_v1::register, KITTED);
    let mut engine = boot(&dir, kit_v2::register, DiskDrift::Migrate, BARE);
    let outcome = resume(&mut engine);
    assert!(
        matches!(outcome, ResumeOutcome::Resumed { .. }),
        "{outcome:?}"
    );
    let mut reported: Vec<(String, Vec<String>)> = migration(&engine)
        .into_iter()
        .map(|entry| match entry {
            RestoreEntry::ComponentMigrated {
                component, filled, ..
            } => (component, filled),
            other => panic!("{other:?}"),
        })
        .collect();
    reported.sort();
    let paths = |paths: &[&str]| paths.iter().map(ToString::to_string).collect();
    assert_eq!(
        reported,
        [
            ("Belt".to_string(), paths(&["[].wear"])),
            ("Kit".to_string(), paths(&["main.wear", "spare[].wear"])),
        ]
    );
}

// ───────────────────────────── a document this build cannot read ───────────────────────────────

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct Weapon {
    damage: u32,
}

/// [`Weapon`] after an update added a field without a default.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct WeaponRanged {
    damage: u32,
    range: u32,
}

const WEAPON: &str = "weapons/bow.yaml";

/// A game with one document on disk, which `ranged` asks a `range` of.
fn armed(dir: &Path, ranged: bool) -> Engine {
    std::fs::create_dir_all(dir.join("weapons")).unwrap();
    let range = if ranged { "range: 5\n" } else { "" };
    let text = format!("format: 1\nkind: weapon\ndamage: 1\n{range}");
    std::fs::write(dir.join(WEAPON), text).unwrap();
    let builder = Engine::builder()
        .project_root(dir)
        .persist_profile()
        .run_save()
        .checkpoint_disk_drift(DiskDrift::Migrate)
        .components(v1);
    let builder = match ranged {
        true => builder.doc_kind::<WeaponRanged>("weapon"),
        false => builder.doc_kind::<Weapon>("weapon"),
    };
    let mut engine = builder.build().expect("boots");
    engine.load_inline_scene(FRESH).unwrap();
    engine
}

#[test]
fn a_document_this_build_cannot_read_keeps_the_run() {
    let dir = ScratchDir::new("run-drift-document");
    let mut engine = armed(&dir, false);
    std::fs::write(dir.join(WEAPON), "format: 1\nkind: weapon\ndamage: 9\n").unwrap();
    engine
        .execute(Command::AssetReload(AssetReloadParams {
            path: Some(WEAPON.to_owned()),
        }))
        .unwrap();
    engine.advance_live();
    suspend(&mut engine);
    resume_keeps(&dir, "document", &["range"], false, &|dir| armed(dir, true));
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct SpareWide {
    tag: u32,
    extra: u32,
}

fn with_wide_spare(registry: &mut Registry) -> Result<(), Diagnostic> {
    v1(registry)?;
    registry.register::<SpareWide>("Spare")
}

#[test]
fn row_a_removed_field_of_a_component_no_entity_has_loads() {
    let dir = written("less-field", with_wide_spare, SAVED);
    let (saved, resumed) = resumed(&dir, with_spare);
    assert_eq!(resumed, saved);
}

#[test]
fn a_refusal_with_no_run_on_disk_does_not_trouble_the_next_suspend() {
    let dir = ScratchDir::new("run-drift-no-file");
    let mut engine = boot(&dir, v1, DiskDrift::Migrate, SAVED);
    block_temps(&dir.join(RUN));
    let run = engine.world_mut().resource_mut::<RunSave>().unwrap();
    run.suspend();
    run.resume();
    engine.advance_live();
    assert!(!dir.join(RUN).exists());
    unblock_temps(&dir.join(RUN));
    suspend(&mut engine);
    assert!(
        engine.run_save_error().is_none(),
        "{:?}",
        engine.run_save_error()
    );
    assert_eq!(run_files(&dir), ["suspend.json"]);
}

// ───────────────────────────── checkpoints held inside a run ───────────────────────────────────

/// What [`holding`] captured: the slot's facts and the entities it holds.
struct Held {
    dir: ScratchDir,
    info: CheckpointInfo,
    entities: Value,
}

/// `v1` captures slot `a`, suspends and quits.
fn holding(label: &str) -> Held {
    let dir = ScratchDir::new(&format!("run-drift-slot-{label}"));
    let mut engine = boot_holding(&dir, v1, DiskDrift::Refuse, SAVED);
    engine.advance_live();
    let entities = snapshot_of(&mut engine)["entities"].clone();
    ask(&mut engine, |c| c.capture("a"));
    let info = checkpoints(&engine).slots()[0].clone();
    suspend(&mut engine);
    Held {
        dir,
        info,
        entities,
    }
}

#[track_caller]
fn resumes(engine: &mut Engine) {
    let outcome = resume(engine);
    assert!(
        matches!(outcome, ResumeOutcome::Resumed { .. }),
        "{outcome:?}"
    );
}

/// Restores slot `a` and checks that it holds `entities`, the added `mana` apart.
#[track_caller]
fn slot_restores(engine: &mut Engine, entities: &Value) {
    ask(engine, |c| c.restore("a"));
    let outcome = checkpoints(engine).last_restore().cloned();
    assert!(
        matches!(outcome, Some(RestoreOutcome::Restored { .. })),
        "{outcome:?}"
    );
    let mut expected = entities.clone();
    for entity in expected.as_array_mut().unwrap() {
        entity["components"]["Gear"]["mana"] = json!(0);
    }
    assert_eq!(snapshot_of(engine)["entities"], expected);
}

#[test]
fn a_held_checkpoint_restores_after_a_migrating_resume() {
    let held = holding("restore");
    let mut engine = boot_holding(&held.dir, v2, DiskDrift::Migrate, FRESH);
    resumes(&mut engine);
    assert_eq!(checkpoints(&engine).slots(), [held.info]);
    slot_restores(&mut engine, &held.entities);
}

/// The first held slot of the run in `dir`, its components apart.
fn slot_facts(dir: &Path) -> Value {
    let file: Value = serde_json::from_slice(&bytes(dir)).unwrap();
    let mut slot = file["snapshot"]["checkpoints"]["slots"][0].clone();
    for range in ["entities", "presentation"] {
        if let Some(listed) = slot["slot"][range].as_array_mut() {
            for entity in listed {
                entity.as_object_mut().unwrap().remove("components");
            }
        }
    }
    slot
}

#[test]
fn a_converted_checkpoint_keeps_everything_but_its_components() {
    let held = holding("facts");
    let before = slot_facts(&held.dir);
    let mut engine = boot_holding(&held.dir, v2, DiskDrift::Migrate, FRESH);
    resumes(&mut engine);
    suspend(&mut engine);
    assert_eq!(slot_facts(&held.dir), before);
}

#[test]
fn a_converted_checkpoint_survives_another_suspend_and_a_persist() {
    let held = holding("again");
    let mut engine = boot_holding(&held.dir, v2, DiskDrift::Migrate, FRESH);
    resumes(&mut engine);
    suspend(&mut engine);
    drop(engine);
    // The same build from here on, so nothing migrates.
    let mut engine = boot_holding(&held.dir, v2, DiskDrift::Refuse, FRESH);
    resumes(&mut engine);
    slot_restores(&mut engine, &held.entities);
    ask(&mut engine, |c| c.persist("a"));
    drop(engine);
    let mut engine = boot_holding(&held.dir, v2, DiskDrift::Refuse, FRESH);
    ask(&mut engine, |c| c.load_disk());
    let outcome = checkpoints(&engine).last_restore().cloned();
    assert!(
        matches!(outcome, Some(RestoreOutcome::Restored { .. })),
        "{outcome:?}"
    );
}

#[test]
fn an_older_build_keeps_a_run_the_newer_one_converted() {
    for drift in [DiskDrift::Refuse, DiskDrift::Migrate] {
        let held = holding(&format!("older-{drift:?}"));
        let dir = &held.dir;
        let mut engine = boot_holding(dir, v2, DiskDrift::Migrate, FRESH);
        resumes(&mut engine);
        suspend(&mut engine);
        drop(engine);
        let before = bytes(dir);
        let mut engine = boot_holding(dir, v1, drift, FRESH);
        let outcome = resume(&mut engine);
        assert_eq!(refused(&outcome).0, RefusalKind::OtherBuild, "{drift:?}");
        assert_eq!(bytes(dir), before, "{drift:?}");
        assert!(backups(dir).is_empty(), "{drift:?}");
        suspend(&mut engine);
        assert_eq!(backups(dir), [before], "{drift:?}");
    }
}

fn set_speed(engine: &mut Engine, speed: f64) {
    for (hero,) in engine.world_mut().query::<(&mut hero_v1::Hero,)>() {
        hero.speed = speed;
    }
}

/// A game of `shape` without `.checkpoints(..)` refuses a run holding one and keeps the file for a
/// build that has them.
#[track_caller]
fn kept_without_a_store(label: &str, shape: Shape) {
    let held = holding(label);
    let dir = &held.dir;
    let before = bytes(dir);
    let twin_dir = ScratchDir::new(&format!("run-drift-{label}-twin"));
    let mut twin = boot(&twin_dir, shape, DiskDrift::Migrate, FRESH);
    let mut engine = boot(dir, shape, DiskDrift::Migrate, FRESH);
    let outcome = resume(&mut engine);
    twin.advance_live();
    let (kind, reason) = refused(&outcome);
    assert_eq!(kind, RefusalKind::OtherBuild, "{reason}");
    assert!(reason.contains("holds 1 checkpoint"), "{reason}");
    assert!(reason.contains("keeps none"), "{reason}");
    assert_eq!(pending_refusal(&engine), Some(RefusalKind::OtherBuild));
    assert_eq!(bytes(dir), before);
    assert_eq!(run_files(dir), ["suspend.json"]);
    assert_eq!(engine.frame(), twin.frame());
    assert_eq!(engine.world_hash().unwrap(), twin.world_hash().unwrap());
    suspend(&mut engine);
    assert_eq!(
        backups(dir),
        std::slice::from_ref(&before),
        "the next write keeps it"
    );
    drop(engine);

    // The refused bytes, on a build that keeps checkpoints.
    std::fs::write(dir.join(RUN), before).unwrap();
    let mut engine = boot_holding(dir, shape, DiskDrift::Migrate, FRESH);
    resumes(&mut engine);
    assert_eq!(checkpoints(&engine).slots(), [held.info]);
}

#[test]
fn another_builds_run_with_checkpoints_is_kept_by_a_game_that_keeps_none() {
    kept_without_a_store("no-store-other", v2);
}

#[test]
fn a_run_of_this_build_with_checkpoints_is_kept_by_a_game_that_keeps_none() {
    kept_without_a_store("no-store-same", v1);
}

#[test]
fn a_run_holding_no_checkpoint_resumes_on_a_game_that_keeps_none() {
    let dir = ScratchDir::new("run-drift-no-slot");
    let mut engine = boot_holding(&dir, v1, DiskDrift::Refuse, SAVED);
    engine.advance_live();
    // Leaves a last restore in the store, and no slot.
    ask(&mut engine, |c| c.restore("missing"));
    suspend(&mut engine);
    drop(engine);
    let file: Value = serde_json::from_slice(&bytes(&dir)).unwrap();
    assert_eq!(file["snapshot"]["checkpoints"]["slots"], json!([]));
    resumes(&mut boot(&dir, v1, DiskDrift::Refuse, FRESH));
}

/// A run refused for a checkpoint it holds: nothing changes, then the next write keeps it.
#[track_caller]
fn held_keeps(dir: &Path, label: &str, says: &[&str], boot_on: &dyn Fn(&Path) -> Engine) {
    let before = bytes(dir);
    let twin_dir = ScratchDir::new(&format!("run-drift-{label}-twin"));
    let mut twin = boot_on(&twin_dir);
    let mut engine = boot_on(dir);
    let slots = checkpoints(&engine).slots().to_vec();
    let outcome = resume(&mut engine);
    twin.advance_live();
    let (kind, reason) = refused(&outcome);
    assert_eq!(kind, RefusalKind::OtherBuild, "{label}: {reason}");
    for said in says {
        assert!(reason.contains(said), "{label}: {said} in {reason}");
    }
    assert_eq!(bytes(dir), before, "{label}");
    assert_eq!(run_files(dir), ["suspend.json"], "{label}");
    assert_eq!(checkpoints(&engine).slots(), slots, "{label}");
    assert_eq!(engine.frame(), twin.frame(), "{label}");
    assert_eq!(
        engine.world_hash().unwrap(),
        twin.world_hash().unwrap(),
        "{label}"
    );
    suspend(&mut engine);
    assert_eq!(backups(dir), [before], "{label}: the next write keeps it");
}

#[test]
fn a_checkpoint_that_would_lose_something_keeps_the_whole_run() {
    for (lossy, label) in ["a", "b", "c"].into_iter().zip(["first", "middle", "last"]) {
        let dir = ScratchDir::new(&format!("run-drift-slot-{label}"));
        let scene = hero_scene(ADDED_COMPONENT);
        let mut engine = boot_holding(&dir, old_hero, DiskDrift::Refuse, &scene);
        for name in ["a", "b", "c"] {
            // `0.1` does not survive the narrowing of this update; `0.5` does.
            set_speed(&mut engine, if name == lossy { 0.1 } else { 0.5 });
            ask(&mut engine, |c| c.capture(name));
        }
        set_speed(&mut engine, 0.5);
        suspend(&mut engine);
        let named = format!("checkpoint `{lossy}` held in the run");
        held_keeps(&dir, label, &[&named, "Hero"], &|dir| {
            boot_holding(dir, narrow_hero, DiskDrift::Migrate, FRESH)
        });
    }
}

#[test]
fn a_record_only_a_checkpoint_holds_keeps_the_whole_run() {
    let dir = ScratchDir::new("run-drift-slot-residue");
    let boot_on = |dir: &Path, doors: Doors, writer: bool| {
        std::fs::write(dir.join("a.yaml"), DISTRICT_A).unwrap();
        std::fs::write(dir.join("b.yaml"), DISTRICT_B).unwrap();
        district_with(dir, doors, writer, true)
    };
    let mut engine = boot_on(&dir, Doors::V1, true);
    for _ in 0..6 {
        engine.advance_live();
    }
    // Captured in B, which keeps A's door as a record.
    ask(&mut engine, |c| c.capture("a"));
    let switch = engine.world_mut().resource_mut::<SceneSwitch>().unwrap();
    switch.request("a.yaml", "gate-from-b", Vec::new());
    for _ in 0..3 {
        engine.advance_live();
    }
    // Left again without its door, so the run itself keeps none.
    let doors: Vec<EntityId> = engine
        .world()
        .entities()
        .filter(|&id| matches!(engine.world().get::<DoorV1>(id), Ok(Some(_))))
        .collect();
    assert!(!doors.is_empty());
    for id in doors {
        engine.world_mut().remove::<DoorV1>(id).unwrap();
    }
    let switch = engine.world_mut().resource_mut::<SceneSwitch>().unwrap();
    switch.request("b.yaml", "gate-from-a", Vec::new());
    for _ in 0..3 {
        engine.advance_live();
    }
    suspend(&mut engine);
    let says = ["checkpoint `a` held in the run", "Door", "district-a"];
    held_keeps(&dir, "slot-residue", &says, &|dir| {
        boot_on(dir, Doors::Renamed, false)
    });
}

#[test]
fn a_run_of_this_build_tries_no_checkpoint_at_the_resume() {
    let held = holding("same-build");
    edit_file(&held.dir.join(RUN), |file| {
        file["snapshot"]["checkpoints"]["slots"][0]["slot"]["entities"][0]["components"]["Bogus"] =
            json!({});
        let file = file.as_object_mut().unwrap();
        file.remove("body_hash");
        file.remove("head_hash");
    });
    let mut engine = boot_holding(&held.dir, v1, DiskDrift::Migrate, FRESH);
    resumes(&mut engine);
    ask(&mut engine, |c| c.restore("a"));
    assert_eq!(refused_kind(&engine), RefusalKind::Other);
}

// A recording starts from a reloaded scene and holds no checkpoint, so the converted slot travels
// by snapshot. Should the store ever survive the start, a recording needs its own test.
#[test]
fn a_snapshot_after_a_migrating_resume_carries_the_converted_checkpoint() {
    let held = holding("snapshot");
    let game = |dir: &Path| {
        let mut engine = Engine::builder()
            .project_root(dir)
            .persist_profile()
            .run_save()
            .checkpoints(CheckpointConfig { max_slots: 4 })
            .checkpoint_disk_drift(DiskDrift::Migrate)
            .run_recordings(RunRecordingConfig::default())
            .components(v2)
            .build()
            .expect("boots");
        engine.load_inline_scene(FRESH).unwrap();
        engine
    };
    let mut engine = game(&held.dir);
    resumes(&mut engine);
    let taken = snapshot_of(&mut engine);
    let elsewhere = ScratchDir::new("run-drift-slot-snapshot-restored");
    let mut other = game(&elsewhere);
    other
        .execute(Command::EngineRestore(EngineRestoreParams {
            snapshot: taken,
        }))
        .unwrap();
    slot_restores(&mut engine, &held.entities);
    slot_restores(&mut other, &held.entities);
    assert_eq!(other.world_hash().unwrap(), engine.world_hash().unwrap());

    let recording = engine.world_mut().resource_mut::<RunRecording>().unwrap();
    recording.start("p");
    engine.advance_live();
    assert_eq!(engine.run_recording_error(), None);
    assert_eq!(checkpoints(&engine).slots(), []);
}

/// [`Weapon`] after an update narrowed its number.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct WeaponLight {
    damage: u8,
}

fn light(dir: &Path, narrow: bool) -> Engine {
    std::fs::create_dir_all(dir.join("weapons")).unwrap();
    std::fs::write(dir.join(WEAPON), "format: 1\nkind: weapon\ndamage: 1\n").unwrap();
    let builder = Engine::builder()
        .project_root(dir)
        .persist_profile()
        .run_save()
        .checkpoints(CheckpointConfig { max_slots: 4 })
        .checkpoint_disk_drift(DiskDrift::Migrate)
        .components(v1);
    let builder = match narrow {
        true => builder.doc_kind::<WeaponLight>("weapon"),
        false => builder.doc_kind::<Weapon>("weapon"),
    };
    let mut engine = builder.build().expect("boots");
    engine.load_inline_scene(FRESH).unwrap();
    engine
}

#[test]
fn a_document_only_a_checkpoint_holds_keeps_the_whole_run() {
    let dir = ScratchDir::new("run-drift-slot-document");
    let mut engine = light(&dir, false);
    let reload = |engine: &mut Engine, damage: u32| {
        let text = format!("format: 1\nkind: weapon\ndamage: {damage}\n");
        std::fs::write(dir.join(WEAPON), text).unwrap();
        engine
            .execute(Command::AssetReload(AssetReloadParams {
                path: Some(WEAPON.to_owned()),
            }))
            .unwrap();
        engine.advance_live();
    };
    reload(&mut engine, 1000);
    ask(&mut engine, |c| c.capture("a"));
    reload(&mut engine, 9);
    suspend(&mut engine);
    let says = ["checkpoint `a` held in the run"];
    held_keeps(&dir, "slot-document", &says, &|dir| light(dir, true));
}

/// Writes `wear` one higher than it holds and leaves a `1` out, so a second round trip loses the key.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct GearLopsided {
    hp: u32,
    #[serde(default, skip_serializing_if = "is_one", serialize_with = "one_higher")]
    wear: u32,
}

fn is_one(wear: &u32) -> bool {
    *wear == 1
}

fn one_higher<S: serde::Serializer>(wear: &u32, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_u32(wear + 1)
}

fn lopsided(registry: &mut Registry) -> Result<(), Diagnostic> {
    registry.register::<Label>("Label")?;
    registry.register::<GearLopsided>("Gear")
}

#[test]
fn a_checkpoint_this_build_cannot_write_exactly_keeps_the_whole_run() {
    let held = holding("lopsided");
    let says = ["checkpoint `a` held in the run", "Gear"];
    held_keeps(&held.dir, "lopsided", &says, &|dir| {
        boot_holding(dir, lopsided, DiskDrift::Migrate, FRESH)
    });
}

/// The cost of a resume over 10 000 entities. Printed, not gated.
#[test]
#[ignore = "a measurement"]
#[allow(clippy::disallowed_methods)]
fn held_slot_cost() {
    for slots in [0, 2, 8] {
        let dir = ScratchDir::new(&format!("run-drift-cost-{slots}"));
        let mut engine = boot_holding(&dir, v1, DiskDrift::Refuse, SAVED);
        for _ in 0..10_000 {
            let world = engine.world_mut();
            let id = world.spawn();
            world.insert(id, GearV1 { hp: 1 }).unwrap();
        }
        engine.advance_live();
        for slot in 0..slots {
            ask(&mut engine, |c| c.capture(format!("s{slot}")));
        }
        suspend(&mut engine);
        drop(engine);
        let file = bytes(&dir);
        type Registrar = fn(&mut Registry) -> Result<(), Diagnostic>;
        let builds: [(&str, Registrar); 2] = [("same", v1), ("other", v2)];
        for (build, shape) in builds {
            let mut times = Vec::new();
            for _ in 0..5 {
                std::fs::write(dir.join(RUN), &file).unwrap();
                let mut engine = boot_holding(&dir, shape, DiskDrift::Migrate, FRESH);
                engine
                    .world_mut()
                    .resource_mut::<RunSave>()
                    .unwrap()
                    .resume();
                let start = std::time::Instant::now();
                engine.advance_live();
                times.push(start.elapsed());
                let outcome = engine.world().resource::<RunSave>().unwrap().last_resume();
                if !matches!(outcome, Some(ResumeOutcome::Resumed { .. })) {
                    println!("{slots} slots, {build} build: {outcome:?}");
                    break;
                }
            }
            times.sort();
            println!("{slots} slots, {build} build: {:?}", times[times.len() / 2]);
        }
    }
}

// ───────────────────────────── filled outside the live world ───────────────────────────────────

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct DoorAdded {
    open: bool,
    #[serde(default)]
    creaks: u32,
}

/// The kept list as `(place, record name, component, filled)`.
fn rows(kept: &[KeptMigration]) -> Vec<(KeptPlace, Option<&str>, &str, Vec<&str>)> {
    kept.iter()
        .map(|entry| {
            let filled = entry.filled.iter().map(String::as_str).collect();
            let name = entry.name.as_deref();
            (entry.place.clone(), name, entry.component.as_str(), filled)
        })
        .collect()
}

fn run_kept(engine: &Engine) -> &[KeptMigration] {
    engine
        .world()
        .resource::<RunSave>()
        .unwrap()
        .last_kept_migration()
}

fn in_checkpoint(name: &str, scene: Option<&str>) -> KeptPlace {
    KeptPlace::Checkpoint {
        name: name.to_owned(),
        scene: scene.map(str::to_owned),
    }
}

#[test]
fn a_default_filled_in_a_record_of_another_scene_is_reported() {
    let dir = ScratchDir::new("run-drift-residue-filled");
    let mut engine = district(&dir, Doors::V1, true);
    for _ in 0..6 {
        engine.advance_live();
    }
    suspend(&mut engine);
    let mut engine = district(&dir, Doors::Added, false);
    resumes(&mut engine);
    let scene = KeptPlace::Scene("district-a".to_owned());
    assert_eq!(
        rows(run_kept(&engine)),
        [(scene, Some("door"), "Door", vec!["creaks"])]
    );
    assert!(migration(&engine).is_empty());
}

#[test]
fn a_default_filled_in_a_held_checkpoint_is_reported() {
    let held = holding("kept");
    let mut engine = boot_holding(&held.dir, v2, DiskDrift::Migrate, FRESH);
    resumes(&mut engine);
    let expected = [
        (in_checkpoint("a", None), Some("a"), "Gear", vec!["mana"]),
        (in_checkpoint("a", None), Some("b"), "Gear", vec!["mana"]),
    ];
    assert_eq!(rows(run_kept(&engine)), expected);
    // Restoring the slot is no load from disk.
    ask(&mut engine, |c| c.restore("a"));
    assert_eq!(rows(run_kept(&engine)), expected);
    // The next resume, of a run this build wrote, empties it.
    suspend(&mut engine);
    resumes(&mut engine);
    assert!(run_kept(&engine).is_empty());
}

#[test]
fn a_record_a_held_checkpoint_keeps_is_reported_under_its_name() {
    let dir = ScratchDir::new("run-drift-slot-kept-record");
    let mut engine = district_with(&dir, Doors::V1, true, true);
    for _ in 0..6 {
        engine.advance_live();
    }
    ask(&mut engine, |c| c.capture("a"));
    suspend(&mut engine);
    let mut engine = district_with(&dir, Doors::Added, false, true);
    resumes(&mut engine);
    let scene = KeptPlace::Scene("district-a".to_owned());
    assert_eq!(
        rows(run_kept(&engine)),
        [
            (scene, Some("door"), "Door", vec!["creaks"]),
            (
                in_checkpoint("a", Some("district-a")),
                Some("door"),
                "Door",
                vec!["creaks"]
            ),
        ]
    );
}

#[test]
fn a_checkpoint_load_reports_what_it_filled_in_another_scene() {
    let dir = ScratchDir::new("run-drift-disk-kept-record");
    let mut engine = district_with(&dir, Doors::V1, true, true);
    for _ in 0..6 {
        engine.advance_live();
    }
    ask(&mut engine, |c| c.capture("a"));
    ask(&mut engine, |c| c.persist("a"));
    drop(engine);
    let mut engine = district_with(&dir, Doors::Added, false, true);
    ask(&mut engine, |c| c.load_disk());
    let scene = KeptPlace::Scene("district-a".to_owned());
    assert_eq!(
        rows(checkpoints(&engine).last_kept_migration()),
        [(scene, Some("door"), "Door", vec!["creaks"])]
    );
}

#[test]
fn a_load_that_lists_nothing_leaves_every_value_as_saved() {
    let dir = ScratchDir::new("run-drift-nothing-filled");
    let mut engine = district_with(&dir, Doors::V1, true, true);
    for _ in 0..6 {
        engine.advance_live();
    }
    ask(&mut engine, |c| c.capture("a"));
    suspend(&mut engine);
    let saved: Value = serde_json::from_slice(&bytes(&dir)).unwrap();
    // Another build, by a component no entity has.
    let mut engine = Engine::builder()
        .project_root(dir.path())
        .persist_profile()
        .run_save()
        .checkpoints(CheckpointConfig { max_slots: 4 })
        .checkpoint_disk_drift(DiskDrift::Migrate)
        .components(|registry| {
            registry.register::<DoorV1>("Door")?;
            registry.register::<Spare>("Spare")
        })
        .build()
        .expect("boots");
    engine.load_inline_scene(DISTRICT_B).unwrap();
    resumes(&mut engine);
    assert!(migration(&engine).is_empty());
    assert!(run_kept(&engine).is_empty());
    suspend(&mut engine);
    let again: Value = serde_json::from_slice(&bytes(&dir)).unwrap();
    for part in ["entities", "presentation", "residue", "checkpoints"] {
        let pointer = format!("/snapshot/{part}");
        assert_eq!(again.pointer(&pointer), saved.pointer(&pointer), "{part}");
    }
}

// ───────────────────────────── what a game that says nothing gets ──────────────────────────────

const CONTAINERS: [Kind; 3] = [Kind::Run, Kind::Named, Kind::Continue];

/// The refusal a load of `kind`'s file answers, `None` when it restored the world.
fn load_answer(kind: Kind, engine: &mut Engine) -> Option<RefusalKind> {
    kind.load(engine);
    engine.advance_live();
    if kind == Kind::Run {
        let resume = engine.world().resource::<RunSave>().unwrap().last_resume();
        return match resume {
            Some(ResumeOutcome::Refused { kind, .. }) => Some(*kind),
            Some(ResumeOutcome::Resumed { .. }) => None,
            other => panic!("{other:?}"),
        };
    }
    match checkpoints(engine).last_restore() {
        Some(RestoreOutcome::Refused { kind, .. }) => Some(*kind),
        Some(RestoreOutcome::Restored { .. }) => None,
        other => panic!("{kind:?}: {other:?}"),
    }
}

#[test]
fn a_game_that_says_nothing_loads_another_builds_files() {
    for kind in CONTAINERS {
        let (dir, saved) = written_as(kind, ADDED_DEFAULT);
        let mut engine = boot_for(kind, &dir, ADDED_DEFAULT, None);
        assert_eq!(load_answer(kind, &mut engine), None, "{kind:?}");
        holds_saved(
            &snapshot_of(&mut engine)["entities"],
            &saved,
            "says nothing",
        );
    }
}

#[test]
fn refuse_said_refuses_all_three() {
    for kind in CONTAINERS {
        let (dir, _) = written_as(kind, ADDED_DEFAULT);
        let mut engine = boot_for(kind, &dir, ADDED_DEFAULT, Some(DiskDrift::Refuse));
        // The disk slot is moved aside at the boot: `the_disk_slot_a_boot_refuses_is_moved_aside`.
        if kind != Kind::Continue {
            assert_eq!(
                load_answer(kind, &mut engine),
                Some(RefusalKind::OtherBuild),
                "{kind:?}"
            );
        } else {
            assert_eq!(
                checkpoints(&engine).disk_refusal(),
                Some(RefusalKind::OtherBuild)
            );
        }
    }
}

#[test]
fn another_engine_version_refuses_all_three_of_a_game_that_says_nothing() {
    for kind in CONTAINERS {
        let (dir, _) = written_as(kind, ADDED_DEFAULT);
        edit_file(&dir.join(kind.file()), |file| {
            file["build"]["engine_version"] = json!("0.0.0-other");
        });
        let mut engine = boot_for(kind, &dir, ADDED_DEFAULT, None);
        if kind != Kind::Continue {
            assert_eq!(
                load_answer(kind, &mut engine),
                Some(RefusalKind::OtherBuild),
                "{kind:?}"
            );
        } else {
            assert_eq!(
                checkpoints(&engine).disk_refusal(),
                Some(RefusalKind::OtherBuild)
            );
        }
    }
}

#[test]
fn the_disk_slot_of_another_game_build_stays_and_says_what_a_load_would_lose() {
    let (dir, _) = written_as(Kind::Continue, RENAMED);
    let before = std::fs::read(dir.join(CONTINUE)).unwrap();
    let mut engine = boot_for(Kind::Continue, &dir, RENAMED, None);
    assert!(checkpoints(&engine).disk().is_some());
    assert_eq!(checkpoints(&engine).disk_refusal(), None);
    ask(&mut engine, |c| c.load_disk());
    let Some(RestoreOutcome::Refused { kind, reason, .. }) = checkpoints(&engine).last_restore()
    else {
        panic!("{:?}", checkpoints(&engine).last_restore());
    };
    assert_eq!(*kind, RefusalKind::OtherBuild, "{reason}");
    assert!(reason.contains("Hero"), "{reason}");
    assert_eq!(std::fs::read(dir.join(CONTINUE)).unwrap(), before);
    assert!(checkpoints(&engine).disk().is_some());
}

#[test]
fn the_disk_slot_a_boot_refuses_is_moved_aside() {
    for (drift, other_engine) in [(Some(DiskDrift::Refuse), false), (None, true)] {
        let (dir, _) = written_as(Kind::Continue, ADDED_DEFAULT);
        if other_engine {
            edit_file(&dir.join(CONTINUE), |file| {
                file["build"]["engine_version"] = json!("0.0.0-other");
            });
        }
        let before = std::fs::read(dir.join(CONTINUE)).unwrap();
        let mut engine = boot_for(Kind::Continue, &dir, ADDED_DEFAULT, drift);
        let held = checkpoints(&engine);
        assert_eq!(held.disk_refusal(), Some(RefusalKind::OtherBuild));
        assert!(held.disk().is_none());
        assert!(!dir.join(CONTINUE).exists());
        let kept: Vec<_> = std::fs::read_dir(dir.join("save"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                let name = path.file_name().unwrap().to_string_lossy();
                name.starts_with("checkpoint.json.bak.")
            })
            .collect();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(std::fs::read(&kept[0]).unwrap(), before);
        ask(&mut engine, |c| c.load_disk());
        let Some(RestoreOutcome::Refused { kind, reason, .. }) =
            checkpoints(&engine).last_restore()
        else {
            panic!("{:?}", checkpoints(&engine).last_restore());
        };
        assert_eq!(*kind, RefusalKind::Unreadable, "{reason}");
        assert_eq!(reason, "there is no disk checkpoint");
    }
}

// What a resume loses of the profile.

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
struct Player {
    coins: u32,
    title: String,
    best: f32,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
struct PlayerWithoutTitle {
    coins: u32,
    best: f32,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
struct PlayerRetyped {
    coins: u32,
    title: u32,
    best: f32,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
struct PlayerWithRank {
    coins: u32,
    title: String,
    best: f32,
    #[serde(default)]
    rank: u32,
}

const PROFILE: &str = "save/profile.yaml";

trait Kept:
    Serialize + serde::de::DeserializeOwned + JsonSchema + Default + Send + Sync + 'static
{
}
impl<T> Kept for T where
    T: Serialize + serde::de::DeserializeOwned + JsonSchema + Default + Send + Sync + 'static
{
}

fn boot_as<P: Kept>(dir: &Path, shape: Shape) -> Engine {
    let mut engine = Engine::builder()
        .project_root(dir)
        .persist_profile()
        .run_save()
        .checkpoints(CheckpointConfig::default())
        .profile::<P>()
        .components(shape)
        .build()
        .expect("boots");
    engine.load_inline_scene(FRESH).unwrap();
    engine
}

fn player<P: Kept>(engine: &mut Engine) -> &mut Profile<P> {
    engine
        .world_mut()
        .resource_mut::<Profile<P>>()
        .expect("a profile")
}

/// A run suspended holding `coins` 7 and `title` "knight", its profile never saved.
fn run_with_profile(label: &str, best: f32) -> ScratchDir {
    let dir = ScratchDir::new(&format!("run-profile-{label}"));
    let mut engine = boot_as::<Player>(&dir, v1);
    engine.load_inline_scene(SAVED).unwrap();
    let held = player::<Player>(&mut engine).get_mut();
    (held.coins, held.title, held.best) = (7, "knight".to_owned(), best);
    engine.advance_live();
    suspend(&mut engine);
    assert!(dir.join(RUN).exists() && !dir.join(PROFILE).exists());
    dir
}

/// The warnings that name a copy of the run file.
fn copy_warnings(engine: &Engine) -> Vec<String> {
    engine
        .reported_diagnostics()
        .entries()
        .iter()
        .map(|entry| &entry.diagnostic)
        .filter(|diagnostic| diagnostic.message.contains("suspend.json.bak."))
        .map(|diagnostic| format!("{} {}", diagnostic.code, diagnostic.message))
        .collect()
}

/// Resumes the run of `dir` on a build whose profile loses something: the file is kept as it was,
/// and the one warning says `says`.
#[track_caller]
fn resume_keeps_a_copy(mut engine: Engine, dir: &Path, says: &str) -> Engine {
    let written = bytes(dir);
    let outcome = resume(&mut engine);
    assert!(
        matches!(outcome, ResumeOutcome::Resumed { .. }),
        "{outcome:?}"
    );
    assert!(!dir.join(RUN).exists(), "the run is used up");
    assert_eq!(backups(dir), [written]);
    let warnings = copy_warnings(&engine);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].starts_with("L1121 "), "{warnings:?}");
    assert!(warnings[0].contains(says), "{says} in {warnings:?}");
    engine
}

#[test]
fn a_resume_that_drops_a_profile_field_keeps_the_run_file() {
    // The same build stamp, then another: the profile's type is in neither.
    for (label, shape) in [("cut-same", v1 as Shape), ("cut-other", with_spare)] {
        let dir = run_with_profile(label, 1.5);
        let engine = boot_as::<PlayerWithoutTitle>(&dir, shape);
        resume_keeps_a_copy(engine, &dir, "`title`");
    }
}

#[test]
fn a_resume_that_cannot_read_the_profile_keeps_the_run_file() {
    for (label, shape) in [("retyped-same", v1 as Shape), ("retyped-other", with_spare)] {
        let dir = run_with_profile(label, 1.5);
        let engine = boot_as::<PlayerRetyped>(&dir, shape);
        resume_keeps_a_copy(engine, &dir, "no longer deserializes");
    }
}

#[test]
fn a_resume_that_gives_up_a_profile_value_keeps_the_run_file() {
    let dir = run_with_profile("gave-up", f32::INFINITY);
    let engine = boot_as::<Player>(&dir, v1);
    resume_keeps_a_copy(engine, &dir, "`best`");
}

#[test]
fn a_resume_by_a_game_without_a_profile_keeps_the_run_file() {
    let dir = run_with_profile("no-profile", 1.5);
    let engine = boot(&dir, v1, None, FRESH);
    resume_keeps_a_copy(engine, &dir, "registers no profile");
}

#[test]
fn a_resume_that_loses_nothing_of_the_profile_keeps_no_copy() {
    for (label, added) in [("unchanged", false), ("added", true)] {
        let dir = run_with_profile(label, 1.5);
        let mut engine = match added {
            true => boot_as::<PlayerWithRank>(&dir, v1),
            false => boot_as::<Player>(&dir, v1),
        };
        let outcome = resume(&mut engine);
        assert!(
            matches!(outcome, ResumeOutcome::Resumed { .. }),
            "{outcome:?}"
        );
        assert!(backups(&dir).is_empty(), "{label}");
        assert!(copy_warnings(&engine).is_empty(), "{label}");
    }
}

#[test]
fn two_resumes_of_the_same_bytes_keep_one_copy() {
    let dir = run_with_profile("twice", 1.5);
    let written = bytes(&dir);
    for _ in 0..2 {
        std::fs::write(dir.join(RUN), &written).unwrap();
        let engine = boot_as::<PlayerWithoutTitle>(&dir, v1);
        resume_keeps_a_copy(engine, &dir, "`title`");
    }
}

#[test]
fn a_cut_off_copy_of_the_name_is_not_taken_for_the_copy() {
    let dir = run_with_profile("cut-off", 1.5);
    let written = bytes(&dir);
    let copy = block_backup(&dir.join(RUN));
    std::fs::remove_dir(&copy).unwrap();
    std::fs::write(&copy, &written[..written.len() / 2]).unwrap();
    let engine = boot_as::<PlayerWithoutTitle>(&dir, v1);
    resume_keeps_a_copy(engine, &dir, "`title`");
}

#[test]
fn a_resume_whose_copy_fails_is_refused_and_keeps_the_file() {
    let dir = run_with_profile("blocked", 1.5);
    let written = bytes(&dir);
    let blocked = block_backup(&dir.join(RUN));
    let mut engine = boot_as::<PlayerWithoutTitle>(&dir, v1);
    player::<PlayerWithoutTitle>(&mut engine).get_mut().coins = 3;

    let outcome = resume(&mut engine);
    let (kind, reason) = refused(&outcome);
    assert_eq!(kind, RefusalKind::Other);
    assert!(reason.contains("could not be copied"), "{reason}");
    assert_eq!(bytes(&dir), written);
    assert_eq!(pending_refusal(&engine), None);
    assert!(!dir.join("save/suspend.json.resuming").exists());
    assert_eq!(player::<PlayerWithoutTitle>(&mut engine).get().coins, 3);

    std::fs::remove_dir(blocked).unwrap();
    resume_keeps_a_copy(engine, &dir, "`title`");
}

/// The build of `P` saves a good profile of its own, then resumes the old run and saves again.
#[track_caller]
fn save_after_a_losing_resume<P: Kept>(label: &str, edit: fn(&mut P)) {
    let dir = run_with_profile(label, 1.5);
    let mut earlier = boot_as::<P>(&dir, v1);
    edit(player::<P>(&mut earlier).get_mut());
    player::<P>(&mut earlier).save();
    earlier.advance_live();
    drop(earlier);
    let good = std::fs::read(dir.join(PROFILE)).unwrap();

    let mut engine = boot_as::<P>(&dir, v1);
    resume(&mut engine);
    player::<P>(&mut engine).save();
    engine.advance_live();
    assert_ne!(std::fs::read(dir.join(PROFILE)).unwrap(), good, "{label}");
    let kept = std::fs::read_dir(dir.join("save"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.to_string_lossy().contains("profile.yaml.bak.")
                && std::fs::read(path).unwrap() == good
        })
        .count();
    assert_eq!(kept, 1, "{label}");
}

#[test]
fn a_profile_save_after_a_losing_resume_backs_the_saved_file_up() {
    save_after_a_losing_resume::<PlayerWithoutTitle>("save-after-cut", |held| held.coins = 50);
    save_after_a_losing_resume::<PlayerRetyped>("save-after-retyped", |held| held.title = 50);
}

#[test]
fn a_held_checkpoint_of_an_old_profile_leaves_the_live_one() {
    let dir = ScratchDir::new("run-profile-held");
    let mut engine = boot_as::<Player>(&dir, v1);
    engine.load_inline_scene(SAVED).unwrap();
    player::<Player>(&mut engine).get_mut().title = "knight".to_owned();
    engine.advance_live();
    engine
        .world_mut()
        .resource_mut::<Checkpoints>()
        .unwrap()
        .capture("a");
    engine.advance_live();
    suspend(&mut engine);
    drop(engine);

    let mut engine = boot_as::<PlayerWithoutTitle>(&dir, v1);
    resume(&mut engine);
    player::<PlayerWithoutTitle>(&mut engine).get_mut().coins = 9;
    engine
        .world_mut()
        .resource_mut::<Checkpoints>()
        .unwrap()
        .restore("a");
    engine.advance_live();
    let restored = checkpoints(&engine).last_restore();
    assert!(
        matches!(restored, Some(RestoreOutcome::Restored { .. })),
        "{restored:?}"
    );
    assert_eq!(player::<PlayerWithoutTitle>(&mut engine).get().coins, 9);
    assert_eq!(backups(&dir).len(), 1);
}

const BEFORE_SCULPT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/before-sculpt-removal"
);

const CUBE: &str = "format: 1\nname: hub\nseed: 5\nentities:\n  - name: a\n    components:\n      \
                    Mesh:\n        shape: cube\n";

const SCULPTED: &str = "format: 1\nname: hub\nseed: 5\nentities:\n  - name: a\n    components:\n      \
                        Mesh:\n        shape:\n          sculpt: ball.sculpt.yaml\n";

const BALL: &str = "format: 1\nkind: sculpt\nresolution: 16\ntriangles: 600\npalette:\n  S:\n    \
                    color:\n      - 0.5\n      - 0.5\n      - 0.5\n      - 1.0\nbones:\n  - name: \
                    root\nparts:\n  - name: body\n    shape: sphere\n    radius: 0.5\n    material: S\n";

/// A build of the built-in components alone, saving both runs and checkpoint files.
fn saving(dir: &Path, scene: &str) -> Engine {
    let mut engine = Engine::builder()
        .project_root(dir)
        .persist_profile()
        .run_save()
        .checkpoints(CheckpointConfig { max_slots: 1 })
        .build()
        .expect("boots");
    engine.load_inline_scene(scene).unwrap();
    engine
}

/// Wrote the files under `BEFORE_SCULPT`, by the last engine that built sculpts. It refuses to
/// overwrite them: a later engine's save would prove nothing about an older one's.
#[test]
#[ignore = "writes a committed fixture once"]
fn write_save_fixtures() {
    for (kind, scene) in [("plain", CUBE), ("sculpt", SCULPTED)] {
        let dir = ScratchDir::new(&format!("before-sculpt-{kind}"));
        std::fs::write(dir.join("ball.sculpt.yaml"), BALL).unwrap();
        let mut engine = saving(&dir, scene);
        engine.advance_live();
        engine
            .world_mut()
            .resource_mut::<Checkpoints>()
            .unwrap()
            .persist_file("one", "one");
        suspend(&mut engine);
        for (name, from) in [("run", RUN), ("checkpoint", "save/checkpoints/one.json")] {
            let to = Path::new(BEFORE_SCULPT).join(format!("{name}-{kind}.json"));
            assert!(!to.exists(), "{} is never rewritten", to.display());
            std::fs::create_dir_all(BEFORE_SCULPT).unwrap();
            std::fs::copy(dir.join(from), to).unwrap();
        }
    }
}

/// The saves of `kind` under `BEFORE_SCULPT`, in a scratch save folder.
fn older_saves(kind: &str) -> ScratchDir {
    let dir = ScratchDir::new(&format!("after-sculpt-{kind}"));
    std::fs::write(dir.join("ball.sculpt.yaml"), BALL).unwrap();
    std::fs::create_dir_all(dir.join("save/checkpoints")).unwrap();
    let fixture = |name: &str| Path::new(BEFORE_SCULPT).join(format!("{name}-{kind}.json"));
    std::fs::copy(fixture("run"), dir.join(RUN)).unwrap();
    std::fs::copy(fixture("checkpoint"), dir.join(SLOT)).unwrap();
    dir
}

fn load_slot(engine: &mut Engine) {
    engine
        .world_mut()
        .resource_mut::<Checkpoints>()
        .unwrap()
        .load_file("one");
    engine.advance_live();
}

/// The component schema differs from the older saves', so each loads through the migration.
#[test]
fn a_save_of_before_the_sculpt_removal_without_one_loads() {
    let dir = older_saves("plain");
    let stamp = |dir: &Path| {
        let file: Value = serde_json::from_slice(&bytes(dir)).unwrap();
        file["build"]["game_schema"].clone()
    };
    let older = stamp(&dir);
    assert_eq!(older, json!("6eef6a40a792b377"));
    let mut engine = saving(&dir, BARE);
    resumes(&mut engine);
    suspend(&mut engine);
    assert_ne!(stamp(&dir), older, "another build wrote the older one");

    let mut engine = saving(&dir, BARE);
    load_slot(&mut engine);
    assert_eq!(checkpoints(&engine).disk_error(), None);
    assert_eq!(
        snapshot_of(&mut engine)["entities"][0]["components"]["Name"],
        "a"
    );
}

const REMOVED: &str =
    "`Mesh.shape: { sculpt: … }` was removed: the engine no longer builds sculpts";

#[test]
fn a_suspended_run_naming_a_sculpt_is_refused_and_kept() {
    let dir = older_saves("sculpt");
    let before = bytes(&dir);
    let mut engine = saving(&dir, BARE);
    let outcome = resume(&mut engine);
    let (kind, reason) = refused(&outcome);
    assert_eq!(kind, RefusalKind::OtherBuild);
    assert!(reason.contains(REMOVED), "{reason}");
    assert_eq!(bytes(&dir), before);
    assert!(backups(&dir).is_empty());

    suspend(&mut engine);
    assert_eq!(backups(&dir), [before]);
}

#[test]
fn a_checkpoint_file_naming_a_sculpt_is_refused_and_kept() {
    let dir = older_saves("sculpt");
    let before = std::fs::read(dir.join(SLOT)).unwrap();
    let mut engine = saving(&dir, BARE);
    load_slot(&mut engine);
    let error = checkpoints(&engine).disk_error().expect("refused");
    assert!(error.message.contains(REMOVED), "{}", error.message);
    assert_eq!(std::fs::read(dir.join(SLOT)).unwrap(), before);

    engine
        .world_mut()
        .resource_mut::<Checkpoints>()
        .unwrap()
        .persist_file("one", "one");
    engine.advance_live();
    let kept: Vec<Vec<u8>> = std::fs::read_dir(dir.join("save/checkpoints"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains("one.json.bak."))
        .map(|path| std::fs::read(path).unwrap())
        .collect();
    assert_eq!(kept, [before]);
}

/// A scene kept aside holds its components as values: the refusal still says why.
#[test]
fn a_kept_scene_naming_a_sculpt_is_refused_with_the_reason() {
    let dir = ScratchDir::new("run-drift-sculpt-residue");
    let mut engine = district(&dir, Doors::V1, true);
    for _ in 0..6 {
        engine.advance_live();
    }
    suspend(&mut engine);
    drop(engine);
    edit_file(&dir.join(RUN), |file| {
        // A file without checksums is read as it is.
        let sums = file.as_object_mut().expect("an envelope");
        sums.remove("body_hash");
        sums.remove("head_hash");
        // As an older build wrote it, so it loads through the migration.
        file["build"]["game_schema"] = json!("6eef6a40a792b377");
        file["snapshot"]["residue"][0]["records"][0]["bag"]
            .as_array_mut()
            .expect("a kept record")
            .push(json!(["Mesh", { "shape": { "sculpt": "ball.sculpt.yaml" } }]));
    });
    let before = bytes(&dir);
    let mut engine = district(&dir, Doors::V1, false);
    let outcome = resume(&mut engine);
    let (_, reason) = refused(&outcome);
    assert!(reason.contains(REMOVED), "{reason}");
    assert_eq!(bytes(&dir), before);
}
