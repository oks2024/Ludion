//! The cover query benchmark: 40 askers among 500 props on a 0.5 m nav grid, each asking
//! `cover_candidates` for 16 spots against 2 threats and 2 postures (3 points), with a route class
//! and without, at 1 and 8 threads. It prints the median per query and the rays, and for the costed
//! query the share spent gathering the spots, searching their routes and casting the rays. Then it
//! times a tick of all 40 costed queries, serially and issued from one system over `par`.
//!
//! Ignored by default so CI stays fast; run it explicitly, in release:
//!
//! ```text
//! cargo test -p ludion-engine --release --test it -- cover_query_bench --ignored --nocapture
//! ```
//!
//! It reports and does not gate. The wall-clock spans are observation-only and never feed sim state;
//! the 1-thread and 8-thread answers are asserted equal.

use std::time::{Duration, Instant};

use ludion_components::SightPoint;
use ludion_core::par;
use ludion_engine::{
    CoverCandidate, CoverRequest, CoverThreat, Engine, EngineBuilder, NavConfig, cover_candidates,
    cover_candidates_marked, nav_update,
};

use crate::cover::{builder, config, cover, empty_scene, names, settle, spawn, thing};
use crate::cover_query::{Answers, Asker, ask_all, spawn_asker};

pub(crate) const PROPS: usize = 500;
pub(crate) const ASKERS: usize = 40;
pub(crate) const ROUNDS: usize = 5;

#[allow(clippy::disallowed_methods)]
pub(crate) fn now() -> Instant {
    Instant::now()
}

#[allow(clippy::disallowed_methods)]
pub(crate) fn lap(start: Instant) -> Duration {
    start.elapsed()
}

fn walking() -> Engine {
    walking_on(builder(config()))
}

/// The benchmark's scene on `builder`, settled.
pub(crate) fn walking_on(builder: EngineBuilder) -> Engine {
    let mut engine = builder
        .nav(NavConfig {
            origin: [-60.0, -60.0],
            cell_size: 0.5,
            nx: 240,
            nz: 240,
            ..NavConfig::default()
        })
        .system("nav_update", nav_update)
        .build()
        .expect("boots");
    engine.load_inline_scene(&empty_scene(&[])).unwrap();
    spawn(
        &mut engine,
        &thing("floor", [0.0, -0.5, 0.0], [60.0, 0.5, 60.0]),
    );
    for i in 0..PROPS {
        let at = [
            -48.0 + 4.0 * (i % 25) as f32,
            0.75,
            -47.5 + 5.0 * (i / 25) as f32,
        ];
        spawn(&mut engine, &thing("prop", at, [1.0, 0.75, 0.5]));
    }
    settle(&mut engine);
    engine
}

pub(crate) fn origin_of(asker: usize) -> [f32; 3] {
    [
        -40.0 + 11.0 * (asker % 8) as f32,
        0.0,
        -35.0 + 15.0 * (asker / 8) as f32,
    ]
}

pub(crate) fn threats_of(from: [f32; 3]) -> Asker {
    let eye = |x: f32, z: f32| [from[0] + x, 1.6, from[2] + z];
    Asker {
        threats: [eye(20.0, 6.0), eye(-7.0, -18.0)],
    }
}

fn request(asker: usize, class: bool) -> CoverRequest {
    let from = origin_of(asker);
    request_at(from, &threats_of(from), class)
}

pub(crate) fn request_at(from: [f32; 3], asker: &Asker, class: bool) -> CoverRequest {
    let point = |height: f32| SightPoint {
        offset: [0.0, height, 0.0],
        blocked_by: names(&["default"]),
    };
    let mut request = CoverRequest::new(
        from,
        [from[0] - 10.0, -1.0, from[2] - 10.0],
        [from[0] + 10.0, 3.0, from[2] + 10.0],
        asker
            .threats
            .map(|eye| CoverThreat { eye, entity: None })
            .to_vec(),
        vec![vec![point(0.7)], vec![point(1.6), point(1.1)]],
    );
    request.class = class.then(String::new);
    request
}

/// The rays behind an answer: each spot stands and leans, for each of 2 threats and 3 points.
fn rays(found: &[CoverCandidate]) -> usize {
    found
        .iter()
        .map(|c| (1 + c.exposure[0].lean.iter().flatten().count()) * 2 * 3)
        .sum()
}

/// The median share of a query spent gathering, searching routes and casting rays, in percent.
fn shares(engine: &Engine) -> [f64; 3] {
    let mut parts: [Vec<f64>; 3] = Default::default();
    for _ in 0..ROUNDS {
        for asker in 0..ASKERS {
            let request = request(asker, true);
            let mut marks = Vec::with_capacity(2);
            let start = now();
            cover_candidates_marked(engine.world(), &request, &mut || marks.push(lap(start)))
                .expect("valid");
            let total = lap(start);
            let spans = [marks[0], marks[1] - marks[0], total - marks[1]];
            for (part, span) in parts.iter_mut().zip(spans) {
                part.push(100.0 * span.as_secs_f64() / total.as_secs_f64());
            }
        }
    }
    parts.map(median)
}

pub(crate) fn median(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

/// The median milliseconds of a tick of all the costed queries: serially, then over `par` at 1 and 8
/// threads, whose answers must be the serial ones.
fn per_tick() {
    let mut engine = walking();
    let ids: Vec<_> = (0..ASKERS)
        .map(|asker| {
            let from = origin_of(asker);
            spawn_asker(&mut engine, from, threats_of(from))
        })
        .collect();
    let timed = |tick: &dyn Fn() -> Answers| {
        let mut ms = Vec::new();
        let mut answers = Answers::new();
        for _ in 0..ROUNDS {
            let start = now();
            answers = tick();
            ms.push(lap(start).as_secs_f64() * 1_000.0);
        }
        (median(ms), answers)
    };
    let (ms, serial) = timed(&|| {
        ids.iter()
            .enumerate()
            .map(|(asker, &id)| {
                let request = request(asker, true);
                (id, cover_candidates(engine.world(), &request))
            })
            .collect()
    });
    println!("{ASKERS} costed queries a tick, serial: median {ms:.3} ms");
    for threads in [1, 8] {
        let (ms, together) = par::with_threads(threads, || {
            timed(&|| ask_all(engine.world(), |from, asker| request_at(from, asker, true)))
        });
        assert_eq!(together, serial, "{threads} thread(s)");
        println!(
            "{ASKERS} costed queries a tick, over par, {threads} thread(s): median {ms:.3} ms"
        );
    }
}

#[test]
#[ignore = "benchmark: run explicitly in release with --ignored --nocapture"]
fn cover_query_bench() {
    for class in [false, true] {
        let mut answers = Vec::new();
        for threads in [1, 8] {
            let (ms, cast, answer) = par::with_threads(threads, || {
                let engine = walking();
                assert!(cover(&engine).places().len() > PROPS);
                let mut ms = Vec::new();
                let mut cast = Vec::new();
                let mut answer = Vec::new();
                for round in 0..ROUNDS {
                    for asker in 0..ASKERS {
                        let request = request(asker, class);
                        let start = now();
                        let found = cover_candidates(engine.world(), &request).expect("valid");
                        ms.push(lap(start).as_secs_f64() * 1_000.0);
                        if round == 0 {
                            cast.push(rays(&found) as f64);
                            answer.push(found);
                        }
                    }
                }
                if class {
                    let [gather, routes, rays] = shares(&engine);
                    println!(
                        "  of a costed query: gathering {gather:.0} %, route search {routes:.0} %, rays {rays:.0} % (medians)",
                    );
                }
                (median(ms), median(cast), answer)
            });
            assert!(answer.iter().all(|found| !found.is_empty()));
            println!(
                "cover_candidates among {PROPS} props, {} class, {threads} thread(s): median {ms:.3} ms per query, median {cast:.0} rays",
                if class { "with a" } else { "no" },
            );
            answers.push(answer);
        }
        assert_eq!(answers[0], answers[1], "1 and 8 threads answer the same");
    }
    per_tick();
}
