//! The trail sampler over the real engine: one sample per tick at the frame boundary, sockets that
//! move or ride a clip-posed joint, hash neutrality, an empty trail after restore, a missing socket,
//! an engine without `Trail`, a cut restarting the ring, and thread-count invariance.

use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_core::math::Trs;
use ludion_core::time::{SimTime, TickRate};
use ludion_ecs::{SystemCtx, World};
use ludion_engine::diagnostics::Diagnostics;
use ludion_engine::trail::{TrailHistory, TrailSample};
use ludion_engine::{
    Engine, EngineBuilder, Name, NoInterpolate, Transform, sim_posed_joint_probe, trail,
};
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};
use ludion_renderer::TrailRibbon;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Moves its entity to `x = tick` every tick.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
struct Slide {}

fn slide(world: &mut World, ctx: &SystemCtx) {
    let tick = ctx.game_time.ticks();
    let ids: Vec<EntityId> = world.query_ids::<(&Slide,)>().map(|(id, _)| id).collect();
    for id in ids {
        world.component_mut::<Transform>(id).unwrap().translation[0] = tick as f32;
    }
}

fn game(register: bool) -> EngineBuilder {
    Engine::builder()
        .components(move |reg| {
            reg.register::<Slide>("Slide")?;
            if register {
                trail::register(reg)?;
            }
            Ok(())
        })
        .system("slide", slide)
        .query::<(&Slide,)>()
        .query::<(&mut Transform,)>()
}

/// A wielder at index 0, its tip socket (index 1, sliding) and base socket (index 2), and the trail
/// on the wielder.
const PLAIN: &str = "format: 1
entities:
  - name: wielder
    components:
      Transform: {}
      Trail:
        tip:
          index: 1
          generation: 0
        base:
          index: 2
          generation: 0
  - name: tip
    components:
      Transform:
        translation:
          - 0.0
          - 1.0
          - 0.0
      Slide: {}
  - name: base
    components:
      Transform: {}
";

fn boot(scene: &str) -> Engine {
    let mut engine = game(true).build().expect("boots");
    engine.load_inline_scene(scene).unwrap();
    engine
}

fn named(world: &World, name: &str) -> EntityId {
    world
        .entities()
        .find(|&id| {
            world
                .get::<Name>(id)
                .ok()
                .flatten()
                .is_some_and(|n| n.0 == name)
        })
        .unwrap_or_else(|| panic!("the scene has `{name}`"))
}

fn ring(engine: &Engine) -> Vec<TrailSample> {
    let wielder = named(engine.world(), "wielder");
    engine
        .world()
        .resource::<TrailHistory>()
        .and_then(|history| history.ring(wielder))
        .map(|ring| ring.samples().copied().collect())
        .unwrap_or_default()
}

fn run(engine: &mut Engine, ticks: usize) {
    for _ in 0..ticks {
        engine.advance_live();
    }
}

#[test]
fn one_sample_per_tick_follows_the_moving_socket() {
    let mut engine = boot(PLAIN);
    for tick in 1..=5u64 {
        engine.advance_live();
        let samples = ring(&engine);
        assert_eq!(samples.len(), tick as usize);
        let newest = samples.last().unwrap();
        assert_eq!(newest.at_q16, tick * 65536);
        assert_eq!(newest.tip, [(tick - 1) as f32, 1.0, 0.0]);
        assert_eq!(newest.base, [0.0; 3]);
    }
    // life 0.15 s = 9 ticks, kept a tick longer: the ring stops growing once the tail expires.
    run(&mut engine, 30);
    let samples = ring(&engine);
    assert!(samples.len() <= 12, "{}", samples.len());
}

/// The game tick on which [`cut_wielder`] and [`teleport_tip`] cut.
const CUT_TICK: u64 = 6;

/// Marks the wielder, the trail's own entity, `NoInterpolate` on [`CUT_TICK`].
fn cut_wielder(world: &mut World, ctx: &SystemCtx) {
    if ctx.game_time.ticks() == CUT_TICK {
        let id = named(world, "wielder");
        world.insert(id, NoInterpolate).unwrap();
    }
}

/// Teleports the tip socket to `x = 100` and marks it `NoInterpolate` on [`CUT_TICK`].
fn teleport_tip(world: &mut World, ctx: &SystemCtx) {
    if ctx.game_time.ticks() == CUT_TICK {
        let id = named(world, "tip");
        world.component_mut::<Transform>(id).unwrap().translation[0] = 100.0;
        world.insert(id, NoInterpolate).unwrap();
    }
}

/// Runs [`PLAIN`] through [`CUT_TICK`] with `cut` scheduled after the slide, and returns the ring.
fn ring_after_cut(cut: Option<fn(&mut World, &SystemCtx)>) -> Vec<TrailSample> {
    let mut builder = game(true);
    if let Some(cut) = cut {
        builder = builder.system("cut", cut).query::<(&mut Transform,)>();
    }
    let mut engine = builder.build().expect("boots");
    engine.load_inline_scene(PLAIN).unwrap();
    while engine.world().resource::<TrailHistory>().is_none()
        || ring(&engine)
            .last()
            .is_none_or(|s| s.at_q16 < (CUT_TICK + 1) * 65536)
    {
        engine.advance_live();
    }
    ring(&engine)
}

#[test]
fn a_cut_on_the_trail_or_a_socket_restarts_the_ring() {
    let uncut = ring_after_cut(None);
    assert!(uncut.len() > 1, "{uncut:?}");

    let host = ring_after_cut(Some(cut_wielder));
    assert_eq!(host.len(), 1, "{host:?}");
    assert_eq!(host[0], *uncut.last().unwrap());

    let socket = ring_after_cut(Some(teleport_tip));
    assert_eq!(socket.len(), 1, "{socket:?}");
    assert_eq!(socket[0].tip, [100.0, 1.0, 0.0]);
    assert_eq!(socket[0].at_q16, uncut.last().unwrap().at_q16);
}

#[test]
fn the_history_is_no_world_hash_term() {
    let mut engine = boot(PLAIN);
    run(&mut engine, 6);
    let with = engine.world_hash().unwrap();
    assert!(engine.world().resource::<TrailHistory>().is_some());
    engine.world_mut().remove_resource::<TrailHistory>();
    assert_eq!(engine.world_hash().unwrap(), with);
}

#[test]
fn a_restored_world_starts_with_an_empty_trail() {
    let mut engine = boot(PLAIN);
    run(&mut engine, 6);
    assert_eq!(ring(&engine).len(), 6);
    let snapshot = match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .expect("restores");
    assert!(ring(&engine).is_empty());
    engine.advance_live();
    assert_eq!(ring(&engine).len(), 1);
}

#[test]
fn a_dead_socket_warns_once_and_the_run_continues() {
    let mut engine = boot(PLAIN);
    run(&mut engine, 3);
    let base = named(engine.world(), "base");
    engine.world_mut().despawn(base).unwrap();
    run(&mut engine, 5);
    let reported: Vec<String> = engine
        .world()
        .resource::<Diagnostics>()
        .unwrap()
        .reported(code::TRAIL_SOCKET_MISSING)
        .map(str::to_string)
        .collect();
    assert_eq!(reported.len(), 1, "{reported:?}");
    assert!(reported[0].ends_with("/base"), "{reported:?}");
    assert_eq!(ring(&engine).len(), 3, "no sample without a base");
}

#[test]
fn an_engine_without_trail_registered_inserts_no_history() {
    let mut engine = game(false).build().expect("boots");
    engine
        .load_inline_scene("format: 1\nentities:\n  - components:\n      Transform: {}\n")
        .unwrap();
    run(&mut engine, 5);
    assert!(engine.world().resource::<TrailHistory>().is_none());
}

#[test]
fn rings_are_identical_at_1_and_8_threads() {
    let rings: Vec<Vec<TrailSample>> = [1, 8]
        .into_iter()
        .map(|n| {
            ludion_core::par::with_threads(n, || {
                let root = mannequin_project(&format!("threads-{n}"));
                let mut engine = mannequin_engine(&root);
                run(&mut engine, 8);
                let _ = std::fs::remove_dir_all(&root);
                ring(&engine)
            })
        })
        .collect();
    assert_eq!(rings[0], rings[1]);
    assert_eq!(rings[0].len(), 8);
}

// ---- A socket on a clip-posed joint ----

const JOINT: &str = "lower_arm_l";

fn gallery() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery")
}

/// A scratch copy of the gallery mannequin.
fn mannequin_project(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ludion-trail-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for sub in ["characters", "meshes", "clips"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
    }
    for file in [
        "characters/mannequin.assembly.yaml",
        "meshes/skin-mannequin.mesh.yaml",
        "clips/idle.anim.yaml",
        "clips/jump.anim.yaml",
        "clips/run.anim.yaml",
        "clips/spin.anim.yaml",
    ] {
        std::fs::copy(gallery().join(file), dir.join(file)).unwrap();
    }
    dir
}

/// The mannequin at the origin playing `spin`, with a tip socket 0.5 above `JOINT` and a base
/// socket on it, the trail on the mannequin.
fn mannequin_engine(root: &Path) -> Engine {
    let mut engine = game(true).project_root(root).build().expect("boots");
    engine
        .load_inline_scene(&format!(
            "format: 1
entities:
  - name: wielder
    components:
      Transform: {{}}
      Mesh:
        shape:
          assembly: characters/mannequin.assembly.yaml
      Animation:
        clip: spin
      Trail:
        tip:
          index: 1
          generation: 0
        base:
          index: 2
          generation: 0
  - name: tip
    components:
      Transform:
        translation:
          - 0.0
          - 0.5
          - 0.0
      Parent:
        index: 0
        generation: 0
      ParentJoint:
        joint: {JOINT}
  - name: base
    components:
      Transform: {{}}
      Parent:
        index: 0
        generation: 0
      ParentJoint:
        joint: {JOINT}
"
        ))
        .unwrap();
    engine
}

#[test]
fn a_socket_on_a_playing_clip_samples_the_melee_pose() {
    let root = mannequin_project("posed");
    let mut engine = mannequin_engine(&root);
    let wielder = named(engine.world(), "wielder");
    for tick in 1..=6u64 {
        engine.advance_live();
        let now = SimTime::from_ticks(tick, TickRate::DEFAULT);
        let joint = sim_posed_joint_probe(engine.world(), wielder, JOINT, now, now)
            .expect("the joint resolves");
        let local = Trs {
            translation: [0.0, 0.5, 0.0],
            ..Trs::IDENTITY
        };
        let tip = joint
            .to_affine()
            .mul_affine(&local.to_affine())
            .transform_point([0.0; 3]);
        let base = joint.to_affine().transform_point([0.0; 3]);
        let newest = *ring(&engine).last().unwrap();
        assert_eq!(newest.tip, tip, "tick {tick}");
        assert_eq!(newest.base, base, "tick {tick}");
    }
    let samples = ring(&engine);
    assert_ne!(samples[0].tip, samples[5].tip, "the clip moves the socket");
    let _ = std::fs::remove_dir_all(&root);
}

fn strips(engine: &mut Engine) -> Vec<ludion_renderer::TrailStrip> {
    engine.extract_present_scene().expect("extracts").0.trails
}

#[test]
fn extract_emits_one_strip_per_visible_trail() {
    let mut engine = boot(PLAIN);
    run(&mut engine, 5);
    let strips = strips(&mut engine);
    assert_eq!(strips.len(), 1);
    assert_eq!(ring(&engine).len(), 5);
    assert_eq!(strips[0].points.len(), 5);
    assert!(strips[0].additive, "additive by default");
    assert_eq!(strips[0].medium, 1.0, "medium 1 by default");
    assert_eq!(strips[0].points[0].tip, [4.0, 1.0, 0.0], "newest first");
    assert_eq!(strips[0].points[0].age, 0.0);
    assert_eq!(
        strips,
        self::strips(&mut engine),
        "re-extracting the tick is identical"
    );

    let alpha = PLAIN.replace(
        "          generation: 0\n  - name: tip",
        "          generation: 0\n        blend: alpha\n        medium: 0.5\n  - name: tip",
    );
    let mut engine = boot(&alpha);
    run(&mut engine, 5);
    let strips = self::strips(&mut engine);
    assert_eq!(strips.len(), 1);
    assert!(!strips[0].additive);
    assert_eq!(strips[0].medium, 0.5);
}

/// Under present interpolation the head follows the blade: half way between two ticks it sits
/// exactly between the two ticks' socket points, and at alpha 1 the newer tick draws unchanged.
#[test]
fn the_blended_head_sits_between_the_two_ticks() {
    let mut engine = boot(PLAIN);
    run(&mut engine, 5);
    let (prev_scene, prev_data) = engine.extract_present_scene().expect("extracts");
    run(&mut engine, 1);
    let (next_scene, next_data) = engine.extract_present_scene().expect("extracts");
    assert_eq!(prev_data.trails.len(), 1);
    let half = ludion_renderer::blend(&prev_scene, &prev_data, &next_scene, &next_data, 0.5);
    let (prev, next) = (&prev_scene.trails[0], &next_scene.trails[0]);
    let head = half.trails[0].points[0];
    let mid = |a: [f32; 3], b: [f32; 3]| [0, 1, 2].map(|i| (a[i] + b[i]) * 0.5);
    assert_eq!(head.tip, mid(prev.points[0].tip, next.points[0].tip));
    assert_eq!(head.base, mid(prev.points[0].base, next.points[0].base));
    assert_eq!(head.tip, [4.5, 1.0, 0.0]);
    let full = ludion_renderer::blend(&prev_scene, &prev_data, &next_scene, &next_data, 1.0);
    assert_eq!(full.trails, next_scene.trails);
}

#[test]
fn hidden_and_trail_free_scenes_extract_no_strip() {
    let hidden = PLAIN.replace(
        "      Transform: {}\n      Trail:",
        "      Transform: {}\n      Visibility:\n        visible: false\n      Trail:",
    );
    let mut engine = boot(&hidden);
    run(&mut engine, 5);
    assert!(!ring(&engine).is_empty(), "a hidden trail still samples");
    assert!(strips(&mut engine).is_empty());

    let free = "format: 1\nentities:\n  - name: wielder\n    components:\n      Transform: {}\n";
    let mut engine = boot(free);
    run(&mut engine, 5);
    assert!(strips(&mut engine).is_empty());
}

/// [`PLAIN`] plus a camera at index 3 looking down −Z at the band the sliding tip sweeps.
fn framed(blend: Option<&str>) -> String {
    let mut scene = PLAIN.to_string();
    if let Some(blend) = blend {
        scene = scene.replace(
            "          generation: 0\n  - name: tip",
            &format!("          generation: 0\n        blend: {blend}\n  - name: tip"),
        );
    }
    scene.push_str(
        "  - name: camera
    components:
      Transform:
        translation:
          - 3.5
          - 0.5
          - 8.0
      Camera:
        near: 0.1
        far: 100.0
",
    );
    scene
}

/// A 160×90 `render.screenshot`'s base64 PNG, or `None` on a machine with no GPU adapter.
fn screenshot(engine: &mut Engine) -> Option<String> {
    let command = Command::RenderScreenshot(ludion_protocol::command::RenderScreenshotParams {
        width: Some(160),
        height: Some(90),
        ..Default::default()
    });
    match ludion_engine::dispatch(engine, command) {
        Ok(dispatched) => match dispatched.body {
            ResponseBody::Screenshot { data, .. } => Some(data),
            other => panic!("expected a screenshot, got {other:?}"),
        },
        Err(diag) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&diag)) => None,
        Err(diag) => panic!("screenshot failed: {diag}"),
    }
}

#[test]
fn needs_gpu_the_same_tick_sequence_renders_identical_trail_bytes() {
    for blend in [None, Some("alpha")] {
        let scene = framed(blend);
        let shot_after = |ticks: usize| {
            let mut engine = boot(&scene);
            run(&mut engine, ticks);
            screenshot(&mut engine)
        };
        let Some(first) = shot_after(8) else {
            eprintln!("[trail] SKIPPED: no GPU adapter available");
            return;
        };
        let second = shot_after(8).expect("the adapter is still there");
        assert_eq!(first, second, "{blend:?}: same ticks, same bytes");
        let bare = shot_after(0).expect("the adapter is still there");
        assert_ne!(first, bare, "{blend:?}: the trail is drawn");
    }
}

// ---- A one-point trail ----

/// [`PLAIN`] with `width` in place of `base`; the base entity stays, unreferenced.
const ONE_POINT: &str = "format: 1
entities:
  - name: wielder
    components:
      Transform: {}
      Trail:
        tip:
          index: 1
          generation: 0
        width: 0.5
        end_color:
          - 1.0
          - 0.5
          - 0.0
          - 0.0
  - name: tip
    components:
      Transform:
        translation:
          - 0.0
          - 1.0
          - 0.0
      Slide: {}
  - name: base
    components:
      Transform: {}
";

#[test]
fn a_one_point_trail_samples_the_tip_as_its_base() {
    let mut engine = boot(ONE_POINT);
    for tick in 1..=5u64 {
        engine.advance_live();
        let samples = ring(&engine);
        assert_eq!(samples.len(), tick as usize);
        let newest = samples.last().unwrap();
        assert_eq!(newest.tip, [(tick - 1) as f32, 1.0, 0.0]);
        assert_eq!(newest.base, newest.tip);
    }
}

#[test]
fn a_cut_on_the_tip_restarts_a_one_point_ring() {
    let mut engine = game(true)
        .system("cut", teleport_tip)
        .query::<(&mut Transform,)>()
        .build()
        .expect("boots");
    engine.load_inline_scene(ONE_POINT).unwrap();
    let mut before = 0;
    loop {
        engine.advance_live();
        let samples = ring(&engine);
        if samples.last().is_some_and(|s| s.tip[0] == 100.0) {
            assert!(before > 1, "{before}");
            assert_eq!(samples.len(), 1, "{samples:?}");
            break;
        }
        before = samples.len();
        assert!(before <= CUT_TICK as usize + 1, "the cut never came");
    }
}

#[test]
fn a_one_point_history_is_no_world_hash_term() {
    let mut engine = boot(ONE_POINT);
    run(&mut engine, 6);
    let with = engine.world_hash().unwrap();
    assert!(engine.world().resource::<TrailHistory>().is_some());
    engine.world_mut().remove_resource::<TrailHistory>();
    assert_eq!(engine.world_hash().unwrap(), with);
}

#[test]
fn one_point_rings_are_identical_at_1_and_8_threads() {
    let rings: Vec<Vec<TrailSample>> = [1, 8]
        .into_iter()
        .map(|n| {
            ludion_core::par::with_threads(n, || {
                let mut engine = boot(ONE_POINT);
                run(&mut engine, 8);
                ring(&engine)
            })
        })
        .collect();
    assert_eq!(rings[0], rings[1]);
    assert_eq!(rings[0].len(), 8);
}

#[test]
fn a_rerun_gives_the_same_one_point_rings_and_strips() {
    let [first, second] = [(); 2].map(|()| {
        let mut engine = boot(ONE_POINT);
        run(&mut engine, 20);
        (ring(&engine), strips(&mut engine))
    });
    assert_eq!(first, second);
    assert!(!first.0.is_empty());
}

#[test]
fn extract_carries_the_ribbon_and_end_color() {
    let mut engine = boot(ONE_POINT);
    run(&mut engine, 5);
    let strip = &strips(&mut engine)[0];
    assert_eq!(
        strip.ribbon,
        Some(TrailRibbon {
            width: 0.5,
            end_width: 0.5
        })
    );
    assert_eq!(strip.end_color, Some([1.0, 0.5, 0.0, 0.0]));

    let mut engine = boot(PLAIN);
    run(&mut engine, 5);
    let strip = &strips(&mut engine)[0];
    assert_eq!((strip.ribbon, strip.end_color), (None, None));
}

/// [`ONE_POINT`] with a camera near the tip, every translation shifted `shift` along x.
fn far_scene(shift: f32) -> String {
    let at = |x: f32| format!("{x:.1}");
    let scene = ONE_POINT
        .replace(
            "      Transform: {}\n      Trail:",
            &format!(
                "      Transform:\n        translation:\n          - {}\n          - 0.0\n          - 0.0\n      Trail:",
                at(shift)
            ),
        )
        .replace(
            "          - 0.0\n          - 1.0\n          - 0.0\n      Slide",
            &format!(
                "          - {}\n          - 1.0\n          - 0.0\n      Slide",
                at(shift)
            ),
        );
    format!(
        "{scene}  - name: camera
    components:
      Transform:
        translation:
          - {}
          - 1.0
          - 8.0
      Camera:
        near: 0.1
        far: 100.0
",
        at(shift)
    )
}

/// Moves its entity to `x = shift + tick`, keeping [`slide`]'s path around any `shift`.
fn far_engine(shift: f32) -> Engine {
    let mut engine = game(true)
        .system("carry", move |world: &mut World, ctx: &SystemCtx| {
            let id = named(world, "tip");
            world.component_mut::<Transform>(id).unwrap().translation[0] =
                shift + ctx.game_time.ticks() as f32;
        })
        .query::<(&mut Transform,)>()
        .build()
        .expect("boots");
    engine.load_inline_scene(&far_scene(shift)).unwrap();
    engine
}

#[test]
fn a_one_point_strip_50_km_out_matches_its_near_twin() {
    let points = |shift: f32| {
        let mut engine = far_engine(shift);
        run(&mut engine, 5);
        strips(&mut engine)[0].points.clone()
    };
    let near = points(0.0);
    for shift in [50_000.0, -50_000.0] {
        let far = points(shift);
        assert_eq!(far.len(), near.len());
        // Both strips are relative to their own origin, so compare them from the head.
        for (f, n) in far.iter().zip(&near) {
            for i in 0..3 {
                let (df, dn) = (f.tip[i] - far[0].tip[i], n.tip[i] - near[0].tip[i]);
                assert!((df - dn).abs() < 4e-3, "{shift}: {df} vs {dn}");
                assert!(f.tip[i].abs() < 1024.0, "{shift}: {:?}", f.tip);
            }
        }
    }
}

#[test]
fn a_trail_with_both_base_and_width_refuses_the_scene() {
    let scene = PLAIN.replace(
        "          generation: 0\n  - name: tip",
        "          generation: 0\n        width: 0.5\n  - name: tip",
    );
    let mut engine = game(true).build().expect("boots");
    let errors = engine.load_inline_scene(&scene).unwrap_err();
    assert!(
        errors.iter().any(|d| d.code == code::TRAIL_INVALID
            && d.path
                .as_deref()
                .is_some_and(|p| p.ends_with("/Trail/width"))),
        "{errors:?}"
    );
}

#[test]
fn an_out_of_range_medium_refuses_the_scene() {
    let scene = PLAIN.replace(
        "          generation: 0\n  - name: tip",
        "          generation: 0\n        medium: 1.5\n  - name: tip",
    );
    let mut engine = game(true).build().expect("boots");
    let errors = engine.load_inline_scene(&scene).unwrap_err();
    assert!(
        errors.iter().any(|d| d.code.as_str() == "L1014"
            && d.path
                .as_deref()
                .is_some_and(|p| p.ends_with("/Trail/medium"))),
        "{errors:?}"
    );
}
