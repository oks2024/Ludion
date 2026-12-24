//! Every pen primitive expanded at once into lines: what the recorded shapes must expand to.

use ludion_core::math::glam::Vec3;
use ludion_core::math::{quat_rotate, sin_cos};
use ludion_renderer::DebugSegment;

use super::{
    ARC_SEGMENTS, CIRCLE_SEGMENTS, PI, TAU, arc_point, arc_t, plane_basis, segments_for, valid,
};

#[derive(Default)]
pub(crate) struct RefPen(pub(crate) Vec<DebugSegment>);

impl RefPen {
    fn push(&mut self, a: Vec3, b: Vec3, color: [f32; 4]) {
        self.0.push(DebugSegment {
            a: a.to_array(),
            b: b.to_array(),
            color,
        });
    }

    pub(crate) fn line(&mut self, a: [f32; 3], b: [f32; 3], color: [f32; 4]) -> &mut Self {
        self.push(Vec3::from(a), Vec3::from(b), color);
        self
    }

    pub(crate) fn ray(&mut self, origin: [f32; 3], dir: [f32; 3], color: [f32; 4]) -> &mut Self {
        let o = Vec3::from(origin);
        self.push(o, o + Vec3::from(dir), color);
        self
    }

    pub(crate) fn path(&mut self, points: &[[f32; 3]], color: [f32; 4]) -> &mut Self {
        for pair in points.windows(2) {
            self.push(Vec3::from(pair[0]), Vec3::from(pair[1]), color);
        }
        self
    }

    pub(crate) fn cross(&mut self, p: [f32; 3], size: f32, color: [f32; 4]) -> &mut Self {
        let p = Vec3::from(p);
        for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
            self.push(p - axis * size, p + axis * size, color);
        }
        self
    }

    pub(crate) fn axes(&mut self, origin: [f32; 3], rotation: [f32; 4], size: f32) -> &mut Self {
        let o = Vec3::from(origin);
        for (axis, color) in [
            ([size, 0.0, 0.0], [1.0, 0.0, 0.0, 1.0]),
            ([0.0, size, 0.0], [0.0, 1.0, 0.0, 1.0]),
            ([0.0, 0.0, size], [0.0, 0.0, 1.0, 1.0]),
        ] {
            self.push(o, o + Vec3::from(quat_rotate(rotation, axis)), color);
        }
        self
    }

    pub(crate) fn aabb(&mut self, min: [f32; 3], max: [f32; 3], color: [f32; 4]) -> &mut Self {
        let (lo, hi) = (Vec3::from(min), Vec3::from(max));
        let corner = |i: usize| {
            Vec3::new(
                if i & 1 == 0 { lo.x } else { hi.x },
                if i & 2 == 0 { lo.y } else { hi.y },
                if i & 4 == 0 { lo.z } else { hi.z },
            )
        };
        for i in 0..8usize {
            for bit in [1usize, 2, 4] {
                if i & bit == 0 {
                    self.push(corner(i), corner(i | bit), color);
                }
            }
        }
        self
    }

    pub(crate) fn sphere(&mut self, center: [f32; 3], radius: f32, color: [f32; 4]) -> &mut Self {
        let c = Vec3::from(center);
        self.arc_chords(
            c,
            Vec3::X,
            Vec3::Y,
            radius,
            CIRCLE_SEGMENTS,
            0.0,
            TAU,
            color,
        );
        self.arc_chords(
            c,
            Vec3::Y,
            Vec3::Z,
            radius,
            CIRCLE_SEGMENTS,
            0.0,
            TAU,
            color,
        );
        self.arc_chords(
            c,
            Vec3::Z,
            Vec3::X,
            radius,
            CIRCLE_SEGMENTS,
            0.0,
            TAU,
            color,
        );
        self
    }

    pub(crate) fn capsule(
        &mut self,
        a: [f32; 3],
        b: [f32; 3],
        radius: f32,
        color: [f32; 4],
    ) -> &mut Self {
        let (a, b) = (Vec3::from(a), Vec3::from(b));
        let Some(axis) = (b - a).try_normalize() else {
            return self.sphere(a.to_array(), radius, color);
        };
        let helper = if axis.x.abs() < 0.9 { Vec3::X } else { Vec3::Y };
        let u = axis.cross(helper).normalize();
        let v = axis.cross(u);
        for end in [a, b] {
            self.arc_chords(end, u, v, radius, CIRCLE_SEGMENTS, 0.0, TAU, color);
        }
        for side in [u, v, -u, -v] {
            self.push(a + side * radius, b + side * radius, color);
        }
        for (end, cap) in [(a, -axis), (b, axis)] {
            self.arc_chords(end, u, cap, radius, ARC_SEGMENTS, 0.0, PI, color);
            self.arc_chords(end, v, cap, radius, ARC_SEGMENTS, 0.0, PI, color);
        }
        self
    }

    #[allow(clippy::too_many_arguments)]
    fn arc_chords(
        &mut self,
        center: Vec3,
        e1: Vec3,
        e2: Vec3,
        radius: f32,
        segments: usize,
        start: f32,
        sweep: f32,
        color: [f32; 4],
    ) {
        let point = |i: usize| arc_point(center, e1, e2, radius, arc_t(start, sweep, i, segments));
        for i in 0..segments {
            self.push(point(i), point(i + 1), color);
        }
    }

    pub(crate) fn circle(
        &mut self,
        center: [f32; 3],
        normal: [f32; 3],
        radius: f32,
        color: [f32; 4],
    ) -> &mut Self {
        if !valid(&[center, normal], &[radius], color) || radius <= 0.0 {
            return self;
        }
        let normal = Vec3::from(normal);
        let Some(n) = normal.try_normalize() else {
            return self;
        };
        let helper = if n.x.abs() < 0.9 { Vec3::X } else { Vec3::Y };
        let Some((e1, e2)) = plane_basis(normal, helper) else {
            return self;
        };
        let segments = segments_for(radius, TAU);
        self.arc_chords(center.into(), e1, e2, radius, segments, 0.0, TAU, color);
        self
    }

    pub(crate) fn arc(
        &mut self,
        center: [f32; 3],
        normal: [f32; 3],
        from_dir: [f32; 3],
        radius: f32,
        sweep_deg: f32,
        color: [f32; 4],
    ) -> &mut Self {
        if !valid(&[center, normal, from_dir], &[radius, sweep_deg], color)
            || radius <= 0.0
            || sweep_deg == 0.0
            || sweep_deg.abs() > 360.0
        {
            return self;
        }
        let Some((e1, e2)) = plane_basis(normal.into(), from_dir.into()) else {
            return self;
        };
        let sweep = sweep_deg.to_radians();
        let segments = segments_for(radius, sweep);
        self.arc_chords(center.into(), e1, e2, radius, segments, 0.0, sweep, color);
        self
    }

    pub(crate) fn wedge(
        &mut self,
        apex: [f32; 3],
        normal: [f32; 3],
        forward: [f32; 3],
        half_angle_deg: f32,
        range: f32,
        color: [f32; 4],
    ) -> &mut Self {
        self.ring_sector(apex, normal, forward, half_angle_deg, 0.0, range, color)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ring_sector(
        &mut self,
        apex: [f32; 3],
        normal: [f32; 3],
        forward: [f32; 3],
        half_angle_deg: f32,
        r_inner: f32,
        r_outer: f32,
        color: [f32; 4],
    ) -> &mut Self {
        if !valid(
            &[apex, normal, forward],
            &[half_angle_deg, r_inner, r_outer],
            color,
        ) || half_angle_deg <= 0.0
            || half_angle_deg > 180.0
            || r_inner < 0.0
            || r_outer <= r_inner
        {
            return self;
        }
        let Some((e1, e2)) = plane_basis(normal.into(), forward.into()) else {
            return self;
        };
        self.sector(
            apex.into(),
            e1,
            e2,
            half_angle_deg.to_radians(),
            r_inner,
            r_outer,
            color,
        );
        self
    }

    pub(crate) fn cone(
        &mut self,
        apex: [f32; 3],
        axis: [f32; 3],
        half_angle_deg: f32,
        length: f32,
        color: [f32; 4],
    ) -> &mut Self {
        if !valid(&[apex, axis], &[half_angle_deg, length], color)
            || half_angle_deg <= 0.0
            || half_angle_deg >= 90.0
            || length <= 0.0
        {
            return self;
        }
        let Some(a) = Vec3::from(axis).try_normalize() else {
            return self;
        };
        let helper = if a.x.abs() < 0.9 { Vec3::X } else { Vec3::Y };
        let Some((e1, e2)) = plane_basis(a, helper) else {
            return self;
        };
        let (s, c) = sin_cos(half_angle_deg.to_radians());
        let radius = length * s / c;
        let apex = Vec3::from(apex);
        let base = apex + a * length;
        let segments = segments_for(radius, TAU);
        self.arc_chords(base, e1, e2, radius, segments, 0.0, TAU, color);
        for quarter in 0..4u8 {
            let t = f32::from(quarter) * (PI / 2.0);
            self.push(apex, arc_point(base, e1, e2, radius, t), color);
        }
        self
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn frustum_wedge(
        &mut self,
        apex: [f32; 3],
        forward: [f32; 3],
        up: [f32; 3],
        half_h_deg: f32,
        half_v_deg: f32,
        range: f32,
        color: [f32; 4],
    ) -> &mut Self {
        if !valid(
            &[apex, forward, up],
            &[half_h_deg, half_v_deg, range],
            color,
        ) || half_h_deg <= 0.0
            || half_h_deg > 90.0
            || half_v_deg <= 0.0
            || half_v_deg > 90.0
            || range <= 0.0
        {
            return self;
        }
        let (forward, up) = (Vec3::from(forward), Vec3::from(up));
        let (Some((h1, h2)), Some((v1, v2))) = (
            plane_basis(up, forward),
            plane_basis(forward.cross(up), forward),
        ) else {
            return self;
        };
        let apex = Vec3::from(apex);
        self.sector(apex, h1, h2, half_h_deg.to_radians(), 0.0, range, color);
        self.sector(apex, v1, v2, half_v_deg.to_radians(), 0.0, range, color);
        self
    }

    #[allow(clippy::too_many_arguments)]
    fn sector(
        &mut self,
        apex: Vec3,
        e1: Vec3,
        e2: Vec3,
        half: f32,
        r_inner: f32,
        r_outer: f32,
        color: [f32; 4],
    ) {
        let sweep = 2.0 * half;
        let n_outer = segments_for(r_outer, sweep);
        let n_inner = segments_for(r_inner, sweep);
        let at = |radius: f32, t: f32| arc_point(apex, e1, e2, radius, t);
        let outer_lo = arc_t(-half, sweep, 0, n_outer);
        let outer_hi = arc_t(-half, sweep, n_outer, n_outer);
        let inner_hi = arc_t(half, -sweep, 0, n_inner);
        let inner_lo = arc_t(half, -sweep, n_inner, n_inner);
        self.push(at(r_inner, inner_lo), at(r_outer, outer_lo), color);
        self.arc_chords(apex, e1, e2, r_outer, n_outer, -half, sweep, color);
        self.push(at(r_outer, outer_hi), at(r_inner, inner_hi), color);
        if r_inner > 0.0 {
            self.arc_chords(apex, e1, e2, r_inner, n_inner, half, -sweep, color);
        }
    }
}
