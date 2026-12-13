//! The test of one station: can a body stand beside a side there, and is it protected.

use ludion_core::math::{cos, sin_cos, tan};

use crate::sides::Piece;
use crate::{CoverConfig, End, Gap, SLICE_STEP, SolidSource};

/// The protected heights are asked this far along the side from the station, so that a rectangle
/// is never exactly in the plane where two abutting parts meet, which grazes both and is clear.
pub(crate) const SEAM_NUDGE: f32 = 1.37e-4;

/// What a passing station found.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Stand {
    pub(crate) floor: f32,
    /// Where the floor was probed, `[x, z]`.
    pub(crate) ground: [f32; 2],
    /// The floor's unit normal there.
    pub(crate) normal: [f32; 3],
    pub(crate) offset: f32,
    pub(crate) height: f32,
    pub(crate) opening: Option<Gap>,
}

pub(crate) struct Station<'a, S> {
    pub(crate) source: &'a S,
    pub(crate) config: &'a CoverConfig,
    pub(crate) piece: Piece,
    /// The slice the piece was cut at.
    pub(crate) cut_at: f32,
    /// The top of the piece's solid.
    pub(crate) top: f32,
}

/// The one slice height that serves a floor: the multiple of [`SLICE_STEP`] nearest `half` the
/// lowest level above it. Rounding one number, so that no floor falls between two slices.
fn serving_slice(floor: f32, half: f32) -> f32 {
    ((floor + half) / SLICE_STEP + 0.5).floor() * SLICE_STEP
}

/// The distance from a side tilted `t` radians to the axis of a body touching it, measured at the
/// floor; `under` is how high the side's solid reaches above that floor.
pub(crate) fn clearance(config: &CoverConfig, t: f32, under: f32) -> f32 {
    let (sin, cos) = sin_cos(t);
    if t >= 0.0 {
        config.radius * (1.0 - sin) / cos
    } else {
        // An overhang is nearest at its highest point beside the body.
        let y = under.min(config.height - config.radius).max(config.radius);
        config.radius / cos + y * tan(-t)
    }
}

/// Walks up from `floor` through the blocked intervals: how high the protection goes, and the
/// opening that ends it.
pub(crate) fn walk(config: &CoverConfig, floor: f32, blocked: &[[f32; 2]]) -> (f32, Option<Gap>) {
    let mut reached = floor;
    for (i, &[bottom, top]) in blocked.iter().enumerate() {
        let gap = bottom - reached;
        let open = if i == 0 {
            gap > config.floor_gap
        } else {
            gap >= config.min_opening
        };
        if open {
            let gap = Gap {
                bottom: reached - floor,
                top: Some(bottom - floor),
            };
            return (reached - floor, Some(gap));
        }
        reached = reached.max(top);
    }
    let height = reached - floor;
    let gap = (reached < floor + config.scan_height()).then_some(Gap {
        bottom: height,
        top: None,
    });
    (height, gap)
}

impl<S: SolidSource> Station<'_, S> {
    /// The point `out` from the side at `s`, at height `y`.
    pub(crate) fn point(&self, s: f32, out: f32, y: f32) -> [f32; 3] {
        let [x, z] = self.piece.point(s);
        let [ox, oz] = self.piece.outward;
        [x + ox * out, y, z + oz * out]
    }

    /// How high the side protects a body `offset` out at `s` standing on `floor`, and the
    /// opening that ends it. `s` may be past the piece's ends.
    pub(crate) fn protection(&self, s: f32, offset: f32, floor: f32) -> (f32, Option<Gap>) {
        let config = self.config;
        let from = self.point(s + SEAM_NUDGE, offset + config.join_offset, floor);
        let to = self.point(s + SEAM_NUDGE, -config.depth, floor);
        let mut blocked = Vec::new();
        self.source.blocked_heights(
            [from[0], from[2]],
            [to[0], to[2]],
            floor,
            floor + config.scan_height(),
            &mut blocked,
        );
        walk(config, floor, &blocked)
    }

    /// The test at `s`, or why no body takes cover there.
    pub(crate) fn test(&self, s: f32) -> Result<Stand, End> {
        let config = self.config;
        let half = config.lowest() * 0.5;
        let t = self.piece.tilt_deg.to_radians();
        let drop = half + SLICE_STEP * 0.5 + config.step_height;
        let offset_at =
            |floor: f32| (self.cut_at - floor) * tan(t) + clearance(config, t, self.top - floor);
        // The point depends on the floor under it, so guess, probe, and probe again.
        let ground_at = |offset: f32| {
            let point = self.point(s, offset, self.cut_at);
            self.source.floor_below(point, drop).ok_or(End::Ledge)
        };
        let offset = offset_at(ground_at(offset_at(self.cut_at - half))?.y);
        let ground = ground_at(offset)?;
        let floor = ground.y;
        if serving_slice(floor, half) != self.cut_at {
            return Err(End::Band);
        }
        if ground.normal[1] < cos(config.max_slope_deg.to_radians()) {
            return Err(End::Ledge);
        }
        for margin in [config.join_offset, 2.0 * config.join_offset] {
            let feet = self.point(s, offset + margin, floor + config.step_height);
            let above_step = config.height - config.step_height;
            if !self.source.body_fits(feet, config.radius, above_step) {
                return Err(End::Blocked);
            }
        }
        let (height, opening) = self.protection(s, offset, floor);
        if height < config.lowest() - config.level_tolerance {
            return Err(End::Exposed);
        }
        let point = self.point(s, offset, floor);
        Ok(Stand {
            floor,
            ground: [point[0], point[2]],
            normal: ground.normal,
            offset,
            height,
            opening,
        })
    }
}
