//! Point-to-point A*: agreement with the flow field's Dijkstra, determinism, partial paths, string pulling.

mod common;

use common::*;
use ludion_core::rng::DeterministicRng;
use ludion_nav::{
    ColumnSource, FlowField, NEIGHBORS, NavGrid, NavLinks, NavOverlay, NodeId, OffMeshLink,
    PathOptions, PathStatus, RouteScratch, find_path, find_path_linked, line_exit, nearest_node,
    reachable_within, route_costs, string_pull, walkable_line,
};

/// 32x32 ground with two walls, an unreachable ledge, and a deck at y=1.5 reached by a ramp.
fn world() -> impl ColumnSource {
    FnSource(|i, j, out| match (i, j) {
        (10, 0..=23) => {}
        (12..=27, 20) => {}
        (2..=5, 26..=29) => out.push(flat(3.0)),
        (22, 2..=5) => out.push(tilted(0.345, 30.0)),
        (23, 2..=5) => out.push(tilted(0.9226, 30.0)),
        (24..=27, 2..=5) => out.push(flat(1.5)),
        _ => out.push(flat(0.0)),
    })
}

fn lcg(state: &mut u64) -> u32 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (*state >> 33) as u32
}

#[test]
fn a_star_matches_the_flow_field_on_a_thousand_pairs() {
    let grid = NavGrid::build(params(32, 32), &world());
    let n = grid.node_count() as u32;
    let mut state = 7u64;
    let mut field = FlowField::default();
    let (mut complete, mut unreachable) = (0, 0);
    for _ in 0..1000 {
        let from = NodeId(lcg(&mut state) % n);
        let to = NodeId(lcg(&mut state) % n);
        field.compute(&grid, to, f32::INFINITY);
        let want = field.distance(from);
        let got = find_path(
            &grid,
            from,
            to,
            &PathOptions {
                partial: false,
                ..PathOptions::default()
            },
        );
        if want.is_finite() {
            assert_eq!(got.status, PathStatus::Complete, "{from:?} -> {to:?}");
            assert!(
                (got.cost - want).abs() <= 1e-4 * want.max(1.0),
                "{from:?} -> {to:?}: {} vs {want}",
                got.cost
            );
            assert_eq!(got.nodes.first(), Some(&from));
            assert_eq!(got.nodes.last(), Some(&to));
            complete += 1;
        } else {
            assert_eq!(got.status, PathStatus::Unreachable, "{from:?} -> {to:?}");
            assert!(got.nodes.is_empty() && got.cost.is_infinite());
            unreachable += 1;
        }
    }
    assert!(
        complete > 500 && unreachable > 10,
        "{complete} / {unreachable}"
    );
}

#[test]
fn the_same_request_gives_the_same_result() {
    let grid = NavGrid::build(params(32, 32), &world());
    let a = grid.node_at(at(1, 1, 0.0)).unwrap();
    let b = grid.node_at(at(30, 30, 0.0)).unwrap();
    let opts = PathOptions::default();
    assert_eq!(find_path(&grid, a, b, &opts), find_path(&grid, a, b, &opts));
    let same = find_path(&grid, a, a, &opts);
    assert_eq!(
        (same.status, same.cost, same.nodes.len()),
        (PathStatus::Complete, 0.0, 1)
    );
}

#[test]
fn the_deck_is_reached_only_by_its_ramp() {
    let grid = NavGrid::build(params(32, 32), &world());
    let a = grid.node_at(at(18, 3, 0.0)).unwrap();
    let deck = grid.node_at(at(26, 3, 1.5)).unwrap();
    let path = find_path(&grid, a, deck, &PathOptions::default());
    assert_eq!(path.status, PathStatus::Complete);
    assert!(
        path.nodes
            .iter()
            .any(|n| (22..=23).contains(&((grid.node_pos(*n)[0]) as u32)))
    );
}

#[test]
fn a_partial_path_ends_at_the_node_nearest_the_goal() {
    let grid = NavGrid::build(params(32, 32), &world());
    let ledge = grid.node_at(at(3, 27, 3.0)).unwrap();
    let from = grid.node_at(at(8, 27, 0.0)).unwrap();
    let path = find_path(&grid, from, ledge, &PathOptions::default());
    assert_eq!(path.status, PathStatus::Partial);
    let end = grid.node_pos(*path.nodes.last().unwrap());
    // The ledge block is ringed by ground at i=6 / j=25 / j=30; the nearest ground to (3.5, 27.5) is adjacent.
    let (dx, dz) = (end[0] - 3.5, end[2] - 27.5);
    let d = ludion_core::math::sqrt(dx * dx + dz * dz);
    assert!(d < 3.0, "ended at {end:?}");
    assert!(end[1] == 0.0);
    let strict = find_path(
        &grid,
        from,
        ledge,
        &PathOptions {
            partial: false,
            ..PathOptions::default()
        },
    );
    assert_eq!(strict.status, PathStatus::Unreachable);
}

#[test]
fn the_expansion_cap_bounds_the_search() {
    let grid = NavGrid::build(params(32, 32), &world());
    let a = grid.node_at(at(1, 1, 0.0)).unwrap();
    let b = grid.node_at(at(30, 30, 0.0)).unwrap();
    let path = find_path(
        &grid,
        a,
        b,
        &PathOptions {
            max_expanded: 10,
            ..PathOptions::default()
        },
    );
    assert_eq!(path.status, PathStatus::Partial);
    assert_eq!(path.expanded, 10);
}

#[test]
fn a_cost_cap_below_the_true_cost_is_partial_or_unreachable() {
    let grid = NavGrid::build(params(32, 32), &world());
    let a = grid.node_at(at(1, 1, 0.0)).unwrap();
    let b = grid.node_at(at(30, 30, 0.0)).unwrap();
    let full = find_path(&grid, a, b, &PathOptions::default());
    let cap = full.cost * 0.5;
    let partial = find_path(
        &grid,
        a,
        b,
        &PathOptions {
            max_cost: cap,
            ..PathOptions::default()
        },
    );
    assert_eq!(partial.status, PathStatus::Partial);
    assert!(partial.cost <= cap);
    let strict = find_path(
        &grid,
        a,
        b,
        &PathOptions {
            max_cost: cap,
            partial: false,
            ..PathOptions::default()
        },
    );
    assert_eq!(strict.status, PathStatus::Unreachable);
}

#[test]
fn string_pulling_keeps_walkable_legs_and_one_corner_of_an_l() {
    // An L: row j=0 from i=0..=9, then column i=9 down j=0..=9.
    let l = FnSource(|i, j, out| {
        if j == 0 || i == 9 {
            out.push(flat(0.0));
        }
    });
    let grid = NavGrid::build(params(10, 10), &l);
    let a = grid.node_at(at(0, 0, 0.0)).unwrap();
    let b = grid.node_at(at(9, 9, 0.0)).unwrap();
    let path = find_path(&grid, a, b, &PathOptions::default());
    let pulled = string_pull(&grid, &path.nodes);
    assert_eq!(pulled.len(), 3, "{pulled:?}");
    assert_eq!(pulled[1], at(9, 0, 0.0));
    for w in pulled.windows(2) {
        assert!(walkable_line(&grid, w[0], w[1]));
    }

    let big = NavGrid::build(params(32, 32), &world());
    let a = big.node_at(at(1, 1, 0.0)).unwrap();
    let b = big.node_at(at(30, 30, 0.0)).unwrap();
    let path = find_path(&big, a, b, &PathOptions::default());
    let pulled = string_pull(&big, &path.nodes);
    assert!(pulled.len() >= 2 && pulled.len() < path.nodes.len());
    for w in pulled.windows(2) {
        assert!(walkable_line(&big, w[0], w[1]), "{w:?}");
    }
}

#[test]
fn a_line_through_a_wall_is_not_walkable() {
    let grid = NavGrid::build(params(32, 32), &world());
    assert!(walkable_line(&grid, at(1, 1, 0.0), at(8, 5, 0.0)));
    assert!(!walkable_line(&grid, at(1, 1, 0.0), at(14, 1, 0.0)));
    assert!(
        !walkable_line(&grid, at(10, 1, 0.0), at(14, 1, 0.0)),
        "starts in a wall"
    );
}

#[test]
fn the_nearest_node_comes_from_inside_a_wall() {
    let grid = NavGrid::build(params(32, 32), &world());
    let wall = at(10, 5, 0.0);
    assert!(grid.node_at(wall).is_none());
    let n = nearest_node(&grid, wall, 2.0).unwrap();
    let p = grid.node_pos(n);
    assert!((p[0] - wall[0]).abs() <= 1.0 + 1e-3 && p[0] != wall[0]);
    assert_eq!(nearest_node(&grid, wall, 0.4), None);
    assert_eq!(nearest_node(&grid, at(10, 5, 0.0), 2.0), Some(n));
}

#[test]
fn line_exit_is_none_exactly_when_the_line_is_walkable() {
    let grid = NavGrid::build(params(32, 32), &world());
    let mut state = 11u64;
    let (mut walkable, mut blocked) = (0, 0);
    for _ in 0..500 {
        let point = |state: &mut u64| {
            let (x, z) = (lcg(state) % 3200, lcg(state) % 3200);
            [x as f32 / 100.0, 0.0, z as f32 / 100.0]
        };
        let (from, to) = (point(&mut state), point(&mut state));
        let exit = line_exit(&grid, from, to);
        let has_node = grid.node_at(from).is_some();
        if has_node {
            assert_eq!(
                exit.is_none(),
                walkable_line(&grid, from, to),
                "{from:?} -> {to:?}"
            );
        } else {
            assert_eq!(exit, Some(from));
        }
        if let (true, Some(e)) = (has_node, exit) {
            blocked += 1;
            // The exit lies on the segment, no farther from `from` than `to` is.
            let along = |p: [f32; 3]| ludion_core::math::hypot(p[0] - from[0], p[2] - from[2]);
            assert!(
                along(e) <= along(to) + 1e-3,
                "{from:?} -> {to:?} exits at {e:?}"
            );
        } else if has_node {
            walkable += 1;
        }
    }
    assert!(
        walkable > 20 && blocked > 20,
        "{walkable} walkable, {blocked} blocked"
    );
}

#[test]
fn line_exit_stops_before_the_wall() {
    let grid = NavGrid::build(params(32, 32), &world());
    // The wall is column 10, rows 0..=23: a walk along row 5 from x=2.5 stops at its west face.
    let exit = line_exit(&grid, at(2, 5, 0.0), at(20, 5, 0.0)).expect("the wall blocks the line");
    assert!((9.0..=10.0).contains(&exit[0]), "{exit:?}");
    assert!((exit[2] - 5.5).abs() < 1e-3, "{exit:?}");
    assert!(exit[1].abs() < 1e-3);
}

#[test]
fn reachable_within_follows_walking_distance_not_euclid() {
    let grid = NavGrid::build(params(32, 32), &world());
    let start = grid.node_at(at(8, 5, 0.0)).unwrap();
    let behind = grid.node_at(at(11, 5, 0.0)).unwrap();
    // Three metres away through the wall, but the walk around it (past row 23) is far longer.
    let near = reachable_within(&grid, start, 6.0);
    assert!(near.contains(&start));
    assert!(near.windows(2).all(|w| w[0] < w[1]), "ascending");
    assert!(!near.contains(&behind));
    assert!(near.contains(&grid.node_at(at(8, 8, 0.0)).unwrap()));
    assert!(reachable_within(&grid, start, 1000.0).contains(&behind));
}

#[test]
fn a_line_ending_on_a_cell_corner_reaches_its_cell() {
    let grid = NavGrid::build(params(8, 8), &FnSource(|_i, _j, out| out.push(flat(0.0))));
    let corner = [3.0, 0.0, 3.0];
    for from in [
        [5.5, 0.0, 0.5],
        [0.5, 0.0, 5.5],
        [0.5, 0.0, 0.5],
        [5.5, 0.0, 5.5],
    ] {
        assert!(walkable_line(&grid, from, corner), "{from:?}");
        assert_eq!(line_exit(&grid, from, corner), None, "{from:?}");
    }

    // A wall on the corner's cell still stops the walk.
    let walled = NavGrid::build(
        params(8, 8),
        &FnSource(|i, j, out| {
            if (i, j) != (3, 3) {
                out.push(flat(0.0));
            }
        }),
    );
    for from in [[5.5, 0.0, 0.5], [0.5, 0.0, 5.5]] {
        assert!(!walkable_line(&walled, from, corner), "{from:?}");
        assert!(line_exit(&walled, from, corner).is_some(), "{from:?}");
    }
}

/// `walkable_line`'s cell walk as it was before the corner guard (no overlay, so no stop check): the node
/// reached in `to`'s column.
fn pre_guard_walk(grid: &NavGrid, start: NodeId, from: [f32; 3], to: [f32; 3]) -> Option<NodeId> {
    let p = grid.params();
    let cs = p.cell_size;
    let (ux, uz) = ((from[0] - p.origin[0]) / cs, (from[2] - p.origin[1]) / cs);
    let (dx, dz) = ((to[0] - from[0]) / cs, (to[2] - from[2]) / cs);
    let (ei, ej) = (
        ((to[0] - p.origin[0]) / cs).floor() as i64,
        ((to[2] - p.origin[1]) / cs).floor() as i64,
    );
    let (ci, cj) = grid.cell_of(from)?;
    let (mut ci, mut cj) = (i64::from(ci), i64::from(cj));
    let step = |d: f32| if d > 0.0 { 1i64 } else { -1 };
    let (sx, sz) = (step(dx), step(dz));
    let t_max = |u: f32, c: i64, s: i64, d: f32| {
        if d == 0.0 {
            f32::INFINITY
        } else {
            let edge = if s > 0 { c as f32 + 1.0 } else { c as f32 };
            (edge - u) / d
        }
    };
    let (mut tx, mut tz) = (t_max(ux, ci, sx, dx), t_max(uz, cj, sz, dz));
    let inv = |d: f32| {
        if d == 0.0 {
            f32::INFINITY
        } else {
            1.0 / d.abs()
        }
    };
    let (ddx, ddz) = (inv(dx), inv(dz));
    let mut node = start;
    for _ in 0..ci.abs_diff(ei) + cj.abs_diff(ej) + 1 {
        if (ci, cj) == (ei, ej) {
            return Some(node);
        }
        let (mx, mz) = if tx == tz {
            (true, true)
        } else {
            (tx < tz, tz < tx)
        };
        let (di, dj) = (if mx { sx } else { 0 }, if mz { sz } else { 0 });
        if mx {
            tx += ddx;
        }
        if mz {
            tz += ddz;
        }
        let dir = NEIGHBORS
            .iter()
            .position(|(o, _)| *o == (di as i32, dj as i32))?;
        node = grid.link(node, dir)?;
        ci += di;
        cj += dj;
    }
    ((ci, cj) == (ei, ej)).then_some(node)
}

/// `string_pull` over [`pre_guard_walk`].
fn pre_guard_pull(grid: &NavGrid, nodes: &[NodeId]) -> Vec<[f32; 3]> {
    let Some(&first) = nodes.first() else {
        return Vec::new();
    };
    let last = nodes.len() - 1;
    let mut out = vec![grid.node_pos(first)];
    let (mut anchor, mut j) = (0usize, 1usize);
    while j <= last {
        let (a, b) = (grid.node_pos(nodes[anchor]), grid.node_pos(nodes[j]));
        if pre_guard_walk(grid, nodes[anchor], a, b) == Some(nodes[j]) {
            j += 1;
            continue;
        }
        let k = (j - 1).max(anchor + 1);
        out.push(grid.node_pos(nodes[k]));
        anchor = k;
        j = k + 1;
    }
    if anchor != last {
        out.push(grid.node_pos(nodes[last]));
    }
    out
}

/// A seeded 32x32 grid of holes, raised steps and decks.
fn random_grid(rng: &mut DeterministicRng) -> NavGrid {
    let kinds: Vec<u32> = (0..32 * 32).map(|_| rng.gen_range_u32(0..20)).collect();
    NavGrid::build(
        params(32, 32),
        &FnSource(move |i, j, out| match kinds[(j * 32 + i) as usize] {
            0..=2 => {}
            3 => out.push(flat(0.3)),
            4 => {
                out.push(flat(0.0));
                out.push(flat(2.5));
            }
            _ => out.push(flat(0.0)),
        }),
    )
}

/// Whether `p` lies exactly on a cell corner, the one case the corner guard changes.
fn on_corner(p: [f32; 3]) -> bool {
    p[0].fract() == 0.0 && p[2].fract() == 0.0
}

#[test]
fn the_corner_guard_changes_no_pull_and_no_line_off_cell_corners() {
    let mut rng = DeterministicRng::new(0xC0_2E2);
    let opts = PathOptions::default();
    let (mut pulls, mut lines) = (0, 0);
    for _ in 0..8 {
        let grid = random_grid(&mut rng);
        let n = grid.node_count() as u32;
        for _ in 0..60 {
            let (from, to) = (rng.gen_range_u32(0..n), rng.gen_range_u32(0..n));
            let path = find_path(&grid, NodeId(from), NodeId(to), &opts);
            if path.nodes.len() >= 2 {
                pulls += 1;
                assert_eq!(
                    string_pull(&grid, &path.nodes),
                    pre_guard_pull(&grid, &path.nodes)
                );
            }
        }
        for _ in 0..400 {
            let mut point = || [rng.next_f32() * 32.0, 0.0, rng.next_f32() * 32.0];
            let (from, to) = (point(), point());
            assert!(!on_corner(to), "the corpus holds no corner target");
            let Some(start) = grid.node_at(from) else {
                continue;
            };
            let (from, to) = (
                [from[0], grid.node_pos(start)[1], from[2]],
                [to[0], 0.0, to[2]],
            );
            lines += 1;
            assert_eq!(
                walkable_line(&grid, from, to),
                pre_guard_walk(&grid, start, from, to).is_some(),
                "{from:?} -> {to:?}"
            );
        }
    }
    assert!(pulls > 300 && lines > 2000, "{pulls} pulls, {lines} lines");
}

#[test]
fn route_costs_match_one_search_per_goal() {
    let mut grid = NavGrid::build(params(32, 32), &world());
    let mut overlay = NavOverlay::new(grid.node_count());
    let node = |grid: &NavGrid, i, j, y| grid.node_at(at(i, j, y)).unwrap();
    for j in 0..10 {
        overlay.block(node(&grid, 6, j, 0.0).0);
    }
    for j in 12..18 {
        overlay.cost(node(&grid, 16, j, 0.0).0, 2.5);
    }
    assert!(grid.set_overlay(Some(overlay)));
    // The ledge at y=3 is reached by its link only.
    let (foot, top) = (node(&grid, 2, 24, 0.0), node(&grid, 2, 26, 3.0));
    let links = NavLinks::new(vec![OffMeshLink {
        from: foot,
        to: top,
        cost: 4.0,
        bidirectional: true,
        tag: 3,
    }]);
    let n = grid.node_count() as u32;
    let mut state = 11u64;
    let opts = PathOptions {
        partial: false,
        max_expanded: u32::MAX,
        ..PathOptions::default()
    };
    let mut reached = 0;
    let mut scratch = RouteScratch::default();
    for round in 0..60 {
        let from = NodeId(lcg(&mut state) % n);
        let mut to: Vec<NodeId> = (0..8).map(|_| NodeId(lcg(&mut state) % n)).collect();
        to.extend([top, from, NodeId(n + 5)]);
        let max_cost = if round % 2 == 0 { f32::INFINITY } else { 14.0 };
        let got = route_costs(&grid, &links, from, &to, to.len(), max_cost, &mut scratch);
        assert_eq!(got.len(), to.len());
        for (&goal, &cost) in to.iter().zip(&got) {
            let path = find_path_linked(&grid, &links, from, goal, &opts);
            let want = if path.status == PathStatus::Complete && path.cost <= max_cost {
                path.cost
            } else {
                f32::INFINITY
            };
            assert!(
                cost == want || (cost - want).abs() <= 1e-4 * want,
                "{from:?} -> {goal:?} under {max_cost}: {cost} vs {want}"
            );
            reached += u32::from(cost.is_finite() && goal == top && from != top);
        }
    }
    assert!(reached > 10, "the link's ledge is routed to: {reached}");
}
