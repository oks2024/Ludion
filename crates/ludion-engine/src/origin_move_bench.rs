//! The cost of a frame in which the render origin moves, against a quiet one, with every mesh
//! `Static`: 1,000, 10,000 and 50,000 cubes, 10,000 of them half under rotated parents with some in
//! `MeshGrid` cells, and 10,000 with some on a layer the camera drops. A frame is extract,
//! `render_frame` without readback, and the wait for the GPU, at 1080p.
//!
//! The move frame's extra time is split into `refresh` (extract's `place` phase, where the static
//! scene refreshes), `upload` (the renderer's `statics` phase) and the rest. Ignored by default; run
//! it alone on the box:
//!
//! ```text
//! cargo test --release -p ludion-engine --lib origin_move_bench -- --ignored --nocapture
//! ```

use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::{Value, json};

use ludion_core::math::glam::Vec3;
use ludion_core::time::FrameIndex;
use ludion_renderer::{FrameObserver, FramePhase, FrameSinks, FrameSize, Renderer};

use crate::Engine;
use crate::extract_observer::{ExtractObserver, ExtractPhase};
use crate::extract_origin_tests::block_yaml;

const VIEWPORT: (u32, u32) = (1920, 1080);
const WARMUP: usize = 10;
const MOVES: usize = 30;
// Provisional ceilings on a move frame's cost over a quiet one: 3x the idle release medians
// (1.67 ms and 3.71 ms) measured on the RTX 3090 on 2026-12-13. They guard against regression; the
// bar was 2 ms.
const ROOTS_10K_MOVE_BUDGET_MS: f64 = 5.01;
const MIXED_10K_MOVE_BUDGET_MS: f64 = 11.13;

fn entity(name: String, components: Value) -> Value {
    json!({"name": name, "components": components})
}

/// The position of cell `i` of a square field of `side` by `side`, 2 m apart, around the origin.
fn cell(i: usize, side: usize) -> [f32; 3] {
    let half = side as f32;
    [
        (i % side) as f32 * 2.0 - half,
        0.0,
        (i / side) as f32 * 2.0 - half,
    ]
}

fn cube(i: usize, side: usize) -> Value {
    entity(
        format!("cube{i}"),
        json!({
            "Transform": {"translation": cell(i, side), "rotation": [0.0, (i % 90) as f32, 0.0]},
            "Mesh": {"shape": "cube"},
            "Static": {},
        }),
    )
}

fn document(entities: Vec<Value>, layers: bool) -> Value {
    let mut all = vec![
        entity(
            "camera".into(),
            json!({
                "Transform": {"translation": [0.0, 90.0, 120.0], "rotation": [-38.0, 0.0, 0.0]},
                "Camera": if layers { json!({"layers": ["default"]}) } else { json!({}) },
            }),
        ),
        entity(
            "sun".into(),
            json!({"DirectionalLight": {"direction": [0.4, -1.0, -0.3]}}),
        ),
    ];
    all.extend(entities);
    let mut document = json!({"format": 1, "seed": 1, "entities": all});
    if layers {
        document["render_layers"] = json!([{"name": "radar"}]);
    }
    document
}

fn roots(n: usize) -> Value {
    let side = n.isqrt() + 1;
    document((0..n).map(|i| cube(i, side)).collect(), false)
}

/// 10,000 instances: 4,000 roots, 5,000 children of 100 rotated groups, and 100 grids of 10 cells.
fn mixed() -> Value {
    let side = 101;
    // The camera and the sun lead the entity list.
    let first = 2;
    let mut entities: Vec<Value> = (0..4_000).map(|i| cube(i, side)).collect();
    for group in 0..100 {
        entities.push(entity(
            format!("group{group}"),
            json!({
                "Transform": {
                    "translation": cell(4_000 + group * 50, side),
                    "rotation": [5.0, group as f32 * 3.0, 0.0],
                },
                "Static": {},
            }),
        ));
    }
    for child in 0..5_000 {
        entities.push(entity(
            format!("child{child}"),
            json!({
                "Parent": {"index": first + 4_000 + child / 50, "generation": 0},
                "Transform": {
                    "translation": [(child % 50) as f32 * 2.0, 0.5, 0.0],
                    "rotation": [0.0, 20.0, 10.0],
                },
                "Mesh": {"shape": "cube"},
                "Static": {},
            }),
        ));
    }
    for grid in 0..100 {
        entities.push(entity(
            format!("grid{grid}"),
            json!({
                "Transform": {
                    "translation": cell(9_000 + grid * 10, side),
                    "rotation": [0.0, grid as f32, 0.0],
                },
                "MeshGrid": {
                    "cell_size": 1.0,
                    "legend": {"x": {"shape": "cube"}},
                    "rows": ["xxxxxxxxxx"],
                },
                "Static": {},
            }),
        ));
    }
    document(entities, false)
}

/// 10,000 roots, every hundredth on a layer the camera does not draw.
fn layered() -> Value {
    let n: usize = 10_000;
    let side = n.isqrt() + 1;
    let entities = (0..n)
        .map(|i| {
            let mut entity = cube(i, side);
            if i % 100 == 0 {
                entity["components"]["RenderLayers"] = json!({"layers": ["radar"]});
            }
            entity
        })
        .collect();
    document(entities, true)
}

/// Milliseconds of the open phase and the running sum, per observed site.
#[derive(Default)]
struct Spans {
    open: Option<Instant>,
    place: f64,
    upload: f64,
}

#[derive(Clone, Default)]
struct Clock(Arc<Mutex<Spans>>);

#[allow(clippy::disallowed_methods)]
fn now() -> Instant {
    Instant::now()
}

#[allow(clippy::disallowed_methods)]
fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1e3
}

impl ExtractObserver for Clock {
    fn begin(&mut self, phase: ExtractPhase) {
        if phase == ExtractPhase::Place {
            self.0.lock().unwrap().open = Some(now());
        }
    }

    fn end(&mut self, phase: ExtractPhase) {
        if phase == ExtractPhase::Place {
            let mut spans = self.0.lock().unwrap();
            if let Some(start) = spans.open.take() {
                spans.place += ms(start);
            }
        }
    }
}

impl FrameObserver for Clock {
    fn begin(&mut self, phase: FramePhase) {
        if phase == FramePhase::Statics {
            self.0.lock().unwrap().open = Some(now());
        }
    }

    fn end(&mut self, phase: FramePhase) {
        if phase == FramePhase::Statics {
            let mut spans = self.0.lock().unwrap();
            if let Some(start) = spans.open.take() {
                spans.upload += ms(start);
            }
        }
    }
}

#[derive(Default)]
struct Samples {
    total: Vec<f64>,
    extract: Vec<f64>,
    place: Vec<f64>,
    upload: Vec<f64>,
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn measure(renderer: &Renderer, label: &str, document: &Value, instances: usize) -> f64 {
    let mut engine = Engine::new();
    engine
        .load_inline_scene(&block_yaml(document))
        .expect("the scene loads");
    let mut clock = Clock::default();
    engine.set_extract_observer(Some(Box::new(clock.clone())));
    let size = FrameSize::native(VIEWPORT.0, VIEWPORT.1);
    let mut ring = renderer.new_stream_readback(size).expect("a ring");
    let mut origin = Vec3::ZERO;
    let mut samples = [Samples::default(), Samples::default()];
    for i in 0..WARMUP + MOVES {
        // A quiet frame, then a move to an origin no frame has used.
        for (kind, samples) in samples.iter_mut().enumerate() {
            if kind == 1 {
                origin = Vec3::new(1024.0 * (i + 1) as f32, 0.0, -1024.0 * (i + 1) as f32);
                engine.set_render_origin(origin);
            }
            *clock.0.lock().unwrap() = Spans::default();
            let start = now();
            let scene = engine
                .extract_render_scene(VIEWPORT.0, VIEWPORT.1)
                .expect("extracts");
            let extract = ms(start);
            renderer
                .render_frame(
                    &scene,
                    size,
                    &mut ring,
                    FrameIndex::ZERO,
                    None,
                    FrameSinks {
                        readback: false,
                        present: None,
                    },
                    Some(&mut clock),
                )
                .expect("renders");
            renderer.wait_idle().expect("the device lives");
            let total = ms(start);
            assert_eq!(scene.origin, origin);
            assert_eq!(scene.statics.count, instances, "{label}");
            if i >= WARMUP {
                let spans = clock.0.lock().unwrap();
                samples.total.push(total);
                samples.extract.push(extract);
                samples.place.push(spans.place);
                samples.upload.push(spans.upload);
            }
        }
    }
    let [mut quiet, mut moved] = samples;
    let quiet_total = median(&mut quiet.total);
    let move_total = median(&mut moved.total);
    let refresh = median(&mut moved.place) - median(&mut quiet.place);
    let upload = median(&mut moved.upload) - median(&mut quiet.upload);
    let delta = move_total - quiet_total;
    println!(
        "{label:>8}: quiet {quiet_total:7.3} | move {move_total:7.3} | delta {delta:7.3} = refresh \
         {refresh:6.3} + upload {upload:6.3} + rest {:6.3} | extract {:6.3} -> {:6.3}",
        delta - refresh - upload,
        median(&mut quiet.extract),
        median(&mut moved.extract),
    );
    delta
}

#[test]
#[ignore = "a release-grade bench; run it alone on the box"]
fn needs_gpu_origin_move() {
    let renderer = Renderer::new().expect("a GPU adapter");
    println!("medians of {MOVES} moves, ms");
    measure(&renderer, "1k", &roots(1_000), 1_000);
    let roots_10k = measure(&renderer, "10k", &roots(10_000), 10_000);
    measure(&renderer, "50k", &roots(50_000), 50_000);
    let mixed_10k = measure(&renderer, "mixed", &mixed(), 10_000);
    // The dropped statics leave the layered frame's range.
    measure(&renderer, "layered", &layered(), 9_900);
    assert!(
        roots_10k <= ROOTS_10K_MOVE_BUDGET_MS,
        "10k: a move costs {roots_10k:.3} ms, over {ROOTS_10K_MOVE_BUDGET_MS:.2} ms"
    );
    assert!(
        mixed_10k <= MIXED_10K_MOVE_BUDGET_MS,
        "mixed: a move costs {mixed_10k:.3} ms, over {MIXED_10K_MOVE_BUDGET_MS:.2} ms"
    );
}
