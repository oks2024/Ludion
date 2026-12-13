//! Weapon-trail geometry: [`strip_vertices`] expands a [`TrailStrip`]'s samples into the faded,
//! tail-clipped band the scene pass draws, and [`blend_strip`] moves a strip to a present instant
//! between two ticks.

use ludion_core::ids::EntityId;

use crate::prev_tick::PrevTick;
use crate::scene::{TrailPoint, TrailStrip};

/// One band vertex: a world point and its faded linear RGBA (straight alpha).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TrailVertex {
    pub(crate) position: [f32; 3],
    pub(crate) color: [f32; 4],
}

/// Writes `strip` into `out` as `(tip, base)` vertex pairs, newest to oldest. Points younger than
/// `life` are drawn; when an older one follows, the band ends on a pair lerped to exactly
/// `age == life`, so the tail slides off smoothly. Alpha fades linearly from `color[3]` at age 0 to
/// 0 at `life`. Fewer than two points leave `out` empty.
pub(crate) fn strip_vertices(strip: &TrailStrip, out: &mut Vec<TrailVertex>) {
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
        }
    }

    fn vertices(strip: &TrailStrip) -> Vec<TrailVertex> {
        let mut out = vec![TrailVertex {
            position: [7.0; 3],
            color: [7.0; 4],
        }];
        strip_vertices(strip, &mut out);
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
        let bits = |out: &[TrailVertex]| -> Vec<u32> {
            out.iter()
                .flat_map(|v| v.position.into_iter().chain(v.color))
                .map(f32::to_bits)
                .collect()
        };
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
}
