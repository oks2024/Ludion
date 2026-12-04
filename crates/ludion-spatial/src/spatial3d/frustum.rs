//! A convex set of planes and the conservative tests [`Index3d::centers_in_frustum`] prunes with.
//!
//! [`Index3d::centers_in_frustum`]: super::Index3d::centers_in_frustum

use super::narrow::V3;

/// Most planes a [`Frustum`] holds.
const MAX_PLANES: usize = 6;

/// Relative tolerance of the "clearly outside" tests: covers the rounding of a projection evaluated
/// in a different order (glam's, a caller's), about 800 ulp.
const SLACK: f32 = 1e-4;

/// How far [`Frustum::from_clip_rect`] widens the NDC rect on every side. The final pixel test
/// rounds, and a relative slack vanishes for an edge at NDC 0, so the rect carries an absolute one.
const NDC_PAD: f32 = 1e-6;

/// An NDC bound beyond this is treated as unbounded: [`Frustum::from_clip_rect`] adds no plane on
/// that side.
const NDC_UNBOUNDED: f32 = 1e6;

/// A convex region: the points where every plane's `n·p + d >= 0`. At most 6 planes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frustum {
    planes: [[f32; 4]; MAX_PLANES],
    /// Per plane, the uncancelled coefficient magnitudes the slack scales with: `|nᵢ|` for a
    /// given plane, `|aᵢ| + |s|·|bᵢ|` for a rect plane `a - s·b`, whose `nᵢ` may cancel.
    magnitudes: [[f32; 4]; MAX_PLANES],
    len: u8,
}

impl Frustum {
    /// The region inside every plane `[nx, ny, nz, d]`. `None` when there are more than 6 planes or
    /// any value is non-finite. No planes is all of space.
    pub fn new(planes: &[[f32; 4]]) -> Option<Self> {
        if planes.len() > MAX_PLANES || !planes.iter().flatten().all(|v| v.is_finite()) {
            return None;
        }
        let mut out = Self {
            planes: [[0.0; 4]; MAX_PLANES],
            magnitudes: [[0.0; 4]; MAX_PLANES],
            len: planes.len() as u8,
        };
        out.planes[..planes.len()].copy_from_slice(planes);
        for (m, n) in out.magnitudes.iter_mut().zip(planes) {
            *m = n.map(f32::abs);
        }
        Some(out)
    }

    /// This region cut by one more plane. `None` when it would hold more than 6 planes or the
    /// plane is non-finite.
    pub fn with_plane(mut self, plane: [f32; 4]) -> Option<Self> {
        let len = self.len as usize;
        if len == MAX_PLANES || !plane.iter().all(|v| v.is_finite()) {
            return None;
        }
        self.planes[len] = plane;
        self.magnitudes[len] = plane.map(f32::abs);
        self.len += 1;
        Some(self)
    }

    /// The planes, in order.
    pub fn planes(&self) -> &[[f32; 4]] {
        &self.planes[..self.len as usize]
    }

    /// The points whose projection through `view_proj_cols` lands in the NDC rect
    /// `ndc_min..=ndc_max`, in front of the eye (`w >= 0`): up to five unnormalised planes, in order
    /// `x >= xmin`, `x <= xmax`, `y >= ymin`, `y <= ymax`, `w >= 0`, the rect widened by `1e-6`.
    ///
    /// `view_proj_cols` is column-major (`m[col][row]`, glam's `to_cols_array_2d`). A backward
    /// rect is the same rect. A bound that is non-finite or beyond `1e6` gets no plane: the region
    /// is unbounded on that side. There is no near or far plane; add one with
    /// [`with_plane`](Self::with_plane). `None` on a non-finite matrix.
    ///
    /// ```
    /// use ludion_spatial::spatial3d::Frustum;
    ///
    /// let identity = [
    ///     [1.0, 0.0, 0.0, 0.0],
    ///     [0.0, 1.0, 0.0, 0.0],
    ///     [0.0, 0.0, 1.0, 0.0],
    ///     [0.0, 0.0, 0.0, 1.0],
    /// ];
    /// let frustum = Frustum::from_clip_rect(identity, [-0.5, -0.5], [0.5, 0.5]).unwrap();
    /// assert_eq!(frustum.planes().len(), 5);
    /// assert_eq!(frustum.planes()[0], [1.0, 0.0, 0.0, 0.500001]); // x >= -0.5, widened
    /// assert_eq!(frustum.planes()[1], [-1.0, 0.0, 0.0, 0.500001]); // x <= 0.5, widened
    ///
    /// // An unbounded side gets no plane.
    /// let open = Frustum::from_clip_rect(identity, [f32::NEG_INFINITY, -0.5], [0.5, 0.5]).unwrap();
    /// assert_eq!(open.planes().len(), 4);
    /// ```
    pub fn from_clip_rect(
        view_proj_cols: [[f32; 4]; 4],
        ndc_min: [f32; 2],
        ndc_max: [f32; 2],
    ) -> Option<Self> {
        if !view_proj_cols.iter().flatten().all(|v| v.is_finite()) {
            return None;
        }
        let m = view_proj_cols;
        let row = |r: usize| [m[0][r], m[1][r], m[2][r], m[3][r]];
        let (x, y, w) = (row(0), row(1), row(3));
        let bounded = |v: f32| v.is_finite() && v.abs() <= NDC_UNBOUNDED;
        // `f32::min` drops a NaN; a NaN bound leaves its whole axis unbounded instead.
        let order = |a: f32, b: f32| {
            if a.is_nan() || b.is_nan() {
                (f32::NAN, f32::NAN)
            } else {
                (a.min(b), a.max(b))
            }
        };
        let (x_min, x_max) = order(ndc_min[0], ndc_max[0]);
        let (y_min, y_max) = order(ndc_min[1], ndc_max[1]);
        let mut out = Self {
            planes: [[0.0; 4]; MAX_PLANES],
            magnitudes: [[0.0; 4]; MAX_PLANES],
            len: 0,
        };
        // `sign·(a - s·b)`: with sign 1 the plane where `a·p >= s·(b·p)`, with -1 where `<=`.
        let mut push = |a: [f32; 4], s: f32, b: [f32; 4], sign: f32| {
            let i = out.len as usize;
            out.planes[i] = std::array::from_fn(|k| sign * (a[k] - s * b[k]));
            out.magnitudes[i] = std::array::from_fn(|k| a[k].abs() + s.abs() * b[k].abs());
            out.len += 1;
        };
        let sides = [
            (x, x_min, -NDC_PAD, 1.0),
            (x, x_max, NDC_PAD, -1.0),
            (y, y_min, -NDC_PAD, 1.0),
            (y, y_max, NDC_PAD, -1.0),
        ];
        for (a, bound, pad, sign) in sides {
            if bounded(bound) {
                push(a, bound + pad, w, sign);
            }
        }
        push(w, 0.0, w, 1.0);
        Some(out)
    }

    /// Whether `p` is clearly outside some plane: value `< -SLACK·(Σmᵢ·|pᵢ| + m₃)`, `m` the
    /// plane's uncancelled magnitudes.
    pub(super) fn point_clearly_out(&self, p: V3) -> bool {
        self.planes().iter().zip(&self.magnitudes).any(|(n, m)| {
            let value = n[0] * p[0] + n[1] * p[1] + n[2] * p[2] + n[3];
            let magnitude = m[0] * p[0].abs() + m[1] * p[1].abs() + m[2] * p[2].abs() + m[3];
            value < -SLACK * magnitude
        })
    }

    /// Same for a box: tests the corner maximising `n·p`, against the magnitude bound
    /// `Σmᵢ·max(|minᵢ|, |maxᵢ|) + m₃`.
    pub(super) fn box_clearly_out(&self, min: V3, max: V3) -> bool {
        self.planes().iter().zip(&self.magnitudes).any(|(n, m)| {
            let mut value = n[3];
            let mut magnitude = m[3];
            for i in 0..3 {
                let corner = if n[i] >= 0.0 { max[i] } else { min[i] };
                value += n[i] * corner;
                magnitude += m[i] * min[i].abs().max(max[i].abs());
            }
            value < -SLACK * magnitude
        })
    }
}
