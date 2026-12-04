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
