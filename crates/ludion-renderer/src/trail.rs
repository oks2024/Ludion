//! Trail geometry: [`strip_vertices`] expands a [`TrailStrip`]'s samples into the faded,
//! tail-clipped band the scene pass draws (a ribbon strip as camera-facing edge pairs), and
//! [`blend_strip`] moves a strip to a present instant between two ticks.

use ludion_core::ids::EntityId;
use ludion_core::math::glam::Vec3;

use crate::prev_tick::PrevTick;
use crate::scene::{TrailPoint, TrailRibbon, TrailStrip};

/// One band vertex: a world point and its faded linear RGBA (straight alpha).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TrailVertex {
    pub(crate) position: [f32; 3],
    pub(crate) color: [f32; 4],
}

/// Writes `strip` into `out` as `(tip, base)` vertex pairs, newest to oldest. Points younger than
/// `life` are drawn; when an older one follows, the band ends on a pair lerped to exactly
/// `age == life`, so the tail slides off smoothly. Colour goes linearly from `color` at age 0 to
/// `end_color` at `life`; with none, only the alpha fades, to 0. A
/// [`ribbon`](TrailStrip::ribbon) strip's pairs are spread around each point's `tip`, facing
/// `eye`; `right`, the camera's right, is their direction where the path gives none. Fewer than
/// two points leave `out` empty.
pub(crate) fn strip_vertices(
    strip: &TrailStrip,
    eye: Vec3,
    right: Vec3,
    out: &mut Vec<TrailVertex>,
) {
    out.clear();
    let life = strip.life;
    let mut points: Vec<TrailPoint> = Vec::with_capacity(strip.points.len());
    for point in &strip.points {
        if point.age < life {
            points.push(*point);
            continue;
        }
        if let Some(young) = points.last() {
            let t = (life - young.age) / (point.age - young.age);
            let lerp = |y: [f32; 3], o: [f32; 3]| [0, 1, 2].map(|i| y[i] + (o[i] - y[i]) * t);
            points.push(TrailPoint {
                tip: lerp(young.tip, point.tip),
                base: lerp(young.base, point.base),
                age: life,
            });
        }
        break;
    }
    if points.len() < 2 {
        return;
    }
    if let Some(ribbon) = strip.ribbon {
        spread(&mut points, ribbon, life, eye, right);
    }
    for point in points {
        let [r, g, b, a] = strip.color;
        let color = match strip.end_color {
            None => [r, g, b, a * (1.0 - point.age / life)],
            Some(end) => {
                let t = point.age / life;
                // Exact at the tail, where `head + (end - head) * 1` can round off `end`.
                if t >= 1.0 {
                    end
                } else {
                    [0, 1, 2, 3].map(|i| strip.color[i] + (end[i] - strip.color[i]) * t)
                }
            }
        };
        out.push(TrailVertex {
            position: point.tip,
            color,
        });
        out.push(TrailVertex {
            position: point.base,
            color,
        });
    }
}

/// Turns each point's centre (`tip`) into the two edges of a ribbon facing `eye`. A point's raw
/// side is its central tangent crossed with its view direction, whose length fades as the two
/// align; its side is the sum of the raw sides of it and its neighbours, so an ill-conditioned
/// direction is outweighed rather than switched off. A point whose sum is nothing borrows its
/// neighbour's side, and a strip with none takes `right`. Each side agrees in sign with the one
/// before, so a reversal folds rather than twists. Sides come from differences alone, so
/// precision follows the scene-origin-relative coordinates, not the distance from the world origin.
fn spread(points: &mut [TrailPoint], ribbon: TrailRibbon, life: f32, eye: Vec3, right: Vec3) {
    /// The share of a point's tangent length under which the summed side is only rounding.
    const NO_SIDE: f32 = 1e-4;
    let centre = |k: usize| Vec3::from_array(points[k].tip);
    let last = points.len() - 1;
    let tangent = |k: usize| centre(k.saturating_sub(1)) - centre((k + 1).min(last));
    let raw: Vec<Vec3> = (0..=last)
        .map(|k| tangent(k).cross((centre(k) - eye).normalize_or_zero()))
        .collect();
    let mut sides = vec![Vec3::ZERO; points.len()];
    let mut before = Vec3::ZERO;
    for k in 0..=last {
        let mut sum = Vec3::ZERO;
        for &side in &raw[k.saturating_sub(1)..=(k + 1).min(last)] {
            let against = if before == Vec3::ZERO { sum } else { before };
            sum += if side.dot(against) < 0.0 { -side } else { side };
        }
        let view = (centre(k) - eye).normalize_or_zero();
        let across = sum - view * view.dot(sum);
        if across.length() > NO_SIDE * tangent(k).length() {
            sides[k] = across.normalize_or_zero();
            before = sides[k];
        }
    }
    for k in 1..=last {
        if sides[k] == Vec3::ZERO {
            sides[k] = sides[k - 1];
        }
    }
    for k in (0..last).rev() {
        if sides[k] == Vec3::ZERO {
            sides[k] = sides[k + 1];
        }
    }
    if sides[0] == Vec3::ZERO {
        sides.fill(right);
    }
    for k in 1..=last {
        if sides[k].dot(sides[k - 1]) < 0.0 {
            sides[k] = -sides[k];
        }
    }
    for (point, side) in points.iter_mut().zip(sides) {
        let width = ribbon.width + (ribbon.end_width - ribbon.width) * (point.age / life);
        let half = side * (0.5 * width);
        let c = Vec3::from_array(point.tip);
        point.tip = (c + half).to_array();
        point.base = (c - half).to_array();
    }
}

/// Moves `next`, the newer tick's strip keyed `key`, to the instant `alpha` between `prev`'s tick
/// and its own:
/// the head pair is lerped between the two strips' newest points, and every older point is
/// younger by the gameplay time that instant lags `next`. A held clock (no gameplay time between
/// the strips) leaves `next` unchanged.
pub(crate) fn blend_strip(prev: PrevTick<'_>, key: EntityId, next: &mut TrailStrip, alpha: f32) {
    let (Some((old, time)), Some(head)) = (prev.trail(key), next.points.first()) else {
        return;
    };
    let lag = ((1.0 - f64::from(alpha)) * (next.time - time)) as f32;
    if lag <= 0.0 || !lag.is_finite() {
        return;
    }
    let lerp = |o: [f32; 3], n: [f32; 3]| [0, 1, 2].map(|i| o[i] + (n[i] - o[i]) * alpha);
    let head = TrailPoint {
        tip: lerp(old.tip, head.tip),
        base: lerp(old.base, head.base),
        age: head.age,
    };
    next.points[0] = head;
    for point in &mut next.points[1..] {
        point.age = (point.age - lag).max(head.age);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blend::BlendData;
    use crate::scene::RenderScene;

    const TICK: f32 = 1.0 / 60.0;

    /// `n` samples `step` seconds apart, newest first, the tip at `x = n - 1 - k` for sample `k`;
    /// the newest is `head_age` old.
    fn strip(n: usize, step: f32, head_age: f32, life: f32) -> TrailStrip {
        TrailStrip {
            points: (0..n)
                .map(|k| {
                    let x = (n - 1 - k) as f32;
                    TrailPoint {
                        tip: [x, 1.0, 0.0],
                        base: [x, 0.0, 0.0],
                        age: head_age + k as f32 * step,
                    }
                })
                .collect(),
            time: 10.0,
            life,
            color: [1.0; 4],
            additive: true,
            medium: 1.0,
            end_color: None,
            ribbon: None,
        }
    }

    fn vertices(strip: &TrailStrip) -> Vec<TrailVertex> {
        let mut out = vec![TrailVertex {
            position: [7.0; 3],
            color: [7.0; 4],
        }];
        strip_vertices(strip, Vec3::ZERO, Vec3::X, &mut out);
        out
    }

    #[test]
    fn alpha_fades_from_the_head_to_zero_at_the_tail() {
        // life 0.1 s = 6 ticks: samples 0..=5 are young, sample 6 is the tail.
        let out = vertices(&strip(10, TICK, 0.0, 0.1));
        assert_eq!(out.len(), 2 * 7);
        assert_eq!(out[0].color[3], 1.0);
        assert_eq!(out[0].position, [9.0, 1.0, 0.0]);
        assert_eq!(out[1].position, [9.0, 0.0, 0.0]);
        let alphas: Vec<f32> = out.chunks(2).map(|pair| pair[0].color[3]).collect();
        assert!(alphas.windows(2).all(|w| w[1] < w[0]), "{alphas:?}");
        assert_eq!(*alphas.last().unwrap(), 0.0);
        for pair in out.chunks(2) {
            assert_eq!(pair[0].color, pair[1].color);
            assert_eq!(pair[0].color[..3], [1.0; 3]);
        }
    }

    #[test]
    fn a_sample_past_life_is_clipped_to_exactly_life() {
        // life 0.05 s = 3 ticks: samples 0..=2 are young, sample 3 is past and clipped.
        let life = 0.05;
        let out = vertices(&strip(10, TICK, 0.0, life));
        assert_eq!(out.len(), 2 * 4);
        let tail = out[6];
        let x = tail.position[0];
        assert!((6.0..7.0).contains(&x), "{x}");
        let expected = 9.0 - life * 60.0;
        assert!((x - expected).abs() < 1e-4, "{x} vs {expected}");
        assert_eq!(tail.color[3], 0.0);
        assert!(out.iter().all(|v| v.position[0] >= 6.0));
    }

    #[test]
    fn slow_motion_stretches_the_trail() {
        let full = vertices(&strip(20, TICK, 0.0, 0.1));
        let half = vertices(&strip(20, TICK / 2.0, 0.0, 0.1));
        assert!(half.len() > full.len(), "{} vs {}", half.len(), full.len());
        let reach = |out: &[TrailVertex]| out.last().unwrap().position[0];
        assert!(reach(&half) < reach(&full));
    }

    #[test]
    fn the_same_input_gives_a_bit_identical_strip() {
        let s = strip(30, TICK / 3.0, 0.0, 0.15);
        let a = vertices(&s);
        assert_eq!(bits(&a), bits(&vertices(&s)));
        assert!(!a.is_empty());
    }

    #[test]
    fn fewer_than_two_points_draw_nothing() {
        assert!(vertices(&strip(0, TICK, 0.0, 0.15)).is_empty());
        assert!(vertices(&strip(1, TICK, 0.0, 0.15)).is_empty());
        assert_eq!(vertices(&strip(2, TICK, 0.0, 0.15)).len(), 4);
    }

    /// The previous tick's strip of [`strip`]: one sample fewer, `TICK` earlier.
    fn previous(next: &TrailStrip) -> TrailStrip {
        let mut prev = strip(next.points.len() - 1, TICK, 0.0, next.life);
        prev.time = next.time - f64::from(TICK);
        prev
    }

    /// [`blend_strip`] with `prev` as the previous tick's strip, both around one origin.
    fn blend_from(prev: &TrailStrip, next: &mut TrailStrip, alpha: f32) {
        let key = EntityId::new(1, 0);
        let mut scene = RenderScene::empty((64, 64));
        scene.trails.push(prev.clone());
        let data = BlendData {
            trails: vec![Some(key)],
            ..BlendData::default()
        };
        let previous = PrevTick::new(&scene, &data, scene.origin);
        blend_strip(previous, key, next, alpha);
    }

    #[test]
    fn half_way_the_head_sits_between_the_two_ticks() {
        let next = strip(10, TICK, 0.0, 0.1);
        let prev = previous(&next);
        let mut out = next.clone();
        blend_from(&prev, &mut out, 0.5);
        assert_eq!(out.points[0].tip, [8.5, 1.0, 0.0]);
        assert_eq!(out.points[0].base, [8.5, 0.0, 0.0]);
        assert_eq!(out.points[0].age, 0.0);
        let shifted = TICK * 0.5;
        for (o, n) in out.points[1..].iter().zip(&next.points[1..]) {
            assert!(
                (o.age - (n.age - shifted)).abs() < 1e-6,
                "{} vs {}",
                o.age,
                n.age
            );
        }
        // Younger points reach further back: the band still ends at exactly `life`.
        let drawn = vertices(&out);
        assert_eq!(drawn.last().unwrap().color[3], 0.0);
        assert!(drawn.last().unwrap().position[0] < vertices(&next).last().unwrap().position[0]);
    }

    #[test]
    fn at_alpha_one_the_strip_is_unchanged() {
        let next = strip(10, TICK, 0.0, 0.1);
        let mut out = next.clone();
        blend_from(&previous(&next), &mut out, 1.0);
        assert_eq!(out, next);
    }

    #[test]
    fn a_held_clock_moves_nothing() {
        let next = strip(10, TICK, 0.0, 0.1);
        let mut out = next.clone();
        blend_from(&next.clone(), &mut out, 0.25);
        assert_eq!(out, next);
    }

    /// The band expansion as it was before ribbons and `end_color`, the bit-identity reference.
    fn legacy_strip_vertices(strip: &TrailStrip, out: &mut Vec<TrailVertex>) {
        out.clear();
        let life = strip.life;
        let mut points: Vec<TrailPoint> = Vec::with_capacity(strip.points.len());
        for point in &strip.points {
            if point.age < life {
                points.push(*point);
                continue;
            }
            if let Some(young) = points.last() {
                let t = (life - young.age) / (point.age - young.age);
                let lerp = |y: [f32; 3], o: [f32; 3]| [0, 1, 2].map(|i| y[i] + (o[i] - y[i]) * t);
                points.push(TrailPoint {
                    tip: lerp(young.tip, point.tip),
                    base: lerp(young.base, point.base),
                    age: life,
                });
            }
            break;
        }
        if points.len() < 2 {
            return;
        }
        for point in points {
            let [r, g, b, a] = strip.color;
            let color = [r, g, b, a * (1.0 - point.age / life)];
            out.push(TrailVertex {
                position: point.tip,
                color,
            });
            out.push(TrailVertex {
                position: point.base,
                color,
            });
        }
    }

    fn bits(out: &[TrailVertex]) -> Vec<u32> {
        out.iter()
            .flat_map(|v| v.position.into_iter().chain(v.color))
            .map(f32::to_bits)
            .collect()
    }

    #[test]
    fn a_band_is_bit_identical_to_the_legacy_expansion() {
        let mut tinted = strip(30, TICK / 3.0, 0.003, 0.15);
        tinted.color = [4.0, 0.3, 0.1, 0.7];
        for s in [
            strip(10, TICK, 0.0, 0.1),
            strip(20, TICK / 2.0, 0.0, 0.1),
            strip(10, TICK, 0.007, 0.05),
            strip(1, TICK, 0.0, 0.15),
            tinted,
        ] {
            let mut legacy = Vec::new();
            legacy_strip_vertices(&s, &mut legacy);
            let mut out = Vec::new();
            strip_vertices(&s, Vec3::new(3.0, -7.0, 11.0), Vec3::X, &mut out);
            assert_eq!(bits(&out), bits(&legacy));
        }
    }

    const EYE: Vec3 = Vec3::new(2.0, 3.0, 10.0);

    /// A one-point strip along a gentle curve, newest first.
    fn ribbon(n: usize, width: f32, end_width: f32, life: f32) -> TrailStrip {
        let mut s = strip(n, TICK, 0.0, life);
        for point in &mut s.points {
            let x = point.tip[0];
            point.tip = [x * 0.25, 0.5 + x * x * 0.01, 0.0];
            point.base = point.tip;
        }
        s.ribbon = Some(TrailRibbon { width, end_width });
        s
    }

    fn drawn(strip: &TrailStrip, eye: Vec3) -> Vec<TrailVertex> {
        let mut out = Vec::new();
        strip_vertices(strip, eye, Vec3::X, &mut out);
        out
    }

    fn across(pair: &[TrailVertex]) -> Vec3 {
        Vec3::from_array(pair[0].position) - Vec3::from_array(pair[1].position)
    }

    fn middle(pair: &[TrailVertex]) -> Vec3 {
        (Vec3::from_array(pair[0].position) + Vec3::from_array(pair[1].position)) * 0.5
    }

    #[test]
    fn a_ribbon_faces_the_eye_and_tapers_to_its_end_width() {
        let s = ribbon(10, 0.5, 0.25, 0.1);
        let out = drawn(&s, EYE);
        assert_eq!(out.len(), 2 * 7);
        let head = &out[..2];
        assert!((across(head).length() - 0.5).abs() < 1e-5);
        let tangent = middle(head) - middle(&out[2..4]);
        // Near, not exact: a side is summed with its neighbours'.
        assert!(across(head).normalize().dot(tangent.normalize()).abs() < 0.05);
        assert!(
            across(head)
                .normalize()
                .dot((middle(head) - EYE).normalize())
                .abs()
                < 1e-5
        );
        assert!((across(&out[12..]).length() - 0.25).abs() < 1e-5);
        let pinched = drawn(&ribbon(10, 0.5, 0.0, 0.1), EYE);
        assert!(across(&pinched[12..]).length() < 1e-6);
    }

    #[test]
    fn end_color_is_reached_at_the_tail() {
        let mut s = ribbon(10, 0.5, 0.5, 0.1);
        s.color = [4.0, 2.0, 0.3, 0.9];
        s.end_color = Some([0.1, 0.2, 0.7, 0.3]);
        let out = drawn(&s, EYE);
        assert_eq!(out[0].color, s.color);
        assert_eq!(out.last().unwrap().color, [0.1, 0.2, 0.7, 0.3]);
        let reds: Vec<f32> = out.chunks(2).map(|pair| pair[0].color[0]).collect();
        assert!(reds.windows(2).all(|w| w[1] < w[0]), "{reds:?}");
    }

    #[test]
    fn still_points_borrow_a_neighbours_side() {
        let mut s = ribbon(8, 0.5, 0.5, 1.0);
        // The head and the tail each hold still, so their central tangents vanish.
        for k in [1, 2] {
            s.points[k].tip = s.points[0].tip;
        }
        for k in [5, 6] {
            s.points[k].tip = s.points[7].tip;
        }
        let out = drawn(&s, EYE);
        assert_eq!(out.len(), 16);
        for pair in out.chunks(2) {
            assert!(
                pair.iter()
                    .all(|v| v.position.iter().all(|c| c.is_finite()))
            );
            assert!((across(pair).length() - 0.5).abs() < 1e-5, "{pair:?}");
        }
        assert_eq!(across(&out[..2]), across(&out[2..4]));
    }

    /// A ribbon through `centres`, newest first, seen from `EYE`.
    fn through(centres: &[Vec3]) -> Vec<TrailVertex> {
        let mut s = ribbon(centres.len(), 0.5, 0.5, 1.0);
        for (point, c) in s.points.iter_mut().zip(centres) {
            point.tip = c.to_array();
            point.base = point.tip;
        }
        drawn(&s, EYE)
    }

    fn sides(out: &[TrailVertex]) -> Vec<Vec3> {
        out.chunks(2).map(|pair| across(pair).normalize()).collect()
    }

    #[test]
    fn a_path_along_the_view_ray_takes_the_camera_right() {
        let ray = Vec3::new(1.0, 2.0, -5.0).normalize();
        let centres: Vec<Vec3> = (0..8).map(|k| EYE + ray * (4.0 + k as f32 * 0.3)).collect();
        let out = through(&centres);
        assert_eq!(out.len(), 16);
        for pair in out.chunks(2) {
            assert!(across(pair).abs_diff_eq(Vec3::X * 0.5, 1e-5), "{pair:?}");
        }
    }

    #[test]
    fn a_nearly_collinear_path_keeps_one_stable_side() {
        let ray = Vec3::new(0.0, 0.0, -1.0);
        // Noise well under the threshold everywhere but the head, which leans enough to count.
        let centres: Vec<Vec3> = (0..10)
            .map(|k| {
                let noise = if k % 2 == 0 { 2e-6 } else { -3e-6 };
                let lean = if k == 0 { 0.05 } else { 0.0 };
                EYE + ray * (4.0 + k as f32 * 0.3) + Vec3::new(noise + lean, -noise, 0.0)
            })
            .collect();
        let sides = sides(&through(&centres));
        assert!(sides.iter().all(|s| s.dot(sides[0]) > 0.99), "{sides:?}");
    }

    #[test]
    fn a_reversal_folds_without_twisting() {
        let centres: Vec<Vec3> = [0.0, 1.0, 2.0, 3.0, 2.0, 1.0, 0.0]
            .iter()
            .map(|&x| Vec3::new(x, 0.5, 0.0))
            .collect();
        let sides = sides(&through(&centres));
        assert_eq!(sides.len(), 7);
        assert!(sides.windows(2).all(|w| w[0].dot(w[1]) >= 0.0), "{sides:?}");
    }

    #[test]
    fn a_ribbon_far_from_the_origin_keeps_its_width() {
        let near = ribbon(10, 0.5, 0.5, 0.1);
        for far in [50_000.0, -50_000.0] {
            let shift = Vec3::new(far, 0.0, far);
            let mut s = near.clone();
            for point in &mut s.points {
                point.tip = (Vec3::from_array(point.tip) + shift).to_array();
                point.base = point.tip;
            }
            let out = drawn(&s, EYE + shift);
            assert_eq!(out.len(), 14);
            for pair in out.chunks(2) {
                assert!(
                    pair.iter()
                        .all(|v| v.position.iter().all(|c| c.is_finite()))
                );
                assert!((across(pair).length() - 0.5).abs() < 8e-3, "{pair:?}");
            }
        }
    }

    #[test]
    fn a_blended_ribbon_head_stays_one_point() {
        let next = ribbon(10, 0.5, 0.5, 0.1);
        let mut prev = next.clone();
        prev.points.remove(0);
        prev.time = next.time - f64::from(TICK);
        let mut out = next.clone();
        blend_from(&prev, &mut out, 0.5);
        let head = out.points[0];
        let mid = [0, 1, 2].map(|i| (prev.points[0].tip[i] + next.points[0].tip[i]) * 0.5);
        assert!(Vec3::from_array(head.tip).abs_diff_eq(Vec3::from_array(mid), 1e-6));
        assert_eq!(head.base, head.tip);
    }
}
