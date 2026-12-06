//! `push_character`: knockback a motor plays out over its next moves, once per tick, through the
//! same `prepare`/`apply` for `move_character` and `move_characters`. A game system registered
//! before `install` drives the motors; what it records is the assertion.

mod common;

use std::sync::{Arc, Mutex};

use common::{TestPose, pose_of, tick};
use ludion_core::ids::EntityId;
use ludion_core::math::{cos, sin};
use ludion_core::par::with_threads;
use ludion_core::time::{FrameIndex, GameClock, TickRate};
use ludion_ecs::{Schedule, SystemCtx, SystemPanic, World};
use ludion_physics::{
    CharacterMotor, CharacterMotorState, MAX_PUSH_SPEED, MotorError, MoveReport, NoParent,
    PhysicsSpace, install, move_character, move_characters, pending_push_displacement,
    push_character, suspend_character, teleport_character,
};
use ludion_spatial::{Body, Collider, Shape};

const FALL: [f32; 3] = [0.0, -0.1, 0.0];
const FLAT: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const WALL_X: f32 = 5.0;
const WALL_HALF: f32 = 0.5;
const RADIUS: f32 = 0.28;
const PUSH_FRAME: u64 = 3;
const TICKS: u64 = 120;
const LANES: usize = 200;
const GROUP: usize = 70;

fn motor() -> CharacterMotor {
    CharacterMotor {
        radius: RADIUS,
        height: 0.9,
        slope_limit_deg: 45.0,
        step_height: 0.25,
        skin_width: 0.01,
        ..CharacterMotor::default()
    }
}

fn spawn_box(world: &mut World, center: [f32; 3], half: [f32; 3], rotation: [f32; 4]) -> EntityId {
    let entity = world.spawn();
    world
        .insert(
            entity,
            TestPose {
                translation: center,
                rotation,
            },
        )
        .unwrap();
    world
        .insert(
            entity,
            Collider {
                shape: Shape::Box { half_extents: half },
                body: Body::new_static(),
                layer: None,
                sensor: false,
            },
        )
        .unwrap();
    entity
}

fn floor(world: &mut World) {
    spawn_box(world, [0.0, -0.5, 0.0], [100.0, 0.5, 100.0], FLAT);
}

fn hero(world: &mut World, feet: [f32; 3]) -> EntityId {
    let entity = world.spawn();
    world.insert(entity, TestPose::at(feet)).unwrap();
    world.insert(entity, motor()).unwrap();
    entity
}

fn state(world: &World, entity: EntityId) -> CharacterMotorState {
    world
        .get::<CharacterMotorState>(entity)
        .unwrap()
        .cloned()
        .unwrap_or_default()
}

fn bits(v: [f32; 3]) -> [u32; 3] {
    v.map(f32::to_bits)
}

type Shared<T> = Arc<Mutex<Vec<T>>>;

fn rig(
    world: World,
    script: impl Fn(&mut World, u64) + Send + Sync + 'static,
) -> (World, Schedule) {
    let mut schedule = Schedule::new();
    schedule.add_system_shared(
        "test-script",
        Arc::new(move |world: &mut World, ctx: &SystemCtx| script(world, ctx.frame.as_u64())),
    );
    install::<TestPose, NoParent>(&mut schedule, PhysicsSpace::Free);
    (world, schedule)
}

fn run(world: &mut World, schedule: &mut Schedule, ticks: u64) {
    for frame in 0..ticks {
        tick(world, schedule, frame);
    }
}

/// The three groups of the crowd scene: `(wall, slope, ledge)` motors, one z lane each.
struct Crowd {
    world: World,
    wall: Vec<EntityId>,
    slope: Vec<EntityId>,
    ledge: Vec<EntityId>,
}

fn crowd() -> Crowd {
    let mut world = World::new();
    floor(&mut world);
    // A wall across every lane, a 20 degree slope rising toward +x from x = -12, and a platform
    // one metre high ending at x = -19.
    spawn_box(
        &mut world,
        [WALL_X, 1.0, 0.0],
        [WALL_HALF, 1.0, 100.0],
        FLAT,
    );
    let (s, c) = (sin(20f32.to_radians()), cos(20f32.to_radians()));
    let half = (sin(10f32.to_radians()), cos(10f32.to_radians()));
    spawn_box(
        &mut world,
        [-12.0 + c * 3.0 + 0.25 * s, s * 3.0 - 0.25 * c, 3.6],
        [3.0, 0.25, 30.0],
        [0.0, 0.0, half.0, half.1],
    );
    spawn_box(&mut world, [-24.5, 0.5, 55.6], [5.5, 0.5, 25.0], FLAT);
    let lane = |i: usize| -80.0 + 0.8 * i as f32;
    let (mut wall, mut slope, mut ledge) = (vec![], vec![], vec![]);
    for i in 0..LANES {
        let z = lane(i);
        if i < GROUP {
            wall.push(hero(&mut world, [3.4, 0.0, z]));
        } else if i < 2 * GROUP {
            slope.push(hero(&mut world, [-13.0, 0.0, z]));
        } else {
            ledge.push(hero(&mut world, [-19.8, 1.0, z]));
        }
    }
    Crowd {
        world,
        wall,
        slope,
        ledge,
    }
}

/// One motor's row of a tick: translation bits, push bits, grounded, hit a wall.
type Row = ([u32; 3], [u32; 3], bool, bool);
type Trace = Vec<Vec<Row>>;

/// Runs the crowd for `TICKS` ticks, pushed at 8 m/s along +x on `PUSH_FRAME`, moved through the
/// batch call or one single call per entity in slice order.
fn crowd_run(batch: bool) -> (Crowd, Trace) {
    let Crowd {
        world,
        wall,
        slope,
        ledge,
    } = crowd();
    let all: Vec<EntityId> = wall.iter().chain(&slope).chain(&ledge).copied().collect();
    let trace: Shared<Vec<Row>> = Arc::default();
    let sink = trace.clone();
    let order = all.clone();
    let (mut world, mut schedule) = rig(world, move |world, frame| {
        if frame == PUSH_FRAME {
            for &entity in &order {
                push_character(world, entity, [8.0, 0.0, 0.0]).unwrap();
            }
        }
        let moves: Vec<_> = order.iter().map(|&entity| (entity, FALL)).collect();
        let mut out: Vec<Result<MoveReport, MotorError>> =
            vec![Err(MotorError::NoPhysicsWorld); moves.len()];
        if batch {
            move_characters::<TestPose, NoParent>(world, &moves, &mut out);
        } else {
            for (slot, &(entity, displacement)) in out.iter_mut().zip(&moves) {
                *slot = move_character::<TestPose, NoParent>(world, entity, displacement);
            }
        }
        let rows = order
            .iter()
            .zip(&out)
            .map(|(&entity, result)| {
                let (grounded, walls) = result.as_ref().map_or((false, false), |report| {
                    (report.grounded, !report.walls.is_empty())
                });
                (
                    bits(pose_of(world, entity).translation),
                    bits(state(world, entity).push),
                    grounded,
                    walls,
                )
            })
            .collect();
        sink.lock().unwrap().push(rows);
    });
    run(&mut world, &mut schedule, TICKS);
    let trace = trace.lock().unwrap().clone();
    (
        Crowd {
            world,
            wall,
            slope,
            ledge,
        },
        trace,
    )
}

fn x_of(row: &Row) -> f32 {
    f32::from_bits(row.0[0])
}

fn push_x_of(row: &Row) -> f32 {
    f32::from_bits(row.1[0])
}

#[test]
fn two_hundred_pushed_motors_never_pass_the_wall() {
    let (crowd, trace) = crowd_run(true);
    let face = WALL_X - WALL_HALF - RADIUS + 0.02;
    for (index, &entity) in crowd.wall.iter().enumerate() {
        let mut contact = None;
        for (frame, rows) in trace.iter().enumerate() {
            let row = &rows[index];
            assert!(
                x_of(row) <= face,
                "motor {index} frame {frame}: x {}",
                x_of(row)
            );
            if row.3 {
                contact.get_or_insert(frame);
            }
            if contact.is_some_and(|first| frame > first) {
                assert!(
                    push_x_of(row) <= 1e-6,
                    "motor {index} frame {frame}: push x {} after contact",
                    push_x_of(row)
                );
            }
        }
        assert!(contact.is_some(), "motor {index} never reached the wall");
        assert_eq!(
            state(&crowd.world, entity).push,
            [0.0; 3],
            "wall motor {index}"
        );
    }
    let (wall_len, slope_len) = (crowd.wall.len(), crowd.slope.len());
    for (index, &entity) in crowd.slope.iter().enumerate() {
        let row = &trace.last().unwrap()[wall_len + index];
        assert!(x_of(row) > -13.0 + 0.5, "slope motor {index} barely moved");
        assert_eq!(
            state(&crowd.world, entity).push,
            [0.0; 3],
            "slope motor {index}"
        );
    }
    for (index, &entity) in crowd.ledge.iter().enumerate() {
        let at = wall_len + slope_len + index;
        let airborne = trace
            .iter()
            .any(|rows| !rows[at].2 && x_of(&rows[at]) > -19.0);
        let last = &trace.last().unwrap()[at];
        let y = pose_of(&crowd.world, entity).translation[1];
        assert!(airborne, "ledge motor {index} never left the platform");
        assert!(last.2 && y < 0.5, "ledge motor {index} ended at y {y}");
        assert_eq!(
            state(&crowd.world, entity).push,
            [0.0; 3],
            "ledge motor {index}"
        );
    }
}

#[test]
fn batch_equals_single() {
    let (_, batch) = crowd_run(true);
    let (_, single) = crowd_run(false);
    assert_eq!(batch, single);
}

#[test]
fn the_push_trace_is_identical_at_one_and_eight_threads() {
    let one = with_threads(1, || crowd_run(true).1);
    let eight = with_threads(8, || crowd_run(true).1);
    assert_eq!(one, eight);
}

/// A tick the way the sim driver runs it: the clock folds first, then the schedule sees it.
fn clocked_tick(
    world: &mut World,
    schedule: &mut Schedule,
    frame: u64,
    scale: Option<f32>,
    hold: bool,
) {
    let (clock, advanced) = {
        let clock = world.resource_mut::<GameClock>().unwrap();
        if let Some(scale) = scale {
            clock.scale(scale);
        }
        if hold {
            clock.hold();
        }
        let advanced = clock.advance();
        (*clock, advanced)
    };
    let ctx =
        SystemCtx::new(FrameIndex::new(frame), TickRate::DEFAULT).with_clock(&clock, advanced);
    schedule.run(world, &ctx);
    if let Some(panic) = world.resource::<SystemPanic>() {
        panic!("{} panicked: {}", panic.system, panic.message);
    }
}

/// One motor on open floor; `script(world, frame, hero)` runs before its move each tick.
fn lone(
    script: impl Fn(&mut World, u64, EntityId) + Send + Sync + 'static,
) -> (World, Schedule, EntityId) {
    let mut world = World::new();
    world.insert_resource(GameClock::default());
    floor(&mut world);
    let hero = hero(&mut world, [0.0, 0.0, 0.0]);
    let (world, schedule) = rig(world, move |world, frame| {
        script(world, frame, hero);
        let _ = move_character::<TestPose, NoParent>(world, hero, FALL);
    });
    (world, schedule, hero)
}

/// The travel of a motor pushed at 6 m/s on frame 5, over `ticks` ticks at clock `scale`.
fn pushed_travel(ticks: u64, scale: f32) -> f32 {
    let (mut world, mut schedule, hero) = lone(|world, frame, hero| {
        if frame == 5 {
            push_character(world, hero, [6.0, 0.0, 0.0]).unwrap();
        }
    });
    for frame in 0..5 {
        clocked_tick(&mut world, &mut schedule, frame, None, false);
    }
    let start = pose_of(&world, hero).translation[0];
    for frame in 5..5 + ticks {
        clocked_tick(&mut world, &mut schedule, frame, Some(scale), false);
    }
    assert_eq!(state(&world, hero).push, [0.0; 3], "scale {scale}");
    pose_of(&world, hero).translation[0] - start
}

#[test]
fn slow_motion_keeps_the_push_distance() {
    let normal = pushed_travel(120, 1.0);
    let slow = pushed_travel(480, 0.25);
    let gap = (normal - slow).abs() / normal;
    println!("slow-motion gap: normal {normal} m, quarter speed {slow} m, relative {gap:e}");
    assert!(normal > 0.5, "the push moved {normal} m");
    assert!(gap <= 0.01, "normal {normal} vs slow {slow}: gap {gap}");
}

#[test]
fn a_held_frame_neither_moves_nor_decays_the_push() {
    let (mut world, mut schedule, hero) = lone(|world, frame, hero| {
        if frame == 5 {
            push_character(world, hero, [6.0, 0.0, 0.0]).unwrap();
        }
        // Pushed into the ground on the held frame itself: a grounded clip would erase it.
        if frame == 8 {
            push_character(world, hero, [0.0, -3.0, 0.0]).unwrap();
        }
    });
    let mut seen = vec![];
    for frame in 0..12 {
        clocked_tick(&mut world, &mut schedule, frame, None, frame == 8);
        seen.push((
            pose_of(&world, hero).translation[0],
            state(&world, hero).push,
        ));
    }
    assert_eq!(seen[8].0, seen[7].0, "the held frame moved the motor");
    assert_eq!(
        bits(seen[8].1),
        bits([seen[7].1[0], -3.0, seen[7].1[2]]),
        "the held frame moved, decayed or clipped the push"
    );
    assert!(seen[9].0 > seen[8].0 && seen[9].1[0] < seen[8].1[0]);
    assert!(seen[7].0 > seen[6].0 && seen[7].1[0] < seen[6].1[0]);
}

#[test]
fn a_second_call_in_a_tick_does_not_reapply_the_push() {
    let trace = |calls: usize| {
        let mut world = World::new();
        floor(&mut world);
        let hero = hero(&mut world, [0.0, 0.0, 0.0]);
        let seen: Shared<([u32; 3], [u32; 3])> = Arc::default();
        let sink = seen.clone();
        let (mut world, mut schedule) = rig(world, move |world, frame| {
            if frame == PUSH_FRAME {
                push_character(world, hero, [6.0, 0.0, 0.0]).unwrap();
            }
            for call in 0..calls {
                let walk = if call == 0 { FALL } else { [0.0; 3] };
                let _ = move_character::<TestPose, NoParent>(world, hero, walk);
            }
            sink.lock().unwrap().push((
                bits(pose_of(world, hero).translation),
                bits(state(world, hero).push),
            ));
        });
        run(&mut world, &mut schedule, 40);
        seen.lock().unwrap().clone()
    };
    assert_eq!(trace(1), trace(3));
}

fn spawn_hero(world: &mut World) -> EntityId {
    hero(world, [20.0, 0.0, 0.0])
}

#[test]
fn push_character_refuses() {
    let mut world = World::new();
    floor(&mut world);
    let bare = world.spawn();
    assert_eq!(
        push_character(&mut world, bare, [1.0, 0.0, 0.0]),
        Err(MotorError::NoMotor(bare))
    );
    let hero = hero(&mut world, [0.0, 0.0, 0.0]);
    let nan = [f32::NAN, 0.0, 0.0];
    assert!(matches!(
        push_character(&mut world, hero, nan),
        Err(MotorError::NonFinitePush(_))
    ));
    assert_eq!(state(&world, hero).push, [0.0; 3]);
    push_character(&mut world, hero, [1.0, 2.0, 3.0]).unwrap();
    push_character(&mut world, hero, [1.0, 0.0, 0.0]).unwrap();
    assert_eq!(state(&world, hero).push, [2.0, 2.0, 3.0]);
    // The input decides NonFinitePush; the sum's speed decides PushTooFast, an overflow included.
    let Err(MotorError::NonFinitePush(carried)) = push_character(&mut world, hero, nan) else {
        panic!("a NaN input is refused as non-finite");
    };
    assert!(carried[0].is_nan() && carried[1..] == [0.0, 0.0]);
    assert!(matches!(
        push_character(&mut world, hero, [2e19, 0.0, 0.0]),
        Err(MotorError::PushTooFast { entity, .. }) if entity == hero
    ));
    assert!(matches!(
        push_character(&mut world, hero, [f32::MAX, f32::MAX, 0.0]),
        Err(MotorError::PushTooFast { speed, .. }) if speed.is_infinite()
    ));
    assert_eq!(state(&world, hero).push, [2.0, 2.0, 3.0]);
    let fast = [0.6 * MAX_PUSH_SPEED, 0.0, 0.0];
    let spare = spawn_hero(&mut world);
    push_character(&mut world, spare, fast).unwrap();
    let Err(MotorError::PushTooFast { speed, .. }) = push_character(&mut world, spare, fast) else {
        panic!("twice the cap's share is refused");
    };
    assert_eq!(speed, 2.0 * fast[0]);
    assert_eq!(
        state(&world, spare).push,
        fast,
        "a refused push leaves the state alone"
    );
    suspend_character(&mut world, hero).unwrap();
    assert_eq!(state(&world, hero).push, [0.0; 3]);
    assert_eq!(
        push_character(&mut world, hero, [1.0, 0.0, 0.0]),
        Err(MotorError::Suspended(hero))
    );
}

#[test]
fn a_world_that_never_pushes_serializes_no_push_keys() {
    let state = serde_json::to_value(CharacterMotorState::default()).unwrap();
    assert!(state.get("push").is_none(), "{state}");
    let motor = serde_json::to_value(CharacterMotor::default()).unwrap();
    assert!(motor.get("push_drag").is_none(), "{motor}");
    assert!(motor.get("push_friction").is_none(), "{motor}");

    let pushed = serde_json::to_value(CharacterMotorState {
        push: [1.0, 0.0, 0.0],
        ..CharacterMotorState::default()
    })
    .unwrap();
    assert_eq!(pushed["push"], serde_json::json!([1.0, 0.0, 0.0]));
    let tuned = serde_json::to_value(CharacterMotor {
        push_drag: 1.5,
        push_friction: 2.0,
        ..CharacterMotor::default()
    })
    .unwrap();
    assert_eq!(tuned["push_drag"], 1.5);
    assert_eq!(tuned["push_friction"], 2.0);
}

#[test]
fn a_teleport_clears_the_push_and_it_never_plays_twice_in_a_tick() {
    let seen: Shared<(u64, f32, [f32; 3])> = Arc::default();
    let sink = seen.clone();
    let (mut world, mut schedule) = {
        let mut world = World::new();
        floor(&mut world);
        let hero = hero(&mut world, [0.0, 0.0, 0.0]);
        rig(world, move |world, frame| {
            let record = |world: &World| {
                sink.lock().unwrap().push((
                    frame,
                    pose_of(world, hero).translation[0],
                    state(world, hero).push,
                ));
            };
            if frame == 3 {
                push_character(world, hero, [6.0, 0.0, 0.0]).unwrap();
                let _ = move_character::<TestPose, NoParent>(world, hero, FALL);
                record(world);
                let feet = pose_of(world, hero).translation;
                teleport_character::<TestPose>(world, hero, feet, 0.0).unwrap();
                let _ = move_character::<TestPose, NoParent>(world, hero, [0.0; 3]);
                record(world);
            } else if frame == 5 {
                let feet = pose_of(world, hero).translation;
                teleport_character::<TestPose>(world, hero, feet, 0.0).unwrap();
                push_character(world, hero, [6.0, 0.0, 0.0]).unwrap();
                let _ = move_character::<TestPose, NoParent>(world, hero, FALL);
                record(world);
            } else if frame == 6 {
                let _ = move_character::<TestPose, NoParent>(world, hero, FALL);
                record(world);
            } else {
                let _ = move_character::<TestPose, NoParent>(world, hero, FALL);
            }
        })
    };
    run(&mut world, &mut schedule, 8);
    let seen = seen.lock().unwrap().clone();
    let [
        (_, played, left),
        (_, after_teleport, cleared),
        (_, _, first),
        (_, _, second),
    ] = seen[..]
    else {
        panic!("expected four records, got {seen:?}");
    };
    assert!(
        played > 0.01 && left[0] > 0.0,
        "the push never played: {seen:?}"
    );
    assert_eq!(after_teleport, played, "the teleport replayed the push");
    assert_eq!(cleared, [0.0; 3]);
    assert!(first[0] > 0.0 && first[0] < 6.0, "{seen:?}");
    assert!(
        second[0] > 0.0 && second[0] < first[0],
        "decay restarted: {seen:?}"
    );
}

#[test]
fn pending_push_displacement_matches_the_move() {
    let seen: Shared<([u32; 3], [u32; 3], [u32; 3])> = Arc::default();
    let sink = seen.clone();
    let mut world = World::new();
    floor(&mut world);
    let hero = hero(&mut world, [0.0, 10.0, 0.0]);
    let (mut world, mut schedule) = rig(world, move |world, frame| {
        if frame != PUSH_FRAME {
            return;
        }
        push_character(world, hero, [3.0, 2.0, 1.0]).unwrap();
        let pending = pending_push_displacement(world, hero);
        let before = pose_of(world, hero).translation;
        move_character::<TestPose, NoParent>(world, hero, [0.0; 3]).unwrap();
        let after = pose_of(world, hero).translation;
        let again = pending_push_displacement(world, hero);
        sink.lock().unwrap().push((
            bits(pending),
            bits([
                before[0] + pending[0],
                before[1] + pending[1],
                before[2] + pending[2],
            ]),
            bits(after),
        ));
        assert_eq!(again, [0.0; 3], "the push already played this tick");
    });
    run(&mut world, &mut schedule, PUSH_FRAME + 1);
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    let (pending, expected, after) = seen[0];
    assert_ne!(pending, bits([0.0; 3]));
    assert_eq!(
        after, expected,
        "the move did not add the pending displacement"
    );
}
