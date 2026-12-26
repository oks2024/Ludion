//! `SurfaceRibbon` over the real engine: one-tick-late laying, stretches, cuts and holds, chunking,
//! `append`, `clear`, and what survives a load or a restore.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ludion_core::ids::EntityId;
use ludion_core::time::GameClock;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::components::SurfaceRibbon;
use ludion_engine::surface_ribbon::{self, RibbonPoint, SurfaceRibbonHistory};
use ludion_engine::{Engine, Name, NoInterpolate, Transform, Visibility};
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};
use ludion_renderer::{RibbonChunk, RibbonSample};

/// A scene of `n` ribbons `r0..`, each with `fields` in its `SurfaceRibbon`.
fn scene(n: usize, fields: &str) -> String {
    let mut out = String::from("format: 1\nentities:\n");
    for i in 0..n {
        let ribbon = if fields.is_empty() {
            "SurfaceRibbon: {}\n".to_owned()
        } else {
            format!("SurfaceRibbon:\n        {fields}\n")
        };
        out.push_str(&format!(
            "  - name: r{i}\n    components:\n      Transform: {{}}\n      {ribbon}"
        ));
    }
    out
}

/// An engine that runs `drive(world, tick)` every tick over `scene`.
fn boot(scene: &str, drive: impl Fn(&mut World, u64) + Send + Sync + 'static) -> Engine {
    let mut engine = Engine::builder()
        .components(surface_ribbon::register)
        .system("drive", move |world: &mut World, ctx: &SystemCtx| {
            drive(world, ctx.game_time.ticks())
        })
        .query::<(&mut Transform,)>()
        .query::<(&mut SurfaceRibbon,)>()
        .build()
        .expect("boots");
    engine.load_inline_scene(scene).unwrap();
    engine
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

fn place(world: &mut World, name: &str, at: [f32; 3]) {
    let id = named(world, name);
    world.component_mut::<Transform>(id).unwrap().translation = at;
}

fn strength(world: &mut World, name: &str, strength: f32) {
    let id = named(world, name);
    world.component_mut::<SurfaceRibbon>(id).unwrap().strength = strength;
}

/// `r0` at `x = step · tick`.
fn straight(step: f32) -> impl Fn(&mut World, u64) + Send + Sync + 'static {
    move |world, tick| place(world, "r0", [step * tick as f32, 0.0, 0.0])
}

fn run(engine: &mut Engine, ticks: usize) {
    for _ in 0..ticks {
        engine.advance_live();
    }
}

fn chunks(engine: &Engine, name: &str) -> Vec<(Arc<RibbonChunk>, bool)> {
    let id = named(engine.world(), name);
    engine
        .world()
        .resource::<SurfaceRibbonHistory>()
        .map_or_else(Vec::new, |history| {
            history
                .chunks(id)
                .map(|(chunk, open)| (Arc::clone(chunk), open))
                .collect()
        })
}

/// The points of `name`'s chunks in order, a shared boundary sample once.
fn points(engine: &Engine, name: &str) -> Vec<RibbonSample> {
    let mut out: Vec<RibbonSample> = Vec::new();
    for (chunk, _) in chunks(engine, name) {
        let shared = chunk.before.is_some();
        out.extend(chunk.samples.iter().skip(usize::from(shared)));
    }
    out
}

fn assert_no_segment_longer_than(engine: &Engine, name: &str, max: f32) {
    for (chunk, _) in chunks(engine, name) {
        for w in chunk.samples.windows(2) {
            let length = w[0].position.distance(w[1].position);
            assert!(length <= max, "{length}: {w:?}");
        }
    }
}

#[test]
fn a_mark_is_laid_one_tick_late_and_fades_at_both_ends() {
    let mut engine = boot(&scene(1, ""), |world, tick| {
        place(world, "r0", [0.5 * tick as f32, 0.0, 0.0]);
        strength(world, "r0", if tick < 8 { 0.75 } else { 0.0 });
    });
    for n in 1..=14u32 {
        engine.advance_live();
        let drawn = points(&engine, "r0");
        if n < 3 {
            assert!(drawn.is_empty(), "{n}: {drawn:?}");
        } else {
            // The pose of the tick before, and nothing past the strength-0 point at tick 8.
            let newest = drawn.last().unwrap().position.x;
            assert_eq!(newest, 0.5 * (n - 2).min(8) as f32, "{n}");
        }
    }
    let drawn = points(&engine, "r0");
    assert_eq!(drawn.len(), 9);
    assert_eq!((drawn[0].strength, drawn[8].strength), (0.0, 0.0));
    assert!(drawn[1..8].iter().all(|p| p.strength == 0.75), "{drawn:?}");
    assert!(chunks(&engine, "r0").iter().all(|(_, open)| !open));
}

#[test]
fn points_are_kept_min_distance_apart_and_the_newest_is_the_head() {
    let mut engine = boot(&scene(1, ""), straight(0.125));
    run(&mut engine, 21);
    let xs: Vec<f32> = points(&engine, "r0").iter().map(|p| p.position.x).collect();
    assert_eq!(xs, [0.0, 0.375, 0.75, 1.125, 1.5, 1.875, 2.25, 2.375]);
}

#[test]
fn four_ribbons_draw_at_once() {
    let mut engine = boot(&scene(4, ""), |world, tick| {
        for i in 0..4 {
            place(world, &format!("r{i}"), [tick as f32, 0.0, i as f32]);
        }
    });
    run(&mut engine, 10);
    let mut ids = Vec::new();
    for i in 0..4 {
        let drawn = points(&engine, &format!("r{i}"));
        assert_eq!(drawn.len(), 9);
        assert!(drawn.iter().all(|p| p.position.z == i as f32));
        ids.extend(chunks(&engine, &format!("r{i}")).iter().map(|(c, _)| c.id));
    }
    let count = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), count);
    let (scene, _) = engine.extract_present_scene().unwrap();
    assert_eq!(scene.surface_ribbons.len(), 4);
}

#[test]
fn a_cut_leaves_no_line() {
    let mut engine = boot(&scene(1, ""), |world, tick| {
        let jump = if tick >= 6 { 100.0 } else { 0.0 };
        place(world, "r0", [jump + 0.5 * tick as f32, 0.0, 0.0]);
        if tick == 6 {
            let id = named(world, "r0");
            world.insert(id, NoInterpolate).unwrap();
        }
    });
    run(&mut engine, 12);
    assert_eq!(chunks(&engine, "r0").len(), 2);
    assert_no_segment_longer_than(&engine, "r0", 0.5);
    let first = chunks(&engine, "r0")[0].0.clone();
    assert_eq!(first.samples.first().unwrap().strength, 0.0);
    assert_eq!(first.samples.last().unwrap().strength, 0.0);
    assert_eq!(first.after, None);
}

/// `r0` driving at half a metre a tick with gameplay time held over ticks 5..9, during which it
/// jumps `jump` metres.
fn held(jump: f32) -> Engine {
    // Gameplay time stands still under a hold, so the script counts its own runs.
    let runs = AtomicU64::new(0);
    boot(&scene(1, ""), move |world, _| {
        let tick = runs.fetch_add(1, Ordering::Relaxed);
        if (5..9).contains(&tick) {
            world.resource_mut::<GameClock>().unwrap().hold();
        }
        let moved = if tick >= 7 { jump } else { 0.0 };
        let x = 0.5 * tick.min(5) as f32 + 0.5 * tick.saturating_sub(8) as f32;
        place(world, "r0", [x + moved, 0.0, 0.0]);
    })
}

#[test]
fn a_hold_lays_nothing_and_a_move_under_it_leaves_no_line() {
    let mut engine = held(0.0);
    run(&mut engine, 6);
    let before = chunks(&engine, "r0");
    assert!(!before.is_empty());
    run(&mut engine, 3);
    let after = chunks(&engine, "r0");
    assert_eq!(before.len(), after.len());
    assert!(
        before
            .iter()
            .zip(&after)
            .all(|(a, b)| Arc::ptr_eq(&a.0, &b.0))
    );

    let mut engine = held(100.0);
    run(&mut engine, 16);
    let drawn = points(&engine, "r0");
    assert!(drawn.first().unwrap().position.x < 50.0, "{drawn:?}");
    assert!(drawn.last().unwrap().position.x > 50.0, "{drawn:?}");
    assert_no_segment_longer_than(&engine, "r0", 0.5);
}

/// Every chunk keeps under 90° of its first segment and at most 64 segments, and joins its
/// neighbour bit for bit.
fn assert_well_chunked(chunks: &[(Arc<RibbonChunk>, bool)]) {
    for (chunk, _) in chunks {
        assert!((2..=65).contains(&chunk.samples.len()));
        let first = chunk.samples[1].position - chunk.samples[0].position;
        for w in chunk.samples.windows(2) {
            assert!(first.dot(w[1].position - w[0].position) > 0.0);
        }
    }
    for pair in chunks.windows(2) {
        let (a, b) = (&pair[0].0, &pair[1].0);
        let n = a.samples.len();
        assert_eq!(a.samples[n - 1], b.samples[0]);
        assert_eq!(a.after, Some(b.samples[1]));
        assert_eq!(b.before, Some(a.samples[n - 2]));
    }
}

#[test]
fn a_full_circle_splits_before_a_chunk_turns_back() {
    let mut engine = boot(&scene(1, ""), |world, tick| {
        let (sin, cos) = ludion_core::math::sin_cos(0.1 * tick as f32);
        place(world, "r0", [5.0 * cos, 0.0, 5.0 * sin]);
    });
    run(&mut engine, 80);
    let drawn = chunks(&engine, "r0");
    assert!(drawn.len() >= 4, "{}", drawn.len());
    assert_well_chunked(&drawn);
}

#[test]
fn finished_chunks_keep_their_arc_and_id() {
    let mut engine = boot(&scene(1, ""), straight(1.0));
    run(&mut engine, 150);
    let early = chunks(&engine, "r0");
    assert_eq!(early.len(), 3);
    assert_eq!(early[0].0.samples.len(), 65);
    assert_well_chunked(&early);
    assert_eq!(
        early.iter().map(|c| c.1).collect::<Vec<_>>(),
        [false, false, true]
    );
    run(&mut engine, 50);
    let late = chunks(&engine, "r0");
    let (scene, _) = engine.extract_present_scene().unwrap();
    for i in 0..2 {
        assert!(Arc::ptr_eq(&early[i].0, &late[i].0));
        assert!(Arc::ptr_eq(&early[i].0, &scene.surface_ribbons[i].chunk));
        assert!(!scene.surface_ribbons[i].open);
    }
}

#[test]
fn max_length_drops_the_oldest_chunks() {
    let mut engine = boot(&scene(1, "max_length: 100.0"), straight(1.0));
    run(&mut engine, 300);
    let drawn = points(&engine, "r0");
    let (first, last) = (drawn[0].position.x, drawn.last().unwrap().position.x);
    assert_eq!(last, 298.0);
    assert!(first > 0.0 && last - first >= 100.0, "{first}..{last}");
    assert!(last - first <= 100.0 + 64.0, "{first}..{last}");
}

#[test]
fn a_max_length_shorter_than_a_chunk_keeps_the_mark() {
    let mut engine = boot(&scene(1, "max_length: 10.0"), |world, tick| {
        place(world, "r0", [tick.min(15) as f32, 0.0, 0.0]);
        strength(world, "r0", if tick < 15 { 1.0 } else { 0.0 });
    });
    run(&mut engine, 20);
    let drawn = points(&engine, "r0");
    assert_eq!(drawn.len(), 16, "{drawn:?}");

    let mut appended = boot(&scene(1, "max_length: 50.0"), |_, _| {});
    let id = named(appended.world(), "r0");
    let recorded: Vec<RibbonPoint> = (0..61)
        .map(|i| RibbonPoint {
            position: [i as f32, 0.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            strength: 1.0,
        })
        .collect();
    surface_ribbon::append(appended.world_mut(), id, &recorded);
    assert_eq!(points(&appended, "r0").len(), 61);
}

#[test]
fn append_of_an_idle_recording_keeps_only_the_points_that_move() {
    let at = |tick: u64| [tick.min(10) as f32, 0.0, 0.0];
    let pen = |tick: u64| if tick < 1011 { 1.0 } else { 0.0 };
    let mut sampled = boot(&scene(1, ""), move |world, tick| {
        place(world, "r0", at(tick));
        strength(world, "r0", pen(tick));
    });
    run(&mut sampled, 1015);

    let recorded: Vec<RibbonPoint> = (0..=1013)
        .map(|tick| RibbonPoint {
            position: at(tick),
            normal: [0.0, 1.0, 0.0],
            strength: pen(tick),
        })
        .collect();
    let mut appended = boot(&scene(1, ""), |_, _| {});
    let id = named(appended.world(), "r0");
    surface_ribbon::append(appended.world_mut(), id, &recorded);
    assert_eq!(chunks(&appended, "r0").len(), 1);
    assert_eq!(shape(&appended), shape(&sampled));
    let drawn = points(&appended, "r0");
    assert_eq!(drawn.len(), 11);
    assert_eq!((drawn[0].strength, drawn[10].strength), (0.0, 0.0));
}

fn path(tick: u64) -> [f32; 3] {
    let (sin, _) = ludion_core::math::sin_cos(0.05 * tick as f32);
    [0.5 * tick as f32, 0.0, 10.0 * sin]
}

fn pen(tick: u64) -> f32 {
    if (70..80).contains(&tick) || tick >= 150 {
        0.0
    } else {
        1.0
    }
}

type Shape = Vec<(
    Vec<RibbonSample>,
    Option<RibbonSample>,
    Option<RibbonSample>,
)>;

fn shape(engine: &Engine) -> Shape {
    chunks(engine, "r0")
        .iter()
        .map(|(c, _)| (c.samples.clone(), c.before, c.after))
        .collect()
}

#[test]
fn append_of_a_recorded_path_equals_sampling_it() {
    let mut sampled = boot(&scene(1, ""), |world, tick| {
        place(world, "r0", path(tick));
        strength(world, "r0", pen(tick));
    });
    run(&mut sampled, 160);

    let recorded: Vec<RibbonPoint> = (0..=158)
        .map(|tick| RibbonPoint {
            position: path(tick),
            normal: [0.0, 1.0, 0.0],
            strength: pen(tick),
        })
        .collect();
    let mut appended = boot(&scene(1, ""), |_, _| {});
    let id = named(appended.world(), "r0");
    surface_ribbon::append(appended.world_mut(), id, &recorded);
    assert_eq!(shape(&appended), shape(&sampled));

    let earlier = chunks(&appended, "r0");
    surface_ribbon::append(appended.world_mut(), id, &recorded[..10]);
    run(&mut appended, 3);
    let later = chunks(&appended, "r0");
    assert!(later.len() > earlier.len());
    assert!(
        earlier
            .iter()
            .zip(&later)
            .all(|(a, b)| Arc::ptr_eq(&a.0, &b.0))
    );
}

#[test]
fn a_bad_normal_falls_back_to_the_last_good_one() {
    let mut engine = boot(&scene(1, ""), |_, _| {});
    let id = named(engine.world(), "r0");
    let point = |x: f32, normal| RibbonPoint {
        position: [x, 0.0, 0.0],
        normal,
        strength: 1.0,
    };
    let recorded = [
        point(0.0, [0.0; 3]),
        point(1.0, [2.0, 0.0, 0.0]),
        point(2.0, [f32::NAN; 3]),
        point(3.0, [0.0; 3]),
    ];
    surface_ribbon::append(engine.world_mut(), id, &recorded);
    let normals: Vec<[f32; 3]> = points(&engine, "r0")
        .iter()
        .map(|p| p.normal.to_array())
        .collect();
    let x = [1.0, 0.0, 0.0];
    assert_eq!(normals, [[0.0, 1.0, 0.0], x, x, x]);
}

#[test]
fn one_append_lays_ten_kilometres() {
    let mut engine = boot(&scene(1, "max_length: 20000.0"), |_, _| {});
    let id = named(engine.world(), "r0");
    let recorded: Vec<RibbonPoint> = (0..=33_334)
        .map(|i| RibbonPoint {
            position: [0.3 * i as f32, 0.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            strength: 1.0,
        })
        .collect();
    surface_ribbon::append(engine.world_mut(), id, &recorded);
    assert_eq!(points(&engine, "r0").len(), recorded.len());
}

#[test]
fn clear_load_and_restore_empty_the_marks_and_never_reuse_an_id() {
    let two = scene(2, "");
    let drive = |world: &mut World, tick: u64| {
        place(world, "r0", [tick as f32, 0.0, 0.0]);
        place(world, "r1", [tick as f32, 0.0, 1.0]);
    };
    let mut seen: Vec<u64> = Vec::new();
    let mut take = |engine: &Engine| {
        let ids: Vec<u64> = chunks(engine, "r0").iter().map(|(c, _)| c.id).collect();
        assert!(!ids.is_empty());
        assert!(ids.iter().all(|id| !seen.contains(id)), "{ids:?} {seen:?}");
        seen.extend(ids);
    };
    let mut engine = boot(&two, drive);
    run(&mut engine, 6);
    take(&engine);
    let mut other = boot(&two, drive);
    run(&mut other, 6);
    take(&other);

    let id = named(engine.world(), "r0");
    surface_ribbon::clear_ribbon(engine.world_mut(), id);
    assert!(chunks(&engine, "r0").is_empty());
    assert!(!chunks(&engine, "r1").is_empty());
    surface_ribbon::clear(engine.world_mut());
    assert!(chunks(&engine, "r1").is_empty());
    run(&mut engine, 3);
    take(&engine);

    engine.load_inline_scene(&two).unwrap();
    assert!(chunks(&engine, "r0").is_empty());
    run(&mut engine, 4);
    take(&engine);

    let snapshot = match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    assert!(chunks(&engine, "r0").is_empty());
    run(&mut engine, 4);
    take(&engine);
}

#[test]
fn a_removed_component_takes_its_marks() {
    let mut engine = boot(&scene(1, ""), straight(1.0));
    run(&mut engine, 5);
    let id = named(engine.world(), "r0");
    engine.world_mut().remove::<SurfaceRibbon>(id).unwrap();
    run(&mut engine, 1);
    assert!(chunks(&engine, "r0").is_empty());
}

#[test]
fn the_history_is_no_hash_term_and_the_same_at_any_thread_count() {
    let shapes: Vec<Shape> = [1, 8]
        .into_iter()
        .map(|n| {
            ludion_core::par::with_threads(n, || {
                let mut engine = boot(&scene(1, ""), straight(1.0));
                run(&mut engine, 80);
                let with = engine.world_hash().unwrap();
                let shape = shape(&engine);
                surface_ribbon::clear(engine.world_mut());
                assert_eq!(engine.world_hash().unwrap(), with);
                shape
            })
        })
        .collect();
    assert_eq!(shapes[0], shapes[1]);
    assert!(!shapes[0].is_empty());
}

#[test]
fn a_hidden_ribbon_is_recorded_and_not_drawn() {
    let hidden = scene(1, "").replace(
        "      Transform: {}\n",
        "      Transform: {}\n      Visibility:\n        visible: false\n",
    );
    let mut engine = boot(&hidden, straight(1.0));
    run(&mut engine, 6);
    assert!(!chunks(&engine, "r0").is_empty());
    let (scene, _) = engine.extract_present_scene().unwrap();
    assert!(scene.surface_ribbons.is_empty());

    let id = named(engine.world(), "r0");
    engine
        .world_mut()
        .component_mut::<Visibility>(id)
        .unwrap()
        .visible = true;
    let (scene, _) = engine.extract_present_scene().unwrap();
    assert_eq!(scene.surface_ribbons.len(), 1);
}

#[test]
fn a_world_with_no_ribbon_holds_no_history() {
    let free = "format: 1\nentities:\n  - name: r0\n    components:\n      Transform: {}\n";
    let mut engine = boot(free, straight(1.0));
    run(&mut engine, 5);
    assert!(engine.world().resource::<SurfaceRibbonHistory>().is_none());

    let mut plain = Engine::builder().build().expect("boots");
    plain.load_inline_scene(free).unwrap();
    run(&mut plain, 5);
    assert!(plain.world().resource::<SurfaceRibbonHistory>().is_none());
}

/// The RGB sum of a 160×90 screenshot's pixels and its bytes, or `None` with no GPU adapter.
fn screenshot(engine: &mut Engine) -> Option<(u64, Vec<u8>)> {
    let command = Command::RenderScreenshot(ludion_protocol::command::RenderScreenshotParams {
        width: Some(160),
        height: Some(90),
        ..Default::default()
    });
    let data = match ludion_engine::dispatch(engine, command) {
        Ok(dispatched) => match dispatched.body {
            ResponseBody::Screenshot { data, .. } => data,
            other => panic!("expected a screenshot, got {other:?}"),
        },
        Err(diag) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&diag)) => {
            return None;
        }
        Err(diag) => panic!("screenshot failed: {diag}"),
    };
    let png = base64::decode(&data).unwrap();
    let mut reader = png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    reader.next_frame(&mut pixels).unwrap();
    let sum = pixels
        .chunks(4)
        .map(|p| p[..3].iter().map(|&c| u64::from(c)).sum::<u64>())
        .sum();
    Some((sum, pixels))
}

#[test]
fn needs_gpu_a_moving_ribbon_darkens_the_ground_and_clear_restores_it() {
    let lit = format!(
        "{}  - name: ground
    components:
      Transform:
        scale:
          - 40.0
          - 1.0
          - 40.0
      Mesh:
        shape: plane
        color:
          - 0.6
          - 0.6
          - 0.6
          - 1.0
  - name: sun
    components:
      Transform: {{}}
      DirectionalLight:
        direction:
          - 0.3
          - -0.8
          - -0.5
        intensity: 2.0
  - name: camera
    components:
      Transform:
        translation:
          - 4.0
          - 8.0
          - 8.0
        rotation:
          - -45.0
          - 0.0
          - 0.0
      Camera:
        near: 0.1
        far: 100.0
",
        scene(1, "width: 1.0")
    );
    let mut engine = boot(&lit, straight(0.5));
    run(&mut engine, 18);
    let Some((marked, _)) = screenshot(&mut engine) else {
        eprintln!("[surface_ribbon] SKIPPED: no GPU adapter available");
        return;
    };
    surface_ribbon::clear(engine.world_mut());
    let (cleared, cleared_pixels) = screenshot(&mut engine).expect("the adapter is still there");

    let mut bare = boot(&lit, straight(0.5));
    let id = named(bare.world(), "r0");
    bare.world_mut().remove::<SurfaceRibbon>(id).unwrap();
    run(&mut bare, 18);
    let (_, bare_pixels) = screenshot(&mut bare).expect("the adapter is still there");

    assert!(marked < cleared, "{marked} vs {cleared}");
    assert_eq!(cleared_pixels, bare_pixels);
}
