//! Exactness against brute force, determinism, pinned ties and the 256 × 256 worst case.

use ludion_core::rng::DeterministicRng;
use ludion_slots::{AssignScratch, SlotError, assign};

fn q(p: [f32; 2]) -> [i64; 2] {
    p.map(|c| (c * 100.0).round() as i64)
}

fn cost(slots: &[[f32; 2]], agents: &[[f32; 2]], map: &[u32]) -> i64 {
    agents
        .iter()
        .zip(map)
        .map(|(&a, &s)| {
            let (a, s) = (q(a), q(slots[s as usize]));
            (a[0] - s[0]).pow(2) + (a[1] - s[1]).pow(2)
        })
        .sum()
}

fn brute(slots: &[[f32; 2]], agents: &[[f32; 2]]) -> i64 {
    fn go(
        i: usize,
        used: &mut Vec<bool>,
        map: &mut Vec<u32>,
        s: &[[f32; 2]],
        a: &[[f32; 2]],
    ) -> i64 {
        if i == a.len() {
            return cost(s, a, map);
        }
        let mut best = i64::MAX;
        for j in 0..s.len() {
            if !used[j] {
                used[j] = true;
                map.push(j as u32);
                best = best.min(go(i + 1, used, map, s, a));
                map.pop();
                used[j] = false;
            }
        }
        best
    }
    go(
        0,
        &mut vec![false; slots.len()],
        &mut Vec::new(),
        slots,
        agents,
    )
}

fn injective(map: &[u32], m: usize) {
    let mut seen = vec![false; m];
    for &s in map {
        assert!(
            (s as usize) < m && !seen[s as usize],
            "slot {s} out of range or reused"
        );
        seen[s as usize] = true;
    }
}

fn point(rng: &mut DeterministicRng) -> [f32; 2] {
    [rng.next_f32() * 10.0 - 5.0, rng.next_f32() * 10.0 - 5.0]
}

#[test]
fn optimal_against_brute_force() {
    let mut rng = DeterministicRng::new(0x5107);
    let mut scratch = AssignScratch::default();
    for case in 0..50 {
        let n = rng.gen_range_usize(1..7);
        let m = rng.gen_range_usize(n..8);
        let slots: Vec<_> = (0..m).map(|_| point(&mut rng)).collect();
        let agents: Vec<_> = (0..n).map(|_| point(&mut rng)).collect();
        let map = assign(&slots, &agents, &mut scratch).unwrap();
        assert_eq!(map.len(), n);
        injective(&map, m);
        assert_eq!(
            cost(&slots, &agents, &map),
            brute(&slots, &agents),
            "case {case}: n {n}, m {m}"
        );
        assert_eq!(
            assign(&slots, &agents, &mut scratch).unwrap(),
            map,
            "case {case}: reused scratch"
        );
    }
}

#[test]
fn ties_are_pinned() {
    let mut scratch = AssignScratch::default();
    // Two agents on one point, between two slots.
    let line = [[-1.0, 0.0], [1.0, 0.0]];
    assert_eq!(
        assign(&line, &[[0.0, 0.0], [0.0, 0.0]], &mut scratch).unwrap(),
        vec![0, 1]
    );
    // Four agents on the centre of a symmetric square.
    let square = [[-1.0, 1.0], [1.0, 1.0], [-1.0, -1.0], [1.0, -1.0]];
    let centre = [[0.0, 0.0]; 4];
    assert_eq!(
        assign(&square, &centre, &mut scratch).unwrap(),
        vec![0, 1, 2, 3]
    );
    // Agents exactly between slots on a line.
    let slots = [[0.0, 0.0], [2.0, 0.0], [4.0, 0.0]];
    let agents = [[1.0, 0.0], [3.0, 0.0]];
    assert_eq!(assign(&slots, &agents, &mut scratch).unwrap(), vec![0, 1]);
}

#[test]
fn full_256_by_256_is_injective() {
    let mut rng = DeterministicRng::new(256);
    let slots: Vec<_> = (0..256).map(|_| point(&mut rng)).collect();
    let agents: Vec<_> = (0..256).map(|_| point(&mut rng)).collect();
    let map = assign(&slots, &agents, &mut AssignScratch::default()).unwrap();
    assert_eq!(map.len(), 256);
    injective(&map, 256);
}

#[test]
fn no_agents_no_slots_taken() {
    assert!(
        assign(&[[0.0, 0.0]], &[], &mut AssignScratch::default())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn more_agents_than_slots_is_an_error() {
    let mut scratch = AssignScratch::default();
    let slots = [[0.0, 0.0], [1.0, 0.0]];
    let agents = [[0.0, 0.0], [1.0, 0.0], [2.0, 0.0]];
    assert_eq!(
        assign(&slots, &agents, &mut scratch),
        Err(SlotError::TooManyAgents)
    );
    assert_eq!(
        assign(&[], &[[0.0, 0.0]], &mut scratch),
        Err(SlotError::TooManyAgents)
    );
    assert_eq!(
        assign(&slots, &agents[..2], &mut scratch).unwrap(),
        vec![0, 1]
    );
}

// ---- identity against the reference solver ----

mod reference {
    //! The solver as it was before the cost matrix and deferred potentials: the oracle every
    //! restructure of `assign` must match bit for bit, tie choices included.

    const CLAMP_CM: i64 = 1 << 24;
    const INF: i64 = i64::MAX;

    fn quantize(p: [f32; 2]) -> [i64; 2] {
        p.map(|c| ((c * 100.0).round() as i64).clamp(-CLAMP_CM, CLAMP_CM))
    }

    fn dist2(a: [i64; 2], b: [i64; 2]) -> i64 {
        let (dx, dz) = (a[0] - b[0], a[1] - b[1]);
        dx * dx + dz * dz
    }

    pub fn reference_assign(slots: &[[f32; 2]], agents: &[[f32; 2]]) -> Option<Vec<u32>> {
        let (n, m) = (agents.len(), slots.len());
        if n > m {
            return None;
        }
        if n == 0 {
            return Some(Vec::new());
        }
        let slots: Vec<_> = slots.iter().map(|&p| quantize(p)).collect();
        let agents: Vec<_> = agents.iter().map(|&p| quantize(p)).collect();
        let mut u = vec![0i64; n + 1];
        let mut v = vec![0i64; m + 1];
        let mut p = vec![0usize; m + 1];
        let mut way = vec![0usize; m + 1];
        for i in 1..=n {
            p[0] = i;
            let mut j0 = 0;
            let mut minv = vec![INF; m + 1];
            let mut used = vec![false; m + 1];
            loop {
                used[j0] = true;
                let i0 = p[j0];
                let mut delta = INF;
                let mut j1 = 0;
                for j in 1..=m {
                    if used[j] {
                        continue;
                    }
                    let cur = dist2(agents[i0 - 1], slots[j - 1]) - u[i0] - v[j];
                    if cur < minv[j] {
                        minv[j] = cur;
                        way[j] = j0;
                    }
                    if minv[j] < delta {
                        delta = minv[j];
                        j1 = j;
                    }
                }
                for j in 0..=m {
                    if used[j] {
                        u[p[j]] += delta;
                        v[j] -= delta;
                    } else {
                        minv[j] -= delta;
                    }
                }
                j0 = j1;
                if p[j0] == 0 {
                    break;
                }
            }
            loop {
                let j1 = way[j0];
                p[j0] = p[j1];
                j0 = j1;
                if j0 == 0 {
                    break;
                }
            }
        }
        let mut out = vec![0u32; n];
        for j in 1..=m {
            if p[j] != 0 {
                out[p[j] - 1] = (j - 1) as u32;
            }
        }
        Some(out)
    }
}

use ludion_slots::{Layout, slot_offsets};
use reference::reference_assign;

const SPACING: [f32; 2] = [1.2, 1.4];

fn block(n: usize, files: u32) -> Vec<[f32; 2]> {
    slot_offsets(&Layout::Block { files }, SPACING, n).unwrap()
}

/// The block turned 180 degrees about the origin, as a formation's about-face.
fn about_face(slots: &[[f32; 2]]) -> Vec<[f32; 2]> {
    slots.iter().map(|s| [-s[0], -s[1]]).collect()
}

/// The block mirrored through its own centroid, so every agent sits exactly on a slot.
fn centroid_mirror(slots: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let n = slots.len() as f32;
    let c = slots
        .iter()
        .fold([0.0f32; 2], |c, s| [c[0] + s[0] / n, c[1] + s[1] / n]);
    slots
        .iter()
        .map(|s| [2.0 * c[0] - s[0], 2.0 * c[1] - s[1]])
        .collect()
}

fn grid(side: usize, offset: f32) -> Vec<[f32; 2]> {
    (0..side * side)
        .map(|k| [(k % side) as f32 + offset, (k / side) as f32 + offset])
        .collect()
}

/// One identity case: `(label, slots, agents)`.
type Case = (String, Vec<[f32; 2]>, Vec<[f32; 2]>);

/// Every case the identity test runs.
fn identity_cases() -> Vec<Case> {
    let mut cases = Vec::new();
    let mut rng = DeterministicRng::new(0x1d3a);
    for k in 0..400 {
        let n = 1 + k % 64;
        let m = rng.gen_range_usize(n..n + 9);
        let slots = (0..m).map(|_| point(&mut rng)).collect();
        let agents = (0..n).map(|_| point(&mut rng)).collect();
        cases.push((format!("scatter {k}: n {n}, m {m}"), slots, agents));
    }
    for n in [100, 256] {
        let slots: Vec<_> = (0..n).map(|_| point(&mut rng)).collect();
        let agents = (0..n).map(|_| point(&mut rng)).collect();
        cases.push((format!("scatter {n}"), slots, agents));
    }
    for (n, files) in [(100, 10), (256, 16), (64, 8), (37, 6)] {
        let slots = block(n, files);
        cases.push((
            format!("about-face {n}/{files}"),
            slots.clone(),
            about_face(&slots),
        ));
        cases.push((
            format!("centroid mirror {n}/{files}"),
            slots.clone(),
            centroid_mirror(&slots),
        ));
        cases.push((
            format!("in place {n}/{files}"),
            slots.clone(),
            slots.clone(),
        ));
        let wedge = slot_offsets(&Layout::Wedge, SPACING, n).unwrap();
        cases.push((
            format!("wedge about-face {n}"),
            wedge.clone(),
            about_face(&wedge),
        ));
    }
    cases.push(("one point".into(), grid(6, 0.0), vec![[0.5, 0.5]; 30]));
    cases.push((
        "duplicate slots".into(),
        [[1.0, 1.0]; 12].into_iter().chain(grid(3, 0.0)).collect(),
        (0..15).map(|_| point(&mut rng)).collect(),
    ));
    cases.push(("half-cell grid".into(), grid(10, 0.0), grid(10, 0.5)));
    cases.push((
        "half-cell grid, fewer agents".into(),
        grid(12, 0.0),
        grid(9, 0.5),
    ));
    cases.push(("n < m on a line".into(), grid(8, 0.0), vec![[3.5, 0.0]; 5]));
    cases.push(("no agents".into(), grid(4, 0.0), Vec::new()));
    let far = 1.0e6;
    cases.push((
        "clamped extremes".into(),
        vec![
            [far, far],
            [-far, far],
            [far, -far],
            [-far, -far],
            [0.0, 0.0],
        ],
        vec![[-far, -far], [far, far], [-far, far], [far, -far]],
    ));
    cases
}

#[test]
fn identical_to_the_reference_solver() {
    let mut scratch = AssignScratch::default();
    for (label, slots, agents) in identity_cases() {
        let want = reference_assign(&slots, &agents).expect("n <= m");
        assert_eq!(
            assign(&slots, &agents, &mut scratch).unwrap(),
            want,
            "{label}"
        );
    }
}

// ---- timing ----

const BENCH_REPS: usize = 25;

/// Median wall time of `BENCH_REPS` runs of `solve`, after one warm-up, in milliseconds.
#[allow(clippy::disallowed_methods)]
fn median_ms(mut solve: impl FnMut()) -> f64 {
    solve();
    let mut laps: Vec<f64> = (0..BENCH_REPS)
        .map(|_| {
            let start = std::time::Instant::now();
            solve();
            start.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    laps.sort_by(f64::total_cmp);
    laps[BENCH_REPS / 2]
}

/// Agents scattered over the block's bounding square.
fn block_scatter(slots: &[[f32; 2]], seed: u64) -> Vec<[f32; 2]> {
    let lo = slots
        .iter()
        .fold([f32::MAX; 2], |m, s| [m[0].min(s[0]), m[1].min(s[1])]);
    let hi = slots
        .iter()
        .fold([f32::MIN; 2], |m, s| [m[0].max(s[0]), m[1].max(s[1])]);
    let side = (hi[0] - lo[0]).max(hi[1] - lo[1]);
    let mut rng = DeterministicRng::new(seed);
    (0..slots.len())
        .map(|_| [lo[0] + rng.next_f32() * side, lo[1] + rng.next_f32() * side])
        .collect()
}

/// Reference against current solver on the formation bench's shapes: median ms, printed. The
/// reference allocates per call; `assign` runs on a warm scratch.
#[test]
#[ignore = "timing; run with --release -- --ignored --nocapture"]
fn assign_bench() {
    let mut scratch = AssignScratch::default();
    for (n, files) in [(100, 10), (256, 16)] {
        let slots = block(n, files);
        for (case, agents) in [
            ("scatter", block_scatter(&slots, n as u64)),
            ("about_face", about_face(&slots)),
        ] {
            assert_eq!(
                assign(&slots, &agents, &mut scratch).unwrap(),
                reference_assign(&slots, &agents).unwrap()
            );
            let reference = median_ms(|| {
                std::hint::black_box(reference_assign(&slots, &agents));
            });
            let current = median_ms(|| {
                std::hint::black_box(assign(&slots, &agents, &mut scratch).unwrap());
            });
            println!(
                "n{n}_{case}: reference {reference:.3} ms, assign {current:.3} ms ({:.1}x)",
                reference / current
            );
        }
    }
}
