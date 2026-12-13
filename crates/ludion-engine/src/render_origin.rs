//! Where the engine puts the render origin ([`RenderScene::origin`]): presentation state chosen
//! from the camera, per axis. Simulation code never reads the scene's origin; [`cell_origin`] is a
//! pure function of an eye position that picking uses too.
//!
//! [`RenderScene::origin`]: ludion_renderer::RenderScene::origin

use ludion_core::math::glam::Vec3;

/// A camera this close to the world origin on an axis has a zero origin on it.
const ZERO_RADIUS: f32 = 512.0;
/// How far the camera may get from the origin in use before the origin moves.
const KEEP_RADIUS: f32 = 768.0;
/// The spacing of the origins.
const CELL: f32 = 1024.0;

/// The origin of a frame whose camera stands at `eye`, the previous frame's being `previous`.
/// The band between [`ZERO_RADIUS`] and [`KEEP_RADIUS`] keeps a camera on a border from flickering.
pub(crate) fn next_origin(previous: Option<Vec3>, eye: Vec3) -> Vec3 {
    let axis = |previous: Option<f32>, eye: f32| {
        if !eye.is_finite() {
            return previous.unwrap_or(0.0);
        }
        if eye.abs() <= ZERO_RADIUS {
            return 0.0;
        }
        match previous {
            Some(kept) if (eye - kept).abs() <= KEEP_RADIUS => kept,
            // Adding zero turns a rounded `-0.0` into `+0.0`.
            _ => (eye / CELL).round() * CELL + 0.0,
        }
    };
    Vec3::new(
        axis(previous.map(|p| p.x), eye.x),
        axis(previous.map(|p| p.y), eye.y),
        axis(previous.map(|p| p.z), eye.z),
    )
}

/// The origin a camera at `eye` gets with no previous frame: zero on an axis within 512 m of the
/// world origin, else that coordinate rounded to a multiple of 1024 m. Camera math built around it
/// (`eye - cell_origin(eye)` is exact) keeps world precision at any distance.
///
/// ```
/// use ludion_engine::cell_origin;
///
/// assert_eq!(cell_origin([100.0, 2.0, 50_003.0]), [0.0, 0.0, 49.0 * 1024.0]);
/// ```
pub fn cell_origin(eye: [f32; 3]) -> [f32; 3] {
    next_origin(None, Vec3::from_array(eye)).to_array()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn x(previous: Option<f32>, eye: f32) -> f32 {
        next_origin(
            previous.map(|p| Vec3::new(p, 0.0, 0.0)),
            Vec3::new(eye, 0.0, 0.0),
        )
        .x
    }

    #[test]
    fn origin_rule_is_zero_near_kept_in_the_band_and_a_cell_beyond() {
        assert_eq!(x(None, 100.0), 0.0);
        assert_eq!(x(Some(1024.0), 400.0), 0.0, "near zero beats a kept origin");
        assert_eq!(x(Some(1024.0), 1700.0), 1024.0);
        assert_eq!(x(Some(0.0), 700.0), 0.0);
        assert_eq!(x(None, 700.0), 1024.0, "nothing to keep");
        assert_eq!(x(Some(0.0), 30_000.0), 29.0 * 1024.0);
        assert_eq!(x(Some(29.0 * 1024.0), 2000.0), 2048.0);
    }

    #[test]
    fn origin_band_ends_are_inclusive() {
        assert_eq!(x(Some(1024.0), 512.0), 0.0);
        assert_eq!(x(Some(1024.0), 512.01), 1024.0);
        assert_eq!(x(Some(0.0), 768.0), 0.0);
        assert_eq!(x(Some(0.0), 768.01), 1024.0);
        assert_eq!(x(Some(1024.0), 1792.0), 1024.0);
        assert_eq!(x(Some(1024.0), 1792.25), 2048.0);
    }

    #[test]
    fn origin_moves_once_for_a_camera_pacing_a_border() {
        for (start, low, high) in [(0.0, 700.0, 800.0), (1024.0, 1750.0, 1850.0)] {
            let mut origin = Some(x(Some(start), low));
            let mut moves = 0;
            for step in 0..10 {
                let next = x(origin, if step % 2 == 0 { high } else { low });
                moves += usize::from(Some(next) != origin);
                origin = Some(next);
            }
            assert_eq!(moves, 1, "between {low} and {high}");
        }
    }

    #[test]
    fn origin_of_a_diagonal_flight_moves_each_axis_once_per_cell() {
        // 300 m/s at 60 ticks a second.
        let (mut origin, mut moved_at) = (None, [Vec::new(), Vec::new(), Vec::new()]);
        for tick in 0..=10_000 {
            let eye = Vec3::splat(tick as f32 * 5.0);
            let next = next_origin(origin, eye);
            if let Some(previous) = origin {
                for (axis, moves) in moved_at.iter_mut().enumerate() {
                    if next[axis] != previous[axis] {
                        moves.push(eye[axis]);
                    }
                }
            }
            assert!((eye - next).abs().max_element() <= KEEP_RADIUS);
            origin = Some(next);
        }
        for moves in moved_at {
            assert_eq!(moves.len(), 49);
            assert!(moves.windows(2).all(|w| (w[1] - w[0] - CELL).abs() <= 5.0));
        }
    }

    #[test]
    fn cell_origin_is_the_origin_with_nothing_to_keep() {
        for eye in [
            0.0,
            511.9,
            -511.9,
            512.1,
            -512.1,
            51_200.3,
            -51_200.3,
            f32::NAN,
        ] {
            for eye in [[eye, 0.0, 0.0], [0.0, eye, 0.0], [eye, -eye, eye]] {
                let expected = next_origin(None, Vec3::from_array(eye)).to_array();
                assert_eq!(
                    cell_origin(eye).map(f32::to_bits),
                    expected.map(f32::to_bits),
                    "{eye:?}"
                );
            }
        }
    }

    #[test]
    fn origin_of_huge_and_non_finite_eyes_is_usable() {
        for huge in [1.0e12, f32::MAX] {
            assert!(x(None, huge).is_finite());
            assert!((x(None, huge) - huge).abs() <= huge * 1.0e-6);
        }
        for broken in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(x(None, broken), 0.0);
            assert_eq!(x(Some(2048.0), broken), 2048.0);
        }
    }

    #[test]
    fn origin_of_negative_coordinates_mirrors_the_positive_ones() {
        for previous in [None, Some(0.0), Some(1024.0), Some(5120.0)] {
            for eye in [
                0.0, 300.0, 512.0, 600.0, 768.0, 900.0, 1536.0, 2000.0, 50_000.0,
            ] {
                let mirrored = x(previous.map(|p: f32| -p), -eye);
                assert_eq!(mirrored, -x(previous, eye), "{previous:?} {eye}");
            }
        }
        assert_eq!(x(None, -100.0).to_bits(), 0.0_f32.to_bits());
    }
}
