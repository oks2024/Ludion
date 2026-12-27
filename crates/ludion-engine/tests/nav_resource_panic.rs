//! A panic in a navigation system leaves the `Nav` resource in the world: after the fault is
//! corrected and the sim resumes, agents steer as before.

use ludion_core::ids::EntityId;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{Engine, Nav, NavAgent, NavSteering};
use ludion_protocol::Command;

use crate::nav::{agent, config, ground, mover, run, scene, seq, steering_builder, target_yaml};

/// The frame the standing agent's speed goes bad on.
const DOOM: u64 = 5;

/// Where the standing agent stands and wants to be.
const POST: [f32; 3] = [9.2, 0.0, 12.1];

/// A game's divide by zero: the standing agent's speed is NaN.
fn spoil(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() != DOOM {
        return;
    }
    set_standing_speed(world, f32::NAN);
}

fn set_standing_speed(world: &mut World, speed: f32) {
    let ids: Vec<EntityId> = world
        .query_ids::<(&NavAgent,)>()
        .filter(|(_, (agent,))| agent.target == POST)
        .map(|(id, _)| id)
        .collect();
    for id in ids {
        world.get_mut::<NavAgent>(id).unwrap().unwrap().speed = speed;
    }
}

fn walker(n: usize, at: [f32; 3], goal: [f32; 3]) -> String {
    let fields = format!(
        "        speed: 3.0\n        neighbor_layers: 2\n{}        avoidance: {{}}\n",
        target_yaml(goal)
    );
    agent(n, at, &fields)
}

/// A walker heading past an agent that stands inside an obstacle.
fn engine() -> Engine {
    let mut engine = steering_builder()
        .nav(config())
        .system("spoil", spoil)
        .system("mover", mover)
        .build()
        .expect("boots");
    let yaml = scene(&[ground()])
        + &walker(0, [8.0, 0.0, 12.0], [16.0, 0.0, 12.0])
        + &walker(1, POST, POST)
        + "  - name: crate\n    components:\n      Transform:\n        translation:\n"
        + &seq([POST[0] + 0.3, POST[1], POST[2]], 10)
        + "      NavObstacle:\n        radius: 0.5\n";
    engine.load_inline_scene(&yaml).unwrap();
    engine
}

#[test]
fn nav_is_still_there_after_a_panic_in_navigation() {
    let mut engine = engine();
    run(&mut engine, DOOM as usize + 3);
    let panic = engine.take_system_panic().expect("navigation panics");
    println!("{panic}");
    assert!(
        engine.world().resource::<Nav>().is_some(),
        "Nav was dropped"
    );

    set_standing_speed(engine.world_mut(), 3.0);
    // The components keep the last steering written; only a new one may pass.
    let steered: Vec<EntityId> = engine
        .world_mut()
        .query_ids::<(&NavSteering,)>()
        .map(|(id, _)| id)
        .collect();
    for id in steered {
        let world = engine.world_mut();
        world.get_mut::<NavSteering>(id).unwrap().unwrap().velocity = [0.0; 3];
    }
    engine.execute(Command::SimResume).expect("resumes");
    run(&mut engine, 2);
    let steering = engine
        .world_mut()
        .query_ids::<(&NavSteering,)>()
        .any(|(_, (s,))| s.velocity[0].abs() > 0.5);
    assert!(steering, "no agent steers after the resume");
}
