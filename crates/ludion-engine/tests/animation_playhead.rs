//! `Animation.clock` resolved in extract: on a `Playhead` the drawn frame or pose follows its
//! position alone, and off `game` a clip is visual-only. Every case extracts through the engine's
//! scene extraction; none needs a GPU.
//!
//! The writers that refuse a clip off `game` are proven beside their fixtures (`anim_graph`,
//! `paired_run`, `sequences`).

use std::path::Path;

use ludion_core::codes::code;
use ludion_core::diagnostics::DiagnosticCode;
use ludion_core::ids::EntityId;
use ludion_core::math::glam::{Mat4, Quat, Vec3};
use ludion_core::time::{GameClock, SimTime, TickRate};
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{
    Animation, BlendClock, Diagnostics, Engine, EngineBuilder, PlaybackClock, Playhead, RootMotion,
    Transform, animation_events, posed_joint_world, root_motion_delta, sim_posed_joint_probe,
};
use ludion_protocol::Command;
use ludion_protocol::command::SimStepParams;
use ludion_renderer::RenderScene;

use crate::{assembly_blends, blend_spaces, prefab_animation, root_motion, sprite_flipbook};

const CROSSFADE: &str = "        clip: run
        from: walk
        fade: 1.0
        fade_started: 120
";

const BLEND: &str = "        clip: locomotion
        params:
          - 3.0
          - 0.0
";

/// A layer half way up its ramp at tick 150, over a blend.
const RAMPING_LAYER: &str = "          - name: upper
            clip: walk
            mask: arm_only
            weight: 1.0
            changed: 120
            fade: 1.0
";

const PREFAB: &str = "\
format: 1
seed: 1
entities:
  - name: opening
    prefab: hinge/model.prefab.yaml
    overrides:
      base:
        Animation:
          clip: open
          started: 120
";

/// `scene` with every entity a presentation entity.
fn presentation(scene: &str) -> String {
    let mut out = String::new();
    for line in scene.lines() {
        out.push_str(line);
        out.push('\n');
        if line.starts_with("  - name: ") {
            out.push_str("    presentation: true\n");
        }
    }
    out
}

fn advance(world: &mut World, rate: f64) {
    let ids: Vec<EntityId> = world.presentation_entities().collect();
    for id in ids {
        if let Ok(Some(playhead)) = world.get_mut::<Playhead>(id) {
            playhead.advance(rate, 1.0);
        }
    }
}

/// `builder` with a presentation system advancing every `Playhead` by `rate` per tick, loaded with
/// `scene`.
fn load(builder: EngineBuilder, scene: &str, rate: f64) -> Engine {
    let mut engine = builder
        .presentation_system(
            "advance_playheads",
            move |world: &mut World, _: &SystemCtx| advance(world, rate),
        )
        .build()
        .expect("the game builds");
    engine.load_inline_scene(scene).expect("the scene loads");
    engine
}

/// [`load`] with no game systems, every entity of `scene` presentation.
fn show(root: &Path, scene: &str, rate: f64) -> Engine {
    load(
        Engine::builder().project_root(root),
        &presentation(scene),
        rate,
    )
}

fn step(engine: &mut Engine, ticks: u64) {
    if ticks > 0 {
        engine
            .execute(Command::SimStep(SimStepParams { ticks, hash: false }))
            .expect("the sim steps");
    }
}

fn animated(world: &World) -> Vec<EntityId> {
    world
        .entities()
        .chain(world.presentation_entities())
        .filter(|&id| world.has::<Animation>(id))
        .collect()
}

fn set_clock(engine: &mut Engine, id: EntityId, clock: PlaybackClock) {
    let world = engine.world_mut();
    world.get_mut::<Animation>(id).unwrap().unwrap().clock = clock;
}

fn set_clocks(engine: &mut Engine, clock: PlaybackClock) {
    for id in animated(engine.world()) {
        set_clock(engine, id, clock);
    }
}

fn spawn_playhead(engine: &mut Engine, at: f64) -> EntityId {
    let world = engine.world_mut();
    let id = world.spawn_presentation();
    world.insert(id, Playhead { at }).unwrap();
    id
}

fn set_at(engine: &mut Engine, playhead: EntityId, at: f64) {
    let world = engine.world_mut();
    world.get_mut::<Playhead>(playhead).unwrap().unwrap().at = at;
}

/// A playhead at `at` driving every clip of `engine`.
fn drive(engine: &mut Engine, at: f64) -> EntityId {
    let playhead = spawn_playhead(engine, at);
    set_clocks(engine, PlaybackClock::Playhead(playhead));
    playhead
}

fn extract(engine: &mut Engine) -> RenderScene {
    engine.extract_present_scene().expect("extracts").0
}

/// Every drawn number a clip can move, as bits: mesh matrices, bone palettes and sprite quads.
fn bits(engine: &mut Engine) -> Vec<u32> {
    let scene = extract(engine);
    let meshes = scene
        .meshes
        .iter()
        .flat_map(|mesh| mesh.model.to_cols_array());
    let palette = scene.bone_palette.iter().flat_map(Mat4::to_cols_array);
    let sprites = scene.sprites.iter().flat_map(|sprite| {
        sprite
            .uv
            .into_iter()
            .chain(sprite.right.to_array())
            .chain(sprite.up.to_array())
    });
    let out: Vec<u32> = meshes
        .chain(palette)
        .chain(sprites)
        .map(f32::to_bits)
        .collect();
    assert!(!out.is_empty(), "the scene draws something");
    out
}

/// The pose at `150.25` is the same reached forward, by a jump and by a rewind, and differs from the
/// pose at `other`.
fn follows_the_position_alone(root: &Path, scene: &str, other: f64) {
    let drawn = |rate: f64, start: f64, ticks: u64| {
        let mut engine = show(root, scene, rate);
        let playhead = drive(&mut engine, start);
        step(&mut engine, ticks);
        if start != other {
            let at = engine
                .world()
                .get::<Playhead>(playhead)
                .unwrap()
                .unwrap()
                .at;
            assert_eq!(at, 150.25);
        }
        bits(&mut engine)
    };
    let forward = drawn(0.25, 0.0, 601);
    assert_eq!(forward, drawn(0.0, 150.25, 1), "a jump");
    assert_eq!(forward, drawn(-1.0, 300.25, 150), "a rewind");
    assert_ne!(forward, drawn(0.0, other, 1), "another position");
}

#[test]
fn a_flipbook_follows_the_position_alone() {
    let root = sprite_flipbook::fixture_project("playhead-position");
    follows_the_position_alone(&root, sprite_flipbook::SCENE, 100.0);
}

#[test]
fn an_assembly_crossfade_follows_the_position_alone() {
    let root = assembly_blends::project(
        "playhead-fade",
        &assembly_blends::assembly(assembly_blends::BLENDS),
        true,
    );
    follows_the_position_alone(&root, &assembly_blends::scene(CROSSFADE), 100.0);
}

#[test]
fn a_ramping_layer_over_a_blend_follows_the_position_alone() {
    let root = assembly_blends::project(
        "playhead-layer",
        &assembly_blends::assembly(assembly_blends::BLENDS),
        true,
    );
    let scene = assembly_blends::scene_with(BLEND, RAMPING_LAYER);
    follows_the_position_alone(&root, &scene, 100.0);
}

#[test]
fn a_skinned_crossfade_follows_the_position_alone() {
    let root = blend_spaces::fixture_project("playhead-fade", blend_spaces::CHARACTER);
    follows_the_position_alone(&root, &blend_spaces::scene(CROSSFADE), 100.0);
}

#[test]
fn a_skinned_blend_follows_the_position_alone() {
    let root = blend_spaces::fixture_project("playhead-blend", blend_spaces::CHARACTER);
    follows_the_position_alone(&root, &blend_spaces::scene(BLEND), 100.0);
}

#[test]
fn a_prefab_clip_follows_the_position_alone() {
    let root = prefab_animation::fixture_project("playhead-position");
    follows_the_position_alone(&root, PREFAB, 135.0);
}

#[test]
fn on_whole_ticks_a_playhead_draws_what_the_game_clock_draws() {
    let assembly = assembly_blends::project(
        "playhead-ticks",
        &assembly_blends::assembly(assembly_blends::BLENDS),
        true,
    );
    let skin = blend_spaces::fixture_project("playhead-ticks", blend_spaces::CHARACTER);
    let flipbook = sprite_flipbook::fixture_project("playhead-ticks");
    let (assembly, skin, flipbook): (&Path, &Path, &Path) = (&assembly, &skin, &flipbook);
    let cases = [
        (assembly, assembly_blends::scene(CROSSFADE)),
        (assembly, assembly_blends::scene("        clip: walk\n")),
        (skin, blend_spaces::scene(CROSSFADE)),
        (flipbook, sprite_flipbook::SCENE.to_string()),
    ];
    for (root, scene) in &cases {
        for tick in [0, 1, 37, 130, 150] {
            let mut on_game = show(root, scene, 0.0);
            step(&mut on_game, tick);
            let mut on_playhead = show(root, scene, 0.0);
            drive(&mut on_playhead, tick as f64);
            step(&mut on_playhead, tick);
            assert_eq!(bits(&mut on_game), bits(&mut on_playhead), "tick {tick}");
        }
    }
}

#[test]
fn a_position_before_zero_shows_the_first_frame_and_a_huge_one_draws() {
    let assembly = assembly_blends::project(
        "playhead-before",
        &assembly_blends::assembly(assembly_blends::BLENDS),
        true,
    );
    let flipbook = sprite_flipbook::fixture_project("playhead-before");
    for (root, scene) in [
        (&assembly, assembly_blends::scene("        clip: walk\n")),
        (&flipbook, sprite_flipbook::SCENE.to_string()),
    ] {
        let mut engine = show(root, &scene, 0.0);
        let playhead = drive(&mut engine, 0.0);
        let first = bits(&mut engine);
        set_at(&mut engine, playhead, -40.25);
        assert_eq!(bits(&mut engine), first);
        for at in [1e300, -1e300] {
            set_at(&mut engine, playhead, at);
            bits(&mut engine);
        }
    }
}

#[test]
fn hold_steps_on_multiples_of_the_position_in_both_directions() {
    let root = assembly_blends::project(
        "playhead-hold",
        &assembly_blends::assembly(assembly_blends::BLENDS),
        true,
    );
    let scene = assembly_blends::scene("        clip: walk\n        hold: 5\n");
    let mut engine = show(&root, &scene, 0.0);
    let playhead = drive(&mut engine, 0.0);
    let mut at = |position: f64| {
        set_at(&mut engine, playhead, position);
        bits(&mut engine)
    };
    let held = at(20.0);
    assert_ne!(at(25.0), held);
    assert_eq!(at(24.9), held);
    assert_eq!(at(22.0), held);
    assert_ne!(at(19.9), held);
    assert_eq!(at(22.5), held);
}

fn hold(world: &mut World, _: &SystemCtx) {
    world.resource_mut::<GameClock>().unwrap().hold();
}

#[test]
fn a_real_clip_keeps_moving_through_a_hold_that_freezes_a_game_one() {
    let root = sprite_flipbook::fixture_project("playhead-hold-clock");
    let moved = |clock: PlaybackClock| {
        let builder = Engine::builder()
            .project_root(root.path())
            .system("hold", hold);
        let mut engine = load(builder, &presentation(sprite_flipbook::SCENE), 0.0);
        set_clocks(&mut engine, clock);
        step(&mut engine, 30);
        let before = bits(&mut engine);
        step(&mut engine, 30);
        before != bits(&mut engine)
    };
    assert!(moved(PlaybackClock::Real));
    assert!(!moved(PlaybackClock::Game));
}

fn reported(engine: &Engine, code: DiagnosticCode) -> usize {
    engine
        .world()
        .resource::<Diagnostics>()
        .map_or(0, |seen| seen.reported(code).count())
}

/// Dead, bare and NaN playheads each draw what an entity with no clip draws, and report once.
fn unresolved_draws_rest(root: &Path, scene: &str) {
    let mut unposed = show(root, scene, 0.0);
    for id in animated(unposed.world()) {
        unposed.world_mut().remove::<Animation>(id).unwrap();
    }
    let rest = bits(&mut unposed);

    let mut engine = show(root, scene, 0.0);
    step(&mut engine, 20);
    let dead = spawn_playhead(&mut engine, 150.0);
    engine.world_mut().despawn(dead).unwrap();
    let bare = engine.world_mut().spawn_presentation();
    let nan = spawn_playhead(&mut engine, f64::NAN);
    let clips = animated(engine.world());
    for clock in [dead, bare, nan] {
        for &id in &clips {
            set_clock(&mut engine, id, PlaybackClock::Playhead(clock));
        }
        assert_eq!(bits(&mut engine), rest);
    }
    let once = reported(&engine, code::PLAYHEAD_UNRESOLVED);
    assert_eq!(once, clips.len());
    bits(&mut engine);
    assert_eq!(reported(&engine, code::PLAYHEAD_UNRESOLVED), once);
}

#[test]
fn an_unresolved_playhead_draws_the_rest_pose_or_authored_frame() {
    let flipbook = sprite_flipbook::fixture_project("playhead-unresolved");
    unresolved_draws_rest(&flipbook, sprite_flipbook::SCENE);
    let assembly = assembly_blends::project(
        "playhead-unresolved",
        &assembly_blends::assembly(assembly_blends::BLENDS),
        true,
    );
    unresolved_draws_rest(&assembly, &assembly_blends::scene("        clip: walk\n"));
    let skin = blend_spaces::fixture_project("playhead-unresolved", blend_spaces::CHARACTER);
    unresolved_draws_rest(&skin, &blend_spaces::scene("        clip: run\n"));
    let prefab = prefab_animation::fixture_project("playhead-unresolved");
    unresolved_draws_rest(&prefab, PREFAB);
}

/// A blue cube riding `joint` of the first entity.
fn socketed(scene: &str, joint: &str) -> String {
    format!(
        "{scene}  - name: held
    components:
      Mesh:
        shape: cube
        color:
          - 0.0
          - 0.0
          - 1.0
          - 1.0
      Transform:
        translation:
          - 0.0
          - 0.0
          - 0.0
      Parent:
        index: 0
        generation: 0
      ParentJoint:
        joint: {joint}
"
    )
}

#[test]
fn posed_joint_world_is_where_the_socket_child_draws_on_a_playhead() {
    let skin = blend_spaces::fixture_project("playhead-socket", blend_spaces::CHARACTER);
    let assembly = assembly_blends::project(
        "playhead-socket",
        &assembly_blends::assembly(assembly_blends::BLENDS),
        true,
    );
    for (root, scene, joint) in [
        (
            &skin,
            blend_spaces::scene("        clip: run\n"),
            "lower_arm_r",
        ),
        (
            &assembly,
            assembly_blends::scene("        clip: walk\n"),
            "arm",
        ),
    ] {
        let mut engine = show(root, &socketed(&scene, joint), 0.0);
        let body = animated(engine.world())[0];
        if !engine.world().has::<Transform>(body) {
            let world = engine.world_mut();
            world.insert(body, Transform::default()).unwrap();
        }
        let playhead = drive(&mut engine, 0.0);
        let mut drawn = Vec::new();
        for at in [0.0, 13.5] {
            set_at(&mut engine, playhead, at);
            let child = extract(&mut engine)
                .meshes
                .iter()
                .find(|mesh| mesh.color == [0.0, 0.0, 1.0, 1.0])
                .expect("the socket child draws")
                .model;
            let now = SimTime::from_ticks(engine.frame().as_u64(), TickRate::DEFAULT);
            let posed = posed_joint_world(engine.world(), body, joint, now)
                .unwrap()
                .expect("the joint poses")
                .trs;
            let expected = Mat4::from_scale_rotation_translation(
                Vec3::from(posed.scale),
                Quat::from_array(posed.rotation),
                Vec3::from(posed.translation),
            );
            assert!(
                child.abs_diff_eq(expected, 1e-5),
                "{joint} at {at}: {child} against {expected}"
            );
            drawn.push(child);
        }
        assert_ne!(drawn[0], drawn[1], "{joint} moved");
    }
}

fn events(engine: &Engine) -> usize {
    engine
        .world()
        .resource::<ludion_engine::AnimationEvents>()
        .map_or(0, |events| events.iter().count())
}

fn blend_clocked(engine: &Engine) -> bool {
    let world = engine.world();
    world
        .entities()
        .any(|id| world.component::<BlendClock>(id).is_some())
}

#[test]
fn a_sim_clip_off_the_game_clock_fires_nothing_and_warns_once() {
    let root = assembly_blends::project(
        "playhead-sim",
        &assembly_blends::assembly(assembly_blends::BLENDS),
        true,
    );
    let scene = assembly_blends::scene("        clip: locomotion\n        clock: real\n");
    let mut engine = assembly_blends::game(&root, None).build().unwrap();
    engine.load_inline_scene(&scene).unwrap();
    for _ in 0..120 {
        step(&mut engine, 1);
        assert_eq!(events(&engine), 0);
    }
    assert!(!blend_clocked(&engine));
    assert_eq!(reported(&engine, code::ANIMATION_CLOCK_VISUAL_ONLY), 1);
}

#[test]
fn leaving_the_game_clock_removes_the_blend_clock() {
    let root = assembly_blends::project(
        "playhead-leaves",
        &assembly_blends::assembly(assembly_blends::BLENDS),
        true,
    );
    let mut engine = assembly_blends::game(&root, None).build().unwrap();
    engine
        .load_inline_scene(&assembly_blends::scene(BLEND))
        .unwrap();
    step(&mut engine, 30);
    assert!(blend_clocked(&engine));
    set_clocks(&mut engine, PlaybackClock::Real);
    step(&mut engine, 1);
    assert!(!blend_clocked(&engine));
}

#[derive(Default)]
struct Deltas(Vec<Option<RootMotion>>);

fn read_root_motion(world: &mut World, ctx: &SystemCtx) {
    let ids: Vec<EntityId> = world
        .query_ids::<(&Animation,)>()
        .map(|(id, _)| id)
        .collect();
    for id in ids {
        let delta = root_motion_delta(&*world, id, ctx);
        if world.resource::<Deltas>().is_none() {
            world.insert_resource(Deltas::default());
        }
        world.resource_mut::<Deltas>().unwrap().0.push(delta);
    }
}

/// Whether `entity` on `clock` read any root motion, and how often `L2312` was reported.
fn run_root_motion(project: &Path, entity: &str, clock: &str) -> (bool, usize) {
    let scene = root_motion::scene(&format!("{entity}        clock: {clock}\n"));
    let mut engine = Engine::builder()
        .project_root(project)
        .system("animation_events", animation_events)
        .query::<(&Animation, &ludion_engine::Mesh)>()
        .query::<(&Animation, &ludion_engine::PrefabInstance)>()
        .query::<(&BlendClock,)>()
        .system("read", read_root_motion)
        .query::<(&Animation,)>()
        .query::<(&ludion_engine::Mesh, &Transform)>()
        .build()
        .unwrap();
    engine.load_inline_scene(&scene).unwrap();
    step(&mut engine, 10);
    let moved = engine
        .world()
        .resource::<Deltas>()
        .unwrap()
        .0
        .iter()
        .any(Option::is_some);
    (moved, reported(&engine, code::ANIMATION_CLOCK_VISUAL_ONLY))
}

#[test]
fn a_sim_clip_off_the_game_clock_has_no_root_motion() {
    let project = root_motion::project("playhead-root", true);
    let entity = root_motion::runner("lunger", "lunge", "");
    assert_eq!(run_root_motion(&project, &entity, "game"), (true, 0));
    assert_eq!(
        run_root_motion(&project, &entity, "real"),
        (false, 1),
        "a `$root` track alone warns"
    );
}

#[test]
fn a_blend_of_root_clips_off_the_game_clock_warns() {
    let project = root_motion::project("playhead-root-blend", true);
    // Looping points, no events anywhere: only the points' `$root` tracks are there to lose.
    let assembly = project.join("models/body.assembly.yaml");
    let mut text = std::fs::read_to_string(&assembly).unwrap();
    text.push_str(
        "  glide:
    points:
      - clip: idle
        at: 0.0
      - clip: loopwalk
        at: 2.0
",
    );
    std::fs::write(&assembly, text).unwrap();
    let entity = root_motion::runner("glider", "glide", "")
        + "        params:\n          - 2.0\n          - 0.0\n";
    assert_eq!(run_root_motion(&project, &entity, "game"), (true, 0));
    assert_eq!(run_root_motion(&project, &entity, "real"), (false, 1));
}

#[test]
fn a_sim_read_of_a_skin_off_the_game_clock_is_the_rest_pose() {
    let root = blend_spaces::fixture_project("playhead-probe", blend_spaces::CHARACTER);
    let probe = |animation: &str| {
        let mut engine = Engine::with_project_root(root.path());
        engine
            .load_inline_scene(&blend_spaces::scene(animation))
            .unwrap();
        step(&mut engine, 1);
        // The library the probe reads is filled by extraction.
        extract(&mut engine);
        let skin = animated(engine.world())[0];
        let at = SimTime::from_ticks(20, TickRate::DEFAULT);
        sim_posed_joint_probe(engine.world(), skin, "lower_arm_r", at, at).expect("the joint")
    };
    let rest = probe("        clip: \"\"\n");
    assert_ne!(probe("        clip: run\n"), rest);
    assert_eq!(probe("        clip: run\n        clock: real\n"), rest);
}

#[test]
fn a_plain_one_shot_off_the_game_clock_does_not_warn() {
    let root = prefab_animation::fixture_project("playhead-one-shot");
    let mut engine = assembly_blends::game(&root, None).build().unwrap();
    engine
        .load_inline_scene(&PREFAB.replace("started: 120", "clock: real"))
        .unwrap();
    step(&mut engine, 90);
    assert_eq!(reported(&engine, code::ANIMATION_CLOCK_VISUAL_ONLY), 0);
}

#[test]
fn a_presentation_clip_with_events_neither_fires_nor_warns() {
    let root = assembly_blends::project(
        "playhead-ghost",
        &assembly_blends::assembly(assembly_blends::BLENDS),
        true,
    );
    let scene = presentation(&assembly_blends::scene("        clip: walk\n"));
    let mut engine = load(assembly_blends::game(&root, None), &scene, 1.0);
    drive(&mut engine, 0.0);
    for _ in 0..90 {
        step(&mut engine, 1);
        assert_eq!(events(&engine), 0);
    }
    assert_eq!(reported(&engine, code::ANIMATION_CLOCK_VISUAL_ONLY), 0);
}

#[test]
fn a_clip_on_a_moving_playhead_does_not_move_the_sim_hash() {
    let root = assembly_blends::project(
        "playhead-hash",
        &assembly_blends::assembly(assembly_blends::BLENDS),
        true,
    );
    let scene = presentation(&assembly_blends::scene(BLEND));
    let mut with = load(assembly_blends::game(&root, None), &scene, 0.5);
    let mut without = load(
        assembly_blends::game(&root, None),
        "format: 1\nseed: 1\nentities: []\n",
        0.5,
    );
    drive(&mut with, 0.0);
    step(&mut with, 8);
    step(&mut without, 8);
    bits(&mut with);
    assert_eq!(with.world_hash().unwrap(), without.world_hash().unwrap());
}

#[test]
fn a_sim_clip_naming_a_presentation_playhead_fails_the_load_with_l1036() {
    let errors = Engine::builder()
        .build()
        .unwrap()
        .load_inline_scene(
            "format: 1
seed: 1
entities:
  - name: clock
    presentation: true
    components:
      Playhead: {}
  - name: runner
    components:
      Animation:
        clock:
          playhead:
            index: 0
            generation: 0
",
        )
        .expect_err("the load is refused");
    assert!(
        errors.iter().any(|d| d.code == code::SCENE_PRESENTATION_REF
            && d.path.as_deref() == Some("/entities/1/components/Animation/clock/playhead/index")),
        "{errors:?}"
    );
}
