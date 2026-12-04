//! Target help (`ludion_spatial::target`) from outside the crate: stick aim, hysteresis, the lazy
//! bounded view walk, pinned order independent of candidate order, left/right switching, and the
//! rate-limited turn.

use std::cell::Cell;

use ludion_core::math;
use ludion_core::rng::DeterministicRng;
use ludion_spatial::spatial3d::Handle;
use ludion_spatial::target::{
    Candidate, Side, TargetQuery, TargetScratch, choose, switch, turn_toward, wrap_deg, yaw_toward,
};

fn h(i: u32) -> Handle {
    Handle::slot(i, 0)
}

/// The horizontal point at `radius` from `origin` along yaw `yaw_deg` (0 = −Z, positive = left).
fn at_yaw(origin: [f32; 3], yaw_deg: f32, radius: f32) -> [f32; 3] {
    let (s, c) = math::sin_cos(yaw_deg.to_radians());
    [origin[0] - s * radius, origin[1], origin[2] - c * radius]
}

fn stick_of_yaw(yaw_deg: f32) -> [f32; 2] {
    let (s, c) = math::sin_cos(yaw_deg.to_radians());
    [-s, -c]
}

/// 100 targets at radius 3 around `origin`, target `i` at yaw `i·3.6°`.
fn ring(origin: [f32; 3]) -> Vec<Candidate> {
    (0..100)
        .map(|i| Candidate {
            handle: h(i),
            position: at_yaw(origin, i as f32 * 3.6, 3.0),
        })
        .collect()
}

fn pick_handle(q: &TargetQuery, cands: &[Candidate], scratch: &mut TargetScratch) -> Handle {
    choose(q, cands, scratch, |_, _| true)
        .pick
        .expect("a pick")
        .handle
}

#[test]
fn stick_picks_matching_target() {
    let cands = ring([0.0; 3]);
    let mut scratch = TargetScratch::default();
    for (yaw, want) in [(0.0, 0), (36.0, 10), (90.0, 25), (-90.0, 75), (180.0, 50)] {
        let q = TargetQuery {
            stick: Some(stick_of_yaw(yaw)),
            max_angle_deg: 60.0,
            ..TargetQuery::default()
        };
        assert_eq!(
            pick_handle(&q, &cands, &mut scratch),
            h(want),
            "stick yaw {yaw}"
        );
    }
}

#[test]
fn stick_noise_does_not_flicker() {
    let cands = ring([0.0; 3]);
    let mut scratch = TargetScratch::default();
    let run = |hold: bool, scratch: &mut TargetScratch| {
        let mut rng = DeterministicRng::new(7);
        let mut prev = None;
        let mut picks = Vec::new();
        for _ in 0..200 {
            let noise = (rng.next_f32() * 2.0 - 1.0) * 2.5;
            let q = TargetQuery {
                stick: Some(stick_of_yaw(18.0 + noise)),
                keep: if hold { prev } else { None },
                ..TargetQuery::default()
            };
            let p = pick_handle(&q, &cands, scratch);
            prev = Some(p);
            if !picks.contains(&p) {
                picks.push(p);
            }
        }
        picks
    };
    let held = run(true, &mut scratch);
    assert_eq!(held.len(), 1, "the keep margin holds one target: {held:?}");
    let free = run(false, &mut scratch);
    assert!(free.len() >= 2, "without keep the pick flickers: {free:?}");
}

#[test]
fn hidden_target_skipped() {
    let cands = ring([0.0; 3]);
    let mut scratch = TargetScratch::default();
    let q = TargetQuery {
        stick: Some(stick_of_yaw(1.0)),
        ..TargetQuery::default()
    };
    let choice = choose(&q, &cands, &mut scratch, |handle, _| handle != h(0));
    let pick = choice.pick.expect("the runner-up");
    assert_eq!(pick.handle, h(1));
    assert_eq!(choice.view_checks, 2);
}

#[test]
fn view_checks_bounded_and_early_stop() {
    let cands = ring([0.0; 3]);
    let mut scratch = TargetScratch::default();
    let q = TargetQuery::default();

    let calls = Cell::new(0u32);
    let choice = choose(&q, &cands, &mut scratch, |_, _| {
        calls.set(calls.get() + 1);
        false
    });
    assert_eq!(choice.pick, None);
    assert_eq!(calls.get(), 3);
    assert_eq!(choice.view_checks, 3);

    calls.set(0);
    let choice = choose(&q, &cands, &mut scratch, |_, _| {
        calls.set(calls.get() + 1);
        true
    });
    assert!(choice.pick.is_some());
    assert_eq!(calls.get(), 1);
    assert_eq!(choice.view_checks, 1);

    calls.set(0);
    let zero = TargetQuery {
        max_view_checks: 0,
        ..q
    };
    let choice = choose(&zero, &cands, &mut scratch, |_, _| {
        calls.set(calls.get() + 1);
        true
    });
    assert_eq!(choice.pick, None);
    assert_eq!(calls.get(), 0);
    assert_eq!(choice.view_checks, 0);
}

#[test]
fn kept_target_check_counts() {
    let cands = ring([0.0; 3]);
    let mut scratch = TargetScratch::default();
    let q = TargetQuery {
        keep: Some(h(1)),
        ..TargetQuery::default()
    };
    // With a clear view the kept target wins over the better-aimed target 0.
    let open = choose(&q, &cands, &mut scratch, |_, _| true);
    let open_pick = open.pick.expect("kept");
    assert_eq!(open_pick.handle, h(1));
    assert!(open_pick.kept);

    let choice = choose(&q, &cands, &mut scratch, |handle, _| handle != h(1));
    let pick = choice.pick.expect("the next one");
    assert_eq!(pick.handle, h(0));
    assert!(!pick.kept);
    assert_eq!(choice.view_checks, 2);
}

#[test]
fn despawned_kept_target_drops() {
    let cands = ring([0.0; 3]);
    let mut scratch = TargetScratch::default();
    let q = TargetQuery {
        keep: Some(h(999)),
        ..TargetQuery::default()
    };
    let pick = choose(&q, &cands, &mut scratch, |_, _| true)
        .pick
        .expect("a pick");
    assert_eq!(pick.handle, h(0));
    assert!(!pick.kept);
}

#[test]
fn two_heroes_choose_apart() {
    let cands = [
        Candidate {
            handle: h(0),
            position: [0.0, 0.0, -3.0],
        },
        Candidate {
            handle: h(1),
            position: [8.0, 0.0, 0.0],
        },
        Candidate {
            handle: h(2),
            position: [-3.0, 0.0, 0.0],
        },
    ];
    let a = TargetQuery {
        stick: Some([0.0, -1.0]),
        ..TargetQuery::default()
    };
    let b = TargetQuery {
        origin: [5.0, 0.0, 0.0],
        stick: Some([1.0, 0.0]),
        ..TargetQuery::default()
    };
    let mut scratch = TargetScratch::default();
    let first = (
        pick_handle(&a, &cands, &mut scratch),
        pick_handle(&b, &cands, &mut scratch),
    );
    assert_eq!(first, (h(0), h(1)));
    let second_b = pick_handle(&b, &cands, &mut scratch);
    let second_a = pick_handle(&a, &cands, &mut scratch);
    assert_eq!((second_a, second_b), first);
}

#[test]
fn ties_break_by_handle() {
    let origin = [0.0; 3];
    let left = at_yaw(origin, 20.0, 3.0);
    let right = [-left[0], left[1], left[2]];
    let cands = [
        Candidate {
            handle: h(2),
            position: left,
        },
        Candidate {
            handle: h(1),
            position: right,
        },
    ];
    let mut scratch = TargetScratch::default();
    let q = TargetQuery::default();
    let forward = choose(&q, &cands, &mut scratch, |_, _| true).pick;
    let mut reversed_cands = cands;
    reversed_cands.reverse();
    let reversed = choose(&q, &reversed_cands, &mut scratch, |_, _| true).pick;
    assert_eq!(forward.expect("a pick").handle, h(1));
    assert_eq!(forward, reversed);
}

#[test]
fn order_independent() {
    let cands = ring([0.0; 3]);
    let mut shuffled = cands.clone();
    let mut rng = DeterministicRng::new(42);
    for i in (1..shuffled.len()).rev() {
        let j = rng.gen_range_usize(0..i + 1);
        shuffled.swap(i, j);
    }
    assert_ne!(cands, shuffled);
    let mut scratch = TargetScratch::default();
    let q = TargetQuery {
        stick: Some(stick_of_yaw(40.0)),
        ..TargetQuery::default()
    };
    let a = choose(&q, &cands, &mut scratch, |_, _| true)
        .pick
        .expect("a pick");
    let b = choose(&q, &shuffled, &mut scratch, |_, _| true)
        .pick
        .expect("a pick");
    assert_eq!(a.handle, b.handle);
    assert_eq!(a.score.to_bits(), b.score.to_bits());
}

#[test]
fn switch_left_right_order() {
    let origin = [0.0; 3];
    let yaws = [-40.0, -20.0, 0.0, 20.0, 40.0];
    let cands: Vec<Candidate> = yaws
        .iter()
        .enumerate()
        .map(|(i, &y)| Candidate {
            handle: h(i as u32),
            position: at_yaw(origin, y, 3.0),
        })
        .collect();
    let q = TargetQuery::default();
    let mut scratch = TargetScratch::default();
    let mut step = |current: Handle, side: Side| {
        switch(&q, current, side, &cands, &mut scratch, |_, _| true)
            .pick
            .expect("a pick")
    };

    let mut cur = h(2);
    for want in [3, 4] {
        let p = step(cur, Side::Left);
        assert_eq!(p.handle, h(want));
        assert!(!p.kept);
        cur = p.handle;
    }
    let edge = step(cur, Side::Left);
    assert_eq!(edge.handle, h(4));
    assert!(edge.kept);

    for want in [3, 2, 1, 0] {
        let p = step(cur, Side::Right);
        assert_eq!(p.handle, h(want));
        cur = p.handle;
    }
    assert!(step(cur, Side::Right).kept);

    // An absent current target falls back to `choose`.
    let fallback = switch(&q, h(77), Side::Left, &cands, &mut scratch, |_, _| true);
    assert_eq!(fallback, choose(&q, &cands, &mut scratch, |_, _| true));
    assert_eq!(fallback.pick.expect("a pick").handle, h(2));
}

#[test]
fn turn_toward_clamps() {
    let origin = [0.0; 3];
    // Target at yaw 90 (the −X side, left): an 18° step.
    let left = [-3.0, 0.0, 0.0];
    assert_eq!(turn_toward(origin, 0.0, left, 180.0, 0.1), 18.0);

    // Within one step it snaps exactly onto the bearing.
    let near = at_yaw(origin, 10.0, 3.0);
    assert_eq!(
        turn_toward(origin, 0.0, near, 180.0, 0.1),
        yaw_toward(origin, near).expect("a bearing")
    );

    // Across the seam: 170 toward −170 turns +18 and wraps to −172.
    let past_seam = at_yaw(origin, -170.0, 3.0);
    assert_eq!(turn_toward(origin, 170.0, past_seam, 180.0, 0.1), -172.0);

    // Degenerate cases return the facing, wrapped.
    let above = [0.0, 5.0, 0.0];
    assert_eq!(yaw_toward(origin, above), None);
    assert_eq!(turn_toward(origin, 30.0, above, 180.0, 0.1), 30.0);
    assert_eq!(turn_toward(origin, 30.0, left, 180.0, 0.0), 30.0);
    assert_eq!(turn_toward(origin, 30.0, left, f32::NAN, 0.1), 30.0);
    assert_eq!(turn_toward(origin, 390.0, left, 180.0, 0.0), 30.0);
}

#[test]
fn nan_origin_or_facing_picks_nothing() {
    let cands = ring([0.0; 3]);
    let mut scratch = TargetScratch::default();
    let calls = Cell::new(0);
    let mut probe = |q: &TargetQuery| {
        calls.set(0);
        let c = choose(q, &cands, &mut scratch, |_, _| {
            calls.set(calls.get() + 1);
            true
        });
        (c, calls.get())
    };
    for q in [
        TargetQuery {
            origin: [f32::NAN, 0.0, 0.0],
            ..TargetQuery::default()
        },
        TargetQuery {
            origin: [0.0, 0.0, f32::INFINITY],
            ..TargetQuery::default()
        },
        TargetQuery {
            facing_yaw_deg: f32::NAN,
            stick: None,
            ..TargetQuery::default()
        },
        TargetQuery {
            facing_yaw_deg: f32::INFINITY,
            stick: None,
            ..TargetQuery::default()
        },
    ] {
        let (c, n) = probe(&q);
        assert_eq!(c.pick, None, "{q:?}");
        assert_eq!(c.view_checks, 0, "{q:?}");
        assert_eq!(n, 0, "{q:?}");
    }

    // A NaN stick with a finite facing behaves as released.
    let released = TargetQuery {
        facing_yaw_deg: 36.0,
        ..TargetQuery::default()
    };
    let (want, _) = probe(&released);
    assert_eq!(want.pick.expect("a pick").handle, h(10));
    for stick in [[f32::NAN, 0.0], [0.0, f32::NAN], [f32::INFINITY, 1.0]] {
        let q = TargetQuery {
            stick: Some(stick),
            ..released
        };
        assert_eq!(probe(&q).0, want, "stick {stick:?}");
    }

    // Switch rejects a non-finite origin too.
    let q = TargetQuery {
        origin: [f32::NAN, 0.0, 0.0],
        ..TargetQuery::default()
    };
    let c = switch(&q, h(0), Side::Left, &cands, &mut scratch, |_, _| true);
    assert_eq!(c.pick, None);
    assert_eq!(c.view_checks, 0);
}

#[test]
fn wrap_deg_range() {
    for a in [
        180.0,
        -180.0,
        179.99998,
        -179.99998,
        540.0,
        -540.0,
        359.99997,
        -359.99997,
        1.0e30,
        -1.0e30,
        f32::MAX / 4.0,
    ] {
        let w = wrap_deg(a);
        assert!((-180.0..180.0).contains(&w), "wrap_deg({a}) = {w}");
    }
    assert_eq!(wrap_deg(180.0), -180.0);
    assert_eq!(wrap_deg(-180.0), -180.0);
    assert_eq!(wrap_deg(540.0), -180.0);
    assert!(wrap_deg(f32::NAN).is_nan());
    assert!(wrap_deg(f32::INFINITY).is_nan());
}

#[test]
fn kept_wins_exact_tie() {
    // Mirror targets at ±20°: equal raw scores, so the lower handle wins unkept.
    let cands = [
        Candidate {
            handle: h(1),
            position: at_yaw([0.0; 3], 20.0, 3.0),
        },
        Candidate {
            handle: h(2),
            position: at_yaw([0.0; 3], -20.0, 3.0),
        },
    ];
    let mut scratch = TargetScratch::default();
    let q = TargetQuery {
        keep_margin: 0.0,
        ..TargetQuery::default()
    };
    assert_eq!(pick_handle(&q, &cands, &mut scratch), h(1));
    let kept = TargetQuery {
        keep: Some(h(2)),
        ..q
    };
    let pick = choose(&kept, &cands, &mut scratch, |_, _| true)
        .pick
        .expect("a pick");
    assert_eq!(pick.handle, h(2));
    assert!(pick.kept);
}

/// Runs 200 ticks feeding `keep = previous`, perturbing the query by `jitter(q, noise)`;
/// returns the per-tick picks.
fn hold_run(
    base: TargetQuery,
    cands: &[Candidate],
    jitter: impl Fn(TargetQuery, f32) -> TargetQuery,
) -> Vec<Option<Handle>> {
    let mut scratch = TargetScratch::default();
    let mut rng = DeterministicRng::new(11);
    let mut prev = None;
    (0..200)
        .map(|_| {
            let noise = rng.next_f32() * 2.0 - 1.0;
            let q = jitter(TargetQuery { keep: prev, ..base }, noise);
            prev = choose(&q, cands, &mut scratch, |_, _| true)
                .pick
                .map(|p| p.handle);
            prev
        })
        .collect()
}

/// `true` when, once a pick appears, every later tick picks.
fn holds(picks: &[Option<Handle>]) -> bool {
    picks
        .iter()
        .skip_while(|p| p.is_none())
        .all(Option::is_some)
}

#[test]
fn edge_target_does_not_flicker() {
    // Cone edge: a target at 59° in a 60° cone, the stick wobbling ±2.5° around yaw 0.
    let cone = [Candidate {
        handle: h(0),
        position: at_yaw([0.0; 3], 59.0, 3.0),
    }];
    let stick = |q: TargetQuery, n: f32| TargetQuery {
        stick: Some(stick_of_yaw(n * 2.5)),
        ..q
    };
    let slack = hold_run(TargetQuery::default(), &cone, stick);
    assert!(slack.iter().any(Option::is_some));
    assert!(holds(&slack), "{slack:?}");
    let control = TargetQuery {
        keep_angle_slack_deg: 0.0,
        ..TargetQuery::default()
    };
    let flicker = hold_run(control, &cone, stick);
    assert!(flicker.iter().any(Option::is_some));
    assert!(
        !holds(&flicker),
        "the control run should drop the edge target"
    );

    // Range edge: a target at 3.95 m in a 4 m reach, the origin wobbling ±0.1 m along the line.
    let range = [Candidate {
        handle: h(0),
        position: [0.0, 0.0, -3.95],
    }];
    let origin = |q: TargetQuery, n: f32| TargetQuery {
        origin: [0.0, 0.0, n * 0.1],
        ..q
    };
    let slack = hold_run(TargetQuery::default(), &range, origin);
    assert!(slack.iter().any(Option::is_some));
    assert!(holds(&slack), "{slack:?}");
    let control = TargetQuery {
        keep_distance_slack: 0.0,
        ..TargetQuery::default()
    };
    let flicker = hold_run(control, &range, origin);
    assert!(flicker.iter().any(Option::is_some));
    assert!(
        !holds(&flicker),
        "the control run should drop the edge target"
    );
}
