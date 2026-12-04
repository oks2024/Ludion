//! Facade smoke for melee swings: a `MeleeSwing` arc, `melee_step` and
//! `MeleeSwingState::new_hits`, all reachable through `use ludion::prelude::*` alone.

use ludion::prelude::*;

fn start_swing(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() != 0 {
        return;
    }
    let hero = named(world, "hero");
    let swing = MeleeSwing {
        swing: 1,
        shape: Shape::Capsule {
            half_height: 0.5,
            radius: 0.1,
        },
        offset: [0.0, 0.0, 2.0],
        rotation: [90.0, 0.0, 0.0],
        pose: MeleePose::Arc(MeleeArc {
            from_deg: -80.0,
            to_deg: 80.0,
            ticks: 6,
            axis: [0.0, 1.0, 0.0],
            pivot: [0.0; 3],
        }),
        include: LayerSet::default(),
        ignore: LayerSet::default(),
        sensors: false,
        started: false,
    };
    world.insert(hero, swing).unwrap();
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

/// A static sphere at `[x, 0, z]`.
fn dummy(name: &str, x: f32, z: f32) -> String {
    format!(
        "  - name: {name}\n    components:\n      Transform:\n        translation:\n          - {x:?}\n          - 0.0\n          - {z:?}\n      Collider:\n        shape:\n          sphere:\n            radius: 0.3\n        body: static\n"
    )
}

#[test]
fn a_swing_strikes_each_target_once_in_sweep_order_through_the_facade() {
    // On the blade's 2 m circle at -30, 0, 30 and 60 degrees (0 is +Z, +90 is +X).
    let mut scene = String::from(
        "format: 1\nphysics:\n  space: free\nentities:\n  - name: hero\n    components:\n      Transform: {}\n",
    );
    for (name, x, z) in [
        ("a", -1.0, 1.732_050_8),
        ("b", 0.0, 2.0),
        ("c", 1.0, 1.732_050_8),
        ("d", 1.732_050_8, 1.0),
    ] {
        scene.push_str(&dummy(name, x, z));
    }
    let mut engine = Engine::builder()
        .system("start_swing", start_swing)
        .system("melee_step", melee_step)
        .build()
        .expect("the game builds");
    engine.load_inline_scene(&scene).expect("the scene loads");

    let mut struck = Vec::new();
    for _ in 0..8 {
        engine.advance_live();
        let world = engine.world();
        let state = world
            .get::<MeleeSwingState>(named(world, "hero"))
            .unwrap()
            .expect("melee_step wrote the state");
        struck.extend(state.new_hits().iter().map(|hit| hit.entity.unwrap()));
    }
    let world = engine.world();
    let expected: Vec<EntityId> = ["a", "b", "c", "d"]
        .iter()
        .map(|name| named(world, name))
        .collect();
    assert_eq!(struck, expected, "each target once, in sweep order");
}
