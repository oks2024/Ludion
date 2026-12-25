//! `Engine::builder().input_actions()`: the `kind: input-actions` document becomes an `Actions`
//! resource the game reads. Gestures reach a hashed `Stance` component, a bad document refuses the
//! build under its re-pathed code, an unknown name reports `L4270` once, a restore continues a
//! held gesture, a scene switch carries a hold, and the hash is thread-count invariant.

use ludion_core::codes::code;
use ludion_core::par;
use ludion_core::time::FrameIndex;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::diagnostics::Diagnostics;
use ludion_engine::{Engine, EngineBuilder, ResumeOutcome, RunSave, SceneSwitch};
use ludion_protocol::command::{EngineRestoreParams, InputInjectParams};
use ludion_protocol::replay::{ReplayReader, ReplayRecord};
use ludion_protocol::{Command, ResponseBody};
use ludion_sim::{ActionName, Actions};
use ludion_testkit::{ScratchDir, Scratched};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const CROUCH: ActionName = ActionName::new("crouch");
const PRONE: ActionName = ActionName::new("prone");

const STAND: u32 = 0;
const CROUCHING: u32 = 1;
const PRONE_STANCE: u32 = 2;

/// At 60 Hz the default `hold` is 21 ticks: down on tick `d` fires the hold on tick `d + 20`.
const HOLD_TICKS: usize = 20;

const MAP: &str = "\
format: 1
kind: input-actions
actions:
  crouch:
    kind: button
    bindings:
      - key: C
        gesture: tap
      - pad: east
        gesture: tap
  prone:
    kind: button
    bindings:
      - key: Z
        gesture: hold
      - pad: east
        gesture: hold
";

/// What the game's own system makes of the actions: the last gesture to fire wins.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Default)]
struct Stance {
    value: u32,
}

fn stance(world: &mut World, _ctx: &SystemCtx) {
    let Some(actions) = world.resource::<Actions>() else {
        return;
    };
    let next = if actions.pressed(PRONE) {
        Some(PRONE_STANCE)
    } else if actions.pressed(CROUCH) {
        Some(CROUCHING)
    } else {
        None
    };
    if let Some(next) = next {
        for (s,) in world.query::<(&mut Stance,)>() {
            s.value = next;
        }
    }
}

const SCENE: &str = "\
format: 1
seed: 1
entities:
  - name: hero
    components:
      Stance:
        value: 0
";

fn fresh_dir(name: &str) -> ScratchDir {
    ScratchDir::new(&format!("input-actions-{name}"))
}

fn game(name: &str, map: &str) -> Scratched<EngineBuilder> {
    let dir = fresh_dir(name);
    let builder = Engine::builder()
        .components(|reg| reg.register::<Stance>("Stance"))
        .system("stance", stance)
        .input_actions()
        .doc_text("input/actions.yaml", map)
        .project_root(dir.path());
    dir.holding(builder)
}

fn booted(name: &str) -> Scratched<Engine> {
    let mut engine = game(name, MAP).map(|b| b.build().expect("boots"));
    engine.load_inline_scene(SCENE).unwrap();
    engine
}

fn inject(engine: &mut Engine, frame: Option<u64>, event: Value) {
    engine
        .execute(Command::InputInject(InputInjectParams {
            frame: frame.map(ludion_core::time::FrameIndex::new),
            event,
        }))
        .unwrap();
}

fn key(kind: &str, key: &str) -> Value {
    json!({ "kind": kind, "key": key })
}

fn pad(kind: &str, button: &str) -> Value {
    json!({ "kind": kind, "button": button })
}

fn stance_of(engine: &Engine) -> u32 {
    let world = engine.world();
    let hero = world
        .entities()
        .find(|&id| matches!(world.get::<Stance>(id), Ok(Some(_))))
        .expect("one hero");
    world.get::<Stance>(hero).unwrap().unwrap().value
}

/// Runs `ticks` ticks with `events` addressed to their frames; the stance after each tick.
fn trace(name: &str, events: &[(u64, Value)], ticks: usize) -> Vec<u32> {
    let mut engine = booted(name);
    for (frame, event) in events {
        inject(&mut engine, Some(*frame), event.clone());
    }
    (0..ticks)
        .map(|_| {
            engine.advance_live();
            stance_of(&engine)
        })
        .collect()
}

fn first_change(trace: &[u32]) -> Option<usize> {
    trace.iter().position(|&s| s != STAND)
}

fn tap_pad() -> Vec<(u64, Value)> {
    vec![
        (3, pad("gamepad_button_down", "east")),
        (6, pad("gamepad_button_up", "east")),
    ]
}

fn hold_pad(release: u64) -> Vec<(u64, Value)> {
    vec![
        (3, pad("gamepad_button_down", "east")),
        (release, pad("gamepad_button_up", "east")),
    ]
}

#[test]
fn a_pad_tap_crouches_on_release() {
    let t = trace("tap", &tap_pad(), 20);
    assert_eq!(first_change(&t), Some(6), "{t:?}");
    assert!(t[6..].iter().all(|&s| s == CROUCHING), "{t:?}");
}

#[test]
fn a_pad_hold_goes_prone_on_exactly_the_hold_tick_and_never_crouches() {
    let release = 3 + HOLD_TICKS as u64 + 6;
    let t = trace("hold", &hold_pad(release), 50);
    assert_eq!(first_change(&t), Some(3 + HOLD_TICKS), "{t:?}");
    assert!(
        t[3 + HOLD_TICKS..].iter().all(|&s| s == PRONE_STANCE),
        "no crouch on release: {t:?}"
    );
}

#[test]
fn the_keyboard_route_gives_the_same_stance_trace() {
    let tap_keys = vec![(3, key("key_down", "C")), (6, key("key_up", "C"))];
    assert_eq!(
        trace("tap-keys", &tap_keys, 20),
        trace("tap-pad", &tap_pad(), 20)
    );
    let release = 3 + HOLD_TICKS as u64 + 6;
    let hold_keys = vec![(3, key("key_down", "Z")), (release, key("key_up", "Z"))];
    assert_eq!(
        trace("hold-keys", &hold_keys, 50),
        trace("hold-pad", &hold_pad(release), 50)
    );
}

fn build_err(builder: EngineBuilder) -> String {
    match builder.build() {
        Ok(_) => panic!("the build should have failed"),
        Err(err) => format!("{err:?}"),
    }
}

#[test]
fn a_bad_document_refuses_the_build_at_its_repathed_pointer() {
    let bad = "\
format: 1
kind: input-actions
actions:
  move:
    kind: axis2
    bindings:
      - stick: left
        gesture: hold
";
    let (builder, _dir) = game("bad", bad).into_parts();
    let err = build_err(builder);
    assert!(err.contains("L1632"), "{err}");
    assert!(
        err.contains("input-actions/input/actions.yaml/actions/move/bindings/0/gesture"),
        "{err}"
    );
}

#[test]
fn no_document_is_the_singleton_count_error() {
    let dir = fresh_dir("none");
    let builder = Engine::builder().input_actions().project_root(dir.path());
    let err = build_err(builder);
    assert!(err.contains("L1315"), "{err}");
}

fn read_misspelt(world: &mut World, _ctx: &SystemCtx) {
    if let Some(actions) = world.resource::<Actions>() {
        let _ = actions.pressed(ActionName::new("crouhc"));
    }
}

#[test]
fn an_unknown_action_name_reports_l4270_once() {
    let dir = fresh_dir("unknown");
    let mut engine = Engine::builder()
        .components(|reg| reg.register::<Stance>("Stance"))
        .system("read_misspelt", read_misspelt)
        .input_actions()
        .doc_text("input/actions.yaml", MAP)
        .project_root(dir.path())
        .build()
        .expect("boots");
    engine.load_inline_scene(SCENE).unwrap();
    for _ in 0..10 {
        engine.advance_live();
    }
    let diagnostics = engine.world().resource::<Diagnostics>().unwrap();
    let keys: Vec<&str> = diagnostics.reported(code::INPUT_ACTION_UNKNOWN).collect();
    assert_eq!(keys, ["input-actions/crouhc"]);
}

fn snapshot_of(engine: &mut Engine) -> Value {
    match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    }
}

fn restore(engine: &mut Engine, snapshot: Value) {
    match engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap()
        .body
    {
        ResponseBody::Restored { .. } => {}
        other => panic!("expected a restore, got {other:?}"),
    }
}

/// A hold in flight across `engine.restore` continues: the stance and the hash match a twin engine
/// that was never interrupted, tick for tick.
#[test]
fn a_restore_continues_a_held_gesture() {
    let mut twin = booted("continue-twin");
    inject(&mut twin, Some(1), pad("gamepad_button_down", "east"));
    for _ in 0..4 {
        twin.advance_live();
    }
    let mut engine = booted("continue");
    inject(&mut engine, Some(1), pad("gamepad_button_down", "east"));
    for _ in 0..4 {
        engine.advance_live();
    }
    let snapshot = snapshot_of(&mut engine);
    assert!(
        snapshot.get("actions").is_some(),
        "the gesture state is captured"
    );
    restore(&mut engine, snapshot);

    for tick in 0..HOLD_TICKS + 10 {
        twin.advance_live();
        engine.advance_live();
        assert_eq!(stance_of(&engine), stance_of(&twin), "tick {tick}");
        assert_eq!(
            engine.world_hash().unwrap(),
            twin.world_hash().unwrap(),
            "tick {tick}"
        );
    }
    assert_eq!(stance_of(&engine), PRONE_STANCE, "the hold fired");
}

/// A scene load is a fresh session: nothing held carries across it.
#[test]
fn a_load_starts_the_layer_fresh() {
    let mut engine = booted("load-fresh");
    inject(&mut engine, Some(1), pad("gamepad_button_down", "east"));
    for _ in 0..4 {
        engine.advance_live();
    }
    engine.load_inline_scene(SCENE).unwrap();
    for _ in 0..HOLD_TICKS + 10 {
        engine.advance_live();
        assert_eq!(stance_of(&engine), STAND);
    }
}

const THREAD_COUNTS: [usize; 3] = [1, 2, 8];
const TICKS: usize = 60;

fn thread_trace(threads: usize) -> Vec<u64> {
    let mut engine = booted(&format!("threads-{threads}"));
    inject(&mut engine, Some(3), pad("gamepad_button_down", "east"));
    inject(&mut engine, Some(10), pad("gamepad_button_up", "east"));
    inject(&mut engine, Some(20), key("key_down", "Z"));
    (0..TICKS)
        .map(|_| {
            engine.advance_live();
            engine.world_hash().unwrap().as_u64()
        })
        .collect()
}

#[test]
fn the_hash_trace_is_identical_at_every_thread_count() {
    #[allow(clippy::disallowed_methods)]
    let [one, two, eight] = std::thread::scope(|scope| {
        THREAD_COUNTS
            .map(|n| scope.spawn(move || par::with_threads(n, || thread_trace(n))))
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|payload| std::panic::resume_unwind(payload))
            })
    });
    let distinct: std::collections::BTreeSet<u64> = one.iter().copied().collect();
    assert!(distinct.len() > 1, "the stance never reached the hash");
    assert_eq!(one, two, "the 1-thread and 2-thread traces diverge");
    assert_eq!(one, eight, "the 1-thread and 8-thread traces diverge");
}

const NEXT: &str = "\
format: 1
seed: 2
entities:
  - name: hero
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 0.0
      Stance:
        value: 0
";

fn switch_on_frame_two(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() != 2 {
        return;
    }
    if let Some(switch) = world.resource_mut::<SceneSwitch>() {
        switch.request("next.yaml".to_string(), "hero".to_string(), Vec::new());
    }
}

/// A scene switch carries `Actions`, so a hold that began before it fires on the frame it would
/// have without it.
#[test]
fn a_switch_mid_hold_carries_the_hold() {
    let dir = fresh_dir("switch");
    std::fs::write(dir.join("next.yaml"), NEXT).unwrap();
    let mut engine = Engine::builder()
        .components(|reg| reg.register::<Stance>("Stance"))
        .system("stance", stance)
        .system("switch_on_frame_two", switch_on_frame_two)
        .input_actions()
        .doc_text("input/actions.yaml", MAP)
        .project_root(dir.path())
        .build()
        .expect("boots");
    engine.load_inline_scene(SCENE).unwrap();
    inject(&mut engine, Some(0), key("key_down", "Z"));
    let trace: Vec<u32> = (0..30)
        .map(|_| {
            engine.advance_live();
            stance_of(&engine)
        })
        .collect();
    assert!(engine.last_transition_error().is_none());
    assert_eq!(first_change(&trace), Some(HOLD_TICKS), "{trace:?}");
}

/// The YAML sample in `docs/input.md` is a loadable document, not just illustration.
#[test]
fn the_documented_sample_loads() {
    let docs = include_str!("../../../docs/input.md");
    let start = docs.find("```yaml\ngestures:").expect("the sample") + "```yaml\n".len();
    let sample = &docs[start..start + docs[start..].find("```").unwrap()];
    let text = format!("format: 1\nkind: input-actions\n{sample}");
    let (builder, _dir) = game("doc-sample", &text).into_parts();
    let engine = builder.build();
    assert!(engine.is_ok(), "{:?}", engine.err());
}

const TRIGGER_MAP: &str = "\
format: 1
kind: input-actions
actions:
  crouch:
    kind: button
    bindings:
      - trigger: right
  prone:
    kind: button
    bindings:
      - key: Z
";

fn trigger(value: f32) -> Value {
    json!({ "kind": "gamepad_axis", "axis": "right_trigger", "value_bits": value.to_bits() })
}

#[derive(Serialize, Deserialize, JsonSchema, Default, Clone, Debug, PartialEq)]
struct Save {
    runs: u32,
}

fn trigger_game(dir: &std::path::Path) -> EngineBuilder {
    Engine::builder()
        .components(|reg| reg.register::<Stance>("Stance"))
        .system("stance", stance)
        .input_actions()
        .doc_text("input/actions.yaml", TRIGGER_MAP)
        .project_root(dir)
        .save_root(dir)
}

fn trigger_booted(builder: EngineBuilder) -> Engine {
    let mut engine = builder.build().expect("boots");
    engine.load_inline_scene(SCENE).unwrap();
    engine
}

#[test]
fn a_trigger_pulled_right_after_a_seek_keyframe_fires() {
    let dir = fresh_dir("trigger-seek");
    let path = dir.join("session.lrp");
    let mut engine = trigger_booted(trigger_game(&dir));
    engine
        .set_recording(std::fs::File::create(&path).unwrap())
        .unwrap();
    let mut live = BTreeMap::new();
    for _ in 0..360 {
        if engine.frame().as_u64() == 300 {
            inject(&mut engine, None, trigger(1.0));
        }
        engine.advance_live();
        live.insert(engine.frame().as_u64(), engine.world_hash().unwrap());
    }
    assert_eq!(stance_of(&engine), CROUCHING, "the live pull fired");
    engine.stop_recording().unwrap();

    let bytes = std::fs::read(&path).unwrap();
    let seek = ReplayReader::new(&bytes)
        .unwrap()
        .seek(FrameIndex::new(350))
        .unwrap();
    let (keyframe, snapshot) = seek.keyframe.expect("a keyframe");
    assert_eq!(keyframe.as_u64(), 300);
    let mut recon = trigger_booted(trigger_game(&dir));
    restore(&mut recon, snapshot);
    for record in seek.deltas {
        let left = 350 - recon.frame().as_u64();
        if left == 0 {
            break;
        }
        match record {
            ReplayRecord::Input { frame, event } => {
                inject(&mut recon, Some(frame.as_u64()), event);
            }
            ReplayRecord::Command { mut command, .. } => {
                // A free run is recorded as one multi-tick step.
                if let Command::SimStep(step) = &mut command {
                    step.ticks = step.ticks.min(left);
                }
                recon.execute(command).unwrap();
            }
            _ => {}
        }
    }
    assert_eq!(recon.frame().as_u64(), 350);
    assert_eq!(stance_of(&recon), CROUCHING, "the sought pull fired");
    assert_eq!(recon.world_hash().unwrap(), live[&350]);
}

#[test]
fn a_trigger_pulled_the_tick_after_a_restore_presses_once() {
    let dir = fresh_dir("trigger-restore");
    let mut engine = trigger_booted(trigger_game(&dir));
    for _ in 0..4 {
        engine.advance_live();
    }
    let snapshot = snapshot_of(&mut engine);
    restore(&mut engine, snapshot);
    inject(&mut engine, None, trigger(1.0));
    engine.advance_live();
    assert_eq!(stance_of(&engine), CROUCHING);
    let actions = engine.world().resource::<Actions>().unwrap();
    assert!(actions.pressed(CROUCH));
    engine.advance_live();
    let actions = engine.world().resource::<Actions>().unwrap();
    assert!(!actions.pressed(CROUCH) && actions.held(CROUCH));
}

/// A run save taken with the trigger held, resumed by a second engine.
fn resumed_with_a_held_trigger(name: &str) -> Scratched<Engine> {
    let dir = fresh_dir(name);
    let game = || {
        trigger_game(&dir)
            .profile::<Save>()
            .persist_profile()
            .run_save()
    };
    let mut a = trigger_booted(game());
    a.advance_live();
    inject(&mut a, None, trigger(1.0));
    a.advance_live();
    // Stance back to standing, so a press after the resume is visible.
    let hero = a.world().entities().next().unwrap();
    a.world_mut()
        .get_mut::<Stance>(hero)
        .unwrap()
        .unwrap()
        .value = STAND;
    a.world_mut().resource_mut::<RunSave>().unwrap().suspend();
    a.advance_live();

    let mut b = trigger_booted(game());
    b.advance_live();
    b.world_mut().resource_mut::<RunSave>().unwrap().resume();
    b.advance_live();
    assert!(matches!(
        b.world().resource::<RunSave>().unwrap().last_resume(),
        Some(ResumeOutcome::Resumed { .. })
    ));
    assert_eq!(stance_of(&b), STAND);
    dir.holding(b)
}

fn assert_needs_a_fresh_pull(engine: &mut Engine) {
    for _ in 0..3 {
        engine.advance_live();
        assert_eq!(stance_of(engine), STAND, "a held trigger is not a press");
    }
    inject(engine, None, trigger(0.0));
    engine.advance_live();
    inject(engine, None, trigger(1.0));
    engine.advance_live();
    assert_eq!(stance_of(engine), CROUCHING);
}

#[test]
fn a_resumed_held_trigger_needs_a_fresh_pull() {
    let mut engine = resumed_with_a_held_trigger("trigger-resume");
    assert_needs_a_fresh_pull(&mut engine);
}

#[test]
fn a_restore_right_after_a_resume_still_needs_a_fresh_pull() {
    let mut engine = resumed_with_a_held_trigger("trigger-resume-restore");
    let snapshot = snapshot_of(&mut engine);
    restore(&mut engine, snapshot);
    assert_needs_a_fresh_pull(&mut engine);
}

#[test]
fn a_frame_zero_snapshot_with_a_held_key_does_not_press() {
    let mut holder = booted("frame-zero-holder");
    inject(&mut holder, None, key("key_down", "Z"));
    holder.advance_live();
    holder.advance_live();
    let held = snapshot_of(&mut holder)["input"].clone();

    let mut engine = booted("frame-zero");
    let mut snapshot = snapshot_of(&mut engine);
    snapshot["input"] = held;
    restore(&mut engine, snapshot);
    for _ in 0..HOLD_TICKS + 10 {
        engine.advance_live();
        assert_eq!(stance_of(&engine), STAND);
    }
}

// --- A snapshot of a layer that has not resolved -------------------------------------------------

fn run_save_game(dir: &std::path::Path) -> EngineBuilder {
    trigger_game(dir)
        .profile::<Save>()
        .persist_profile()
        .run_save()
}

/// A run resumed into an engine that was sent `before`, with no tick since the resume.
fn resumed_after(name: &str, before: &[Value]) -> Scratched<Engine> {
    let dir = fresh_dir(name);
    let mut a = trigger_booted(run_save_game(&dir));
    a.advance_live();
    a.world_mut().resource_mut::<RunSave>().unwrap().suspend();
    a.advance_live();

    let mut b = trigger_booted(run_save_game(&dir));
    for event in before {
        inject(&mut b, None, event.clone());
    }
    b.advance_live();
    b.world_mut().resource_mut::<RunSave>().unwrap().resume();
    b.advance_live();
    assert!(matches!(
        b.world().resource::<RunSave>().unwrap().last_resume(),
        Some(ResumeOutcome::Resumed { .. })
    ));
    dir.holding(b)
}

fn restored_from(engine: &mut Engine, name: &str) -> Scratched<Engine> {
    let snapshot = snapshot_of(engine);
    let dir = fresh_dir(name);
    let mut other = trigger_booted(run_save_game(&dir));
    restore(&mut other, snapshot);
    dir.holding(other)
}

fn reads(engine: &Engine) -> [(bool, bool, u32); 2] {
    let actions = engine.world().resource::<Actions>().unwrap();
    [CROUCH, PRONE].map(|name| {
        (
            actions.pressed(name),
            actions.held(name),
            actions.held_ticks(name),
        )
    })
}

/// Sends `event` to both before tick `at` and holds them equal for 30 ticks; returns the stance.
fn same_run(mut a: Scratched<Engine>, mut b: Scratched<Engine>, at: usize, event: Value) -> u32 {
    for tick in 0..30 {
        if tick == at {
            inject(&mut a, None, event.clone());
            inject(&mut b, None, event.clone());
        }
        a.advance_live();
        b.advance_live();
        assert_eq!(reads(&b), reads(&a), "tick {tick}");
        assert_eq!(
            b.world_hash().unwrap(),
            a.world_hash().unwrap(),
            "tick {tick}"
        );
    }
    stance_of(&a)
}

#[test]
fn a_restore_right_after_a_resume_latches_the_next_pull_as_the_run_does() {
    let mut run = resumed_after("unresolved-resume", &[]);
    let restored = restored_from(&mut run, "unresolved-resume-restored");
    assert_eq!(same_run(run, restored, 0, trigger(1.0)), STAND);
}

/// Guard: a load starts at frame 0, which restores fresh.
#[test]
fn a_restore_right_after_a_load_latches_the_next_pull_as_the_run_does() {
    let dir = fresh_dir("unresolved-load");
    let mut run = trigger_booted(run_save_game(&dir));
    run.advance_live();
    run.load_inline_scene(SCENE).unwrap();
    let restored = restored_from(&mut run, "unresolved-load-restored");
    assert_eq!(same_run(dir.holding(run), restored, 0, trigger(1.0)), STAND);
}

/// Guard: what is up on the first tick presses when it goes down after it, or with an edge on it.
#[test]
fn a_restore_right_after_a_resume_keeps_later_presses() {
    let mut run = resumed_after("unresolved-second", &[]);
    let restored = restored_from(&mut run, "unresolved-second-restored");
    assert_eq!(same_run(run, restored, 1, trigger(1.0)), CROUCHING);

    let mut run = resumed_after("unresolved-key", &[]);
    let restored = restored_from(&mut run, "unresolved-key-restored");
    assert_eq!(
        same_run(run, restored, 0, key("key_down", "Z")),
        PRONE_STANCE
    );
}

/// Guard: a key already down stays latched.
#[test]
fn a_restore_right_after_a_resume_keeps_a_held_key_latched() {
    let mut run = resumed_after("unresolved-held", &[key("key_down", "Z")]);
    let restored = restored_from(&mut run, "unresolved-held-restored");
    assert_eq!(same_run(run, restored, 1, trigger(0.0)), STAND);
}

/// Guard: an idle layer that resolved, or that a restore told so, writes no `actions` key.
#[test]
fn a_resolved_idle_layer_writes_no_actions() {
    let dir = fresh_dir("resolved-idle");
    let mut engine = trigger_booted(run_save_game(&dir));
    for _ in 0..4 {
        engine.advance_live();
    }
    assert!(snapshot_of(&mut engine).get("actions").is_none());
    let mut restored = restored_from(&mut engine, "resolved-idle-restored");
    assert!(snapshot_of(&mut restored).get("actions").is_none());
}
