//! A `NavConfig`, `CoverConfig` or `PerceptionConfig` changed at run time comes back with every
//! restore; one never changed follows the builder.

use super::checkpoints::{content_hash, edit_file, edit_slot, snapshot_of};
use ludion_core::codes::code;
use ludion_core::diagnostics::DiagnosticCode;
use ludion_core::time::FrameIndex;
use ludion_engine::diagnostics::Diagnostics;
use ludion_engine::{
    CheckpointConfig, Checkpoints, Cover, CoverConfig, DiskDrift, Engine, EngineBuilder, Name, Nav,
    NavClass, NavConfig, PerceptionConfig, PerceptionResults, ResumeOutcome, RunSave, cover_update,
    perception_update,
};
use ludion_protocol::Command;
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::replay::{ReplayReader, ReplayRecord};
use ludion_testkit::ScratchDir;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

const TICKS: usize = 30;

#[derive(Serialize, Deserialize, JsonSchema, Default, Clone, Debug, PartialEq)]
struct Save {
    visits: u32,
}

/// One restorable setting, in a world whose hash depends on it.
trait Setting {
    type Config: Clone + PartialEq + std::fmt::Debug + Serialize;
    const KEY: &'static str;
    const INVALID: DiagnosticCode;
    /// The builder's value.
    fn base() -> Self::Config;
    /// A later build's builder value.
    fn rebuilt() -> Self::Config;
    /// The value set at run time before the capture.
    fn first() -> Self::Config;
    /// The value set after the capture.
    fn second() -> Self::Config;
    fn invalid() -> Self::Config;
    fn builder(config: Option<Self::Config>) -> EngineBuilder;
    fn scene() -> String;
    /// What the run holds beyond its scene.
    fn populate(_engine: &mut Engine) {}
    fn set(engine: &mut Engine, config: Self::Config);
    fn live(engine: &Engine) -> Self::Config;
    /// What the game does after a capture or restore that the setting decides.
    fn act(_engine: &mut Engine) {}
}

struct NavSetting;

impl Setting for NavSetting {
    type Config = NavConfig;
    const KEY: &'static str = "nav_config";
    const INVALID: DiagnosticCode = code::NAV_CONFIG_INVALID;

    fn base() -> NavConfig {
        super::nav::config()
    }
    fn rebuilt() -> NavConfig {
        NavConfig {
            nx: 28,
            ..Self::base()
        }
    }
    fn first() -> NavConfig {
        NavConfig {
            cell_size: 0.75,
            nx: 32,
            nz: 32,
            ..Self::base()
        }
    }
    fn second() -> NavConfig {
        NavConfig {
            nx: 2,
            nz: 2,
            ..Self::base()
        }
    }
    fn invalid() -> NavConfig {
        NavConfig {
            nx: 0,
            ..Self::base()
        }
    }
    fn builder(config: Option<NavConfig>) -> EngineBuilder {
        let builder = super::nav::steering_builder().system("mover", super::nav::mover);
        match config {
            Some(config) => builder.nav(config),
            None => builder,
        }
    }
    fn scene() -> String {
        super::nav::crowd(&super::nav::ramp_room())
    }
    fn set(engine: &mut Engine, config: NavConfig) {
        let world = engine.world_mut();
        match world.resource_mut::<Nav>() {
            Some(nav) => nav.set_config(config).unwrap(),
            None => {
                world.insert_resource(Nav::new(config).unwrap());
            }
        }
    }
    fn live(engine: &Engine) -> NavConfig {
        engine.world().resource::<Nav>().unwrap().config().clone()
    }
}

struct CoverSetting;

impl Setting for CoverSetting {
    type Config = CoverConfig;
    const KEY: &'static str = "cover_config";
    const INVALID: DiagnosticCode = code::COVER_CONFIG_INVALID;

    fn base() -> CoverConfig {
        CoverConfig::default()
    }
    fn rebuilt() -> CoverConfig {
        CoverConfig {
            spot_spacing: 0.6,
            ..Self::base()
        }
    }
    fn first() -> CoverConfig {
        CoverConfig {
            spot_spacing: 0.1,
            ..Self::base()
        }
    }
    fn second() -> CoverConfig {
        CoverConfig {
            spot_spacing: 2.0,
            ..Self::base()
        }
    }
    fn invalid() -> CoverConfig {
        CoverConfig {
            radius: -1.0,
            ..Self::base()
        }
    }
    fn builder(config: Option<CoverConfig>) -> EngineBuilder {
        let builder = Engine::builder().system("cover_update", cover_update);
        match config {
            Some(config) => builder.cover(config),
            None => builder,
        }
    }
    fn scene() -> String {
        super::cover::empty_scene(&["other"])
    }
    fn populate(engine: &mut Engine) {
        for thing in super::cover_hold::statics() {
            super::cover::spawn(engine, &thing);
        }
        engine.advance_live();
        engine.advance_live();
        if engine.world().resource::<Cover>().is_some() {
            let spot = super::cover_hold::spot_at(engine, super::cover_hold::AT_WALL);
            super::cover_hold::holder(engine, "first", Some(spot));
            super::cover_hold::holder(engine, "second", None);
        }
    }
    fn set(engine: &mut Engine, config: CoverConfig) {
        let world = engine.world_mut();
        match world.resource_mut::<Cover>() {
            Some(cover) => cover.set_config(config).unwrap(),
            None => {
                world.insert_resource(Cover::new(config).unwrap());
            }
        }
    }
    fn live(engine: &Engine) -> CoverConfig {
        engine.world().resource::<Cover>().unwrap().config().clone()
    }
    fn act(engine: &mut Engine) {
        // A restored world has its places after a tick.
        engine.advance_live();
        let world = engine.world();
        let second = world
            .entities()
            .find(|&id| matches!(world.get::<Name>(id), Ok(Some(name)) if name.0 == "second"))
            .expect("the second holder");
        let [x, y, z] = super::cover_hold::AT_WALL;
        let spot = super::cover_hold::spot_at(engine, [x + 0.4, y, z]);
        super::cover_hold::want(engine, second, Some(spot));
    }
}

struct PerceptionSetting;

fn classes(names: &[&str]) -> PerceptionConfig {
    PerceptionConfig {
        classes: names.iter().map(|&name| name.to_owned()).collect(),
        ..PerceptionConfig::default()
    }
}

impl Setting for PerceptionSetting {
    type Config = PerceptionConfig;
    const KEY: &'static str = "perception_config";
    const INVALID: DiagnosticCode = code::PERCEPTION_CONFIG_INVALID;

    fn base() -> PerceptionConfig {
        classes(&["player", "decoy"])
    }
    fn rebuilt() -> PerceptionConfig {
        classes(&["player", "decoy", "extra"])
    }
    fn first() -> PerceptionConfig {
        classes(&["decoy"])
    }
    fn second() -> PerceptionConfig {
        classes(&["nobody"])
    }
    fn invalid() -> PerceptionConfig {
        PerceptionConfig {
            occlusion_factor: 5.0,
            ..Self::base()
        }
    }
    fn builder(config: Option<PerceptionConfig>) -> EngineBuilder {
        let builder = Engine::builder().system("perception_update", perception_update);
        match config {
            Some(config) => builder.perception(config),
            None => builder,
        }
    }
    fn scene() -> String {
        use super::perception_memory::{ONE_SECOND, WIDE, guard, scene, target};
        scene(&[guard(WIDE, ONE_SECOND), target("seen", [0.0, 0.0, -10.0])])
    }
    fn set(engine: &mut Engine, config: PerceptionConfig) {
        let world = engine.world_mut();
        if world.resource::<PerceptionResults>().is_none() {
            world.insert_resource(PerceptionResults::default());
        }
        world.insert_resource(config);
    }
    fn live(engine: &Engine) -> PerceptionConfig {
        assert!(engine.world().resource::<PerceptionResults>().is_some());
        engine
            .world()
            .resource::<PerceptionConfig>()
            .unwrap()
            .clone()
    }
}

fn fresh_dir<S: Setting>(name: &str) -> ScratchDir {
    ScratchDir::new(&format!("restore-settings-{}-{name}", S::KEY))
}

fn builder_in<S: Setting>(config: Option<S::Config>, dir: &Path) -> EngineBuilder {
    S::builder(config)
        .project_root(dir)
        .checkpoints(CheckpointConfig::default())
        .checkpoint_disk_drift(DiskDrift::Migrate)
        .profile::<Save>()
        .persist_profile()
        .run_save()
}

fn boot<S: Setting>(config: Option<S::Config>, dir: &Path) -> Engine {
    let mut engine = builder_in::<S>(config, dir).build().expect("boots");
    load::<S>(&mut engine);
    S::populate(&mut engine);
    engine
}

fn load<S: Setting>(engine: &mut Engine) {
    engine.load_inline_scene(&S::scene()).unwrap();
}

/// A warmed engine holding the value set at run time.
fn changed<S: Setting>(dir: &Path) -> Engine {
    let mut engine = boot::<S>(Some(S::base()), dir);
    S::set(&mut engine, S::first());
    run(&mut engine, 10);
    engine
}

fn run(engine: &mut Engine, ticks: usize) {
    for _ in 0..ticks {
        engine.advance_live();
    }
}

fn hash(engine: &Engine) -> u64 {
    content_hash(engine, |_| Ok(())).as_u64()
}

/// The hash after each tick that follows the game's own act.
fn follow<S: Setting>(engine: &mut Engine) -> Vec<u64> {
    S::act(engine);
    (0..TICKS)
        .map(|_| {
            engine.advance_live();
            hash(engine)
        })
        .collect()
}

fn checkpoints(engine: &mut Engine) -> &mut Checkpoints {
    engine.world_mut().resource_mut::<Checkpoints>().unwrap()
}

fn restore(engine: &mut Engine, snapshot: Value) {
    engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
}

/// Sets the second value and ticks, so a restore has something to undo.
fn move_on<S: Setting>(engine: &mut Engine) {
    S::set(engine, S::second());
    run(engine, 2);
}

fn assert_first<S: Setting>(engine: &mut Engine, expected: &[u64]) {
    assert_eq!(S::live(engine), S::first(), "the captured value is back");
    let actual = follow::<S>(engine);
    let differs = actual.iter().zip(expected).position(|(a, b)| a != b);
    assert_eq!(differs, None, "the continuation differs at this tick");
}

fn the_setting_shows_in_the_hash<S: Setting>() {
    let dir = fresh_dir::<S>("shows");
    let trace = |config: S::Config| {
        let mut engine = boot::<S>(Some(S::base()), &dir);
        S::set(&mut engine, config);
        run(&mut engine, 10);
        follow::<S>(&mut engine)
    };
    assert_ne!(trace(S::first()), trace(S::base()));
}

fn a_checkpoint_brings_it_back<S: Setting>() {
    let dir = fresh_dir::<S>("checkpoint");
    let mut engine = changed::<S>(&dir);
    checkpoints(&mut engine).capture("cp");
    engine.advance_live();
    let expected = follow::<S>(&mut engine);
    move_on::<S>(&mut engine);
    checkpoints(&mut engine).restore("cp");
    engine.advance_live();
    assert_first::<S>(&mut engine, &expected);
}

fn an_engine_restore_brings_it_back<S: Setting>() {
    let dir = fresh_dir::<S>("restore");
    let mut engine = changed::<S>(&dir);
    let snapshot = snapshot_of(&mut engine);
    let expected = follow::<S>(&mut engine);
    move_on::<S>(&mut engine);
    restore(&mut engine, snapshot.clone());
    assert_first::<S>(&mut engine, &expected);
    // A restart under `ludion dev`: a new engine that never loaded the scene.
    let mut fresh = builder_in::<S>(Some(S::base()), &dir)
        .build()
        .expect("boots");
    restore(&mut fresh, snapshot);
    assert_first::<S>(&mut fresh, &expected);
}

fn a_replay_seek_brings_it_back<S: Setting>() {
    let dir = fresh_dir::<S>("seek");
    let path = dir.join("session.lrp");
    // A recording is armed on the scene's initial state.
    let mut engine = builder_in::<S>(Some(S::base()), &dir)
        .build()
        .expect("boots");
    load::<S>(&mut engine);
    engine
        .set_recording(std::fs::File::create(&path).unwrap())
        .unwrap();
    S::populate(&mut engine);
    S::set(&mut engine, S::first());
    while engine.frame().as_u64() < 300 {
        engine.advance_live();
    }
    S::act(&mut engine);
    let target = 350;
    let mut expected = None;
    for _ in 0..60 {
        engine.advance_live();
        if engine.frame().as_u64() == target {
            expected = Some(hash(&engine));
        }
    }
    let expected = expected.expect("frame 350 was sampled");
    engine.stop_recording().unwrap();

    let bytes = std::fs::read(&path).unwrap();
    let seek = ReplayReader::new(&bytes)
        .unwrap()
        .seek(FrameIndex::new(target))
        .unwrap();
    let (keyframe, snapshot) = seek.keyframe.expect("a keyframe");
    assert_eq!(keyframe.as_u64(), 300);
    let mut recon = builder_in::<S>(Some(S::base()), &dir)
        .build()
        .expect("boots");
    restore(&mut recon, snapshot);
    assert_eq!(S::live(&recon), S::first());
    S::act(&mut recon);
    for record in seek.deltas {
        if let ReplayRecord::Command { mut command, .. } = record {
            let left = target - recon.frame().as_u64();
            if left == 0 {
                break;
            }
            if let Command::SimStep(step) = &mut command {
                step.ticks = step.ticks.min(left);
            }
            recon.execute(command).unwrap();
        }
    }
    while recon.frame().as_u64() < target {
        recon.advance_live();
    }
    assert_eq!(hash(&recon), expected);
}

fn a_disk_checkpoint_brings_it_back<S: Setting>() {
    let dir = fresh_dir::<S>("disk");
    let mut engine = changed::<S>(&dir);
    checkpoints(&mut engine).persist_file("one", "one");
    engine.advance_live();
    let expected = follow::<S>(&mut engine);
    drop(engine);
    let mut fresh = boot::<S>(Some(S::base()), &dir);
    move_on::<S>(&mut fresh);
    checkpoints(&mut fresh).load_file("one");
    fresh.advance_live();
    assert_first::<S>(&mut fresh, &expected);
}

fn a_run_save_resume_brings_it_back<S: Setting>() {
    let dir = fresh_dir::<S>("run-save");
    let mut engine = changed::<S>(&dir);
    engine
        .world_mut()
        .resource_mut::<RunSave>()
        .unwrap()
        .suspend();
    engine.advance_live();
    let expected = follow::<S>(&mut engine);
    drop(engine);
    let mut fresh = boot::<S>(Some(S::base()), &dir);
    move_on::<S>(&mut fresh);
    fresh
        .world_mut()
        .resource_mut::<RunSave>()
        .unwrap()
        .resume();
    fresh.advance_live();
    assert_first::<S>(&mut fresh, &expected);
}

/// A checkpoint restore keeps what was derived only under an equal config: the capture's, not the
/// builder's, which the live one holds again here.
fn a_checkpoint_wins_over_a_value_set_back_to_the_builders<S: Setting>() {
    let dir = fresh_dir::<S>("set-back");
    let mut engine = changed::<S>(&dir);
    checkpoints(&mut engine).capture("cp");
    engine.advance_live();
    let expected = follow::<S>(&mut engine);
    S::set(&mut engine, S::base());
    run(&mut engine, 2);
    checkpoints(&mut engine).restore("cp");
    engine.advance_live();
    assert_first::<S>(&mut engine, &expected);
}

/// A snapshot of a game that never changes the setting, then one without the field restored over
/// a run-time change: the builder's value, and a newer builder's too.
fn an_unchanged_setting_follows_the_builder<S: Setting>() {
    let dir = fresh_dir::<S>("unchanged");
    let mut engine = boot::<S>(Some(S::base()), &dir);
    run(&mut engine, 10);
    let snapshot = snapshot_of(&mut engine);
    for key in ["nav_config", "cover_config", "perception_config"] {
        assert!(snapshot.get(key).is_none(), "{key} is written");
    }
    move_on::<S>(&mut engine);
    restore(&mut engine, snapshot.clone());
    assert_eq!(S::live(&engine), S::base());
    let mut later = builder_in::<S>(Some(S::rebuilt()), &dir)
        .build()
        .expect("boots");
    restore(&mut later, snapshot);
    assert_eq!(S::live(&later), S::rebuilt());
}

/// A restore never moves the builder's value: the next scene load gets it.
fn a_scene_load_gets_the_builders_value<S: Setting>() {
    let dir = fresh_dir::<S>("load");
    let mut engine = changed::<S>(&dir);
    let snapshot = snapshot_of(&mut engine);
    restore(&mut engine, snapshot);
    load::<S>(&mut engine);
    assert_eq!(S::live(&engine), S::base());
}

fn a_value_set_without_a_builder_one_comes_back<S: Setting>() {
    let dir = fresh_dir::<S>("no-builder");
    let mut engine = boot::<S>(None, &dir);
    S::set(&mut engine, S::first());
    run(&mut engine, 2);
    let snapshot = snapshot_of(&mut engine);
    let mut fresh = builder_in::<S>(None, &dir).build().expect("boots");
    restore(&mut fresh, snapshot);
    assert_eq!(S::live(&fresh), S::first());
}

fn bad_values<S: Setting>() -> [Value; 2] {
    [json!(5), serde_json::to_value(S::invalid()).unwrap()]
}

fn an_engine_restore_reports_a_bad_value<S: Setting>() {
    let dir = fresh_dir::<S>("bad-restore");
    for bad in bad_values::<S>() {
        let mut engine = changed::<S>(&dir);
        let mut snapshot = snapshot_of(&mut engine);
        snapshot[S::KEY] = bad;
        restore(&mut engine, snapshot);
        assert_eq!(S::live(&engine), S::base());
        let diagnostics = engine.world().resource::<Diagnostics>().unwrap();
        let keys: Vec<_> = diagnostics.reported(S::INVALID).collect();
        assert!(
            keys.iter().any(|key| key.contains(&format!("/{}", S::KEY))),
            "{keys:?}"
        );
    }
}

fn a_strict_load_refuses_a_bad_value<S: Setting>() {
    for bad in bad_values::<S>() {
        // A run-save resume.
        let dir = fresh_dir::<S>("bad-resume");
        let mut engine = changed::<S>(&dir);
        engine
            .world_mut()
            .resource_mut::<RunSave>()
            .unwrap()
            .suspend();
        engine.advance_live();
        drop(engine);
        edit_file(&dir.join("save/suspend.json"), |file| {
            file["snapshot"][S::KEY] = bad.clone();
            file.as_object_mut().unwrap().remove("body_hash");
        });
        let mut fresh = boot::<S>(Some(S::base()), &dir);
        move_on::<S>(&mut fresh);
        let frame = fresh.frame().as_u64();
        fresh
            .world_mut()
            .resource_mut::<RunSave>()
            .unwrap()
            .resume();
        fresh.advance_live();
        let outcome = format!(
            "{:?}",
            fresh.world().resource::<RunSave>().unwrap().last_resume()
        );
        assert!(
            outcome.contains("Refused") && outcome.contains(S::KEY),
            "{outcome}"
        );
        assert_eq!(fresh.frame().as_u64(), frame + 1);
        assert_eq!(S::live(&fresh), S::second());

        // A disk checkpoint, from this build (refuses) and from another of the game (lossless).
        for foreign in [false, true] {
            let dir = fresh_dir::<S>("bad-disk");
            let mut engine = changed::<S>(&dir);
            checkpoints(&mut engine).capture("a");
            engine.advance_live();
            checkpoints(&mut engine).persist("a");
            engine.advance_live();
            drop(engine);
            let path = dir.join("save/checkpoint.json");
            edit_slot(&path, |slot| slot[S::KEY] = bad.clone());
            if foreign {
                edit_file(&path, |file| {
                    file["build"]["game_schema"] = json!("0000000000000000");
                });
            }
            let mut fresh = boot::<S>(Some(S::base()), &dir);
            move_on::<S>(&mut fresh);
            checkpoints(&mut fresh).load_disk();
            fresh.advance_live();
            let outcome = format!("{:?}", checkpoints(&mut fresh).last_restore());
            assert!(
                outcome.contains("Refused") && outcome.contains(S::KEY),
                "foreign {foreign}: {outcome}"
            );
            assert_eq!(S::live(&fresh), S::second());
        }
    }
}

macro_rules! settings {
    ($module:ident, $setting:ty) => {
        mod $module {
            use super::*;

            #[test]
            fn shows_in_the_hash() {
                the_setting_shows_in_the_hash::<$setting>();
            }
            #[test]
            fn checkpoint() {
                a_checkpoint_brings_it_back::<$setting>();
            }
            #[test]
            fn checkpoint_over_the_builders_value() {
                a_checkpoint_wins_over_a_value_set_back_to_the_builders::<$setting>();
            }
            #[test]
            fn engine_restore() {
                an_engine_restore_brings_it_back::<$setting>();
            }
            #[test]
            fn replay_seek() {
                a_replay_seek_brings_it_back::<$setting>();
            }
            #[test]
            fn disk_checkpoint() {
                a_disk_checkpoint_brings_it_back::<$setting>();
            }
            #[test]
            fn run_save() {
                a_run_save_resume_brings_it_back::<$setting>();
            }
            #[test]
            fn unchanged_follows_the_builder() {
                an_unchanged_setting_follows_the_builder::<$setting>();
            }
            #[test]
            fn scene_load_gets_the_builders() {
                a_scene_load_gets_the_builders_value::<$setting>();
            }
            #[test]
            fn set_without_a_builder_value() {
                a_value_set_without_a_builder_one_comes_back::<$setting>();
            }
            #[test]
            fn bad_value_is_reported() {
                an_engine_restore_reports_a_bad_value::<$setting>();
            }
            #[test]
            fn bad_value_refuses_a_strict_load() {
                a_strict_load_refuses_a_bad_value::<$setting>();
            }
        }
    };
}

settings!(nav, NavSetting);
settings!(cover, CoverSetting);
settings!(perception, PerceptionSetting);

#[test]
fn a_non_finite_live_value_is_left_out_of_a_snapshot() {
    let dir = fresh_dir::<PerceptionSetting>("nan");
    let mut engine = boot::<PerceptionSetting>(Some(PerceptionSetting::base()), &dir);
    PerceptionSetting::set(
        &mut engine,
        PerceptionConfig {
            occlusion_factor: f32::NAN,
            ..PerceptionSetting::base()
        },
    );
    let snapshot = snapshot_of(&mut engine);
    assert!(snapshot.get("perception_config").is_none());
    let diagnostics = engine.world().resource::<Diagnostics>().unwrap();
    assert!(
        diagnostics
            .reported(code::PERCEPTION_CONFIG_INVALID)
            .next()
            .is_some(),
        "the capture reports it"
    );
}

/// With `classes` the single-agent fields are ignored and may hold anything.
fn classed(agent_radius: f32) -> NavConfig {
    NavConfig {
        agent_radius,
        classes: vec![NavClass {
            name: "walker".to_owned(),
            ..NavClass::default()
        }],
        ..NavSetting::base()
    }
}

/// Suspends `engine`, then resumes in a new one built as it was.
fn resumed(mut engine: Engine, config: NavConfig, dir: &Path) -> (Value, Engine) {
    let snapshot = snapshot_of(&mut engine);
    engine
        .world_mut()
        .resource_mut::<RunSave>()
        .unwrap()
        .suspend();
    engine.advance_live();
    drop(engine);
    let mut fresh = boot::<NavSetting>(Some(config), dir);
    let run_save = fresh.world_mut().resource_mut::<RunSave>().unwrap();
    run_save.resume();
    fresh.advance_live();
    let outcome = fresh.world().resource::<RunSave>().unwrap().last_resume();
    assert!(
        matches!(outcome, Some(ResumeOutcome::Resumed { .. })),
        "{outcome:?}"
    );
    (snapshot, fresh)
}

#[test]
fn a_non_finite_ignored_nav_field_is_no_change() {
    let dir = fresh_dir::<NavSetting>("ignored-nan");
    let config = classed(f32::NAN);
    let engine = boot::<NavSetting>(Some(config.clone()), &dir);
    let (snapshot, fresh) = resumed(engine, config, &dir);
    assert!(snapshot.get("nav_config").is_none(), "{snapshot}");
    assert!(NavSetting::live(&fresh).agent_radius.is_nan());
}

#[test]
fn a_change_beside_a_non_finite_ignored_nav_field_comes_back() {
    let dir = fresh_dir::<NavSetting>("ignored-nan-changed");
    let config = classed(f32::NAN);
    let mut engine = boot::<NavSetting>(Some(config.clone()), &dir);
    NavSetting::set(
        &mut engine,
        NavConfig {
            flow_radius: 12.0,
            ..config.clone()
        },
    );
    run(&mut engine, 2);
    let (_, fresh) = resumed(engine, config, &dir);
    let expected = NavConfig {
        flow_radius: 12.0,
        ..classed(NavConfig::default().agent_radius)
    };
    assert_eq!(NavSetting::live(&fresh), expected);
}

/// A checkpoint restore that changes nothing the grid comes from keeps it, a changed config
/// included.
#[test]
fn a_checkpoint_keeps_the_nav_built_under_a_changed_config() {
    let dir = fresh_dir::<NavSetting>("carry");
    let mut engine = changed::<NavSetting>(&dir);
    checkpoints(&mut engine).capture("cp");
    engine.advance_live();
    let rebuilds = engine.world().resource::<Nav>().unwrap().rebuilds();
    checkpoints(&mut engine).restore("cp");
    engine.advance_live();
    assert_eq!(
        engine.world().resource::<Nav>().unwrap().rebuilds(),
        rebuilds
    );
}
