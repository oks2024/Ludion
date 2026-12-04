//! `Index3d::centers_in_frustum` from outside the crate: equality with a brute-force projection
//! over every item at 2,000 items (perspective and orthographic), rects whose edge passes exactly
//! through an item, backward rects, the eye plane, layer filters, push order, bad input, and the
//! prune.

use std::cell::Cell;

use ludion_core::rng::DeterministicRng;
use ludion_spatial::spatial3d::{Filter, Frustum, Handle, Index3d, Item, Volume};

type M4 = [[f32; 4]; 4];

const ITEMS: u32 = 2_000;
const BEHIND: u32 = 50;
const ASPECT: f32 = 16.0 / 9.0;
const EYE: [f32; 3] = [100.0, 100.0, -20.0];
const TARGET: [f32; 3] = [100.0, 0.0, 100.0];
/// `1 / tan(25°)`: a 50° vertical field of view.
const COT_HALF_FOV: f32 = 2.144_507;

fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(a: [f32; 3]) -> [f32; 3] {
    let len = dot3(a, a).sqrt();
    [a[0] / len, a[1] / len, a[2] / len]
}

/// A right-handed view matrix, up = +Y (glam's `look_at_rh` layout).
fn look_at_view(eye: [f32; 3], target: [f32; 3]) -> M4 {
    let f = normalize(sub3(target, eye));
    let s = normalize(cross(f, [0.0, 1.0, 0.0]));
    let u = cross(s, f);
    [
        [s[0], u[0], -f[0], 0.0],
        [s[1], u[1], -f[1], 0.0],
        [s[2], u[2], -f[2], 0.0],
        [-dot3(s, eye), -dot3(u, eye), dot3(f, eye), 1.0],
    ]
}

/// Right-handed perspective, depth 0..1, from a known cotangent of the half field of view.
fn perspective(cot_half_fov: f32, aspect: f32, near: f32, far: f32) -> M4 {
    let r = far / (near - far);
    [
        [cot_half_fov / aspect, 0.0, 0.0, 0.0],
        [0.0, cot_half_fov, 0.0, 0.0],
        [0.0, 0.0, r, -1.0],
        [0.0, 0.0, r * near, 0.0],
    ]
}

/// Right-handed orthographic, depth 0..1, centred (glam's `orthographic_rh`).
fn ortho(half_w: f32, half_h: f32, near: f32, far: f32) -> M4 {
    let r = 1.0 / (near - far);
    [
        [1.0 / half_w, 0.0, 0.0, 0.0],
        [0.0, 1.0 / half_h, 0.0, 0.0],
        [0.0, 0.0, r, 0.0],
        [0.0, 0.0, r * near, 1.0],
    ]
}

/// `a · b`, column-major.
fn mul(a: M4, b: M4) -> M4 {
    let mut out = [[0.0; 4]; 4];
    for (j, col) in out.iter_mut().enumerate() {
        for (i, v) in col.iter_mut().enumerate() {
            *v = (0..4).map(|k| a[k][i] * b[j][k]).sum();
        }
    }
    out
}

fn perspective_camera() -> M4 {
    mul(
        perspective(COT_HALF_FOV, ASPECT, 0.1, 1_000.0),
        look_at_view(EYE, TARGET),
    )
}

fn ortho_camera() -> M4 {
    mul(
        ortho(90.0 * ASPECT, 90.0, 0.1, 1_000.0),
        look_at_view(EYE, TARGET),
    )
}

/// The point's NDC `(x, y)`, or `None` at or behind the eye.
fn ndc(m: M4, c: [f32; 3]) -> Option<[f32; 2]> {
    let v = [c[0], c[1], c[2], 1.0];
    let clip = |r: usize| (0..4).map(|k| m[k][r] * v[k]).sum::<f32>();
    let w = clip(3);
    (w > 1e-6).then(|| [clip(0) / w, clip(1) / w])
}

/// The exact oracle: the centre projects inside `ndc_min..=ndc_max`.
fn project_in(m: M4, c: [f32; 3], ndc_min: [f32; 2], ndc_max: [f32; 2]) -> bool {
    ndc(m, c).is_some_and(|p| (0..2).all(|i| ndc_min[i] <= p[i] && p[i] <= ndc_max[i]))
}

fn rf(rng: &mut DeterministicRng, lo: f32, hi: f32) -> f32 {
    lo + rng.next_f32() * (hi - lo)
}

fn scene(seed: u64) -> Vec<Item> {
    let mut rng = DeterministicRng::new(seed);
    (0..ITEMS)
        .map(|i| {
            // Behind the eye plane: `(EYE→p)·(TARGET - EYE) < 0` needs `z < -103.4` at `y <= 4`.
            let z = if i < BEHIND {
                rf(&mut rng, -250.0, -120.0)
            } else {
                rf(&mut rng, 0.0, 200.0)
            };
            let c = [rf(&mut rng, 0.0, 200.0), rf(&mut rng, 0.0, 4.0), z];
            let layers = 1 << rng.gen_range_u32(0..2);
            let volume = if i % 2 == 0 {
                Volume::Sphere {
                    center: c,
                    radius: rf(&mut rng, 0.3, 0.6),
                }
            } else {
                let e = rf(&mut rng, 0.2, 0.5);
                Volume::Aabb {
                    min: [c[0] - e, c[1] - e, c[2] - e],
                    max: [c[0] + e, c[1] + e, c[2] + e],
                }
            };
            Item {
                handle: Handle::slot(i, 0),
                volume,
                layers,
            }
        })
        .collect()
}

fn index_of(items: &[Item]) -> Index3d {
    let mut index = Index3d::new();
    for item in items {
        index.push(*item);
    }
    index.build();
    index
}

fn query(
    index: &Index3d,
    m: M4,
    ndc_min: [f32; 2],
    ndc_max: [f32; 2],
    filter: &Filter,
) -> Vec<Handle> {
    let lo = [ndc_min[0].min(ndc_max[0]), ndc_min[1].min(ndc_max[1])];
    let hi = [ndc_min[0].max(ndc_max[0]), ndc_min[1].max(ndc_max[1])];
    let frustum = Frustum::from_clip_rect(m, ndc_min, ndc_max).unwrap();
    let mut out = Vec::new();
    index.centers_in_frustum(
        &frustum,
        filter,
        |item| project_in(m, item.volume.center(), lo, hi),
        &mut out,
    );
    out
}

fn passes(filter: &Filter, item: &Item) -> bool {
    item.layers & filter.layers != 0
        && filter.exclude != Some(item.handle)
        && filter.owner != Some(item.handle)
}

fn brute(
    index: &Index3d,
    m: M4,
    ndc_min: [f32; 2],
    ndc_max: [f32; 2],
    filter: &Filter,
) -> Vec<Handle> {
    let mut out: Vec<Handle> = index
        .items()
        .iter()
        .filter(|item| {
            passes(filter, item) && project_in(m, item.volume.center(), ndc_min, ndc_max)
        })
        .map(|item| item.handle)
        .collect();
    out.sort_unstable();
    out
}

fn random_rect(rng: &mut DeterministicRng, n: usize) -> ([f32; 2], [f32; 2]) {
    match n % 4 {
        0 => ([-1.0, -1.0], [1.0, 1.0]),
        1 => {
            let c = [rf(rng, -1.0, 1.0), rf(rng, -1.0, 1.0)];
            let h = rf(rng, 0.0005, 0.01);
            ([c[0] - h, c[1] - h], [c[0] + h, c[1] + h])
        }
        _ => {
            let a = [rf(rng, -1.5, 1.5), rf(rng, -1.5, 1.5)];
            let b = [rf(rng, -1.5, 1.5), rf(rng, -1.5, 1.5)];
            (
                [a[0].min(b[0]), a[1].min(b[1])],
                [a[0].max(b[0]), a[1].max(b[1])],
            )
        }
    }
}

fn matches_brute_force(m: M4, seed: u64) {
    let index = index_of(&scene(seed));
    let filter = Filter::new(3);
    let mut rng = DeterministicRng::new(seed ^ 0xF00D);
    let mut non_empty = 0;
    for n in 0..200 {
        let (lo, hi) = random_rect(&mut rng, n);
        let got = query(&index, m, lo, hi, &filter);
        assert_eq!(
            got,
            brute(&index, m, lo, hi, &filter),
            "rect {n}: {lo:?}..{hi:?}"
        );
        non_empty += usize::from(!got.is_empty());
    }
    assert!(non_empty > 100, "only {non_empty} rects selected anything");
}

#[test]
fn matches_brute_force_perspective() {
    matches_brute_force(perspective_camera(), 11);
}

#[test]
fn matches_brute_force_ortho() {
    matches_brute_force(ortho_camera(), 12);
}

#[test]
fn edge_touching_rects_lose_nothing() {
    for m in [perspective_camera(), ortho_camera()] {
        let items = scene(13);
        let index = index_of(&items);
        let filter = Filter::new(3);
        let mut tested = 0;
        for item in items.iter().skip(BEHIND as usize).take(200) {
            let Some(p) = ndc(m, item.volume.center()) else {
                continue;
            };
            let rects = [
                ([p[0], p[1] - 0.2], [p[0] + 0.3, p[1] + 0.2]),
                ([p[0] - 0.3, p[1] - 0.2], [p[0], p[1] + 0.2]),
                ([p[0] - 0.2, p[1]], [p[0] + 0.2, p[1] + 0.3]),
                ([p[0] - 0.2, p[1] - 0.3], [p[0] + 0.2, p[1]]),
                (p, p),
            ];
            for (lo, hi) in rects {
                let got = query(&index, m, lo, hi, &filter);
                assert!(
                    got.contains(&item.handle),
                    "{:?} at {p:?} lost by {lo:?}..{hi:?}",
                    item.handle
                );
                assert_eq!(got, brute(&index, m, lo, hi, &filter));
            }
            tested += 1;
        }
        assert!(tested > 150, "only {tested} items projected");
    }
}

#[test]
fn backward_rect_is_the_same_rect() {
    let m = perspective_camera();
    let index = index_of(&scene(14));
    let filter = Filter::new(3);
    let (lo, hi) = ([-0.4, -0.3], [0.5, 0.6]);
    let forward = Frustum::from_clip_rect(m, lo, hi).unwrap();
    for (a, b) in [
        (hi, lo),
        ([hi[0], lo[1]], [lo[0], hi[1]]),
        ([lo[0], hi[1]], [hi[0], lo[1]]),
    ] {
        assert_eq!(Frustum::from_clip_rect(m, a, b).unwrap(), forward);
        assert_eq!(
            query(&index, m, a, b, &filter),
            query(&index, m, lo, hi, &filter)
        );
    }
}

#[test]
fn behind_the_eye_is_out_in_perspective() {
    let m = perspective_camera();
    let index = index_of(&scene(15));
    let frustum = Frustum::from_clip_rect(m, [-1e3, -1e3], [1e3, 1e3]).unwrap();
    let mut out = Vec::new();
    index.centers_in_frustum(&frustum, &Filter::new(3), |_| true, &mut out);
    assert!(out.len() > 1_000);
    assert!(
        out.iter().all(|h| h.index >= BEHIND),
        "an item behind the eye was kept"
    );
}

#[test]
fn layer_filter_and_exclude() {
    let m = perspective_camera();
    let items = scene(16);
    let index = index_of(&items);
    let (lo, hi) = ([-1.0, -1.0], [1.0, 1.0]);
    let base = query(&index, m, lo, hi, &Filter::new(2));
    let hidden = base[base.len() / 2];
    let filter = Filter::new(2).excluding(hidden);
    let got = query(&index, m, lo, hi, &filter);
    assert_eq!(got, brute(&index, m, lo, hi, &filter));
    assert_eq!(got.len(), base.len() - 1);
    assert!(!got.contains(&hidden));
    assert!(got.iter().all(|h| items[h.index as usize].layers == 2));
}

#[test]
fn order_ignores_push_order() {
    let m = perspective_camera();
    let items = scene(17);
    let mut shuffled = items.clone();
    let mut rng = DeterministicRng::new(99);
    for i in (1..shuffled.len()).rev() {
        shuffled.swap(i, rng.gen_range_usize(0..i + 1));
    }
    let (a, b) = (index_of(&items), index_of(&shuffled));
    let filter = Filter::new(3);
    let mut rects = DeterministicRng::new(100);
    for n in 0..20 {
        let (lo, hi) = random_rect(&mut rects, n);
        assert_eq!(query(&a, m, lo, hi, &filter), query(&b, m, lo, hi, &filter));
    }
}

#[test]
fn frustum_rejects_bad_input() {
    let m = perspective_camera();
    let mut nan = m;
    nan[2][1] = f32::NAN;
    assert!(Frustum::from_clip_rect(nan, [-1.0; 2], [1.0; 2]).is_none());
    // A non-finite or huge rect bound leaves that side unbounded; a NaN its whole axis.
    let planes = |min: [f32; 2], max: [f32; 2]| {
        Frustum::from_clip_rect(m, min, max).map(|f| f.planes().len())
    };
    assert_eq!(planes([-1.0, f32::INFINITY], [1.0; 2]), Some(4));
    assert_eq!(planes([-1.0; 2], [f32::NAN, 1.0]), Some(3));
    assert_eq!(planes([-1e7, -1.0], [1e7, 1.0]), Some(3));
    assert!(Frustum::new(&[[0.0, 1.0, 0.0, 0.0]; 7]).is_none());
    assert!(Frustum::new(&[[0.0, f32::NAN, 0.0, 0.0]]).is_none());
    let six = Frustum::new(&[[0.0, 1.0, 0.0, 0.0]; 6]).unwrap();
    assert!(six.with_plane([1.0, 0.0, 0.0, 0.0]).is_none());
    let five = Frustum::from_clip_rect(m, [-1.0; 2], [1.0; 2]).unwrap();
    assert!(five.with_plane([0.0, 0.0, f32::INFINITY, 0.0]).is_none());
    assert_eq!(
        five.with_plane([0.0, 1.0, 0.0, 0.0])
            .unwrap()
            .planes()
            .len(),
        6
    );

    let index = index_of(&scene(18));
    let everything = Frustum::new(&[]).unwrap();
    let mut out = Vec::new();
    index.centers_in_frustum(&everything, &Filter::new(1), |_| true, &mut out);
    let mut expected: Vec<Handle> = index
        .items()
        .iter()
        .filter(|item| item.layers & 1 != 0)
        .map(|item| item.handle)
        .collect();
    expected.sort_unstable();
    assert_eq!(out, expected);
}

#[test]
fn prune_skips_work() {
    let m = perspective_camera();
    let index = index_of(&scene(19));
    let (lo, hi) = ([-0.2, -0.2], [0.25, 0.25]);
    let frustum = Frustum::from_clip_rect(m, lo, hi).unwrap();
    let calls = Cell::new(0usize);
    let mut out = Vec::new();
    index.centers_in_frustum(
        &frustum,
        &Filter::new(3),
        |item| {
            calls.set(calls.get() + 1);
            project_in(m, item.volume.center(), lo, hi)
        },
        &mut out,
    );
    assert!(!out.is_empty());
    assert!(
        calls.get() < ITEMS as usize / 4,
        "{} accept calls for {} items",
        calls.get(),
        ITEMS
    );
}
