//! A panic in a system that takes a resource out of the world leaves that resource usable.

use std::panic::{AssertUnwindSafe, catch_unwind};

use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_projectiles::ProjectileDesc;
use ludion_protocol::Command;
use ludion_spatial::{Body, Collider, Shape, spatial3d};

use crate::components::{NavGroup, NavGroupRoute};
use crate::unwind::{arm, reset_on_unwind};
use crate::{
    Cover, CoverConfig, CoverRequest, CoverThreat, Engine, Nav, NavConfig, NavSteering,
    ProjectileConfig, Projectiles, SightPoint, Transform, TransformHierarchy, cover_candidates,
    cover_update, nav_group_step, nav_steer, nav_update, projectiles_step, spawn_projectile,
};

/// A floor, two walls that give cover and one walker.
const SCENE: &str = "\
format: 1
seed: 1
physics:
  space: free
entities:
  - name: floor
    components:
      Transform:
        translation:
          - 12.0
          - -0.5
          - 12.0
      Collider:
        shape:
          box:
            half_extents:
              - 12.0
              - 0.5
              - 12.0
        body: static
  - name: near wall
    components:
      Transform:
        translation:
          - 6.0
          - 0.75
          - 6.0
      Collider:
        shape:
          box:
            half_extents:
              - 2.0
              - 0.75
              - 0.25
        body: static
  - name: far wall
    components:
      Transform:
        translation:
          - 16.0
          - 0.75
          - 16.0
      Collider:
        shape:
          box:
            half_extents:
              - 2.0
              - 0.75
              - 0.25
        body: static
  - name: walker
    components:
      Transform:
        translation:
          - 3.0
          - 0.0
          - 12.0
      SpatialVolume:
        layers: 2
      NavAgent:
        speed: 3.0
        target:
          - 20.0
          - 0.0
          - 12.0
";

fn engine() -> Engine {
    let mut engine = Engine::builder()
        .nav(NavConfig {
            nx: 48,
            nz: 48,
            y_min: -2.0,
            y_max: 8.0,
            ..NavConfig::default()
        })
        .cover(CoverConfig::default())
        .projectiles(ProjectileConfig::default())
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("nav_update", nav_update)
        .system("nav_group_step", nav_group_step)
        .system("nav_steer", nav_steer)
        .system("cover_update", cover_update)
        .system("projectiles_step", projectiles_step)
        .build()
        .expect("boots");
    engine.load_inline_scene(SCENE).expect("loads");
    engine
}

fn run(engine: &mut Engine, ticks: usize) {
    for _ in 0..ticks {
        engine.advance_live();
        assert_eq!(engine.take_system_panic(), None);
    }
}

/// One tick in which the armed fail point panics in `system`, then `between`, then the resume.
fn panic_in(engine: &mut Engine, system: &'static str, between: impl FnOnce(&mut Engine)) {
    arm(system);
    engine.advance_live();
    let panic = engine.take_system_panic().expect("the armed tick panics");
    assert!(panic.message.contains(system), "{}", panic.message);
    between(engine);
    engine.execute(Command::SimResume).expect("resumes");
}

fn entity(engine: &mut Engine, name: &str) -> EntityId {
    engine
        .world_mut()
        .query_ids::<(&crate::Name,)>()
        .find(|(_, (found,))| found.0 == name)
        .map(|(id, _)| id)
        .expect("a named entity")
}

fn add_block(engine: &mut Engine, at: [f32; 3]) {
    let world = engine.world_mut();
    let id = world.spawn();
    let transform = Transform {
        translation: at,
        ..Transform::default()
    };
    world.insert(id, transform).unwrap();
    let collider = Collider {
        shape: Shape::Box {
            half_extents: [1.0, 1.0, 1.0],
        },
        body: Body::new_static(),
        layer: None,
        sensor: false,
    };
    world.insert(id, collider).unwrap();
}

fn nav(engine: &Engine) -> &Nav {
    engine.world().resource::<Nav>().expect("Nav is kept")
}

#[test]
fn a_panic_par_raises_again_resets_too() {
    let mut items = vec![0u8; 64];
    let caught = catch_unwind(AssertUnwindSafe(|| {
        par::with_threads(4, || {
            reset_on_unwind(&mut items, Vec::clear, |items| {
                par::par_chunks(items, 1, |index, _| assert_ne!(index, 40));
            });
        });
    }));
    assert!(caught.is_err());
    assert!(items.is_empty());
}

#[test]
fn grids_after_a_panic_in_nav_update_equal_a_full_build() {
    let block = [10.0, 1.0, 10.0];
    let mut engine = engine();
    run(&mut engine, 3);
    let mut tuned = nav(&engine).config().clone();
    tuned.max_path_requests_per_tick = 7;
    engine
        .world_mut()
        .resource_mut::<Nav>()
        .unwrap()
        .set_config(tuned.clone())
        .unwrap();
    run(&mut engine, 2);

    // The block dirties a region, and the panic comes with that region half taken up.
    add_block(&mut engine, block);
    // Physics takes the block in at the end of this tick; the next one samples it.
    run(&mut engine, 1);
    panic_in(&mut engine, "nav_update", |engine| {
        assert!(
            nav(engine).grid().is_none(),
            "the written grids are dropped"
        );
        assert_eq!(nav(engine).config(), &tuned);
    });
    run(&mut engine, 2);

    let mut fresh = self::engine();
    add_block(&mut fresh, block);
    run(&mut fresh, 3);
    let (kept, built) = (nav(&engine).grid(), nav(&fresh).grid());
    assert!(kept.unwrap().same_content(built.unwrap()));
}

#[test]
fn agents_steer_after_a_panic_in_nav_steer() {
    let mut engine = engine();
    run(&mut engine, 3);
    panic_in(&mut engine, "nav_steer", |engine| {
        assert!(nav(engine).grid().is_some());
        let walker = entity(engine, "walker");
        let world = engine.world_mut();
        world
            .get_mut::<NavSteering>(walker)
            .unwrap()
            .unwrap()
            .velocity = [0.0; 3];
    });
    run(&mut engine, 2);
    let walker = entity(&mut engine, "walker");
    let steering = engine.world().get::<NavSteering>(walker).unwrap().unwrap();
    assert!(steering.velocity[0] > 1.0, "{:?}", steering.velocity);
}

#[test]
fn a_group_is_routed_after_a_panic_in_nav_group_step() {
    let mut engine = engine();
    run(&mut engine, 3);
    let world = engine.world_mut();
    let unit = world.spawn();
    let at = Transform {
        translation: [3.0, 0.0, 20.0],
        ..Transform::default()
    };
    world.insert(unit, at).unwrap();
    let group: NavGroup = serde_json::from_value(serde_json::json!({
        "goal": { "at": [20.0, 0.0, 20.0] },
        "speed": 3.0
    }))
    .unwrap();
    world.insert(unit, group).unwrap();
    // `nav_update`, earlier in the tick, builds the coarse layer a group needs.
    panic_in(&mut engine, "nav_group_step", |engine| {
        assert!(nav(engine).sector_graph("").is_some());
    });
    run(&mut engine, 3);
    let route = engine.world().get::<NavGroupRoute>(unit).unwrap();
    assert!(route.is_some_and(|route| !route.waypoints.is_empty()));
}

fn everywhere() -> CoverRequest {
    CoverRequest::new(
        [12.0, 0.0, 12.0],
        [-50.0; 3],
        [50.0; 3],
        vec![CoverThreat {
            eye: [12.0, 1.6, 0.0],
            entity: None,
        }],
        vec![vec![SightPoint {
            offset: [0.0, 1.6, 0.0],
            blocked_by: vec!["default".to_owned()].into(),
        }]],
    )
}

#[test]
fn cover_after_a_panic_in_an_update_equals_an_uninterrupted_run() {
    let (mut kept, mut uninterrupted) = (engine(), engine());
    for engine in [&mut kept, &mut uninterrupted] {
        run(engine, 3);
        let cover = engine.world_mut().resource_mut::<Cover>().unwrap();
        let mut tuned = cover.config().clone();
        tuned.spot_spacing = 1.3;
        cover.set_config(tuned).unwrap();
        run(engine, 2);
        // Fewer places than the index of the last update holds.
        let wall = entity(engine, "near wall");
        engine.world_mut().despawn(wall).unwrap();
        // Physics drops the wall at the end of this tick; the next one derives without it.
        run(engine, 1);
    }

    panic_in(&mut kept, "cover_update", |engine| {
        let cover = engine.world().resource::<Cover>().expect("Cover is kept");
        assert_eq!(cover.config().spot_spacing, 1.3);
        assert!(cover.places_in([-50.0; 3], [50.0; 3]).is_empty());
        cover_candidates(engine.world(), &everywhere()).expect("a query answers");
    });
    run(&mut kept, 3);
    run(&mut uninterrupted, 4);

    let places = |engine: &Engine| {
        engine
            .world()
            .resource::<Cover>()
            .unwrap()
            .places()
            .to_vec()
    };
    assert!(!places(&kept).is_empty());
    assert_eq!(places(&kept), places(&uninterrupted));
}

#[test]
fn shots_survive_a_panic_in_projectiles_step() {
    let mut engine = engine();
    run(&mut engine, 2);
    let mut shot = ProjectileDesc::new([2.0, 5.0, 2.0], [1.0, 0.0, 0.0]);
    shot.lifetime = 30.0;
    let id = spawn_projectile(engine.world_mut(), shot).expect("the pool has room");
    run(&mut engine, 2);

    let resource = |engine: &Engine| {
        let res = engine.world().resource::<Projectiles>().expect("kept");
        (
            res.pool().position(id).expect("the shot lives"),
            res.config().clone(),
        )
    };
    let before = resource(&engine);
    panic_in(&mut engine, "projectiles_step", |engine| {
        assert_eq!(resource(engine), before);
    });
    run(&mut engine, 2);
    assert!(resource(&engine).0[0] > before.0[0]);
}
