//! The cost of `move_thrust` for 48 bodies: `free`, spread out with nothing near, and `near`, each
//! pressed into a floor and a wall of static boxes it keeps sliding along. Times the loop of
//! `move_thrust` calls and, apart, the `schedule.run` that follows it. Times are observation-only
//! (no assert); the asserts only check that the work was real. Ignored by default; run it
//! explicitly, in release:
//!
//! ```text
//! cargo test -p ludion-physics --release --test thrust_bench -- --ignored --nocapture
//! ```

#[allow(dead_code)]
mod common;

use std::time::Instant;

use common::TestPose;
use ludion_core::ids::EntityId;
use ludion_core::time::{FrameIndex, GameClock, TickRate};
use ludion_ecs::{Schedule, SystemCtx, SystemPanic, World};
use ludion_physics::{
    NoParent, PhysicsSettings, PhysicsSpace, ThrustIntent, ThrustLinear, ThrustMotor, install,
    move_thrust,
};
use ludion_spatial::{Body, Collider, Shape};

const BODIES: usize = 48;
const WARMUP: usize = 120;
const TICKS: usize = 600;
/// Metres between neighbouring lanes.
const LANE: f32 = 30.0;
/// The length of one static box along a lane, and the boxes per lane: enough for the whole run.
const TILE: f32 = 2.0;
const TILES: usize = 40;
const HALF: [f32; 3] = [0.5, 0.3, 0.6];

#[allow(clippy::disallowed_methods)]
fn now() -> Instant {
    Instant::now()
}

#[allow(clippy::disallowed_methods)]
fn us(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1e6
}

/// Nearest-rank percentile of sorted `v`.
fn pct(v: &[f64], p: f64) -> f64 {
    let rank = ((p / 100.0) * v.len() as f64).ceil().max(1.0) as usize;
    v[rank - 1]
}

struct Scene {
    world: World,
    schedule: Schedule,
    frame: u64,
}

impl Scene {
    fn new() -> Scene {
        let mut world = World::new();
        world.insert_resource(GameClock::default());
        let mut schedule = Schedule::new();
        let settings = PhysicsSettings {
            gravity: [0.0; 3],
            ..PhysicsSettings::new(PhysicsSpace::Free)
        };
        install::<TestPose, NoParent>(&mut schedule, settings);
        let mut scene = Scene {
            world,
            schedule,
            frame: 0,
        };
        scene.step();
        scene
    }

    fn step(&mut self) {
        let clock = *self.world.resource::<GameClock>().unwrap();
        let ctx =
            SystemCtx::new(FrameIndex::new(self.frame), TickRate::DEFAULT).with_clock(&clock, true);
        self.schedule.run(&mut self.world, &ctx);
        if let Some(panic) = self.world.resource::<SystemPanic>() {
            panic!("{} panicked: {}", panic.system, panic.message);
        }
        self.frame += 1;
    }

    fn solid(&mut self, at: [f32; 3], half: [f32; 3], body: Body) -> EntityId {
        let entity = self.world.spawn();
        self.world.insert(entity, TestPose::at(at)).unwrap();
        self.world
            .insert(
                entity,
                Collider {
                    shape: Shape::Box { half_extents: half },
                    body,
                    layer: None,
                    sensor: false,
                },
            )
            .unwrap();
        entity
    }
}

fn run(name: &str, near: bool) {
    let mut scene = Scene::new();
    let motor = ThrustMotor {
        max_speed: 6.0,
        acceleration: 20.0,
        strafe_acceleration: 20.0,
        lift_acceleration: 20.0,
        ..ThrustMotor::default()
    };
    let bodies: Vec<EntityId> = (0..BODIES)
        .map(|i| {
            let z = i as f32 * LANE;
            // A skin above the floor's top and clear of the wall's face.
            let body = scene.solid([0.0, 0.31, z], HALF, Body::new_kinematic());
            scene.world.insert(body, motor.clone()).unwrap();
            if near {
                for tile in 0..TILES {
                    let x = tile as f32 * TILE;
                    scene.solid([x, -0.5, z], [TILE / 2.0, 0.5, 2.0], Body::new_static());
                    let wall = z - HALF[2] - 0.02 - 0.5;
                    scene.solid([x, 1.0, wall], [TILE / 2.0, 1.0, 0.5], Body::new_static());
                }
            }
            body
        })
        .collect();
    scene.step();

    // Along the lane; a near body also pushes into its wall and its floor.
    let velocity = if near {
        [5.0, -1.0, -2.0]
    } else {
        [5.0, 0.0, 0.0]
    };
    let intent = ThrustIntent {
        linear: ThrustLinear::Velocity(velocity),
        ..ThrustIntent::default()
    };
    let mut moves = Vec::with_capacity(TICKS);
    let mut steps = Vec::with_capacity(TICKS);
    let mut touching = 0usize;
    let mut moved = 0.0_f64;
    for tick in 0..WARMUP + TICKS {
        scene.world.resource_mut::<GameClock>().unwrap().advance();
        let mut reports = Vec::with_capacity(BODIES);
        let start = now();
        for &body in &bodies {
            reports.push(move_thrust::<TestPose>(&mut scene.world, body, intent).expect("moves"));
        }
        let loop_us = us(start);
        let start = now();
        scene.step();
        let step_us = us(start);
        if tick < WARMUP {
            continue;
        }
        moves.push(loop_us / BODIES as f64);
        steps.push(step_us);
        touching += reports.iter().filter(|r| !r.contacts.is_empty()).count();
        moved += reports.iter().map(|r| f64::from(r.moved[0])).sum::<f64>();
    }
    moves.sort_by(f64::total_cmp);
    steps.sort_by(f64::total_cmp);
    let in_contact = touching as f64 / TICKS as f64;
    let travelled = moved / BODIES as f64;
    if near {
        assert!(
            in_contact >= BODIES as f64 / 2.0,
            "{in_contact} bodies in contact on an average tick"
        );
    } else {
        assert_eq!(touching, 0, "a free body met something");
    }
    assert!(travelled > 20.0, "the bodies moved {travelled} m");
    println!(
        "  {name}: move_thrust per body  median {:.3} us  p99 {:.3} us  ({in_contact:.1} of {BODIES} in contact per tick, {travelled:.1} m each)",
        pct(&moves, 50.0),
        pct(&moves, 99.0)
    );
    println!(
        "  {name}: schedule.run per tick median {:.1} us  p99 {:.1} us",
        pct(&steps, 50.0),
        pct(&steps, 99.0)
    );
}

#[test]
#[ignore = "release-mode benchmark; run explicitly"]
fn thrust_bench() {
    let build = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    println!(
        "thrust bench, {BODIES} bodies, {TICKS} ticks after {WARMUP}, {build}, {} threads (development figure, unpinned)",
        ludion_core::par::threads()
    );
    run("free", false);
    run("near", true);
}
