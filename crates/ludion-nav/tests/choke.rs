//! Chokepoints: a narrow bridge is one, a wide one and a dead end are none, a narrow T is three, ids
//! survive a rebuild elsewhere, and the computation is a pure function.

mod common;

use common::*;
use ludion_nav::{Chokepoints, Clearance, ColumnSource, FloorSample, NavGrid};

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
