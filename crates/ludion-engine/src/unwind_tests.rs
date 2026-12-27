//! A panic in a system that takes a resource out of the world leaves that resource usable.

use std::panic::{AssertUnwindSafe, catch_unwind};

use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_core::time::{FrameIndex, GameClock};
use ludion_ecs::{SystemCtx, World};
use ludion_projectiles::ProjectileDesc;
use ludion_protocol::Command;
use ludion_spatial::{Body, Collider, Shape, spatial3d};
use ludion_testkit::{ScratchDir, Scratched};

use crate::animation_events::{AnimationLibrary, AnimationWalk};
use crate::components::{
    Animation, AnimationLayer, AnimationLayers, BlendClock, Mesh, NavGroup, NavGroupRoute, Sprite,
};
use crate::prefab::PrefabInstance;
use crate::sequences::SequenceBound;
use crate::unwind::{arm, reset_on_unwind};
use crate::{AnimationEvents, animation_events, blend_clocks};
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

const BODY: &str = "format: 1\nkind: part\nsize:\n  - 1\n  - 1\n  - 1\nslices:\n  -\n    - \"A\"\n";

/// A one-second loop with `mark` at 0.51.
const LAP: &str = "\
format: 1
kind: animation
name: lap
duration: 1.0
loop: true
events:
  - t: 0.51
    name: mark
tracks:
  body:
    rotation:
      - t: 0.0
        v:
          - 0.0
          - 0.0
          - 0.0
      - t: 1.0
        v:
          - 90.0
          - 0.0
          - 0.0
";

const LAPPER_ASSEMBLY: &str = "\
format: 1
kind: assembly
name: fixture
size:
  - 1
  - 1
  - 1
palette:
  A:
    color:
      - 1.0
      - 0.0
      - 0.0
      - 1.0
parts:
  - name: body
    file: parts/body.part.yaml
    place:
      - 0
      - 0
      - 0
clips:
  lap: anims/lap.anim.yaml
  flash: anims/flash.anim.yaml
";

/// A one-second one-shot with an event at its start and one halfway.
const FLASH: &str = "\
format: 1
kind: animation
name: flash
duration: 1.0
loop: false
events:
  - t: 0.0
    name: start
  - t: 0.5
    name: mid
tracks:
  body:
    rotation:
      - t: 0.0
        v:
          - 0.0
          - 0.0
          - 0.0
";

const LAPPER_SCENE: &str = "\
format: 1
seed: 1
entities:
  - name: lapper
    components:
      Mesh:
        shape:
          assembly: models/fixture.assembly.yaml
      Animation:
        clip: lap
";

#[derive(Default)]
struct Fired(Vec<u64>);

/// Notes the frame of every event, after `animation_events`.
fn note_events(world: &mut World, ctx: &SystemCtx) {
    let count = world
        .resource::<AnimationEvents>()
        .map_or(0, |events| events.iter().count());
    if let Some(fired) = world.resource_mut::<Fired>() {
        fired
            .0
            .extend(std::iter::repeat_n(ctx.frame.as_u64(), count));
    }
}

fn lapper(bound: bool) -> Scratched<Engine> {
    let dir = ScratchDir::new("unwind-lapper");
    for (rel, text) in [
        ("models/fixture.assembly.yaml", LAPPER_ASSEMBLY),
        ("models/parts/body.part.yaml", BODY),
        ("models/anims/lap.anim.yaml", LAP),
        ("models/anims/flash.anim.yaml", FLASH),
    ] {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().expect("a parent")).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let mut engine = Engine::builder()
        .project_root(&*dir)
        .system("animation_events", animation_events)
        .query::<(&Animation, &Mesh)>()
        .query::<(&Animation, &Sprite)>()
        .query::<(&Animation, &PrefabInstance)>()
        .system("note_events", note_events)
        .build()
        .expect("boots");
    engine.load_inline_scene(LAPPER_SCENE).expect("loads");
    engine.world_mut().insert_resource(Fired::default());
    if bound {
        let id = entity(&mut engine, "lapper");
        // Its own clock reads the sim frame, as the unheld game clock does.
        let marker = SequenceBound {
            player: id,
            bound_sim: FrameIndex::ZERO,
            bound_game: 0,
        };
        engine.world_mut().insert(id, marker).unwrap();
    }
    dir.holding(engine)
}

/// The frames an event fired on over 120 ticks, `animation_events` panicking on the tick of frame
/// `panic_at`.
fn fired_with_a_panic_at(bound: bool, panic_at: Option<u64>) -> Vec<u64> {
    fired_over_120_ticks(lapper(bound), 1.0, panic_at)
}

fn fired_over_120_ticks(
    mut engine: Scratched<Engine>,
    scale: f32,
    panic_at: Option<u64>,
) -> Vec<u64> {
    for frame in 0..120 {
        let clock = engine.world_mut().resource_mut::<GameClock>();
        clock.expect("the engine installs the clock").scale(scale);
        if Some(frame) == panic_at {
            panic_in(&mut engine, "animation_events", |engine| {
                let world = engine.world();
                assert!(world.resource::<AnimationLibrary>().is_some());
                let walk = world
                    .resource::<AnimationWalk>()
                    .expect("the record is kept");
                assert!(walk.clips.iter().all(|c| c.clip == "lap"), "{walk:?}");
            });
        } else {
            run(&mut engine, 1);
        }
    }
    engine.world().resource::<Fired>().unwrap().0.clone()
}

#[test]
fn a_panic_in_animation_events_costs_that_ticks_events_alone() {
    let whole = fired_with_a_panic_at(false, None);
    assert_eq!(whole.len(), 2, "{whole:?}");
    let due = whole[0];
    assert_eq!(fired_with_a_panic_at(false, Some(due - 1)), whole);
    assert_eq!(fired_with_a_panic_at(false, Some(due + 1)), whole);
    assert_eq!(fired_with_a_panic_at(false, Some(due)), whole[1..]);
}

#[test]
fn a_bound_entity_fires_the_panicked_ticks_event_a_tick_late() {
    let whole = fired_with_a_panic_at(true, None);
    assert_eq!(whole.len(), 2, "{whole:?}");
    let due = whole[0];
    assert_eq!(fired_with_a_panic_at(true, Some(due - 1)), whole);
    assert_eq!(fired_with_a_panic_at(true, Some(due)), [due + 1, whole[1]]);
}

#[test]
fn a_slowed_base_clip_fires_the_panicked_ticks_event_a_tick_late() {
    let fired = |panic_at| fired_over_120_ticks(lapper(false), 0.5, panic_at);
    let whole = fired(None);
    assert_eq!(whole.len(), 1, "{whole:?}");
    let due = whole[0];
    assert!(due > 60, "the game clock runs at half speed: {due}");
    assert_eq!(fired(Some(due)), [due + 1]);
}

#[test]
fn a_layer_started_on_the_panicked_tick_loses_its_first_event() {
    const START: u64 = 10;
    let flashing = || {
        let mut engine = lapper(false);
        let id = entity(&mut engine, "lapper");
        let world = engine.world_mut();
        // The layer alone fires: the base clip is cleared.
        world.component_mut::<Animation>(id).unwrap().clip.clear();
        let layer = AnimationLayer {
            name: "over".into(),
            clip: "flash".into(),
            weight: 1.0,
            started: FrameIndex::new(START),
            events: true,
            ..AnimationLayer::default()
        };
        let layers = AnimationLayers {
            layers: vec![layer],
        };
        world.insert(id, layers).unwrap();
        engine
    };
    let whole = fired_over_120_ticks(flashing(), 1.0, None);
    assert_eq!(whole, [START, START + 30, START + 60]);
    assert_eq!(
        fired_over_120_ticks(flashing(), 1.0, Some(START)),
        whole[1..]
    );
}

/// Two runners on a blend space of the gallery mannequin's clips.
const BLENDED: &str = "\
format: 1
kind: assembly
name: blended
mesh: \"../meshes/skin-mannequin.mesh.yaml\"
clips:
  idle:
    clip: \"../clips/idle.anim.yaml\"
  run:
    clip: \"../clips/run.anim.yaml\"
blends:
  locomotion:
    points:
      - clip: idle
        at: 0.0
      - clip: run
        at: 5.0
";

const BLENDED_SCENE: &str = "\
format: 1
seed: 1
entities:
  - name: first
    components:
      Mesh:
        shape:
          assembly: characters/blended.assembly.yaml
      Animation:
        clip: locomotion
  - name: second
    components:
      Mesh:
        shape:
          assembly: characters/blended.assembly.yaml
      Animation:
        clip: locomotion
";

fn blended() -> Scratched<Engine> {
    let dir = ScratchDir::new("unwind-blended");
    for sub in ["characters", "meshes", "clips"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
    }
    let gallery = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery");
    for file in [
        "meshes/skin-mannequin.mesh.yaml",
        "clips/idle.anim.yaml",
        "clips/run.anim.yaml",
    ] {
        std::fs::copy(gallery.join(file), dir.join(file)).unwrap();
    }
    std::fs::write(dir.join("characters/blended.assembly.yaml"), BLENDED).unwrap();
    let mut engine = Engine::builder()
        .project_root(&*dir)
        .system("blend_clocks", blend_clocks)
        .query::<(&Animation, &Mesh)>()
        .query::<(&Animation, &PrefabInstance)>()
        .query::<(&mut BlendClock,)>()
        .build()
        .expect("boots");
    engine.load_inline_scene(BLENDED_SCENE).expect("loads");
    dir.holding(engine)
}

#[test]
fn blends_go_on_after_a_panic_in_blend_clocks() {
    let mut engine = blended();
    let ids = [entity(&mut engine, "first"), entity(&mut engine, "second")];
    run(&mut engine, 5);
    panic_in(&mut engine, "blend_clocks", |engine| {
        assert!(engine.world().resource::<AnimationLibrary>().is_some());
    });
    let phase = |engine: &Engine, id| engine.world().component::<BlendClock>(id).unwrap().phase;
    let before = ids.map(|id| phase(&engine, id));
    run(&mut engine, 1);
    for (id, was) in ids.into_iter().zip(before) {
        assert!(phase(&engine, id) != was, "{id} stands");
    }
}
