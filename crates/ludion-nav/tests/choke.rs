//! Chokepoints: a narrow bridge is one, a wide one and a dead end are none, a narrow T is three, ids
//! survive a rebuild elsewhere, the computation is a pure function, and `update` equals a whole compute
//! after any run of edits.

mod common;

use common::*;
use ludion_nav::{
    Chokepoints, Clearance, ColumnSource, FloorSample, NavGrid, NavOverlay, NodeId, NodeKey,
};

/// 64 x 48 open banks with a no-node river on rows 18..=29, crossed by a deck over columns `deck`.
fn river(deck: std::ops::RangeInclusive<u32>) -> impl ColumnSource {
    FnSource(move |i, j, out: &mut Vec<FloorSample>| {
        if !(18..=29).contains(&j) || deck.contains(&i) {
            out.push(flat(0.0));
        }
    })
}

fn chokepoints(grid: &NavGrid) -> Chokepoints {
    Chokepoints::compute(grid, &Clearance::compute(grid, 32), 8.0)
}

#[test]
fn a_narrow_bridge_is_one_chokepoint_between_the_banks() {
    let grid = NavGrid::build(params(64, 48), &river(30..=33));
    let c = chokepoints(&grid);
    assert_eq!(c.list().len(), 1, "{:?}", c.list());
    let bridge = &c.list()[0];
    let z = [bridge.end_points[0][2], bridge.end_points[1][2]];
    assert!(z[0] < 18.0 && z[1] > 29.0, "{z:?}");
    assert!(bridge.ends[0] < bridge.ends[1]);
    assert!(bridge.min_clearance < 4.0 && bridge.nodes > 0);
    assert_eq!(c.width(), 8.0);
    assert_eq!(c.generation(), grid.generation());

    let mid = grid.node_at(at(31, 24, 0.0)).unwrap();
    assert_eq!(c.chokepoint_at(&grid, mid), Some(0));
    let bank = grid.node_at(at(10, 5, 0.0)).unwrap();
    assert_eq!(c.chokepoint_at(&grid, bank), None);
}

#[test]
fn a_wide_bridge_is_no_chokepoint() {
    let grid = NavGrid::build(params(64, 48), &river(26..=37));
    assert!(chokepoints(&grid).list().is_empty());
}

#[test]
fn a_dead_end_alcove_is_no_chokepoint() {
    // An open room on rows 0..=19, an alcove on columns 20..=23 running to the far border.
    let src = FnSource(|i, j, out: &mut Vec<FloorSample>| {
        if j <= 19 || (20..=23).contains(&i) {
            out.push(flat(0.0));
        }
    });
    let grid = NavGrid::build(params(48, 32), &src);
    assert!(chokepoints(&grid).list().is_empty());
}

fn in_rect(p: [f32; 3], x: (u32, u32), z: (u32, u32)) -> bool {
    p[0] >= x.0 as f32 && p[0] <= x.1 as f32 + 1.0 && p[2] >= z.0 as f32 && p[2] <= z.1 as f32 + 1.0
}

#[test]
fn a_narrow_t_between_three_rooms_is_three_chokepoints() {
    const LEFT: ((u32, u32), (u32, u32)) = ((0, 19), (22, 41));
    const RIGHT: ((u32, u32), (u32, u32)) = ((76, 95), (22, 41));
    const BOTTOM: ((u32, u32), (u32, u32)) = ((38, 57), (60, 79));
    let src = FnSource(|i, j, out: &mut Vec<FloorSample>| {
        let room = |r: ((u32, u32), (u32, u32))| {
            (r.0.0..=r.0.1).contains(&i) && (r.1.0..=r.1.1).contains(&j)
        };
        let across = (20..=75).contains(&i) && (30..=33).contains(&j);
        let down = (46..=49).contains(&i) && (34..=59).contains(&j);
        if room(LEFT) || room(RIGHT) || room(BOTTOM) || across || down {
            out.push(flat(0.0));
        }
    });
    let grid = NavGrid::build(params(96, 80), &src);
    let c = chokepoints(&grid);
    assert_eq!(c.list().len(), 3, "{:?}", c.list());
    let mut ids: Vec<_> = c.list().iter().map(|k| k.id).collect();
    ids.dedup();
    assert_eq!(ids.len(), 3);
    let mut rooms = Vec::new();
    for k in c.list() {
        let inside: Vec<usize> = [LEFT, RIGHT, BOTTOM]
            .iter()
            .enumerate()
            .filter(|(_, r)| k.end_points.iter().any(|&p| in_rect(p, r.0, r.1)))
            .map(|(n, _)| n)
            .collect();
        assert_eq!(inside.len(), 1, "{k:?}");
        rooms.push(inside[0]);
    }
    rooms.sort_unstable();
    assert_eq!(rooms, [0, 1, 2]);

    // `span_keys` names exactly the nodes `span_at` holds.
    let mut keys: Vec<NodeKey> = c.span_keys().collect();
    keys.sort_unstable();
    let mut scanned = Vec::new();
    for j in 0..80 {
        for i in 0..96 {
            for n in grid.column_nodes(i, j) {
                if c.span_at(&grid, NodeId(n)).is_some() {
                    let rank = n - grid.column_nodes(i, j).start;
                    scanned.push(NodeKey {
                        cell: j * 96 + i,
                        rank,
                    });
                }
            }
        }
    }
    assert!(!scanned.is_empty());
    assert_eq!(keys, scanned);
}

#[test]
fn a_bridge_keeps_its_id_and_ends_across_a_rebuild_elsewhere() {
    let mut grid = NavGrid::build(params(64, 48), &river(30..=33));
    let before = chokepoints(&grid).list()[0].clone();
    let decked = FnSource(|i, j, out: &mut Vec<FloorSample>| {
        river(30..=33).column(i, j, [0.0, 0.0], out);
        if (2..=8).contains(&i) && (2..=8).contains(&j) {
            out.push(flat(3.0));
        }
    });
    let count = grid.node_count();
    grid.rebuild_region(&decked, [2, 2], [8, 8]);
    assert!(grid.node_count() > count);
    let after = chokepoints(&grid);
    assert_eq!(after.list().len(), 1, "{:?}", after.list());
    let bridge = &after.list()[0];
    assert_eq!(bridge.id, before.id);
    assert_eq!(bridge.ends, before.ends);
    assert_eq!(bridge.end_points, before.end_points);
}

#[test]
fn compute_is_a_pure_function() {
    let grid = NavGrid::build(params(64, 48), &river(30..=33));
    let clearance = Clearance::compute(&grid, 32);
    assert_eq!(
        Chokepoints::compute(&grid, &clearance, 8.0),
        Chokepoints::compute(&grid, &clearance, 8.0)
    );
}

// ---- partial update ----

const WIDTH: f32 = 8.0;
/// The smallest cap at least half of `WIDTH`, so the region an edit reaches stays a fraction of the map.
const CAP: u32 = 6;

/// 128 x 64 open banks with a no-node river on rows 28..=35, crossed by a deck over columns `decks`;
/// `holes` are cells with no node.
fn wide_river(decks: &[std::ops::RangeInclusive<u32>], holes: &[(u32, u32)]) -> impl ColumnSource {
    let (decks, holes) = (decks.to_vec(), holes.to_vec());
    FnSource(move |i, j, out: &mut Vec<FloorSample>| {
        let open = !(28..=35).contains(&j) || decks.iter().any(|d| d.contains(&i));
        if open && !holes.contains(&(i, j)) {
            out.push(flat(0.0));
        }
    })
}

/// Brings clearance and chokepoints up to date, asserts they equal a whole compute, and returns whether
/// the chokepoints' partial path ran.
fn updated(grid: &NavGrid, clearance: &mut Clearance, c: &mut Chokepoints) -> bool {
    clearance.update(grid);
    let partial = c.update(grid, clearance);
    assert_eq!(*c, Chokepoints::compute(grid, clearance, WIDTH));
    partial
}

fn river_start() -> (NavGrid, Clearance, Chokepoints) {
    let grid = NavGrid::build(params(128, 64), &wide_river(&[10..=13, 110..=113], &[]));
    let clearance = Clearance::compute(&grid, CAP);
    let c = Chokepoints::compute(&grid, &clearance, WIDTH);
    assert_eq!(c.list().len(), 2, "{:?}", c.list());
    (grid, clearance, c)
}

fn blocking(grid: &NavGrid, cells: &[(u32, u32)]) -> NavOverlay {
    let mut overlay = NavOverlay::new(grid.node_count());
    for &(i, j) in cells {
        overlay.block(grid.node_at(at(i, j, 0.0)).unwrap().0);
    }
    overlay
}

#[test]
fn an_update_after_a_wall_closes_a_bridge_drops_it_and_keeps_the_other() {
    let (mut grid, mut clearance, mut c) = river_start();
    let far = c.list()[1].clone();
    let wall: Vec<_> = (10..=13).map(|i| (i, 31)).collect();
    grid.rebuild_region(
        &wide_river(&[10..=13, 110..=113], &wall),
        [10, 31],
        [13, 31],
    );
    assert!(updated(&grid, &mut clearance, &mut c));
    assert_eq!(c.list(), [far]);
}

#[test]
fn an_update_after_a_deck_opens_a_bridge_adds_it_between_the_others() {
    let (mut grid, mut clearance, mut c) = river_start();
    grid.rebuild_region(
        &wide_river(&[10..=13, 60..=63, 110..=113], &[]),
        [60, 28],
        [63, 35],
    );
    assert!(updated(&grid, &mut clearance, &mut c));
    assert_eq!(c.list().len(), 3, "{:?}", c.list());
}

#[test]
fn an_update_after_a_blocker_mid_span_equals_a_whole_compute() {
    let (mut grid, mut clearance, mut c) = river_start();
    assert!(grid.set_overlay(Some(blocking(&grid, &[(11, 31), (12, 32)]))));
    assert!(updated(&grid, &mut clearance, &mut c));
}

#[test]
fn an_update_far_from_every_chokepoint_keeps_the_list() {
    let (mut grid, mut clearance, mut c) = river_start();
    let before = c.list().to_vec();
    assert!(grid.set_overlay(Some(blocking(&grid, &[(60, 14)]))));
    assert!(updated(&grid, &mut clearance, &mut c));
    assert_eq!(c.list(), before);
}

#[test]
fn an_update_inside_one_arm_of_the_t_re_derives_the_split_and_keeps_the_arms() {
    const LEFT: ((u32, u32), (u32, u32)) = ((0, 19), (22, 41));
    const RIGHT: ((u32, u32), (u32, u32)) = ((76, 95), (22, 41));
    const BOTTOM: ((u32, u32), (u32, u32)) = ((38, 57), (60, 79));
    let t = |hole: Option<(u32, u32)>| {
        FnSource(move |i, j, out: &mut Vec<FloorSample>| {
            let room = |r: ((u32, u32), (u32, u32))| {
                (r.0.0..=r.0.1).contains(&i) && (r.1.0..=r.1.1).contains(&j)
            };
            let across = (20..=75).contains(&i) && (30..=33).contains(&j);
            let down = (46..=49).contains(&i) && (34..=59).contains(&j);
            if (room(LEFT) || room(RIGHT) || room(BOTTOM) || across || down) && hole != Some((i, j))
            {
                out.push(flat(0.0));
            }
        })
    };
    let mut grid = NavGrid::build(params(96, 80), &t(None));
    let mut clearance = Clearance::compute(&grid, CAP);
    let mut c = Chokepoints::compute(&grid, &clearance, WIDTH);
    assert_eq!(c.list().len(), 3, "{:?}", c.list());
    let arm = |c: &Chokepoints, r: ((u32, u32), (u32, u32))| {
        c.list()
            .iter()
            .find(|k| k.end_points.iter().any(|&p| in_rect(p, r.0, r.1)))
            .map(|k| k.id)
    };
    let (left, right) = (arm(&c, LEFT), arm(&c, RIGHT));
    grid.rebuild_region(&t(Some((46, 52))), [46, 52], [46, 52]);
    assert!(updated(&grid, &mut clearance, &mut c));
    assert_eq!(c.list().len(), 3, "{:?}", c.list());
    assert_eq!((arm(&c, LEFT), arm(&c, RIGHT)), (left, right));
}

#[test]
fn an_update_after_seventeen_changes_falls_back_to_a_whole_compute() {
    let (mut grid, mut clearance, mut c) = river_start();
    for k in 0..17 {
        assert!(grid.set_overlay(Some(blocking(&grid, &[(40 + k, 5)]))));
    }
    assert!(!updated(&grid, &mut clearance, &mut c));
}

#[test]
fn an_update_with_a_stale_clearance_falls_back_to_a_whole_compute() {
    let (mut grid, clearance, mut c) = river_start();
    assert!(grid.set_overlay(Some(blocking(&grid, &[(11, 31)]))));
    assert!(!c.update(&grid, &clearance));
    assert_eq!(c, Chokepoints::compute(&grid, &clearance, WIDTH));
}

#[test]
fn an_update_with_a_clearance_of_another_cap_falls_back_to_a_whole_compute() {
    let (mut grid, _, mut c) = river_start();
    assert!(grid.set_overlay(Some(blocking(&grid, &[(11, 31)]))));
    let wider = Clearance::compute(&grid, CAP + 2);
    assert!(!c.update(&grid, &wider));
    assert_eq!(c, Chokepoints::compute(&grid, &wider, WIDTH));
}

#[test]
fn an_up_to_date_update_is_a_no_op() {
    let (grid, clearance, mut c) = river_start();
    let before = c.clone();
    assert!(!c.update(&grid, &clearance));
    assert_eq!(c, before);
}

/// A seeded generator for the edit mix; no dependency.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as u32
    }
    fn below(&mut self, n: u32) -> u32 {
        self.next() % n
    }
}

const SIDE: u32 = 96;
const RIVER: std::ops::RangeInclusive<u32> = 44..=51;
const MID: u32 = 47;

/// Per cell: 0 no node, 1 ground, 2 ground with a deck above.
struct World(Vec<u8>);

impl World {
    /// Banks either side of the river, with three pairs of narrow bridges two cells apart.
    fn new() -> World {
        let mut cells = vec![1u8; (SIDE * SIDE) as usize];
        for j in RIVER {
            for i in 0..SIDE {
                let bridge = [10, 14, 40, 44, 70, 74]
                    .iter()
                    .any(|&c| (c..c + 2).contains(&i));
                cells[(j * SIDE + i) as usize] = u8::from(bridge);
            }
        }
        World(cells)
    }
    fn at(&self, i: u32, j: u32) -> u8 {
        self.0[(j * SIDE + i) as usize]
    }
    fn fill(&mut self, min: [u32; 2], max: [u32; 2], v: u8) {
        for j in min[1]..=max[1] {
            for i in min[0]..=max[0] {
                self.0[(j * SIDE + i) as usize] = v;
            }
        }
    }
    fn column(&self, i: u32, j: u32, out: &mut Vec<FloorSample>) {
        match self.at(i, j) {
            0 => {}
            1 => out.push(flat(0.0)),
            _ => {
                out.push(flat(0.0));
                out.push(flat(3.0));
            }
        }
    }
    /// The open runs of the river's middle row, as `(first, last)` columns.
    fn runs(&self) -> Vec<(u32, u32)> {
        let mut runs: Vec<(u32, u32)> = Vec::new();
        for i in 0..SIDE {
            if self.at(i, MID) == 0 {
                continue;
            }
            match runs.last_mut() {
                Some(r) if r.1 + 1 == i => r.1 = i,
                _ => runs.push((i, i)),
            }
        }
        runs
    }
}

#[derive(Default, Debug)]
struct Seen {
    merges: u32,
    splits: u32,
    sorted_before: u32,
    partial: u32,
}

/// One random edit on `world` and `grid`.
fn edit(world: &mut World, grid: &mut NavGrid, rng: &mut Lcg, seen: &mut Seen) {
    let rebuild = |world: &World, grid: &mut NavGrid, min: [u32; 2], max: [u32; 2]| {
        grid.rebuild_region(
            &FnSource(|i, j, out: &mut Vec<FloorSample>| world.column(i, j, out)),
            min,
            max,
        );
    };
    let runs = world.runs();
    match rng.below(6) {
        // Merge: fill the gap between two neighbouring bridges across the river.
        0 if runs.windows(2).any(|w| w[1].0 - w[0].1 <= 5) => {
            let w = runs.windows(2).find(|w| w[1].0 - w[0].1 <= 5).unwrap();
            let (min, max) = ([w[0].1 + 1, *RIVER.start()], [w[1].0 - 1, *RIVER.end()]);
            world.fill(min, max, 1);
            rebuild(world, grid, min, max);
            seen.merges += 1;
        }
        // Split: a hole across one bridge, mid-river.
        1 if !runs.is_empty() => {
            let r = runs[rng.below(runs.len() as u32) as usize];
            let j = RIVER.start() + 1 + rng.below(6);
            let (min, max) = ([r.0, j], [r.1, j]);
            world.fill(min, max, 0);
            rebuild(world, grid, min, max);
            seen.splits += 1;
        }
        // A new narrow bridge, one to five columns wide.
        2 => {
            let w = 1 + rng.below(5);
            let i = rng.below(SIDE - w);
            let (min, max) = ([i, *RIVER.start()], [i + w - 1, *RIVER.end()]);
            world.fill(min, max, 1);
            rebuild(world, grid, min, max);
        }
        // Holes or decks anywhere, of any size, the border included.
        3 | 4 => {
            let (w, h) = (1 + rng.below(12), 1 + rng.below(12));
            let (i, j) = (rng.below(SIDE), rng.below(SIDE));
            let (min, max) = (
                [i, j],
                [(i + w - 1).min(SIDE - 1), (j + h - 1).min(SIDE - 1)],
            );
            let v = if rng.below(2) == 0 {
                0
            } else {
                1 + rng.below(2) as u8
            };
            world.fill(min, max, v);
            rebuild(world, grid, min, max);
        }
        // Blockers on one to three ground nodes.
        _ => {
            let mut overlay = NavOverlay::new(grid.node_count());
            for _ in 0..1 + rng.below(3) {
                let (i, j) = (rng.below(SIDE), rng.below(SIDE));
                if let Some(n) = grid.node_at(at(i, j, 0.0)) {
                    overlay.block(n.0);
                }
            }
            grid.set_overlay(Some(overlay));
        }
    }
}

#[test]
fn update_equals_a_whole_compute_over_random_edits() {
    let mut rng = Lcg(0xc40e);
    let mut seen = Seen::default();
    let mut world = World::new();
    let source = |world: &World| {
        NavGrid::build(
            params(SIDE, SIDE),
            &FnSource(|i, j, out: &mut Vec<FloorSample>| world.column(i, j, out)),
        )
    };
    let mut grid = source(&world);
    let mut clearance = Clearance::compute(&grid, CAP);
    let mut c = Chokepoints::compute(&grid, &clearance, WIDTH);
    for iteration in 0..200 {
        if iteration % 40 == 0 {
            world = World::new();
            grid.rebuild_region(
                &FnSource(|i, j, out: &mut Vec<FloorSample>| world.column(i, j, out)),
                [0, 0],
                [SIDE - 1, SIDE - 1],
            );
        }
        let before: Vec<_> = c.list().iter().map(|k| k.id).collect();
        for _ in 0..1 + rng.below(3) {
            edit(&mut world, &mut grid, &mut rng, &mut seen);
        }
        clearance.update(&grid);
        seen.partial += u32::from(c.update(&grid, &clearance));
        assert_eq!(
            c,
            Chokepoints::compute(&grid, &clearance, WIDTH),
            "iteration {iteration}"
        );
        let after: Vec<_> = c.list().iter().map(|k| k.id).collect();
        if after.iter().any(|id| {
            !before.contains(id) && after.iter().any(|kept| before.contains(kept) && kept > id)
        }) {
            seen.sorted_before += 1;
        }
    }
    assert!(
        seen.merges > 0 && seen.splits > 0 && seen.sorted_before > 0,
        "{seen:?}"
    );
    assert!(seen.partial > 100, "{seen:?}");
}
