//! `ParticleEmitter.clock` resolved in extract: on a `Playhead` the drawn particles follow its
//! position alone, and nothing reaches the sim hash. Every case extracts through
//! `Engine::extract_present_scene`; none needs a GPU.

use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_core::time::GameClock;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{Diagnostics, Engine, ParticleEmitter, PlaybackClock, Playhead, Transform};
use ludion_protocol::Command;
use ludion_protocol::command::SimStepParams;
use ludion_renderer::ParticleInstance;

const SCENE: &str = "\
format: 1
seed: 3
entities:
  - name: cam
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 10.0
      Camera: {}
";

fn advance(world: &mut World, rate: f64) {
    let ids: Vec<EntityId> = world.presentation_entities().collect();
    for id in ids {
        if let Ok(Some(playhead)) = world.get_mut::<Playhead>(id) {
            playhead.advance(rate, 1.0);
        }
    }
}

/// An engine whose presentation system advances every `Playhead` by `rate` per tick.
fn engine(rate: f64) -> Engine {
    let mut engine = Engine::builder()
        .presentation_system(
            "advance_playheads",
            move |world: &mut World, _: &SystemCtx| advance(world, rate),
        )
        .build()
        .expect("the game builds");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

fn step(engine: &mut Engine, ticks: u64) {
    engine
        .execute(Command::SimStep(SimStepParams { ticks, hash: false }))
        .expect("the sim steps");
}

fn particles(engine: &mut Engine) -> Vec<ParticleInstance> {
    engine
        .extract_present_scene()
        .expect("extracts")
        .0
        .particles
}

/// Every drawn number that moves with the instant, as bits.
fn bits(particles: &[ParticleInstance]) -> Vec<u32> {
    particles
        .iter()
        .flat_map(|p| {
            p.center
                .to_array()
                .into_iter()
                .chain([p.size])
                .chain(p.color)
                .chain(p.uv)
        })
        .map(f32::to_bits)
        .collect()
}

fn spawn_emitter(world: &mut World, clock: PlaybackClock) -> EntityId {
    let id = world.spawn_presentation();
    world.insert(id, Transform::default()).unwrap();
    let emitter = ParticleEmitter {
        clock,
        ..ParticleEmitter::default()
    };
    world.insert(id, emitter).unwrap();
    id
}

fn spawn_playhead(world: &mut World, at: f64) -> EntityId {
    let id = world.spawn_presentation();
    world.insert(id, Playhead { at }).unwrap();
    id
}

#[test]
fn forward_a_jump_and_a_rewind_draw_the_same_particles() {
    let drawn = |rate: f64, start: f64, ticks: u64| {
        let mut engine = engine(rate);
        let world = engine.world_mut();
        let playhead = spawn_playhead(world, start);
        spawn_emitter(world, PlaybackClock::Playhead(playhead));
        step(&mut engine, ticks);
        if start != 90.0 {
            let at = engine
                .world()
                .get::<Playhead>(playhead)
                .unwrap()
                .unwrap()
                .at;
            assert_eq!(at, 150.25);
        }
        let particles = particles(&mut engine);
        assert!(!particles.is_empty());
        bits(&particles)
    };
    let forward = drawn(0.25, 0.0, 601);
    let jumped = drawn(0.0, 150.25, 1);
    let rewound = drawn(-1.0, 300.25, 150);
    assert_eq!(forward, jumped);
    assert_eq!(forward, rewound);
    assert_ne!(forward, drawn(0.0, 90.0, 1));
}

fn hold(world: &mut World, _: &SystemCtx) {
    world.resource_mut::<GameClock>().unwrap().hold();
}

#[test]
fn a_real_emitter_keeps_moving_through_a_hold_that_freezes_a_game_one() {
    let moved = |clock: PlaybackClock| {
        let mut engine = Engine::builder()
            .system("hold", hold)
            .build()
            .expect("the game builds");
        engine.load_inline_scene(SCENE).expect("the scene loads");
        spawn_emitter(engine.world_mut(), clock);
        step(&mut engine, 30);
        let before = bits(&particles(&mut engine));
        step(&mut engine, 30);
        let after = bits(&particles(&mut engine));
        assert!(!before.is_empty());
        before != after
    };
    assert!(moved(PlaybackClock::Real));
    assert!(!moved(PlaybackClock::Game));
}

#[test]
fn an_unresolved_playhead_draws_nothing_and_reports_once() {
    let mut engine = engine(0.0);
    let world = engine.world_mut();
    let dead = spawn_playhead(world, 150.0);
    world.despawn(dead).unwrap();
    let bare = world.spawn_presentation();
    let nan = spawn_playhead(world, f64::NAN);
    for clock in [dead, bare, nan] {
        spawn_emitter(world, PlaybackClock::Playhead(clock));
    }
    assert!(particles(&mut engine).is_empty());
    let reported = |engine: &Engine| {
        engine
            .world()
            .resource::<Diagnostics>()
            .map_or(0, |seen| seen.reported(code::PLAYHEAD_UNRESOLVED).count())
    };
    assert_eq!(reported(&engine), 3);
    particles(&mut engine);
    assert_eq!(reported(&engine), 3);

    spawn_emitter(engine.world_mut(), PlaybackClock::Game);
    assert!(!particles(&mut engine).is_empty());
}

#[test]
fn an_emitter_on_a_moving_playhead_does_not_move_the_sim_hash() {
    let mut with = engine(0.5);
    let mut without = engine(0.5);
    let world = with.world_mut();
    let playhead = spawn_playhead(world, 0.0);
    spawn_emitter(world, PlaybackClock::Playhead(playhead));
    step(&mut with, 8);
    step(&mut without, 8);
    assert!(!particles(&mut with).is_empty());
    assert_eq!(with.world_hash().unwrap(), without.world_hash().unwrap());
}

#[test]
fn a_sim_emitter_naming_a_presentation_playhead_fails_the_load_with_l1036() {
    let scene = format!(
        "{SCENE}  - name: clock
    presentation: true
    components:
      Playhead: {{}}
  - name: plume
    components:
      ParticleEmitter:
        clock:
          playhead:
            index: 1
            generation: 0
"
    );
    let errors = Engine::builder()
        .build()
        .unwrap()
        .load_inline_scene(&scene)
        .expect_err("the load is refused");
    assert!(
        errors.iter().any(|d| d.code == code::SCENE_PRESENTATION_REF
            && d.path.as_deref()
                == Some("/entities/2/components/ParticleEmitter/clock/playhead/index")),
        "{errors:?}"
    );
}
