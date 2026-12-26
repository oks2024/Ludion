//! `ParticleEmitter.space: world` over the real engine: a released particle keeps its place and
//! look, releases are spaced along the path, and holds, slowed clocks, cuts, parents, bursts,
//! restore and the hash behave. Particles with no speed and a long life keep an exact centre, so
//! centres are compared bit for bit. No case needs a GPU.

use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_core::math::{cos, sin};
use ludion_core::time::{FrameIndex, GameClock};
use ludion_ecs::{Parent, SystemCtx, World};
use ludion_engine::components::Visibility;
use ludion_engine::emitter_history::EmitterHistory;
use ludion_engine::{
    Diagnostics, Engine, Name, NoInterpolate, ParticleEmitter, ParticleSpace, PathFollower,
    PlaybackClock, Playhead, QualityParams, QualitySetting, Transform,
};
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};
use ludion_renderer::ParticleInstance;
use ludion_testkit::ScratchDir;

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
  - name: e
    components:
      Transform: {}
";

/// What the sim system does on the ticks to come.
#[derive(Clone, Copy, Default)]
struct Script {
    hold: bool,
    scale: Option<f32>,
    /// `x = drive · gameplay ticks`, on `e`.
    drive: Option<f32>,
    /// Once: cut `e` to this `x`.
    jump: Option<f32>,
    /// Once: stamp `e`'s `started` with the current frame.
    stamp: bool,
    /// Once: spawn an emitter whose `started` is this many gameplay frames old.
    spawn: Option<u64>,
    /// Move `e`'s follower `phase` on by this much a tick.
    crank: Option<f32>,
}

fn script(world: &mut World, ctx: &SystemCtx) {
    let Some(script) = world.resource::<Script>().copied() else {
        return;
    };
    if let Some(next) = world.resource_mut::<Script>() {
        next.jump = None;
        next.stamp = false;
        next.spawn = None;
    }
    if let Some(clock) = world.resource_mut::<GameClock>() {
        if script.hold {
            clock.hold();
        }
        if let Some(scale) = script.scale {
            clock.scale(scale);
        }
    }
    if let Some(age) = script.spawn {
        let id = world.spawn();
        world.insert(id, Name("late".to_owned())).unwrap();
        world.insert(id, Transform::default()).unwrap();
        let emitter = ParticleEmitter {
            rate: 0.0,
            burst: 5,
            started: FrameIndex::new(ctx.game_frame.as_u64() - age),
            ..still()
        };
        world.insert(id, emitter).unwrap();
    }
    if let Some(step) = script.crank {
        let id = named(world, "e");
        world.component_mut::<PathFollower>(id).unwrap().phase += step;
    }
    // Only a script that asks for something looks `e` up: a case may despawn it.
    if script.drive.is_none() && script.jump.is_none() && !script.stamp {
        return;
    }
    let id = named(world, "e");
    if let Some(drive) = script.drive {
        let ticks = ctx.game_instant.as_q16() as f32 / 65536.0;
        world.component_mut::<Transform>(id).unwrap().translation[0] = drive * ticks;
    }
    if let Some(x) = script.jump {
        world.component_mut::<Transform>(id).unwrap().translation[0] = x;
        world.insert(id, NoInterpolate).unwrap();
    }
    if script.stamp {
        world.component_mut::<ParticleEmitter>(id).unwrap().started = ctx.game_frame;
    }
}

/// A world emitter releasing one still particle a tick, each the same for its whole life.
fn still() -> ParticleEmitter {
    ParticleEmitter {
        space: ParticleSpace::World,
        rate: 60.0,
        life: [10.0, 10.0],
        speed: [0.0, 0.0],
        start_size: 1.0,
        end_size: 1.0,
        end_color: [1.0; 4],
        ..ParticleEmitter::default()
    }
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

fn boot(emitter: ParticleEmitter) -> (Engine, EntityId) {
    let mut engine = Engine::builder()
        .system("script", script)
        .query::<(&mut Transform,)>()
        .query::<(&mut ParticleEmitter,)>()
        .build()
        .expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    let id = named(engine.world(), "e");
    engine.world_mut().insert(id, emitter).unwrap();
    engine.world_mut().insert_resource(Script::default());
    (engine, id)
}

fn run(engine: &mut Engine, ticks: usize) {
    for _ in 0..ticks {
        engine.advance_live();
    }
}

fn script_mut(engine: &mut Engine) -> &mut Script {
    engine.world_mut().resource_mut::<Script>().unwrap()
}

fn emitter_mut(engine: &mut Engine, id: EntityId) -> &mut ParticleEmitter {
    engine
        .world_mut()
        .get_mut::<ParticleEmitter>(id)
        .unwrap()
        .unwrap()
}

fn transform_mut(engine: &mut Engine, id: EntityId) -> &mut Transform {
    engine
        .world_mut()
        .get_mut::<Transform>(id)
        .unwrap()
        .unwrap()
}

/// Runs `ticks` ticks, moving `id` one unit along `x` before each.
fn walk(engine: &mut Engine, id: EntityId, ticks: std::ops::RangeInclusive<u32>) {
    for tick in ticks {
        transform_mut(engine, id).translation[0] = tick as f32;
        engine.advance_live();
    }
}

fn released(engine: &Engine, id: EntityId) -> usize {
    engine
        .world()
        .resource::<EmitterHistory>()
        .map_or(0, |history| history.released(id))
}

fn particles(engine: &mut Engine) -> Vec<ParticleInstance> {
    engine
        .extract_present_scene()
        .expect("extracts")
        .0
        .particles
}

/// Each particle's centre, size and colour, as bits.
fn looks(engine: &mut Engine) -> Vec<[u32; 8]> {
    particles(engine)
        .iter()
        .map(|p| {
            let [x, y, z] = p.center.to_array();
            let [r, g, b, a] = p.color;
            [x, y, z, p.size, r, g, b, a].map(f32::to_bits)
        })
        .collect()
}

fn xs(engine: &mut Engine) -> Vec<f32> {
    particles(engine).iter().map(|p| p.center.x).collect()
}

#[test]
fn a_living_particle_keeps_its_place_and_its_look() {
    let (mut engine, id) = boot(still());
    walk(&mut engine, id, 1..=10);
    let before = looks(&mut engine);
    assert_eq!(before.len(), 9);

    let emitter = emitter_mut(&mut engine, id);
    emitter.rate = 0.0;
    emitter.seed = 9;
    emitter.start_size = 3.0;
    emitter.end_size = 3.0;
    emitter.start_color = [1.0, 0.0, 0.0, 1.0];
    emitter.end_color = [1.0, 0.0, 0.0, 1.0];
    let transform = transform_mut(&mut engine, id);
    transform.translation = [50.0, 5.0, 5.0];
    transform.rotation = [0.0, 90.0, 0.0];
    run(&mut engine, 3);
    assert_eq!(looks(&mut engine), before);

    emitter_mut(&mut engine, id).rate = 60.0;
    run(&mut engine, 2);
    let after = looks(&mut engine);
    assert_eq!(after[..before.len()], before[..]);
    assert_eq!(after.len(), before.len() + 2);
    let newest = f32::from_bits(after.last().unwrap()[3]);
    assert!((newest - 3.0).abs() < 1e-5, "{newest}");
}

#[test]
fn releases_are_spaced_along_the_path_across_tick_seams() {
    let (mut engine, id) = boot(ParticleEmitter {
        rate: 240.0,
        ..still()
    });
    // 50 m/s round a circle of radius 10.
    for tick in 0..30 {
        let angle = tick as f32 * (50.0 / 60.0) / 10.0;
        transform_mut(&mut engine, id).translation = [10.0 * cos(angle), 0.0, 10.0 * sin(angle)];
        engine.advance_live();
    }
    let drawn = particles(&mut engine);
    assert_eq!(drawn.len(), 29 * 4);
    let want = 50.0 / 240.0;
    for pair in drawn.windows(2) {
        let gap = pair[0].center.distance(pair[1].center);
        assert!((gap - want).abs() < 0.02 * want, "{gap} against {want}");
    }
}

#[test]
fn a_changing_rate_moves_no_earlier_particle() {
    let (mut engine, id) = boot(still());
    let mut before: Vec<[u32; 8]> = Vec::new();
    let rates = [60.0, 60.0, 0.0, 0.0, 240.0, 30.0, 90.0, 45.0, 0.0, 120.0];
    for (tick, rate) in rates.into_iter().enumerate() {
        emitter_mut(&mut engine, id).rate = rate;
        transform_mut(&mut engine, id).translation[0] = tick as f32;
        engine.advance_live();
        let now = looks(&mut engine);
        assert_eq!(now[..before.len()], before[..], "tick {tick}");
        if rate == 0.0 {
            assert_eq!(now.len(), before.len());
        }
        before = now;
    }
    assert!(before.len() > 5);
}

#[test]
fn a_held_clock_releases_nothing_and_a_move_under_it_leaves_no_line() {
    let (mut engine, id) = boot(still());
    script_mut(&mut engine).drive = Some(1.0);
    run(&mut engine, 8);
    script_mut(&mut engine).hold = true;
    script_mut(&mut engine).drive = None;
    run(&mut engine, 2);
    let held = looks(&mut engine);
    let count = released(&engine, id);
    assert!(count > 0);

    transform_mut(&mut engine, id).translation[0] = 100.0;
    run(&mut engine, 3);
    assert_eq!(looks(&mut engine), held);
    assert_eq!(released(&engine, id), count);

    script_mut(&mut engine).hold = false;
    run(&mut engine, 3);
    assert_eq!(looks(&mut engine)[..held.len()], held[..]);
    let new = &xs(&mut engine)[held.len()..];
    assert!(!new.is_empty());
    assert!(new.iter().all(|&x| x == 100.0), "{new:?}");
}

#[test]
fn a_real_emitter_keeps_releasing_through_a_hold() {
    let (mut engine, id) = boot(ParticleEmitter {
        clock: PlaybackClock::Real,
        ..still()
    });
    script_mut(&mut engine).hold = true;
    run(&mut engine, 5);
    let count = released(&engine, id);
    run(&mut engine, 5);
    assert_eq!(released(&engine, id), count + 5);
}

#[test]
fn a_slowed_clock_releases_fewer_per_tick_at_the_same_spacing() {
    for (scale, per_eight_ticks) in [(None, 32), (Some(0.25), 8)] {
        let (mut engine, id) = boot(ParticleEmitter {
            rate: 240.0,
            ..still()
        });
        script_mut(&mut engine).drive = Some(1.0);
        script_mut(&mut engine).scale = scale;
        run(&mut engine, 20);
        let count = released(&engine, id);
        run(&mut engine, 8);
        assert_eq!(released(&engine, id), count + per_eight_ticks);
        let drawn = xs(&mut engine);
        // 1 unit a gameplay tick is 60 units a second.
        for pair in drawn[drawn.len() - 8..].windows(2) {
            assert!(
                (pair[1] - pair[0] - 0.25).abs() < 1e-4,
                "{scale:?} {pair:?}"
            );
        }
    }
}

#[test]
fn a_cut_releases_no_particle_across_the_jump() {
    let (mut engine, _) = boot(still());
    script_mut(&mut engine).drive = Some(1.0);
    run(&mut engine, 8);
    let before = looks(&mut engine);
    script_mut(&mut engine).drive = None;
    script_mut(&mut engine).jump = Some(100.0);
    run(&mut engine, 4);
    assert_eq!(looks(&mut engine)[..before.len()], before[..]);
    let drawn = xs(&mut engine);
    assert!(drawn.iter().all(|&x| x < 10.0 || x == 100.0), "{drawn:?}");
    assert!(drawn.contains(&100.0));
}

#[test]
fn a_child_emitter_releases_at_its_world_pose() {
    let (mut engine, id) = boot(still());
    let world = engine.world_mut();
    let parent = world.spawn();
    world.insert(parent, Transform::default()).unwrap();
    world.insert(id, Parent(parent)).unwrap();
    transform_mut(&mut engine, id).translation = [1.0, 0.0, 0.0];
    for tick in 1..=5 {
        let transform = transform_mut(&mut engine, parent);
        transform.translation = [tick as f32 * 10.0, 0.0, 0.0];
        transform.rotation = [0.0, 90.0, 0.0];
        engine.advance_live();
    }
    let newest = particles(&mut engine).last().unwrap().center;
    assert!(
        (newest.to_array().into_iter().zip([50.0, 0.0, -1.0])).all(|(a, b)| (a - b).abs() < 1e-4),
        "{newest}"
    );
}

#[test]
fn inherit_velocity_adds_that_share_of_the_emitters_velocity() {
    let first = |inherit_velocity: f32| {
        let (mut engine, id) = boot(ParticleEmitter {
            inherit_velocity,
            ..still()
        });
        walk(&mut engine, id, 1..=10);
        particles(&mut engine)[0].center.x
    };
    let still_x = first(0.0);
    // 60 units a second, 8 ticks after the first release.
    for share in [0.5, 1.0] {
        let moved = first(share) - still_x;
        assert!((moved - share * 8.0).abs() < 1e-3, "{share}: {moved}");
    }
}

#[test]
fn a_burst_fires_once_at_load_and_once_per_stamp() {
    let (mut engine, id) = boot(ParticleEmitter {
        rate: 0.0,
        burst: 5,
        ..still()
    });
    run(&mut engine, 3);
    assert_eq!(released(&engine, id), 5);
    run(&mut engine, 5);
    assert_eq!(released(&engine, id), 5);

    script_mut(&mut engine).stamp = true;
    run(&mut engine, 1);
    assert_eq!(released(&engine, id), 10);
    run(&mut engine, 5);
    assert_eq!(released(&engine, id), 10);

    script_mut(&mut engine).scale = Some(0.25);
    run(&mut engine, 6);
    script_mut(&mut engine).stamp = true;
    run(&mut engine, 1);
    assert_eq!(released(&engine, id), 15);
    run(&mut engine, 9);
    assert_eq!(released(&engine, id), 15);
}

#[test]
fn duration_stops_the_release() {
    let (mut engine, id) = boot(ParticleEmitter {
        duration: 0.1,
        ..still()
    });
    run(&mut engine, 12);
    let count = released(&engine, id);
    assert!((5..=6).contains(&count), "{count}");
    run(&mut engine, 12);
    assert_eq!(released(&engine, id), count);
}

#[test]
fn a_hidden_emitter_keeps_recording_and_a_dropped_one_forgets() {
    let (mut engine, id) = boot(still());
    let hidden = Visibility {
        visible: false,
        ..Visibility::default()
    };
    engine.world_mut().insert(id, hidden).unwrap();
    run(&mut engine, 6);
    assert!(particles(&mut engine).is_empty());
    assert_eq!(released(&engine, id), 5);
    engine.world_mut().remove::<Visibility>(id).unwrap();
    assert_eq!(particles(&mut engine).len(), 5);

    emitter_mut(&mut engine, id).clock = PlaybackClock::Real;
    run(&mut engine, 1);
    assert_eq!(released(&engine, id), 0, "another clock restarts empty");
    run(&mut engine, 2);
    assert_eq!(released(&engine, id), 2);

    emitter_mut(&mut engine, id).space = ParticleSpace::Local;
    run(&mut engine, 1);
    assert_eq!(released(&engine, id), 0);

    emitter_mut(&mut engine, id).space = ParticleSpace::World;
    run(&mut engine, 3);
    assert_eq!(released(&engine, id), 2);
    engine.world_mut().despawn(id).unwrap();
    run(&mut engine, 1);
    assert_eq!(released(&engine, id), 0);
}

#[test]
fn the_newest_particles_win_the_cap() {
    let (mut engine, id) = boot(ParticleEmitter {
        rate: 6000.0,
        ..still()
    });
    walk(&mut engine, id, 1..=60);
    assert_eq!(released(&engine, id), 4096);
    let drawn = xs(&mut engine);
    assert_eq!(drawn.len(), 4096);
    assert_eq!(*drawn.last().unwrap(), 60.0);
}

#[test]
fn a_lower_density_draws_an_even_subset() {
    let (mut engine, id) = boot(still());
    walk(&mut engine, id, 1..=41);
    let full = looks(&mut engine);
    assert_eq!(full.len(), 40);
    engine.set_quality(QualitySetting {
        params: QualityParams {
            particle_density: 0.25,
            ..QualityParams::FULL
        },
        ..QualitySetting::full()
    });
    let thin = looks(&mut engine);
    assert_eq!(thin.len(), 10);
    let every_fourth: Vec<[u32; 8]> = full.iter().skip(2).step_by(4).copied().collect();
    assert_eq!(thin, every_fourth);
}

#[test]
fn a_world_emitter_on_a_playhead_draws_nothing_and_reports_once() {
    let (mut engine, id) = boot(still());
    let playhead = engine.world_mut().spawn();
    engine
        .world_mut()
        .insert(playhead, Playhead { at: 90.0 })
        .unwrap();
    emitter_mut(&mut engine, id).clock = PlaybackClock::Playhead(playhead);
    run(&mut engine, 4);
    assert!(particles(&mut engine).is_empty());
    particles(&mut engine);
    let reported = engine.world().resource::<Diagnostics>().map_or(0, |seen| {
        seen.reported(code::PARTICLE_WORLD_SPACE_PLAYHEAD).count()
    });
    assert_eq!(reported, 1);
}

#[test]
fn the_history_is_no_world_hash_term() {
    let (mut engine, _) = boot(still());
    run(&mut engine, 6);
    let with = engine.world_hash().unwrap();
    assert!(
        engine
            .world_mut()
            .remove_resource::<EmitterHistory>()
            .is_some()
    );
    assert_eq!(engine.world_hash().unwrap(), with);
}

#[test]
fn a_restored_world_emitter_starts_empty_and_does_not_burst_again() {
    let (mut engine, id) = boot(ParticleEmitter {
        burst: 5,
        ..still()
    });
    run(&mut engine, 6);
    assert_eq!(released(&engine, id), 10);
    let snapshot = match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .expect("restores");
    assert!(particles(&mut engine).is_empty());
    run(&mut engine, 1);
    assert_eq!(released(&engine, id), 0);
    run(&mut engine, 1);
    assert_eq!(released(&engine, id), 1);
}

#[test]
fn particles_are_identical_at_1_and_8_threads() {
    let drawn: Vec<Vec<[u32; 8]>> = [1, 8]
        .into_iter()
        .map(|threads| {
            ludion_core::par::with_threads(threads, || {
                let burst = ParticleEmitter {
                    burst: 3000,
                    speed: [1.0, 2.0],
                    ..still()
                };
                let (mut engine, _) = boot(burst.clone());
                let world = engine.world_mut();
                for seed in 1..3 {
                    let id = world.spawn_presentation();
                    world.insert(id, Transform::default()).unwrap();
                    let emitter = ParticleEmitter {
                        seed,
                        ..burst.clone()
                    };
                    world.insert(id, emitter).unwrap();
                }
                run(&mut engine, 8);
                looks(&mut engine)
            })
        })
        .collect();
    assert!(drawn[0].len() > 9000, "{}", drawn[0].len());
    assert_eq!(drawn[0], drawn[1]);
}

#[test]
fn a_world_with_only_local_emitters_inserts_no_history() {
    let (mut engine, _) = boot(ParticleEmitter::default());
    run(&mut engine, 4);
    assert!(!particles(&mut engine).is_empty());
    assert!(engine.world().resource::<EmitterHistory>().is_none());
}

#[test]
fn a_burst_stamped_this_frame_fires_once_under_a_slowed_clock() {
    // Both parities, so one of them spawns with the instant on a fraction.
    for before in [8, 9] {
        for (age, fired) in [(0, 5), (2, 0), (3, 0)] {
            let (mut engine, _) = boot(ParticleEmitter {
                rate: 0.0,
                ..still()
            });
            script_mut(&mut engine).scale = Some(0.5);
            run(&mut engine, before);
            // The spawning tick then runs full from an instant on a fraction.
            script_mut(&mut engine).scale = None;
            run(&mut engine, 1);
            script_mut(&mut engine).spawn = Some(age);
            run(&mut engine, 6);
            let late = named(engine.world(), "late");
            assert_eq!(released(&engine, late), fired, "{before} ticks, age {age}");
        }
    }
}

#[test]
fn a_turned_emitter_leaves_each_particles_direction_and_scaled_speed() {
    let (mut engine, id) = boot(ParticleEmitter {
        speed: [2.0, 2.0],
        spread_deg: 0.0,
        ..still()
    });
    let transform = transform_mut(&mut engine, id);
    transform.rotation = [0.0, 0.0, 90.0];
    transform.scale = [3.0; 3];
    run(&mut engine, 4);
    let before: Vec<_> = particles(&mut engine).iter().map(|p| p.center).collect();
    let transform = transform_mut(&mut engine, id);
    transform.rotation = [90.0, 0.0, 0.0];
    transform.scale = [1.0; 3];
    emitter_mut(&mut engine, id).rate = 0.0;
    run(&mut engine, 6);
    let after = particles(&mut engine);
    assert!(before.len() >= 3);
    for (was, now) in before.iter().zip(&after) {
        let moved = now.center - *was;
        // 2 units a second at scale 3, for 6 ticks.
        assert!((moved.length() - 0.6).abs() < 1e-3, "{moved}");
        // The newest was still at the origin, so the oldest one gives the direction.
        assert!(
            moved.normalize().dot(before[0].normalize()) > 0.999,
            "{moved}"
        );
    }
}

#[test]
fn a_clock_going_backwards_restarts_empty_and_releases_again() {
    let (mut engine, id) = boot(still());
    run(&mut engine, 10);
    assert_eq!(released(&engine, id), 9);
    let back: GameClock = serde_json::from_value(serde_json::json!({ "held": 6 })).unwrap();
    engine.world_mut().insert_resource(back);
    run(&mut engine, 1);
    assert_eq!(released(&engine, id), 0);
    run(&mut engine, 3);
    assert_eq!(released(&engine, id), 3);
}

/// Ten metres along `x`, open.
const LINE: &str = "\
format: 1
kind: path
interpolation: linear
closed: false
points:
  - - 0.0
    - 0.0
    - 0.0
  - - 10.0
    - 0.0
    - 0.0
";

/// A square of side ten, closed.
const SQUARE: &str = "\
format: 1
kind: path
interpolation: linear
closed: true
points:
  - - 0.0
    - 0.0
    - 0.0
  - - 10.0
    - 0.0
    - 0.0
  - - 10.0
    - 0.0
    - 10.0
  - - 0.0
    - 0.0
    - 10.0
";

/// `emitter` on `e`, looping `path` from `phase` at `speed`.
fn riding(
    tag: &str,
    path: &str,
    speed: f32,
    phase: f32,
    emitter: ParticleEmitter,
) -> (ScratchDir, Engine, EntityId) {
    let root = ScratchDir::new(&format!("world-emitter-{tag}"));
    std::fs::write(root.join("ride.path.yaml"), path).unwrap();
    let mut engine = Engine::builder()
        .project_root(&*root)
        .system("script", script)
        .query::<(&mut Transform,)>()
        .query::<(&mut ParticleEmitter,)>()
        .query::<(&mut PathFollower,)>()
        .build()
        .expect("boots");
    let scene = format!(
        "{SCENE}      PathFollower:\n        path: ride.path.yaml\n        speed: {speed:?}\n        \
         mode: loop\n        phase: {phase:?}\n"
    );
    engine.load_inline_scene(&scene).expect("the scene loads");
    let id = named(engine.world(), "e");
    engine.world_mut().insert(id, emitter).unwrap();
    engine.world_mut().insert_resource(Script::default());
    (root, engine, id)
}

#[test]
fn an_open_loops_wrap_releases_no_line_back_to_the_start() {
    let (_root, mut engine, id) = riding("wrap", LINE, 60.0, 0.5, still());
    run(&mut engine, 9);
    let before = looks(&mut engine);
    let count = released(&engine, id);
    run(&mut engine, 1);
    assert_eq!(looks(&mut engine), before);
    run(&mut engine, 3);
    assert_eq!(looks(&mut engine)[..before.len()], before[..]);
    assert!(released(&engine, id) > count);
    let new = &xs(&mut engine)[count..];
    assert!(new.iter().all(|&x| (0.5..=3.6).contains(&x)), "{new:?}");
}

#[test]
fn an_open_loops_wrap_gives_no_particle_the_jumps_speed() {
    let (_root, mut engine, _) = riding(
        "wrap-speed",
        LINE,
        60.0,
        0.5,
        ParticleEmitter {
            inherit_velocity: 1.0,
            ..still()
        },
    );
    run(&mut engine, 14);
    // Every particle runs forward from where it left; the jump's speed would send some back.
    let drawn = xs(&mut engine);
    assert!(drawn.iter().all(|&x| x > 0.0), "{drawn:?}");
}

#[test]
fn a_closed_path_keeps_its_spacing_across_the_seam() {
    let emitter = ParticleEmitter {
        rate: 240.0,
        ..still()
    };
    let (_root, mut engine, _) = riding("closed", SQUARE, 60.0, 35.0, emitter);
    run(&mut engine, 10);
    let drawn = particles(&mut engine);
    assert_eq!(drawn.len(), 9 * 4);
    for pair in drawn.windows(2) {
        let gap = pair[0].center.distance(pair[1].center);
        assert!((gap - 0.25).abs() < 0.01, "{gap}");
    }
}

#[test]
fn a_fast_game_driven_phase_still_releases() {
    let (_root, mut engine, id) = riding("crank", LINE, 0.0, 0.0, still());
    script_mut(&mut engine).crank = Some(1.0);
    run(&mut engine, 8);
    assert_eq!(released(&engine, id), 7);
}
