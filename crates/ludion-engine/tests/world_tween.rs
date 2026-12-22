//! World `Tween` resolved in extract: a presentation sprite follows a `Playhead` the game drives
//! either way, nothing reaches the sim hash, and the cases it cannot apply are reported. Every case
//! extracts through `Engine::extract_present_scene`; none needs a GPU.

use ludion_core::codes::code;
use ludion_core::diagnostics::DiagnosticCode;
use ludion_core::ids::EntityId;
use ludion_core::time::TickRate;
use ludion_ecs::{Parent, SystemCtx, World};
use ludion_engine::tween::tween_sample;
use ludion_engine::{
    Diagnostics, Engine, Mesh, MeshSource, Name, PlaybackClock, Playhead, Sprite, Transform, Tween,
    TweenField,
};
use ludion_protocol::Command;
use ludion_protocol::command::SimStepParams;
use ludion_renderer::{MeshInstance, MeshShape, SpriteInstance};
use serde_json::json;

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

/// An engine whose presentation system advances every `Playhead` by `rate` per tick.
fn engine(rate: f64) -> Engine {
    let advance = move |world: &mut World, _: &SystemCtx| {
        let ids: Vec<EntityId> = world.presentation_entities().collect();
        for id in ids {
            if let Ok(Some(playhead)) = world.get_mut::<Playhead>(id) {
                playhead.advance(rate, 1.0);
            }
        }
    };
    let mut engine = Engine::builder()
        .presentation_system("advance_playheads", advance)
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

fn sprites(engine: &mut Engine) -> Vec<SpriteInstance> {
    engine.extract_present_scene().expect("extracts").0.sprites
}

fn tween(clock: PlaybackClock) -> Tween {
    let mut tween: Tween = serde_json::from_value(json!({ "tracks": [
        { "field": "translation", "from": [-3.0, 0.0, 0.0], "to": [3.0, 1.0, 0.0],
          "duration": 5.0, "ease": "in_out_cubic" },
        { "field": "rotation", "from": [0.0, 0.0, 0.0], "to": [0.0, 0.0, 170.0], "duration": 4.0 },
        { "field": "color", "from": [1.0, 0.0, 0.0, 1.0], "to": [0.0, 0.0, 1.0, 0.5],
          "duration": 3.0, "ease": "smooth" },
        { "field": "flash", "from": [1.0], "to": [0.0], "duration": 0.7, "repeat": "ping_pong" },
    ]}))
    .expect("a tween");
    tween.clock = clock;
    tween
}

fn flat_sprite() -> Sprite {
    Sprite {
        billboard: false,
        ..Sprite::default()
    }
}

/// A presentation sprite tweened on its own presentation playhead, starting at `at`.
fn spawn_tweened(engine: &mut Engine, at: f64) -> EntityId {
    let world = engine.world_mut();
    let playhead = world.spawn_presentation();
    world.insert(playhead, Playhead { at }).unwrap();
    let sprite = world.spawn_presentation();
    world.insert(sprite, Transform::default()).unwrap();
    world.insert(sprite, flat_sprite()).unwrap();
    world
        .insert(sprite, tween(PlaybackClock::Playhead(playhead)))
        .unwrap();
    playhead
}

/// Every drawn number a tween can move, as bits.
fn bits(sprite: &SpriteInstance) -> Vec<u32> {
    [sprite.center, sprite.right, sprite.up]
        .iter()
        .flat_map(|v| v.to_array())
        .chain(sprite.color)
        .chain([sprite.flash])
        .map(f32::to_bits)
        .collect()
}

#[test]
fn forward_a_jump_and_a_rewind_draw_the_same_sprite() {
    let drawn = |rate: f64, start: f64, ticks: u64| {
        let mut engine = engine(rate);
        let playhead = spawn_tweened(&mut engine, start);
        step(&mut engine, ticks);
        let world = engine.world();
        if start != 90.0 {
            assert_eq!(world.get::<Playhead>(playhead).unwrap().unwrap().at, 150.25);
        }
        let sprites = sprites(&mut engine);
        assert_eq!(sprites.len(), 1);
        bits(&sprites[0])
    };
    let forward = drawn(0.25, 0.0, 601);
    let jumped = drawn(0.0, 150.25, 1);
    let rewound = drawn(-1.0, 300.25, 150);
    assert_eq!(forward, jumped);
    assert_eq!(forward, rewound);
    assert_ne!(forward, drawn(0.0, 90.0, 1));
}

#[test]
fn a_tween_and_its_playhead_do_not_move_the_sim_hash() {
    let mut with = engine(0.5);
    let mut without = engine(0.5);
    spawn_tweened(&mut with, 0.0);
    step(&mut with, 8);
    step(&mut without, 8);
    assert_eq!(sprites(&mut with).len(), 1);
    assert_eq!(with.world_hash().unwrap(), without.world_hash().unwrap());
}

fn reported(engine: &Engine, code: DiagnosticCode) -> usize {
    engine
        .world()
        .resource::<Diagnostics>()
        .map_or(0, |diagnostics| diagnostics.reported(code).count())
}

#[test]
fn an_unusable_playhead_or_field_draws_the_stored_values_and_reports() {
    let mut engine = engine(0.0);
    let world = engine.world_mut();
    let dead = world.spawn_presentation();
    world.insert(dead, Playhead { at: 150.0 }).unwrap();
    world.despawn(dead).unwrap();
    let bare = world.spawn_presentation();
    let stored = Transform {
        translation: [1.0, 2.0, 0.0],
        ..Transform::default()
    };
    for clock in [dead, bare] {
        let sprite = world.spawn_presentation();
        world.insert(sprite, stored).unwrap();
        world.insert(sprite, flat_sprite()).unwrap();
        world
            .insert(sprite, tween(PlaybackClock::Playhead(clock)))
            .unwrap();
    }
    let spriteless = world.spawn_presentation();
    world.insert(spriteless, Transform::default()).unwrap();
    world
        .insert(spriteless, tween(PlaybackClock::Real))
        .unwrap();

    let drawn = sprites(&mut engine);
    assert_eq!(drawn.len(), 2);
    for sprite in &drawn {
        assert_eq!(sprite.center.to_array(), stored.translation);
        assert_eq!(sprite.color, Sprite::default().color);
        assert_eq!(sprite.flash, 0.0);
    }
    sprites(&mut engine);
    assert_eq!(reported(&engine, code::PLAYHEAD_UNRESOLVED), 2);
    assert_eq!(reported(&engine, code::TWEEN_FIELD_UNSUPPORTED), 1);
}

#[test]
fn a_bad_track_fails_the_load_with_l1640() {
    let scene = format!(
        "{SCENE}  - name: bad
    components:
      Tween:
        tracks:
          - field: translation
            from:
              - 0.0
            to:
              - 1.0
              - 1.0
              - 1.0
"
    );
    let errors = Engine::builder()
        .build()
        .unwrap()
        .load_inline_scene(&scene)
        .expect_err("the load is refused");
    assert!(
        errors.iter().any(|d| d.code == code::TWEEN_INVALID
            && d.path.as_deref() == Some("/entities/1/components/Tween/tracks/0/from")),
        "{errors:?}"
    );
}

#[test]
fn a_child_follows_its_tweened_parent() {
    let scene = format!(
        "{SCENE}  - name: carrier
    components:
      Transform: {{}}
      Tween:
        tracks:
          - field: translation
            from:
              - 0.0
              - 0.0
              - 0.0
            to:
              - 4.0
              - 0.0
              - 0.0
  - name: rider
    components:
      Transform:
        translation:
          - 0.0
          - 1.0
          - 0.0
      Sprite: {{}}
"
    );
    let mut engine = Engine::builder().build().unwrap();
    engine.load_inline_scene(&scene).expect("the scene loads");
    let named = |engine: &Engine, wanted: &str| {
        let world = engine.world();
        world
            .entities()
            .find(|&id| {
                world
                    .get::<Name>(id)
                    .ok()
                    .flatten()
                    .is_some_and(|name| name.0 == wanted)
            })
            .expect("named")
    };
    let carrier = named(&engine, "carrier");
    let rider = named(&engine, "rider");
    engine.world_mut().insert(rider, Parent(carrier)).unwrap();
    step(&mut engine, 30);
    assert_eq!(sprites(&mut engine)[0].center.to_array(), [2.0, 1.0, 0.0]);
}

#[test]
fn the_gallery_scene_draws_the_same_sprites_reached_by_scrubbing_back() {
    let mut engine = Engine::builder().build().unwrap();
    engine
        .load_inline_scene(include_str!("../../../examples/gallery/world-tweens.yaml"))
        .expect("the scene loads");
    let drawn =
        |engine: &mut Engine| -> Vec<Vec<u32>> { sprites(engine).iter().map(bits).collect() };
    let direct = drawn(&mut engine);
    assert_eq!(direct.len(), 4);

    let playhead = engine
        .world()
        .presentation_entities()
        .find(|&id| matches!(engine.world().get::<Playhead>(id), Ok(Some(_))))
        .expect("the scene has a playhead");
    let at = |engine: &mut Engine, write: &dyn Fn(&mut Playhead)| {
        write(
            engine
                .world_mut()
                .get_mut::<Playhead>(playhead)
                .unwrap()
                .unwrap(),
        );
    };
    at(&mut engine, &|p| p.at = 400.0);
    assert_ne!(drawn(&mut engine), direct);
    at(&mut engine, &|p| {
        for _ in 0..249 {
            p.advance(-1.0, 1.0);
        }
        p.advance(-1.0, 0.75);
        assert_eq!(p.at, 150.25);
    });

    assert_eq!(drawn(&mut engine), direct);
    assert_eq!(reported(&engine, code::PLAYHEAD_UNRESOLVED), 0);
    assert_eq!(reported(&engine, code::TWEEN_FIELD_UNSUPPORTED), 0);
}

fn meshes(engine: &mut Engine) -> Vec<MeshInstance> {
    engine
        .extract_present_scene()
        .expect("extracts")
        .0
        .meshes
        .to_vec()
}

fn mesh_tween(clock: PlaybackClock) -> Tween {
    let mut tween: Tween = serde_json::from_value(json!({ "tracks": [
        { "field": "color", "from": [1.0, 0.0, 0.0, 1.0], "to": [0.0, 0.0, 1.0, 0.5],
          "duration": 3.0, "ease": "smooth" },
        { "field": "flash", "from": [1.0], "to": [0.0], "duration": 0.7, "repeat": "ping_pong" },
        { "field": "emissive", "from": [0.5], "to": [6.0], "duration": 2.0, "ease": "in_out_cubic" },
    ]}))
    .expect("a tween");
    tween.clock = clock;
    tween
}

fn cube(shape: MeshSource) -> Mesh {
    Mesh {
        shape,
        ..Mesh::default()
    }
}

/// A presentation mesh of `shape` carrying `tween` on its own presentation playhead at `at`.
fn spawn_mesh(engine: &mut Engine, shape: MeshSource, at: f64, mut tween: Tween) -> EntityId {
    let world = engine.world_mut();
    let playhead = world.spawn_presentation();
    world.insert(playhead, Playhead { at }).unwrap();
    let mesh = world.spawn_presentation();
    world.insert(mesh, Transform::default()).unwrap();
    world.insert(mesh, cube(shape)).unwrap();
    tween.clock = PlaybackClock::Playhead(playhead);
    world.insert(mesh, tween).unwrap();
    playhead
}

/// Every drawn number a tween can move, as bits.
fn mesh_bits(instance: &MeshInstance) -> Vec<u32> {
    instance
        .color
        .into_iter()
        .chain([instance.flash, instance.material[2]])
        .map(f32::to_bits)
        .collect()
}

/// [`mesh_bits`] as `tween` samples them at `at`.
fn sampled_bits(tween: &Tween, at: f64) -> Vec<u32> {
    let sample = |field| tween_sample(tween, field, at, TickRate::DEFAULT).expect("a track");
    sample(TweenField::Color)
        .into_iter()
        .chain([
            sample(TweenField::Flash)[0],
            sample(TweenField::Emissive)[0],
        ])
        .map(f32::to_bits)
        .collect()
}

#[test]
fn a_mesh_draws_its_tweened_color_flash_and_emissive_in_closed_form() {
    let drawn = |rate: f64, start: f64, ticks: u64| {
        let mut engine = engine(rate);
        spawn_mesh(
            &mut engine,
            MeshSource::Cube,
            start,
            mesh_tween(PlaybackClock::Real),
        );
        step(&mut engine, ticks);
        let meshes = meshes(&mut engine);
        assert_eq!(meshes.len(), 1);
        mesh_bits(&meshes[0])
    };
    let tween = mesh_tween(PlaybackClock::Real);
    assert_eq!(drawn(0.0, 30.0, 1), sampled_bits(&tween, 30.0));
    let forward = drawn(0.25, 0.0, 601);
    assert_eq!(forward, sampled_bits(&tween, 150.25));
    assert_eq!(forward, drawn(0.0, 150.25, 1));
    assert_eq!(forward, drawn(-1.0, 300.25, 150));
}

#[test]
fn a_sprite_keeps_color_and_flash_when_both_are_present() {
    let mut engine = engine(0.0);
    let tween = mesh_tween(PlaybackClock::Real);
    spawn_mesh(&mut engine, MeshSource::Cube, 30.0, tween.clone());
    let world = engine.world_mut();
    let id = world
        .presentation_entities()
        .find(|&id| matches!(world.get::<Mesh>(id), Ok(Some(_))))
        .expect("the mesh");
    world.insert(id, flat_sprite()).unwrap();

    let sprite = sprites(&mut engine)[0];
    let color = tween_sample(&tween, TweenField::Color, 30.0, TickRate::DEFAULT).unwrap();
    assert_eq!(sprite.color, color);
    let mesh = meshes(&mut engine)[0];
    assert_eq!(mesh.color, Mesh::default().color);
    assert_eq!(mesh.flash, Mesh::default().flash);
    let emissive = tween_sample(&tween, TweenField::Emissive, 30.0, TickRate::DEFAULT).unwrap();
    assert_eq!(mesh.material[2], emissive[0]);
}

#[test]
fn a_mesh_tween_does_not_move_the_sim_hash() {
    let mut with = engine(0.5);
    let mut without = engine(0.5);
    spawn_mesh(
        &mut with,
        MeshSource::Cube,
        0.0,
        mesh_tween(PlaybackClock::Real),
    );
    step(&mut with, 8);
    step(&mut without, 8);
    assert_eq!(meshes(&mut with).len(), 1);
    assert_eq!(with.world_hash().unwrap(), without.world_hash().unwrap());
}

#[test]
fn a_mesh_tween_draws_the_same_at_1_2_8_threads() {
    let drawn = |threads: usize| {
        ludion_core::par::with_threads(threads, || {
            let mut engine = engine(0.25);
            for at in [0.0, 17.5, 90.0] {
                spawn_mesh(
                    &mut engine,
                    MeshSource::Cube,
                    at,
                    mesh_tween(PlaybackClock::Real),
                );
            }
            step(&mut engine, 40);
            meshes(&mut engine)
                .iter()
                .map(mesh_bits)
                .collect::<Vec<_>>()
        })
    };
    let one = drawn(1);
    assert_eq!(one.len(), 3);
    assert_eq!(one, drawn(2));
    assert_eq!(one, drawn(8));
}

#[test]
fn a_track_with_nothing_to_apply_to_reports_once() {
    let one_field = |field: &str| -> Tween {
        let arity = if field == "color" { 4 } else { 1 };
        serde_json::from_value(json!({ "tracks": [
            { "field": field, "from": vec![0.0; arity], "to": vec![1.0; arity] }
        ]}))
        .expect("a tween")
    };
    let reports = |field: &str, mesh: bool, sprite: bool| {
        let mut engine = engine(0.0);
        let world = engine.world_mut();
        let id = world.spawn_presentation();
        world.insert(id, Transform::default()).unwrap();
        if mesh {
            world.insert(id, cube(MeshSource::Cube)).unwrap();
        }
        if sprite {
            world.insert(id, flat_sprite()).unwrap();
        }
        world.insert(id, one_field(field)).unwrap();
        meshes(&mut engine);
        meshes(&mut engine);
        reported(&engine, code::TWEEN_FIELD_UNSUPPORTED)
    };
    assert_eq!(reports("color", true, false), 0);
    assert_eq!(reports("color", false, false), 1);
    assert_eq!(reports("emissive", false, true), 1);
    assert_eq!(reports("emissive", true, false), 0);
}

fn scratch(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ludion-tween-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (rel, text) in files {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

/// An engine rooted at `dir` whose one mesh of `shape` plays `tween` at tick 30.
fn project(dir: &std::path::Path, shape: MeshSource, tween: Tween) -> Engine {
    let mut engine = Engine::with_project_root(dir);
    engine.load_inline_scene(SCENE).expect("the scene loads");
    spawn_mesh(&mut engine, shape, 30.0, tween);
    engine
}

fn one_voxel(material: &str) -> String {
    format!(
        "format: 1\nkind: voxel\nsize:\n  - 1\n  - 1\n  - 1\npalette:\n  A:\n    color:\n      - 1.0\n      - 0.5\n      - 0.2\n      - 1.0\n{material}slices:\n  -\n    - \"A\"\n"
    )
}

const SCULPT: &str = "\
format: 1
kind: sculpt
resolution: 16
triangles: 200
palette:
  S:
    color:
      - 0.5
      - 0.5
      - 0.5
      - 1.0
bones:
  - name: root
parts:
  - name: ball
    shape: sphere
    radius: 0.5
    material: S
";

#[test]
fn emissive_on_a_mesh_with_its_own_material_reports() {
    let dir = scratch(
        "material",
        &[
            ("voxels/lit.voxel.yaml", &one_voxel("    emissive: 1.0\n")),
            ("voxels/plain.voxel.yaml", &one_voxel("")),
            ("sculpts/ball.sculpt.yaml", SCULPT),
        ],
    );
    let tween = mesh_tween(PlaybackClock::Real);
    let sample = tween_sample(&tween, TweenField::Emissive, 30.0, TickRate::DEFAULT).unwrap();
    let voxel = |file: &str| MeshSource::Voxel(file.to_string());
    for (shape, authored) in [
        (voxel("voxels/lit.voxel.yaml"), true),
        (voxel("voxels/plain.voxel.yaml"), false),
        (
            MeshSource::Sculpt("sculpts/ball.sculpt.yaml".to_string()),
            true,
        ),
    ] {
        let mut engine = project(&dir, shape, tween.clone());
        meshes(&mut engine);
        let drawn = meshes(&mut engine);
        assert_eq!(drawn[0].use_vertex_material, authored);
        assert_eq!(drawn[0].material[2], sample[0]);
        assert_eq!(
            reported(&engine, code::TWEEN_FIELD_UNSUPPORTED),
            usize::from(authored)
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_color_track_tints_every_part_of_an_assembly() {
    let assembly = "format: 1\nkind: assembly\nname: fixture\nsize:\n  - 4\n  - 2\n  - 1\npalette:\n  A:\n    color:\n      - 1.0\n      - 0.0\n      - 0.0\n      - 1.0\nparts:\n  - name: body\n    file: parts/body.part.yaml\n    place:\n      - 0\n      - 0\n      - 0\n  - name: arm\n    file: parts/arm.part.yaml\n    parent: body\n    place:\n      - 2\n      - 1\n      - 0\n";
    let part = |width: u32, row: &str| {
        format!(
            "format: 1\nkind: part\nsize:\n  - {width}\n  - 1\n  - 1\nslices:\n  -\n    - \"{row}\"\n"
        )
    };
    let dir = scratch(
        "assembly",
        &[
            ("models/fixture.assembly.yaml", assembly),
            ("models/parts/body.part.yaml", &part(2, "AA")),
            ("models/parts/arm.part.yaml", &part(1, "A")),
        ],
    );
    let tween = mesh_tween(PlaybackClock::Real);
    let shape = MeshSource::Assembly("models/fixture.assembly.yaml".to_string());
    let mut engine = project(&dir, shape, tween.clone());
    let drawn = meshes(&mut engine);
    assert_eq!(drawn.len(), 2);
    for instance in &drawn {
        assert_eq!(mesh_bits(instance), sampled_bits(&tween, 30.0));
    }
    assert_eq!(reported(&engine, code::TWEEN_FIELD_UNSUPPORTED), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_staged_mesh_scene_draws_its_tweened_meshes() {
    let gallery = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery");
    let mut engine = Engine::with_project_root(gallery);
    engine
        .load_inline_scene(include_str!(
            "../../../examples/gallery/staged/world-tweens-mesh.yaml"
        ))
        .expect("the scene loads");

    let sample = |engine: &Engine, name: &str, field| {
        let world = engine.world();
        let tween = world
            .presentation_entities()
            .find(|&id| matches!(world.get::<Name>(id), Ok(Some(n)) if n.0 == name))
            .and_then(|id| world.get::<Tween>(id).ok().flatten())
            .expect("a tweened entity");
        tween_sample(tween, field, 150.25, TickRate::DEFAULT).expect("a track")
    };
    let cube_flash = sample(&engine, "flash-cube", TweenField::Flash)[0];
    let glow = sample(&engine, "glow-sphere", TweenField::Emissive)[0];
    let tint = sample(&engine, "tint-voxel", TweenField::Color);
    let assembly_flash = sample(&engine, "flash-assembly", TweenField::Flash)[0];
    assert!(cube_flash > 0.0 && cube_flash < 1.0);
    assert!(assembly_flash > 0.0 && assembly_flash < 1.0);
    assert!(glow > 0.0);
    assert_ne!(tint, [1.0; 4]);

    let direct = meshes(&mut engine);
    let shaped = |shape: MeshShape| {
        let found: Vec<&MeshInstance> = direct.iter().filter(|m| m.shape == shape).collect();
        assert_eq!(found.len(), 1, "{shape:?}");
        found[0]
    };
    assert_eq!(
        shaped(MeshShape::Cube).flash.to_bits(),
        cube_flash.to_bits()
    );
    assert_eq!(
        shaped(MeshShape::Sphere).material[2].to_bits(),
        glow.to_bits()
    );

    // The assets are the lantern, told by its tint, and the humanoid's parts.
    let (lantern, parts): (Vec<&MeshInstance>, Vec<&MeshInstance>) = direct
        .iter()
        .filter(|m| matches!(m.shape, MeshShape::Asset(_)))
        .partition(|m| m.color == tint);
    assert_eq!(lantern.len(), 1);
    assert!(parts.len() >= 2);
    for part in &parts {
        assert_eq!(part.flash.to_bits(), assembly_flash.to_bits());
    }

    meshes(&mut engine);
    assert_eq!(reported(&engine, code::PLAYHEAD_UNRESOLVED), 0);
    assert_eq!(reported(&engine, code::TWEEN_FIELD_UNSUPPORTED), 0);

    let playhead = engine
        .world()
        .presentation_entities()
        .find(|&id| matches!(engine.world().get::<Playhead>(id), Ok(Some(_))))
        .expect("the scene has a playhead");
    let drawn = |engine: &mut Engine, at: f64| -> Vec<Vec<u32>> {
        engine
            .world_mut()
            .get_mut::<Playhead>(playhead)
            .unwrap()
            .unwrap()
            .at = at;
        meshes(engine).iter().map(mesh_bits).collect()
    };
    let first: Vec<Vec<u32>> = direct.iter().map(mesh_bits).collect();
    assert_ne!(drawn(&mut engine, 400.0), first);
    assert_eq!(drawn(&mut engine, 150.25), first);
}
