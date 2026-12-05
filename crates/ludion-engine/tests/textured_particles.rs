//! Runtime proof for textured, flipbooked, soft particles: extract resolves an emitter's `texture`
//! into `RenderScene::textures` and picks each particle's flipbook cell from its gameplay-clock age,
//! a missing file is the sprite policy's `L1101`, and none of it reaches the simulation.

use std::path::{Path, PathBuf};

use ludion_core::time::{GameClock, SimTime, TickRate};
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{Engine, QualityParams, extract_at};
use ludion_protocol::{Command, command};
use ludion_renderer::{ParticleInstance, RenderScene};

/// A camera, an endless textured emitter playing a 4×2 loop at 8 fps (one cell every 7.5 ticks at
/// 60 Hz), and an untextured emitter beside it.
const SCENE: &str = "\
format: 1
seed: 3
entities:
  - name: camera
    components:
      Transform:
        translation:
          - 0.0
          - 2.0
          - 8.0
      Camera: {}
  - name: smoke
    components:
      Transform: {}
      ParticleEmitter:
        rate: 20.0
        life:
          - 1.0
          - 2.0
        seed: 5
        texture: fx/sheet.png
        flipbook:
          columns: 4
          rows: 2
          fps: 8.0
        soft: 0.5
  - name: sparks
    components:
      Transform:
        translation:
          - 3.0
          - 0.0
          - 0.0
      ParticleEmitter:
        rate: 20.0
        seed: 6
";

/// A fresh project directory unique to this process + `label`, carrying `fx/sheet.png` unless
/// `with_png` is false.
fn fixture_project(label: &str, with_png: bool) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ludion-textured-particles-{label}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("fx")).unwrap();
    if with_png {
        let rgba: Vec<u8> = (0..8 * 4 * 4).map(|index| (index % 251) as u8).collect();
        let png = ludion_assets::encode_png(8, 4, &rgba).unwrap();
        std::fs::write(dir.join("fx/sheet.png"), &png).unwrap();
    }
    dir
}

fn engine_at(root: &Path) -> Engine {
    let mut engine = Engine::with_project_root(root);
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

fn half_speed(world: &mut World, _ctx: &SystemCtx) {
    world.resource_mut::<GameClock>().unwrap().scale(0.5);
}

/// Holds the game clock over frames 20..=39.
fn freeze_window(world: &mut World, ctx: &SystemCtx) {
    if (20..=39).contains(&ctx.frame.as_u64()) {
        world.resource_mut::<GameClock>().unwrap().hold();
    }
}

fn engine_with_system(
    root: &Path,
    name: &'static str,
    system: fn(&mut World, &SystemCtx),
) -> Engine {
    let mut engine = Engine::builder()
        .system(name, system)
        .project_root(root)
        .build()
        .expect("the engine builds");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

fn advance(engine: &mut Engine, ticks: u64) {
    engine
        .execute(Command::SimStep(command::SimStepParams {
            ticks,
            hash: false,
        }))
        .expect("the sim steps");
}

/// The frame `engine`'s world draws at its current tick.
fn drawn(engine: &Engine) -> RenderScene {
    extract_at(
        engine.world(),
        (320, 180),
        ludion_assets::AssetRoot::content(engine.project_root()),
        SimTime::from_ticks(engine.frame().as_u64(), TickRate::DEFAULT),
        QualityParams::FULL.particle_density,
    )
    .expect("the scene extracts")
}

/// The textured emitter's particles: the ones carrying a texture index.
fn textured(scene: &RenderScene) -> Vec<ParticleInstance> {
    scene
        .particles
        .iter()
        .filter(|p| p.texture.is_some())
        .copied()
        .collect()
}

fn on_grid(uv: [f32; 4]) -> bool {
    let col = uv[0] * 4.0;
    let row = uv[1] * 2.0;
    col.fract() == 0.0
        && row.fract() == 0.0
        && uv[2] == (col + 1.0) / 4.0
        && uv[3] == (row + 1.0) / 2.0
}

/// One texture enters the frame; the textured emitter's particles index it and sample a sheet cell
/// with a soft fade, while the plain emitter's draw the disc as before.
#[test]
fn extract_resolves_the_texture_and_a_cell_per_particle() {
    let root = fixture_project("extract", true);
    let mut engine = engine_at(&root);
    advance(&mut engine, 30);
    let scene = drawn(&engine);

    assert_eq!(
        scene.textures.len(),
        1,
        "the sheet is the frame's one texture"
    );
    let (with, without): (Vec<&ParticleInstance>, Vec<_>) =
        scene.particles.iter().partition(|p| p.texture.is_some());
    assert!(!with.is_empty() && !without.is_empty());
    for p in &with {
        assert_eq!(p.texture, Some(0));
        assert!(on_grid(p.uv), "uv {:?} is not a 4×2 cell", p.uv);
        assert_eq!(p.soft, 0.5);
    }
    assert!(
        with.iter().any(|p| p.uv != with[0].uv),
        "particles of different ages show different cells"
    );
    for p in &without {
        assert_eq!(p.uv, ParticleInstance::FULL_UV);
        assert_eq!(p.soft, 0.0);
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// A texture file that does not exist refuses the extract with `L1101` at the emitter's field.
#[test]
fn a_missing_particle_texture_is_l1101_at_the_field() {
    let root = fixture_project("missing", false);
    let engine = engine_at(&root);
    let error = extract_at(
        engine.world(),
        (320, 180),
        ludion_assets::AssetRoot::content(engine.project_root()),
        SimTime::from_ticks(0, TickRate::DEFAULT),
        QualityParams::FULL.particle_density,
    )
    .expect_err("a missing texture fails the extract");
    let text = format!("{error:?}");
    assert!(text.contains("L1101"), "expected L1101: {text}");
    assert!(
        text.contains("/entities/1/components/ParticleEmitter/texture"),
        "expected the emitter's texture pointer: {text}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The per-tick `WorldHash` trace is identical whether or not each frame is extracted: the cell is
/// chosen at the render boundary and stored nowhere.
#[test]
fn extracting_textured_particles_moves_no_hash() {
    let root = fixture_project("hash", true);
    let run = |extract_each_tick: bool| {
        let mut engine = engine_at(&root);
        let mut trace = Vec::new();
        let mut drawn_count = 0usize;
        for _ in 0..40 {
            trace.extend(
                ludion_engine::drive_hashes(
                    &mut engine,
                    vec![Command::SimStep(command::SimStepParams {
                        ticks: 1,
                        hash: false,
                    })],
                )
                .expect("the session drives")
                .into_iter()
                .skip(1),
            );
            if extract_each_tick {
                drawn_count += textured(&drawn(&engine)).len();
            }
        }
        (trace, drawn_count)
    };
    let (quiet, _) = run(false);
    let (loud, count) = run(true);
    assert_eq!(quiet.len(), 40);
    assert!(count > 0, "the extracting run drew textured particles");
    assert_eq!(quiet, loud, "extracting must not move a world hash");
    let _ = std::fs::remove_dir_all(&root);
}

/// At half speed the flipbook follows gameplay time: tick `2k` of the slowed run draws what tick
/// `k` of the plain run draws, cells included, and the cells do change over the run.
#[test]
fn slow_motion_slows_the_flipbook() {
    let root = fixture_project("slow", true);
    let mut plain = engine_at(&root);
    let mut slowed = engine_with_system(&root, "half_speed", half_speed);

    advance(&mut plain, 30);
    advance(&mut slowed, 60);
    let plain_30 = textured(&drawn(&plain));
    assert!(!plain_30.is_empty());
    assert_eq!(textured(&drawn(&slowed)), plain_30);

    advance(&mut plain, 5);
    let uv = |ps: &[ParticleInstance]| ps.iter().map(|p| p.uv).collect::<Vec<_>>();
    assert_ne!(
        uv(&textured(&drawn(&plain))),
        uv(&plain_30),
        "the cells move between ticks 30 and 35, so the comparison is not vacuous"
    );
    advance(&mut slowed, 10);
    assert_eq!(
        textured(&drawn(&slowed)),
        textured(&drawn(&plain)),
        "tick 70 at half speed is tick 35"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// While the game clock is held the flipbook stands still: every frame drawn inside the window
/// shows the same cells.
#[test]
fn a_held_clock_freezes_the_flipbook() {
    let root = fixture_project("held", true);
    let mut engine = engine_with_system(&root, "freeze_window", freeze_window);
    advance(&mut engine, 21);
    let first: Vec<[f32; 4]> = textured(&drawn(&engine)).iter().map(|p| p.uv).collect();
    assert!(!first.is_empty());
    for _ in 21..39 {
        advance(&mut engine, 1);
        let uvs: Vec<[f32; 4]> = textured(&drawn(&engine)).iter().map(|p| p.uv).collect();
        assert_eq!(
            uvs,
            first,
            "frame {} moved while held",
            engine.frame().as_u64()
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// One burst particle with a fixed one-second life on a 4×1 `life` sheet.
const LIFE_SCENE: &str = "\
format: 1
seed: 3
entities:
  - name: camera
    components:
      Transform:
        translation:
          - 0.0
          - 2.0
          - 8.0
      Camera: {}
  - name: puff
    components:
      Transform: {}
      ParticleEmitter:
        rate: 0.0
        burst: 1
        life:
          - 1.0
          - 1.0
        seed: 5
        texture: fx/sheet.png
        flipbook:
          columns: 4
          rows: 1
          mode: life
";

/// A `life` flipbook plays its sheet once over the particle's life: the first cell at release, the
/// last just before death, and never a step back in between.
#[test]
fn a_life_flipbook_plays_once_over_the_life() {
    let root = fixture_project("life", true);
    let mut engine = Engine::with_project_root(&root);
    engine
        .load_inline_scene(LIFE_SCENE)
        .expect("the scene loads");

    let mut cells = Vec::new();
    for _ in 0..120 {
        let particles = textured(&drawn(&engine));
        match particles.as_slice() {
            [] if cells.is_empty() => {}
            [] => break,
            [p] => cells.push(p.uv),
            more => panic!("one burst particle, drew {}", more.len()),
        }
        advance(&mut engine, 1);
    }
    assert_eq!(cells.len(), 60, "a one-second life is 60 ticks at 60 Hz");
    assert_eq!(cells[0], [0.0, 0.0, 0.25, 1.0], "the first cell at release");
    assert_eq!(
        cells[cells.len() - 1],
        [0.75, 0.0, 1.0, 1.0],
        "the last cell just before death"
    );
    assert!(
        cells.windows(2).all(|pair| pair[0][0] <= pair[1][0]),
        "the cell index never steps back: {cells:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}
