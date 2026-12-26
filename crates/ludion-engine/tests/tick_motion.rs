//! `RenderScene::motion` for an authored `PostProcess.motion_blur`: what the last tick moved, from
//! render-only state that follows ticks and never renders. No GPU.
//!
//! The bench is ignored by default; run it in release:
//!
//! ```text
//! cargo test -p ludion-engine --release --test it -- tick_motion_bench --ignored --nocapture
//! ```

use std::time::{Duration, Instant};

use ludion_testkit::ScratchDir;

use ludion_camera::RigMode;
use ludion_core::ids::EntityId;
use ludion_core::math::glam::Vec3;
use ludion_core::time::GameClock;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::sequences;
use ludion_engine::{
    Camera, CameraRig, Engine, Mesh, Name, NoInterpolate, PostProcess, ProjectileConfig,
    ProjectileLook, ProjectileVisual, ProjectileVisuals, SceneSwitch, Transform, Visibility,
    projectiles_step, snap_rig, spawn_projectile, teleport_character,
};
use ludion_projectiles::ProjectileDesc;
use ludion_protocol::command::{ComponentSetParams, EngineRestoreParams, SimStepParams};
use ludion_protocol::{Command, ResponseBody};
use ludion_renderer::{MotionData, RenderScene};

type System = fn(&mut World, &SystemCtx);

/// Entity 0 the camera, 1 the look, 2 `mover`, 3 its child, 4 `still`, 5 `runner`, 6 `ghost`
/// (hidden).
const SCENE: &str = "format: 1
seed: 3
entities:
  - name: camera
    components:
      Transform:
        translation:
          - 0.0
          - 2.0
          - 10.0
      Camera: {}
  - name: look
    components:
      PostProcess:
        motion_blur:
          shutter: 0.5
  - name: mover
    components:
      Transform: {}
      Mesh:
        shape: cube
  - name: child
    components:
      Parent:
        index: 2
        generation: 0
      Transform:
        translation:
          - 0.0
          - 2.0
          - 0.0
      Mesh:
        shape: cube
  - name: still
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - -5.0
      Mesh:
        shape: cube
  - name: runner
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - -10.0
      Mesh:
        shape: cube
  - name: ghost
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - -15.0
      Visibility:
        visible: false
      Mesh:
        shape: cube
";

/// Appended to [`SCENE`]: a character (entity 7) on a floor.
const HERO: &str = "  - name: hero
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 5.0
      CharacterMotor:
        radius: 0.28
        height: 0.9
        slope_limit_deg: 45.0
        step_height: 0.25
      Mesh:
        shape: cube
  - name: floor
    components:
      Transform:
        translation:
          - 0.0
          - -0.5
          - 0.0
      Collider:
        shape:
          box:
            half_extents:
              - 60.0
              - 0.5
              - 60.0
        body: static
physics:
  space: free
";

fn named(world: &World, wanted: &str) -> EntityId {
    world
        .entities()
        .find(|&id| {
            world
                .get::<Name>(id)
                .ok()
                .flatten()
                .is_some_and(|name| name.0 == wanted)
        })
        .unwrap_or_else(|| panic!("the scene has a `{wanted}`"))
}

fn nudge(world: &mut World, wanted: &str, dx: f32) {
    let id = named(world, wanted);
    world.get_mut::<Transform>(id).unwrap().unwrap().translation[0] += dx;
}

fn engine_of(scene: &str, systems: &[System]) -> Engine {
    let mut builder = Engine::builder();
    for (at, &system) in systems.iter().enumerate() {
        builder = builder.system(["a", "b", "c"][at], system);
    }
    let mut engine = builder.build().expect("the game builds");
    engine.load_inline_scene(scene).expect("the scene loads");
    engine
}

fn extract(engine: &mut Engine) -> RenderScene {
    engine
        .extract_present_scene()
        .expect("the scene extracts")
        .0
}

fn tick(engine: &mut Engine) -> RenderScene {
    engine.advance_live();
    extract(engine)
}

fn motion(scene: &RenderScene) -> &MotionData {
    scene.motion.as_ref().expect("the scene authors blur")
}

/// Each moving mesh's current world position and its step back.
fn steps(scene: &RenderScene) -> Vec<(Vec3, Vec3)> {
    motion(scene)
        .meshes
        .iter()
        .map(|m| {
            let mesh = scene.meshes.get(m.mesh as usize).expect("a mesh index");
            (mesh.model.w_axis.truncate() + scene.origin, m.shift)
        })
        .collect()
}

/// The step of the moving mesh in the row `(y, z)`, `None` if it is not listed.
fn step_at(scene: &RenderScene, y: f32, z: f32) -> Option<Vec3> {
    steps(scene)
        .into_iter()
        .find(|(at, _)| (at.y - y).abs() < 0.2 && (at.z - z).abs() < 0.2)
        .map(|(_, shift)| shift)
}

fn assert_shift(got: Option<Vec3>, x: f32) {
    let got = got.expect("the mesh moved");
    assert!(got.abs_diff_eq(Vec3::new(x, 0.0, 0.0), 1e-4), "{got}");
}

fn assert_cut(scene: &RenderScene) {
    let motion = motion(scene);
    assert!(motion.camera.is_none(), "{:?}", motion.camera);
    assert!(motion.meshes.is_empty(), "{:?}", motion.meshes);
}

fn slide(world: &mut World, _ctx: &SystemCtx) {
    nudge(world, "mover", 1.0);
}

fn slide_both(world: &mut World, _ctx: &SystemCtx) {
    nudge(world, "mover", 1.0);
    nudge(world, "runner", 2.0);
}

fn pan(world: &mut World, _ctx: &SystemCtx) {
    nudge(world, "camera", 0.5);
}

#[test]
fn a_moving_mesh_and_its_child_are_listed_and_a_still_one_is_not() {
    let mut engine = engine_of(SCENE, &[slide]);
    let scene = tick(&mut engine);
    let data = motion(&scene);
    assert_eq!(data.shutter, 0.5);
    assert!(data.camera.is_some());
    assert_shift(step_at(&scene, 0.0, 0.0), -1.0);
    assert_shift(step_at(&scene, 2.0, 0.0), -1.0);
    assert_eq!(data.meshes.len(), 2);
    assert!(
        data.meshes
            .windows(2)
            .all(|pair| pair[0].mesh < pair[1].mesh)
    );
}

#[test]
fn a_spawned_mesh_has_no_motion() {
    fn spawn(world: &mut World, ctx: &SystemCtx) {
        if ctx.frame.as_u64() == 1 {
            let late = world.spawn();
            let at = Transform {
                translation: [0.0, 0.0, -20.0],
                ..Transform::default()
            };
            world.insert(late, at).unwrap();
            let mesh: Mesh =
                serde_json::from_value(serde_json::json!({ "shape": "cube" })).unwrap();
            world.insert(late, mesh).unwrap();
        }
    }
    let mut engine = engine_of(SCENE, &[slide, spawn]);
    tick(&mut engine);
    let scene = tick(&mut engine);
    assert_eq!(scene.meshes.len(), 5);
    assert_eq!(step_at(&scene, 0.0, -20.0), None);
    assert_shift(step_at(&scene, 0.0, 0.0), -1.0);
}

#[test]
fn a_marked_entity_has_no_motion_nor_does_its_child() {
    fn mark(world: &mut World, ctx: &SystemCtx) {
        if ctx.frame.as_u64() == 1 {
            let id = named(world, "mover");
            world.insert(id, NoInterpolate).unwrap();
        }
    }
    let mut engine = engine_of(SCENE, &[slide_both, mark]);
    tick(&mut engine);
    let scene = tick(&mut engine);
    assert_eq!(motion(&scene).meshes.len(), 1);
    assert_shift(step_at(&scene, 0.0, -10.0), -2.0);
    assert_eq!(motion(&tick(&mut engine)).meshes.len(), 3);
}

#[test]
fn a_teleported_character_has_no_motion() {
    fn teleport(world: &mut World, ctx: &SystemCtx) {
        if ctx.frame.as_u64() == 2 {
            let hero = named(world, "hero");
            teleport_character(world, hero, [8.0, 0.0, 5.0], 0.0).unwrap();
        }
    }
    let mut engine = engine_of(&format!("{SCENE}{HERO}"), &[teleport]);
    tick(&mut engine);
    tick(&mut engine);
    let scene = tick(&mut engine);
    assert!(
        scene
            .meshes
            .iter()
            .any(|m| (m.model.w_axis.x - 8.0).abs() < 0.1)
    );
    assert_eq!(step_at(&scene, 0.0, 5.0), None);
}

#[test]
fn a_shown_mesh_has_no_motion() {
    fn show(world: &mut World, ctx: &SystemCtx) {
        nudge(world, "ghost", 1.0);
        if ctx.frame.as_u64() == 1 {
            let id = named(world, "ghost");
            world.insert(id, Visibility::default()).unwrap();
        }
    }
    let mut engine = engine_of(SCENE, &[show]);
    tick(&mut engine);
    let shown = tick(&mut engine);
    assert!(motion(&shown).meshes.is_empty());
    assert_shift(step_at(&tick(&mut engine), 0.0, -15.0), -1.0);
}

#[test]
fn a_held_tick_has_no_motion_even_for_what_ignores_the_clock() {
    fn hold(world: &mut World, ctx: &SystemCtx) {
        if ctx.frame.as_u64() == 1 {
            world.resource_mut::<GameClock>().unwrap().hold();
        }
    }
    let mut engine = engine_of(SCENE, &[slide, pan, hold]);
    tick(&mut engine);
    assert!(motion(&tick(&mut engine)).camera.is_some());
    assert_cut(&tick(&mut engine));
    let after = tick(&mut engine);
    assert!(motion(&after).camera.is_some());
    assert_shift(step_at(&after, 0.0, 0.0), -1.0);
}

#[test]
fn a_half_speed_clock_halves_the_shift() {
    fn half(world: &mut World, _ctx: &SystemCtx) {
        world.resource_mut::<GameClock>().unwrap().scale(0.5);
    }
    fn walk(world: &mut World, ctx: &SystemCtx) {
        nudge(world, "mover", ctx.game_dt * 60.0);
    }
    let mut engine = engine_of(SCENE, &[walk, half]);
    assert_shift(step_at(&tick(&mut engine), 0.0, 0.0), -1.0);
    let slow = tick(&mut engine);
    assert_eq!(motion(&slow).shutter, 0.5);
    assert_shift(step_at(&slow, 0.0, 0.0), -0.5);
}

#[test]
fn a_change_of_camera_entity_is_a_cut() {
    fn hand_over(world: &mut World, ctx: &SystemCtx) {
        if ctx.frame.as_u64() == 1 {
            let from = named(world, "camera");
            let to = named(world, "look");
            let camera = world.get::<Camera>(from).unwrap().unwrap().clone();
            world.remove::<Camera>(from).unwrap();
            world.insert(to, camera).unwrap();
        }
    }
    let mut engine = engine_of(SCENE, &[slide, hand_over]);
    tick(&mut engine);
    assert_cut(&tick(&mut engine));
    assert!(motion(&tick(&mut engine)).camera.is_some());
}

#[test]
fn a_snapped_rig_is_a_cut() {
    const PATH: &str = "format: 1
kind: path
name: p
interpolation: linear
closed: false
points:
  - - 0.0
    - 0.0
    - 0.0
  - - 40.0
    - 0.0
    - 0.0
";
    const RIG: &str = "format: 1
seed: 3
entities:
  - name: camera
    components:
      Transform: {}
      Camera: {}
      CameraRig:
        target:
          index: 1
          generation: 0
        rig:
          mode:
            track:
              path: track.path.yaml
  - name: hero
    components:
      Transform: {}
      PathFollower:
        path: track.path.yaml
        speed: 6.0
        mode: once
  - name: look
    components:
      PostProcess:
        motion_blur:
          shutter: 0.5
";
    fn snap(world: &mut World, ctx: &SystemCtx) {
        if ctx.frame.as_u64() == 10 {
            let camera = named(world, "camera");
            snap_rig(world.get_mut::<CameraRig>(camera).unwrap().unwrap());
        }
    }
    let dir = ScratchDir::new("tick-motion-rig");
    std::fs::write(dir.join("track.path.yaml"), PATH).unwrap();
    let mut engine = Engine::builder()
        .project_root(&*dir)
        .system("snap", snap)
        .build()
        .expect("the game builds");
    engine.load_inline_scene(RIG).expect("the scene loads");
    for _ in 0..10 {
        engine.advance_live();
    }
    let before = extract(&mut engine);
    assert!(motion(&before).camera.is_some());
    assert!(motion(&tick(&mut engine)).camera.is_none());
    assert!(motion(&tick(&mut engine)).camera.is_some());
}

#[test]
fn the_first_frame_of_a_load_or_a_switch_has_no_motion() {
    fn switch(world: &mut World, ctx: &SystemCtx) {
        if ctx.frame.as_u64() == 1
            && let Some(switch) = world.resource_mut::<SceneSwitch>()
        {
            switch.request("next.yaml", "camera", Vec::new());
        }
    }
    let dir = ScratchDir::new("tick-motion-switch");
    std::fs::write(dir.join("next.yaml"), SCENE).unwrap();
    let mut engine = Engine::builder()
        .project_root(&*dir)
        .system("slide", slide)
        .system("switch", switch)
        .build()
        .expect("the game builds");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    assert_cut(&extract(&mut engine));
    assert!(motion(&tick(&mut engine)).camera.is_some());
    // The second tick asks for the switch, performed at its boundary.
    assert_cut(&tick(&mut engine));
    assert!(motion(&tick(&mut engine)).camera.is_some());
}

fn step(engine: &mut Engine, ticks: u64) {
    engine
        .execute(Command::SimStep(SimStepParams { ticks, hash: false }))
        .expect("the sim steps");
}

#[test]
fn a_restore_has_no_motion_and_the_next_tick_blurs_as_the_live_run_did() {
    let mut live = engine_of(SCENE, &[slide, pan]);
    step(&mut live, 3);
    let ResponseBody::Snapshot { snapshot } = live.execute(Command::EngineSnapshot).unwrap().body
    else {
        panic!("expected a snapshot");
    };
    step(&mut live, 1);
    let want = extract(&mut live);

    let mut resumed = engine_of(SCENE, &[slide, pan]);
    step(&mut resumed, 1);
    resumed
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .expect("restores");
    assert_cut(&extract(&mut resumed));
    step(&mut resumed, 1);
    assert_eq!(extract(&mut resumed).motion, want.motion);
}

#[test]
fn a_paused_edit_stops_only_the_edited_entity() {
    let mut engine = engine_of(SCENE, &[slide_both]);
    let live = tick(&mut engine);
    step(&mut engine, 1);
    let paused = extract(&mut engine);
    assert_eq!(
        paused,
        extract(&mut engine),
        "a paused frame is the live one"
    );
    assert_eq!(motion(&paused).meshes.len(), motion(&live).meshes.len());

    let entity = named(engine.world(), "mover");
    engine
        .execute(Command::ComponentSet(ComponentSetParams {
            entity,
            component: "Transform".to_string(),
            value: serde_json::json!({ "translation": [30.0, 0.0, 0.0] }),
        }))
        .expect("the edit applies");
    let edited = extract(&mut engine);
    assert_eq!(motion(&edited).meshes.len(), 1);
    assert_shift(step_at(&edited, 0.0, -10.0), -2.0);
}

#[test]
fn the_picture_does_not_depend_on_which_ticks_were_rendered() {
    let mut every = engine_of(SCENE, &[slide, pan]);
    let mut last = engine_of(SCENE, &[slide, pan]);
    let mut thrice = engine_of(SCENE, &[slide, pan]);
    let mut seen = RenderScene::empty((1, 1));
    for _ in 0..4 {
        seen = tick(&mut every);
        last.advance_live();
        thrice.advance_live();
    }
    extract(&mut thrice);
    extract(&mut thrice);
    assert_eq!(seen, extract(&mut last));
    assert_eq!(seen, extract(&mut thrice));
}

#[test]
fn an_origin_move_between_two_ticks_leaves_the_steps_alone() {
    fn run(dx: f32) -> Vec<RenderScene> {
        fn glide(world: &mut World, _ctx: &SystemCtx) {
            nudge(world, "camera", 10.0);
            nudge(world, "mover", 10.0);
        }
        let mut engine = engine_of(SCENE, &[glide]);
        // The engine keeps its origin between frames: start both runs at zero.
        extract(&mut engine);
        for name in ["camera", "mover", "still", "runner", "ghost"] {
            nudge(engine.world_mut(), name, dx);
        }
        (0..4).map(|_| tick(&mut engine)).collect()
    }
    let (near, far) = (run(0.0), run(745.0));
    assert!(far[0].origin == Vec3::ZERO && far[3].origin != Vec3::ZERO);
    for (near, far) in near.iter().zip(&far) {
        let (a, b) = (motion(near), motion(far));
        let (ac, bc) = (a.camera.expect("moving"), b.camera.expect("moving"));
        assert!(ac.shift.abs_diff_eq(bc.shift, 1e-3), "{ac:?} {bc:?}");
        assert!(ac.turn.abs_diff_eq(bc.turn, 1e-3), "{ac:?} {bc:?}");
        assert_eq!(a.meshes.len(), b.meshes.len());
        for (m, n) in a.meshes.iter().zip(&b.meshes) {
            assert!(m.shift.abs_diff_eq(n.shift, 1e-3), "{m:?} {n:?}");
            assert!(m.turn.abs_diff_eq(n.turn, 1e-3), "{m:?} {n:?}");
            assert!(m.pivot.abs_diff_eq(n.pivot, 1e-3), "{m:?} {n:?}");
        }
    }
}

#[test]
fn off_is_none_and_the_scene_is_the_one_without_the_field() {
    let off = SCENE.replace("shutter: 0.5", "shutter: 0.0");
    let absent = SCENE.replace(
        "PostProcess:\n        motion_blur:\n          shutter: 0.5",
        "PostProcess: {}",
    );
    let mut a = engine_of(&off, &[slide]);
    let mut b = engine_of(&absent, &[slide]);
    let (a, b) = (tick(&mut a), tick(&mut b));
    assert!(a.motion.is_none());
    assert_eq!(a, b);
}

#[test]
fn blur_switched_on_by_a_system_starts_at_the_next_tick() {
    fn switch_on(world: &mut World, ctx: &SystemCtx) {
        if ctx.frame.as_u64() == 1 {
            let look = named(world, "look");
            world
                .get_mut::<PostProcess>(look)
                .unwrap()
                .unwrap()
                .motion_blur
                .shutter = 0.5;
        }
    }
    let off = SCENE.replace("shutter: 0.5", "shutter: 0.0");
    let mut engine = engine_of(&off, &[slide, switch_on]);
    assert!(tick(&mut engine).motion.is_none());
    assert_cut(&tick(&mut engine));
    assert_shift(step_at(&tick(&mut engine), 0.0, 0.0), -1.0);
}

/// A follow rig (entity 0) behind a hero (entity 1) that walks, the look (2) and a `prop` (3).
fn rigged(zones: &str) -> String {
    format!(
        "format: 1
seed: 3
physics:
  space: free
entities:
  - name: camera
    components:
      Transform: {{}}
      Camera: {{}}
      CameraRig:
        target:
          index: 1
          generation: 0
        rig:
          mode:
            follow:
              distance: 8.0
  - name: hero
    components:
      Transform: {{}}
  - name: look
    components:
      PostProcess:
        motion_blur:
          shutter: 0.5
  - name: prop
    components:
      Transform: {{}}
      Mesh:
        shape: cube
{zones}"
    )
}

fn walk(world: &mut World, _ctx: &SystemCtx) {
    nudge(world, "hero", 0.2);
}

fn rewrite_rig(world: &mut World, distance: f32, seconds: f32) {
    let camera = named(world, "camera");
    let rig = world.get_mut::<CameraRig>(camera).unwrap().unwrap();
    match &mut rig.rig.mode {
        RigMode::Follow(follow) => follow.distance = distance,
        other => panic!("expected a follow rig, got {other:?}"),
    }
    rig.rig.blend_in.seconds = seconds;
}

/// Whether each of `ticks` ticks cut the camera.
fn cuts(engine: &mut Engine, ticks: usize) -> Vec<bool> {
    (0..ticks)
        .map(|_| motion(&tick(engine)).camera.is_none())
        .collect()
}

#[test]
fn a_rig_written_with_no_blend_is_a_cut_and_one_with_a_blend_is_not() {
    fn write<const BLENDED: bool>(world: &mut World, ctx: &SystemCtx) {
        if ctx.frame.as_u64() == 3 {
            rewrite_rig(world, 20.0, if BLENDED { 0.5 } else { 0.0 });
        }
    }
    let mut engine = engine_of(&rigged(""), &[walk, write::<false>]);
    cuts(&mut engine, 3);
    assert_eq!(cuts(&mut engine, 2), [true, false]);
    let mut engine = engine_of(&rigged(""), &[walk, write::<true>]);
    cuts(&mut engine, 3);
    assert_eq!(cuts(&mut engine, 2), [false, false]);
}

#[test]
fn a_rig_rewritten_every_tick_cuts_once_and_again_only_when_told_to() {
    /// Rewrites from tick 2, jumping far at tick 5; `HOW` 1 snaps the rig there, 2 marks the camera.
    fn run<const HOW: u8>(world: &mut World, ctx: &SystemCtx) {
        let frame = ctx.frame.as_u64();
        if frame < 2 {
            return;
        }
        let far = if frame >= 5 { 30.0 } else { 0.0 };
        rewrite_rig(world, 8.0 + far + frame as f32 * 0.01, 0.0);
        if frame == 5 && HOW != 0 {
            let camera = named(world, "camera");
            if HOW == 1 {
                snap_rig(world.get_mut::<CameraRig>(camera).unwrap().unwrap());
            } else {
                world.insert(camera, NoInterpolate).unwrap();
            }
        }
    }
    let systems: [(System, bool); 3] = [(run::<0>, false), (run::<1>, true), (run::<2>, true)];
    for (system, told) in systems {
        let mut engine = engine_of(&rigged(""), &[walk, system]);
        cuts(&mut engine, 2);
        assert_eq!(cuts(&mut engine, 5), [true, false, false, told, false]);
    }
}

#[test]
fn a_zone_entered_with_no_blend_is_a_cut() {
    const ZONE: &str = "  - name: zone
    components:
      Transform:
        translation:
          - 6.0
          - 0.0
          - 0.0
      Collider:
        shape:
          box:
            half_extents:
              - 5.0
              - 5.0
              - 5.0
        body: static
        sensor: true
      CameraZone:
        rig:
          mode:
            follow:
              distance: 20.0
          blend_in:
            seconds: 0.0
";
    let mut engine = engine_of(&rigged(ZONE), &[walk]);
    let cut = cuts(&mut engine, 12);
    // The first tick is the load; the hero crosses into the zone a few ticks later.
    assert_eq!(cut[1..].iter().filter(|&&c| c).count(), 1, "{cut:?}");
    let camera = named(engine.world(), "camera");
    let rig = engine.world().get::<CameraRig>(camera).unwrap().unwrap();
    assert!(rig.state.zone.is_some(), "the hero is in the zone");
}

/// Plays `tracks` as a sequence over `camera` and `prop` in the rigged scene.
fn sequenced(name: &str, tracks: &str) -> Engine {
    let doc = format!(
        "format: 1\nkind: sequence\nroles:\n  - cam\n  - prop\nlength_ticks: 40\ntracks:\n{tracks}"
    );
    let dir = ScratchDir::new(name);
    let mut engine = Engine::builder()
        .project_root(&*dir)
        .sequences()
        .doc_text("sequences/t.yaml", &doc)
        .system("walk", walk)
        .build()
        .expect("the game builds");
    engine
        .load_inline_scene(&rigged(""))
        .expect("the scene loads");
    let (cam, prop) = (
        named(engine.world(), "camera"),
        named(engine.world(), "prop"),
    );
    sequences::play(
        engine.world_mut(),
        "sequences/t.yaml",
        &[("cam", cam), ("prop", prop)],
    )
    .expect("it plays");
    engine
}

#[test]
fn a_sequence_rig_key_with_no_blend_is_a_cut() {
    const KEY: &str = "  camera:
    - at: 3
      role: cam
      rig:
        mode:
          follow:
            distance: 20.0
        blend_in:
          seconds: 0.0
";
    let mut engine = sequenced("tick-motion-rig-key", KEY);
    cuts(&mut engine, 2);
    let cut = cuts(&mut engine, 6);
    assert_eq!(cut.iter().filter(|&&c| c).count(), 1, "{cut:?}");
}

#[test]
fn a_sequence_transform_key_over_no_ticks_has_no_motion() {
    for (over, moves) in [(0, false), (10, true)] {
        let key = format!(
            "  transform:\n    - at: 3\n      role: prop\n      over: {over}\n      to:\n        \
             offset:\n          - 5.0\n          - 0.0\n          - 0.0\n"
        );
        let mut engine = sequenced("tick-motion-transform-key", &key);
        let listed = (0..8)
            .map(|_| tick(&mut engine))
            .find_map(|scene| {
                let at = scene.meshes[0].model.w_axis.x + scene.origin.x;
                (at > 0.0).then(|| !motion(&scene).meshes.is_empty())
            })
            .expect("the key applies");
        assert_eq!(listed, moves, "over: {over}");
    }
}

#[test]
fn blur_moves_nothing_simulated() {
    let transforms = |engine: &Engine| -> Vec<Transform> {
        let world = engine.world();
        world
            .entities()
            .filter_map(|id| world.get::<Transform>(id).ok().flatten().copied())
            .collect()
    };
    let off = SCENE.replace("shutter: 0.5", "shutter: 0.0");
    let mut on = engine_of(SCENE, &[slide, pan]);
    let mut without = engine_of(&off, &[slide, pan]);
    let mut unrendered = engine_of(SCENE, &[slide, pan]);
    for _ in 0..5 {
        tick(&mut on);
        tick(&mut without);
        unrendered.advance_live();
    }
    assert_eq!(transforms(&on), transforms(&without));
    assert_eq!(on.world_hash().unwrap(), unrendered.world_hash().unwrap());
    let snapshot = |engine: &mut Engine| match engine.execute(Command::EngineSnapshot).unwrap().body
    {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    assert_eq!(snapshot(&mut on), snapshot(&mut unrendered));
}

#[test]
fn a_mesh_shot_has_its_shift_but_none_on_its_spawn_tick() {
    fn fire(world: &mut World, ctx: &SystemCtx) {
        if ctx.frame.as_u64() == 1 {
            let desc = ProjectileDesc::new([0.0, 0.0, -30.0], [60.0, 0.0, 0.0]);
            spawn_projectile(world, desc).expect("the pool takes it");
        }
    }
    let visuals = ProjectileVisuals {
        fallback: ProjectileVisual {
            look: ProjectileLook::Cube,
            size: 0.2,
            ..ProjectileVisual::default()
        },
        ..ProjectileVisuals::default()
    };
    let mut engine = Engine::builder()
        .projectiles(ProjectileConfig {
            capacity: 4,
            ..ProjectileConfig::default()
        })
        .projectile_visuals(visuals)
        .system("projectiles_step", projectiles_step)
        .system("fire", fire)
        .build()
        .expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    tick(&mut engine);
    let spawned = tick(&mut engine);
    assert_eq!(spawned.meshes.len(), 5);
    assert!(motion(&spawned).meshes.is_empty());
    let flying = tick(&mut engine);
    let shot = motion(&flying).meshes.as_slice();
    assert_eq!(shot.len(), 1);
    assert_eq!(shot[0].mesh, 4);
    assert!(
        shot[0].shift.abs_diff_eq(Vec3::new(-1.0, 0.0, 0.0), 1e-4),
        "{}",
        shot[0].shift
    );
}

#[allow(clippy::disallowed_methods)]
fn now() -> Instant {
    Instant::now()
}

#[allow(clippy::disallowed_methods)]
fn lap(start: Instant) -> Duration {
    start.elapsed()
}

#[test]
#[ignore = "release-mode benchmark; run explicitly (see the module docs)"]
fn tick_motion_bench_of_10000_moving_meshes() {
    const MESHES: usize = 10_000;
    const WARMUP: usize = 10;
    const MEASURED: usize = 61;
    fn drift(world: &mut World, _ctx: &SystemCtx) {
        let ids: Vec<EntityId> = world.query_ids::<(&Mesh,)>().map(|(id, _)| id).collect();
        for id in ids {
            world.get_mut::<Transform>(id).unwrap().unwrap().translation[0] += 0.01;
        }
    }
    let mut scene = String::from(
        "format: 1\nseed: 1\nentities:\n  - components:\n      Transform:\n        \
         translation:\n          - 0.0\n          - 0.0\n          - 10.0\n      Camera: {}\n  \
         - components:\n      PostProcess:\n        motion_blur:\n          shutter: 0.5\n",
    );
    for i in 0..MESHES {
        scene.push_str(&format!(
            "  - components:\n      Transform:\n        translation:\n          - {}.0\n          \
             - {}.0\n          - -20.0\n      Mesh:\n        shape: cube\n",
            i % 100,
            i / 100
        ));
    }
    let median = |label: &str, scene: &str, systems: &[System]| {
        let mut engine = engine_of(scene, systems);
        let mut samples = Vec::with_capacity(MEASURED);
        for i in 0..WARMUP + MEASURED {
            let start = now();
            tick(&mut engine);
            let took = lap(start);
            if i >= WARMUP {
                samples.push(took);
            }
        }
        samples.sort_unstable();
        let ms = samples[MEASURED / 2].as_secs_f64() * 1_000.0;
        println!("tick + extract, {label}: {ms:.3} ms");
    };
    let off = scene.replace("shutter: 0.5", "shutter: 0.0");
    median("blur off, moving", &off, &[drift]);
    median("blur on, moving", &scene, &[drift]);
    median("blur off, still", &off, &[]);
    median("blur on, still", &scene, &[]);
    let fixed = |scene: &str| scene.replace("      Mesh:\n", "      Static: {}\n      Mesh:\n");
    median("blur off, still, `Static`", &fixed(&off), &[]);
    median("blur on, still, `Static`", &fixed(&scene), &[]);
}
