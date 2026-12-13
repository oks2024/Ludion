//! The engine at ±50 km: `Parent` composition, plain `Transform` integration, muzzle convergence
//! and a mixed scene's `WorldHash` across thread counts. Positions are compared relative to the
//! place in f64.

use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_ecs::{Parent, SystemCtx, World};
use ludion_engine::{
    Engine, Name, NavConfig, NavSteering, ProjectileConfig, ProjectileVisual, ProjectileVisuals,
    Projectiles, Transform, TransformHierarchy, nav_steer, nav_update, projectiles_step,
    spawn_projectile, world_transform,
};
use ludion_physics::{ThrustIntent, ThrustLinear, ThrustMotor, move_thrust};
use ludion_projectiles::ProjectileDesc;
use ludion_spatial::spatial3d;

/// The origin first: every row is compared with it.
const PLACES: [[f32; 3]; 9] = [
    [0.0, 0.0, 0.0],
    [49_999.713, 0.0, 0.0],
    [-49_999.713, 0.0, 0.0],
    [0.0, 49_999.713, 0.0],
    [0.0, -49_999.713, 0.0],
    [0.0, 0.0, 49_999.713],
    [0.0, 0.0, -49_999.713],
    [49_999.713, 10_000.37, -49_999.713],
    [-49_152.0, -10_000.37, 49_152.0],
];

const DT: f32 = 1.0 / 60.0;

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// `p - base` in f64, exact for f32 inputs.
fn rel(p: [f32; 3], base: [f32; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| f64::from(p[i]) - f64::from(base[i]))
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3)
        .map(|i| (a[i] - b[i]) * (a[i] - b[i]))
        .sum::<f64>()
        .sqrt()
}

/// Rewrites every `key: [a, b]` line to the block style scene files require.
fn blockify(scene: &str) -> String {
    let mut out = String::new();
    for line in scene.lines() {
        match line.split_once(": [") {
            Some((key, rest)) if rest.ends_with(']') => {
                let indent = key.len() - key.trim_start().len() + 2;
                out += &format!("{key}:\n");
                for item in rest.trim_end_matches(']').split(", ") {
                    out += &format!("{:indent$}- {item}\n", "");
                }
            }
            _ => {
                out += line;
                out.push('\n');
            }
        }
    }
    out
}

/// A root at `base`, a child 2 m along its x and a grandchild off that, every level rotated.
fn hierarchy(base: [f32; 3]) -> (Engine, EntityId, EntityId) {
    let mut engine = Engine::builder().build().unwrap();
    engine
        .load_inline_scene("format: 1\nseed: 1\nentities: []\n")
        .unwrap();
    let w = engine.world_mut();
    let root = w.spawn();
    let child = w.spawn();
    let leaf = w.spawn();
    for (e, translation, rotation) in [
        (root, base, [0.0, 30.0, 0.0]),
        (child, [2.0, 0.0, 0.0], [0.0, 15.0, 0.0]),
        (leaf, [0.0, 0.5, 1.0], [0.0; 3]),
    ] {
        let transform = Transform {
            translation,
            rotation,
            ..Transform::default()
        };
        w.insert(e, transform).unwrap();
        w.insert(e, Name(format!("e{}", e.index()))).unwrap();
    }
    w.insert(child, Parent(root)).unwrap();
    w.insert(leaf, Parent(child)).unwrap();
    (engine, child, leaf)
}

#[test]
fn parent_chains_compose_and_move_the_same_under_a_far_root() {
    let mut origin = None;
    for base in PLACES {
        let (mut engine, child, leaf) = hierarchy(base);
        let leaf_at = |engine: &Engine| {
            let world = world_transform(engine.world(), leaf).unwrap();
            rel(world.trs.translation, base)
        };
        let start = leaf_at(&engine);
        for _ in 0..600 {
            let t = engine.world_mut().get_mut::<Transform>(child);
            t.unwrap().unwrap().translation[0] += 0.01 * DT;
        }
        let local = engine.world().get::<Transform>(child).unwrap().unwrap();
        let local = local.translation.map(f32::to_bits);
        let (reference, reference_local) = *origin.get_or_insert((start, local));
        let error = dist(start, reference);
        println!("parent chain {base:?} | {:.3} mm", error * 1000.0);
        assert_eq!(local, reference_local, "{base:?}: local motion differs");
        assert!(error <= 0.002, "{base:?}: leaf off by {error} m");
    }
}

/// `translation += v * dt` is not engine code; this pins the thresholds `f32` gives it at 50 km: a
/// speed under 0.12 m/s rounds away, one from 1.2 m/s up keeps within 10 %.
#[test]
fn plain_transform_integration_has_a_threshold_at_50_km() {
    for base in PLACES {
        let axis = (0..3).fold(0, |best, i| {
            if base[i].abs() > base[best].abs() {
                i
            } else {
                best
            }
        });
        let out_there = base[axis].abs() > 32_768.0;
        let errors = [0.1f32, 1.2].map(|v| {
            let mut t = Transform {
                translation: base,
                ..Transform::default()
            };
            for _ in 0..600 {
                t.translation[axis] += v * DT;
            }
            let moved = f64::from(t.translation[axis]) - f64::from(base[axis]);
            let asked = f64::from(v) * 10.0;
            (moved - asked) / asked * 100.0
        });
        println!(
            "integration {base:?} | 0.1 m/s {:+.1} % | 1.2 m/s {:+.1} %",
            errors[0], errors[1]
        );
        assert!(errors[1].abs() <= 10.0, "{base:?}: 1.2 m/s {} %", errors[1]);
        if out_there {
            assert!(errors[0] <= -99.0, "{base:?}: 0.1 m/s moved");
        } else {
            assert!(errors[0].abs() <= 1.0, "{base:?}: 0.1 m/s {} %", errors[0]);
        }
    }
}

/// The drawn start, relative to `base`, of a `from_muzzle` shot: a first-person camera 1.6 m up and
/// yawed 30 degrees, the muzzle a viewmodel child of it.
fn muzzle_start(base: [f32; 3]) -> [f64; 3] {
    let [cx, cy, cz] = add(base, [0.0, 1.6, 0.0]);
    let [hx, hy, hz] = base;
    let scene = format!(
        "format: 1\nseed: 1\nentities:\n  - name: camera\n    components:\n      Transform:\n        translation: [{cx:?}, {cy:?}, {cz:?}]\n        rotation: [0.0, 30.0, 0.0]\n      Camera: {{}}\n      CameraRig:\n        target:\n          index: 1\n          generation: 0\n        rig:\n          mode:\n            first_person: {{}}\n  - name: hero\n    components:\n      Transform:\n        translation: [{hx:?}, {hy:?}, {hz:?}]\n  - name: muzzle\n    presentation: true\n    components:\n      Parent:\n        index: 0\n        generation: 0\n      Transform:\n        translation: [0.2, -0.2, -0.7]\n      Viewmodel: {{}}\n"
    );
    let visuals = ProjectileVisuals {
        muzzle: Some("muzzle".to_string()),
        fallback: ProjectileVisual {
            from_muzzle: true,
            ..ProjectileVisual::default()
        },
        ..ProjectileVisuals::default()
    };
    let mut engine = Engine::builder()
        .projectiles(ProjectileConfig {
            capacity: 8,
            ..ProjectileConfig::default()
        })
        .projectile_visuals(visuals)
        .build()
        .unwrap();
    engine.load_inline_scene(&blockify(&scene)).unwrap();
    engine.extract_present_scene().unwrap();
    engine
        .world_mut()
        .resource_mut::<Projectiles>()
        .unwrap()
        .spawn(ProjectileDesc::new(
            add(base, [0.0, 1.6, -5.0]),
            [0.0, 0.0, -50.0],
        ))
        .unwrap();
    let (drawn, _) = engine.extract_present_scene().unwrap();
    // Drawn positions are relative to the scene's render origin.
    let c = drawn.particles.last().unwrap().center;
    let (c, o) = (c.to_array(), drawn.origin.to_array());
    [0, 1, 2].map(|i| f64::from(c[i]) + f64::from(o[i]) - f64::from(base[i]))
}

#[test]
fn muzzle_convergence_starts_where_it_does_at_the_origin() {
    let origin = muzzle_start(PLACES[0]);
    for base in PLACES {
        let error = dist(muzzle_start(base), origin);
        println!("muzzle {base:?} | {:.3} mm", error * 1000.0);
        assert!(error <= 0.003, "{base:?}: muzzle start off by {error} m");
    }
}

/// A floor, a falling pile, ten nav agents and a thrust craft around `base`.
fn mixed_scene(base: [f32; 3]) -> String {
    let at = |p: [f32; 3]| {
        let [x, y, z] = add(base, p);
        format!("[{x:?}, {y:?}, {z:?}]")
    };
    let mut s = String::from("format: 1\nseed: 9\nphysics:\n  space: free\nentities:\n");
    s += &format!(
        "  - name: ground\n    components:\n      Transform:\n        translation: {}\n      Collider:\n        shape:\n          box:\n            half_extents: [20.0, 0.5, 20.0]\n        body: static\n",
        at([0.0, -0.5, 0.0])
    );
    for i in 0..40 {
        let p = [
            (i % 4) as f32 * 0.52,
            0.5 + (i / 4) as f32 * 0.55,
            (i % 3) as f32 * 0.07,
        ];
        s += &format!(
            "  - name: box{i}\n    components:\n      Transform:\n        translation: {}\n      Collider:\n        shape:\n          box:\n            half_extents: [0.25, 0.25, 0.25]\n        body:\n          rigid:\n            mass: 1.0\n      Velocity: {{}}\n",
            at(p)
        );
    }
    for i in 0..10 {
        s += &format!(
            "  - name: a{i}\n    components:\n      Transform:\n        translation: {}\n      SpatialVolume:\n        layers: 2\n      NavAgent:\n        speed: 3.0\n        neighbor_layers: 2\n        target: {}\n",
            at([-10.0 + i as f32 * 0.4, 0.0, -6.0]),
            at([10.0, 0.0, 8.0])
        );
    }
    s += &format!(
        "  - name: craft\n    components:\n      Transform:\n        translation: {}\n      Collider:\n        shape:\n          sphere:\n            radius: 0.5\n        body: kinematic\n      ThrustMotor: {{}}\n",
        at([-8.0, 1.0, 0.0])
    );
    s
}

/// Walks the agents along their steering, flies the craft and fires a shot every ten ticks.
fn drive(base: [f32; 3], world: &mut World, ctx: &SystemCtx) {
    let moves: Vec<_> = world
        .query_ids::<(&Transform, &NavSteering)>()
        .map(|(id, (t, s))| (id, t.translation, s.velocity))
        .collect();
    for (id, at, v) in moves {
        let next = [at[0] + v[0] * ctx.dt, at[1], at[2] + v[2] * ctx.dt];
        world.get_mut::<Transform>(id).unwrap().unwrap().translation = next;
    }
    let craft: Vec<_> = world
        .query_ids::<(&ThrustMotor,)>()
        .map(|(id, _)| id)
        .collect();
    for id in craft {
        let intent = ThrustIntent {
            linear: ThrustLinear::Velocity([2.0, 0.0, 0.05]),
            ..ThrustIntent::default()
        };
        // The first tick has no physics world yet.
        let _ = move_thrust::<Transform>(world, id, intent);
    }
    let tick = ctx.frame.as_u64();
    if tick.is_multiple_of(10) {
        let from = add(base, [-6.0, 1.0, (tick % 70) as f32 * 0.01]);
        let _ = spawn_projectile(world, ProjectileDesc::new(from, [30.0, -0.5, 0.0]));
    }
}

fn hash_trace(base: [f32; 3]) -> Vec<u64> {
    let config = NavConfig {
        origin: [base[0] - 16.0, base[2] - 16.0],
        nx: 32,
        nz: 32,
        y_min: base[1] - 2.0,
        y_max: base[1] + 8.0,
        ..NavConfig::default()
    };
    let mut engine = Engine::builder()
        .nav(config)
        .projectiles(ProjectileConfig {
            capacity: 64,
            ..ProjectileConfig::default()
        })
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("nav_update", nav_update)
        .system("nav_steer", nav_steer)
        .system("projectiles_step", projectiles_step)
        .system("drive", move |world, ctx| drive(base, world, ctx))
        .build()
        .unwrap();
    engine
        .load_inline_scene(&blockify(&mixed_scene(base)))
        .unwrap();
    (0..300)
        .map(|_| {
            engine.advance_live();
            engine.world_hash().unwrap().as_u64()
        })
        .collect()
}

#[test]
fn a_mixed_scene_hashes_the_same_at_any_thread_count_far_out() {
    for base in [[-49_999.713, 0.0, 49_999.713], [0.0, 49_999.713, 0.0]] {
        let first = par::with_threads(1, || hash_trace(base));
        let changes = first.windows(2).filter(|w| w[0] != w[1]).count();
        assert!(changes > 100, "{base:?}: the scene hardly moves");
        for n in [1, 2, 8] {
            let other = par::with_threads(n, || hash_trace(base));
            assert!(other == first, "{base:?}: {n} threads diverge");
        }
    }
}
