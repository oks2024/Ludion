//! The screen-space UI polygon vertex stream: the packed vertex, its attribute table, and the
//! tessellation of a filled polygon with a one-pixel feathered fringe that `ui_polygon.wgsl` draws
//! (`Plan/ui-hud.md` decision 72).

use super::{glow_curve_code, ui_clip_raw, ui_cos_sin};
use crate::scene::{UiClip, UiPathJoin, UiPathStroke, UiRotation, UiShapeGlow, UiShapeSoft};
use bytemuck::{Pod, Zeroable};
use std::f32::consts::PI;

/// One screen-space UI polygon vertex: a pixel-space position, a premultiplied linear RGBA colour with
/// the edge coverage folded in, the packed clip, and the soft rows. `soft.w` is the mode: 0 plain, 1 a
/// glow `[distance, width, curve, 1]` the fragment fades, 2 a radial gradient `[local x, local y,
/// radius, 2]` whose `outer` stop (premultiplied, coverage folded in) it mixes towards. Matches
/// `ui_polygon.wgsl`'s `VsIn`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct UiPolygonVertexRaw {
    pub(super) position: [f32; 2],
    pub(super) color: [f32; 4],
    clip_a: [f32; 4],
    clip_b: [f32; 4],
    clip_r: [f32; 4],
    clip_t: [f32; 4],
    soft: [f32; 4],
    outer: [f32; 4],
}

/// UI-polygon per-vertex attributes (`UiPolygonVertexRaw`: position, colour, clip a, b, r, t, soft,
/// outer), locations 0-7.
pub(super) const UI_POLYGON_VERTEX_ATTRS: [wgpu::VertexAttribute; 8] = wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4, 7 => Float32x4];

fn unit_normal(from: [f32; 2], to: [f32; 2], sign: f32) -> [f32; 2] {
    let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-12 {
        return [0.0, 0.0];
    }
    [sign * dy / len, -sign * dx / len]
}

/// Maps a path-local point to screen pixels: translated by `origin_px`, then turned about the pivot.
fn placer(origin_px: [f32; 2], rotation: &UiRotation) -> impl Fn([f32; 2]) -> [f32; 2] {
    let turn = (rotation.radians != 0.0).then(|| ui_cos_sin(rotation.radians));
    let pivot = rotation.pivot_px;
    move |p| {
        let (x, y) = (origin_px[0] + p[0], origin_px[1] + p[1]);
        match turn {
            None => [x, y],
            Some((cos, sin)) => {
                let (dx, dy) = (x - pivot[0], y - pivot[1]);
                [
                    pivot[0] + cos * dx - sin * dy,
                    pivot[1] + sin * dx + cos * dy,
                ]
            }
        }
    }
}

type Pt = [f32; 2];

/// The fill's inset outline: per vertex the outward miter (capped at 2x), the inner rail point and the
/// coverage there. The rail sits `0.5 + feather` inside the outline, so the linear ramp out to the
/// outer rail (half a pixel beyond, coverage 0) is `(0.5 - d) / (1 + feather)` exactly.
struct FillRails {
    /// `+1` when the outline winds positively in the plane's maths sense, else `-1`.
    sign: f32,
    normals: Vec<Pt>,
    miters: Vec<Pt>,
    inner: Vec<Pt>,
    inner_coverage: Vec<f32>,
}

fn fill_rails(points: &[Pt], feather: f32) -> FillRails {
    let n = points.len();
    let area2: f32 = (0..n)
        .map(|i| {
            let (a, b) = (points[i], points[(i + 1) % n]);
            a[0] * b[1] - b[0] * a[1]
        })
        .sum();
    let sign = if area2 >= 0.0 { 1.0 } else { -1.0 };
    let normals: Vec<Pt> = (0..n)
        .map(|i| unit_normal(points[i], points[(i + 1) % n], sign))
        .collect();
    let depth = 0.5 + feather;
    let mut rails = FillRails {
        sign,
        normals,
        miters: Vec::with_capacity(n),
        inner: Vec::with_capacity(n),
        inner_coverage: Vec::with_capacity(n),
    };
    for (i, p) in points.iter().enumerate() {
        let (prev, next) = (rails.normals[(i + n - 1) % n], rails.normals[i]);
        let half = [(prev[0] + next[0]) * 0.5, (prev[1] + next[1]) * 0.5];
        let k = 1.0 / (half[0] * half[0] + half[1] * half[1]).max(0.25);
        let m = [half[0] * k, half[1] * k];
        let mut d = depth;
        let mut coverage = 1.0;
        if feather > 0.0 {
            // A thin or narrow part folds the rail past the opposite wall: stop at its midline.
            let reach = fold_reach(points, i, m) * 0.5;
            if reach < d {
                d = reach;
                coverage = (0.5 + d) / (1.0 + feather);
            }
        }
        rails.miters.push(m);
        rails.inner.push([p[0] - d * m[0], p[1] - d * m[1]]);
        rails.inner_coverage.push(coverage);
    }
    rails
}

/// How far along `-m` from vertex `i` the ray meets an edge not touching it, in units of `m`.
fn fold_reach(points: &[Pt], i: usize, m: Pt) -> f32 {
    let n = points.len();
    let (p, r) = (points[i], [-m[0], -m[1]]);
    let mut reach = f32::INFINITY;
    for j in (0..n).filter(|&j| j != i && j != (i + n - 1) % n) {
        let (a, b) = (points[j], points[(j + 1) % n]);
        let e = [b[0] - a[0], b[1] - a[1]];
        let denom = cross2(r, e);
        if denom.abs() < 1e-12 {
            continue;
        }
        let ap = [a[0] - p[0], a[1] - p[1]];
        let (s, u) = (cross2(ap, e) / denom, cross2(ap, r) / denom);
        if s > 1e-6 && (0.0..=1.0).contains(&u) {
            reach = reach.min(s);
        }
    }
    reach
}

/// Appends one polygon's vertices to `verts`: the interior `triangles` over the outline inset by half a
/// pixel (more with `soft.feather_px`), and a quad per edge between that inset outline (coverage 1, or
/// the feather's ramp value) and the outline pushed out by half a pixel (coverage 0), so the
/// 0.5-coverage contour is the authored outline. A `soft.gradient` replaces `fill` with a radial ramp
/// from the path-local origin. `points` are pixels relative to `origin_px`; the miter at each vertex is
/// capped at 2x. A `rotation` with `radians != 0` turns every vertex about its pivot here, on the CPU.
#[allow(clippy::too_many_arguments)]
pub(super) fn push_ui_polygon_verts(
    verts: &mut Vec<UiPolygonVertexRaw>,
    origin_px: [f32; 2],
    points: &[[f32; 2]],
    triangles: &[[u16; 3]],
    fill: [f32; 4],
    soft: &UiShapeSoft,
    clip: &UiClip,
    rotation: &UiRotation,
) {
    let n = points.len();
    if n < 3 || triangles.is_empty() {
        return;
    }
    let [clip_a, clip_b, clip_r, clip_t] = ui_clip_raw(clip);
    let place = placer(origin_px, rotation);
    let premultiply = |c: [f32; 4], coverage: f32| {
        [
            c[0] * c[3] * coverage,
            c[1] * c[3] * coverage,
            c[2] * c[3] * coverage,
            c[3] * coverage,
        ]
    };
    let vert = |p: [f32; 2], coverage: f32| match soft.gradient {
        None => UiPolygonVertexRaw {
            position: place(p),
            color: premultiply(fill, coverage),
            clip_a,
            clip_b,
            clip_r,
            clip_t,
            soft: [0.0; 4],
            outer: [0.0; 4],
        },
        Some(g) => UiPolygonVertexRaw {
            position: place(p),
            color: premultiply(g.inner, coverage),
            clip_a,
            clip_b,
            clip_r,
            clip_t,
            soft: [p[0], p[1], g.radius_px, 2.0],
            outer: premultiply(g.outer, coverage),
        },
    };

    let rails = fill_rails(points, soft.feather_px);
    let (mut inner, mut outer) = (Vec::with_capacity(n), Vec::with_capacity(n));
    for (i, p) in points.iter().enumerate() {
        let m = rails.miters[i];
        inner.push(vert(rails.inner[i], rails.inner_coverage[i]));
        outer.push(vert([p[0] + 0.5 * m[0], p[1] + 0.5 * m[1]], 0.0));
    }

    for t in triangles {
        verts.extend(t.iter().map(|&i| inner[usize::from(i)]));
    }
    for i in 0..n {
        let j = (i + 1) % n;
        verts.extend_from_slice(&[inner[i], outer[i], outer[j], inner[i], outer[j], inner[j]]);
    }
}

/// Appends the halo of a filled polygon: a band outside every edge, fading to nothing `glow.width_px`
/// beyond the drawn edge, and the interior again at full strength. `stroke_half_px` is half a solid
/// stroke's width (0 without one, or when it is dashed), so the halo starts at the stroke's outer edge.
/// Drawn before the fill: the fill composes over it, so the pair equals the shape plus the glow under it.
///
/// Each vertex carries the signed distance to its edge's line less `stroke_half_px`, which the fragment
/// clamps: linear across a band, so the fade is exact where it is not clamped. A convex corner fans an
/// arc about the vertex; a reflex corner ends both bands at the outer miter point ([`glow_slide_scale`]).
#[allow(clippy::too_many_arguments)]
pub(super) fn push_ui_fill_glow(
    verts: &mut Vec<UiPolygonVertexRaw>,
    origin_px: [f32; 2],
    points: &[[f32; 2]],
    triangles: &[[u16; 3]],
    soft: &UiShapeSoft,
    glow: &UiShapeGlow,
    stroke_half_px: f32,
    clip: &UiClip,
    rotation: &UiRotation,
) {
    let n = points.len();
    if n < 3 || triangles.is_empty() {
        return;
    }
    let [clip_a, clip_b, clip_r, clip_t] = ui_clip_raw(clip);
    let place = placer(origin_px, rotation);
    let (e, width) = (stroke_half_px, glow.width_px);
    let reach = e + width;
    let c = glow.color;
    let color = [c[0] * c[3], c[1] * c[3], c[2] * c[3], c[3]];
    let curve = glow_curve_code(glow.curve);
    let vert = |p: Pt, dd: f32| UiPolygonVertexRaw {
        position: place(p),
        color,
        clip_a,
        clip_b,
        clip_r,
        clip_t,
        soft: [dd, width, curve, 1.0],
        outer: [0.0; 4],
    };

    let rails = fill_rails(points, soft.feather_px);
    let normals = &rails.normals;
    for t in triangles {
        verts.extend(t.iter().map(|&i| vert(rails.inner[usize::from(i)], 0.0)));
    }
    let lens: Vec<f32> = (0..n)
        .map(|i| {
            let (a, b) = (points[i], points[(i + 1) % n]);
            ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt()
        })
        .collect();
    // The corner at vertex `i`: convex when the outline turns towards the inside.
    let convex = |i: usize| {
        let (n0, n1) = (normals[(i + n - 1) % n], normals[i]);
        cross2(n0, n1) * rails.sign > 1e-6
    };
    // Where the band of the edge with normal `nn` ends at vertex `i`: the arc's end point at a convex
    // corner, the outer miter point (uncapped, unlike the fill's) at a reflex one.
    let band_end = |i: usize, nn: Pt| {
        let p = points[i];
        if convex(i) {
            mad(p, nn, reach)
        } else {
            let prev = (i + n - 1) % n;
            let (n0, n1) = (normals[prev], normals[i]);
            let h = [(n0[0] + n1[0]) * 0.5, (n0[1] + n1[1]) * 0.5];
            let m = reach / dot2(h, h).max(1e-12);
            let v = [h[0] * m, h[1] * m];
            let dir = [-n0[1], n0[0]];
            mad(p, v, glow_slide_scale(v, dir, lens[prev].min(lens[i])))
        }
    };
    for i in 0..n {
        let j = (i + 1) % n;
        let nn = normals[i];
        let dd = |v: Pt| dot2(nn, [v[0] - points[i][0], v[1] - points[i][1]]) - e;
        let (a_i, a_j) = (band_end(i, nn), band_end(j, nn));
        let quad = [rails.inner[i], rails.inner[j], a_j, a_i];
        for k in [0, 1, 2, 0, 2, 3] {
            verts.push(vert(quad[k], dd(quad[k])));
        }
    }
    for i in 0..n {
        if !convex(i) {
            continue;
        }
        let p = points[i];
        let (n0, n1) = (normals[(i + n - 1) % n], normals[i]);
        let theta = ludion_core::math::atan2(cross2(n0, n1), dot2(n0, n1));
        let nseg = arc_segments(theta, reach);
        let dir = |k: usize| match k {
            0 => n0,
            k if k == nseg => n1,
            k => rotate(n0, theta * k as f32 / nseg as f32),
        };
        for k in 0..nseg {
            verts.push(vert(p, -e));
            verts.push(vert(mad(p, dir(k), reach), width));
            verts.push(vert(mad(p, dir(k + 1), reach), width));
        }
        for nn in [n0, n1] {
            let dd = |v: Pt| dot2(nn, [v[0] - p[0], v[1] - p[1]]) - e;
            let tip = mad(p, nn, reach);
            for v in [rails.inner[i], p, tip] {
                verts.push(vert(v, dd(v)));
            }
        }
    }
}

/// The factor that keeps a glow's inner miter point `v` from folding: its slide along an arm (unit
/// `dir`, either arm) may pass at most half the shorter arm, so two joins on one segment never cross.
fn glow_slide_scale(v: Pt, dir: Pt, shorter_arm: f32) -> f32 {
    let slide = dot2(v, dir).abs();
    let limit = 0.5 * shorter_arm;
    if slide > limit { limit / slide } else { 1.0 }
}

/// A miter longer than this many half-widths from the vertex falls back to a bevel (SVG's default 4).
const MITER_LIMIT: f32 = 4.0;

fn dot2(a: Pt, b: Pt) -> f32 {
    a[0] * b[0] + a[1] * b[1]
}

fn cross2(a: Pt, b: Pt) -> f32 {
    a[0] * b[1] - a[1] * b[0]
}

fn mad(p: Pt, v: Pt, k: f32) -> Pt {
    [p[0] + v[0] * k, p[1] + v[1] * k]
}

fn rotate(v: Pt, radians: f32) -> Pt {
    let (sin, cos) = ludion_core::math::sin_cos(radians);
    [cos * v[0] - sin * v[1], sin * v[0] + cos * v[1]]
}

/// The arc segment count of a round join or cap sweeping `theta` radians at outer radius `outer`: the
/// chord's sagitta stays under a quarter pixel.
fn arc_segments(theta: f32, outer: f32) -> usize {
    let step = 2.0 * ludion_core::math::acos((1.0 - 0.25 / outer).clamp(-1.0, 1.0));
    ((theta.abs() / step.max(1e-3)).ceil() as usize).clamp(1, 32)
}

/// Drops a vertex a dash run keeps within `reach` of its start or end when the path barely turns there
/// (a flattened curve's facet): a join next to a segment that short clamps its inner edge into a notch.
/// A real corner stays.
fn trim_short_ends(mut run: Vec<Pt>, reach: f32) -> Vec<Pt> {
    let gentle = |a: Pt, b: Pt, c: Pt| {
        let (u, v) = ([b[0] - a[0], b[1] - a[1]], [c[0] - b[0], c[1] - b[1]]);
        let (lu, lv) = (dot2(u, u).sqrt(), dot2(v, v).sqrt());
        lu > 0.0 && lv > 0.0 && dot2(u, v) > 0.9 * lu * lv
    };
    let len = |a: Pt, b: Pt| dot2([b[0] - a[0], b[1] - a[1]], [b[0] - a[0], b[1] - a[1]]).sqrt();
    while run.len() >= 3 && len(run[0], run[1]) < reach && gentle(run[0], run[1], run[2]) {
        run.remove(1);
    }
    while run.len() >= 3 {
        let n = run.len();
        if len(run[n - 2], run[n - 1]) < reach && gentle(run[n - 3], run[n - 2], run[n - 1]) {
            run.remove(n - 2);
        } else {
            break;
        }
    }
    run
}

/// The path with consecutive duplicates (and a closing repeat of the first point) dropped.
fn dedup_path(points: &[[f32; 2]], closed: bool) -> Vec<Pt> {
    let mut pts: Vec<Pt> = Vec::with_capacity(points.len());
    for &p in points {
        if pts.last() != Some(&p) {
            pts.push(p);
        }
    }
    if closed && pts.len() > 1 && pts.first() == pts.last() {
        pts.pop();
    }
    pts
}

/// The rails of a stroke mesh and the value each carries: a stroke's coverage, or a glow's distance.
struct StrokeLayout {
    /// Distances from the path of the inner and the outer rail.
    dists: [f32; 2],
    /// The value on a row's four rails, outermost first.
    row: [f32; 4],
    /// The value at the centre of a round join or cap.
    centre: f32,
    /// A butt end: the core row sits `end_in` inside the end point, the flat row `end_out` beyond it,
    /// carrying `end_row`. Both are kept within half the end segment when `end_clamped`.
    end_in: f32,
    end_out: f32,
    end_row: [f32; 4],
    end_clamped: bool,
    /// Whether the layout is a glow's: the inner join is cut by [`glow_slide_scale`] rather than by the
    /// segment length, and a cut rail point takes the value of its real distance (a glow's distance
    /// varies along the rail; a stroke's coverage keeps its row value).
    exact_clamp: bool,
}

/// Appends one path's stroke to `verts`: per segment a strip of four rails (a 1 px fringe on each side
/// of the core, so the 0.5-coverage contour is the stroke edge), with joins and caps between them.
/// Miter joins keep the shared point up to a miter limit of 4 half-widths, then bevel; round joins and
/// caps fan an arc. A stroke under 1 px draws at 1 px with its alpha scaled by the width. `points` are
/// pixels relative to `origin_px`; `rotation` turns every vertex here, as the fill does. A
/// `soft.feather_px` widens each fringe to `1 + feather` px, inward.
#[allow(clippy::too_many_arguments)]
pub(super) fn push_ui_stroke_verts(
    verts: &mut Vec<UiPolygonVertexRaw>,
    origin_px: [f32; 2],
    points: &[[f32; 2]],
    closed: bool,
    stroke: &UiPathStroke,
    soft: &UiShapeSoft,
    clip: &UiClip,
    rotation: &UiRotation,
) {
    if let Some([on, off]) = stroke.dash {
        let solid = UiPathStroke {
            dash: None,
            ..*stroke
        };
        let reach = stroke.width_px.max(1.0) * 0.5 + 1.0;
        for run in crate::ui_dash::ui_dash_runs(points, closed, on, off) {
            let run = trim_short_ends(run, reach);
            push_ui_stroke_verts(verts, origin_px, &run, false, &solid, soft, clip, rotation);
        }
        return;
    }
    let pts = dedup_path(points, closed);
    let n = pts.len();
    if n < 2 || stroke.width_px.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return;
    }
    let half = stroke.width_px.max(1.0) * 0.5;
    let feather = soft.feather_px;
    let inner = (half - 0.5 - feather).max(0.0);
    let (core, centre) = if feather > 0.0 {
        (
            ((half + 0.5 - inner) / (1.0 + feather)).min(1.0),
            ((half + 0.5) / (1.0 + feather)).min(1.0),
        )
    } else {
        (1.0, 1.0)
    };
    let layout = StrokeLayout {
        dists: [inner, half + 0.5],
        row: [0.0, core, core, 0.0],
        centre,
        end_in: 0.5 + feather,
        end_out: 0.5,
        end_row: [0.0; 4],
        end_clamped: true,
        exact_clamp: false,
    };
    let alpha = stroke.color[3] * stroke.width_px.min(1.0);
    let [clip_a, clip_b, clip_r, clip_t] = ui_clip_raw(clip);
    let place = placer(origin_px, rotation);
    let vert = |p: Pt, coverage: f32| {
        let c = stroke.color;
        UiPolygonVertexRaw {
            position: place(p),
            color: [
                c[0] * alpha * coverage,
                c[1] * alpha * coverage,
                c[2] * alpha * coverage,
                alpha * coverage,
            ],
            clip_a,
            clip_b,
            clip_r,
            clip_t,
            soft: [0.0; 4],
            outer: [0.0; 4],
        }
    };
    mesh_stroke(
        verts,
        &pts,
        closed && n >= 3,
        stroke.join,
        stroke.round_cap,
        &layout,
        &vert,
    );
}

/// Appends the halo of a stroke-only path: the mesh of its solid stroke (a dash is ignored, so the halo
/// runs unbroken) with rails at the stroke's edge and `glow.width_px` beyond it, valued by the distance
/// from the edge, which the fragment fades. Drawn before the stroke.
#[allow(clippy::too_many_arguments)]
pub(super) fn push_ui_stroke_glow(
    verts: &mut Vec<UiPolygonVertexRaw>,
    origin_px: [f32; 2],
    points: &[[f32; 2]],
    closed: bool,
    stroke: &UiPathStroke,
    glow: &UiShapeGlow,
    clip: &UiClip,
    rotation: &UiRotation,
) {
    let pts = dedup_path(points, closed);
    let n = pts.len();
    if n < 2 || stroke.width_px.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return;
    }
    // A stroke under 1 px draws at 1 px, so its glow starts there too.
    let (half, width) = (stroke.width_px.max(1.0) * 0.5, glow.width_px);
    let layout = StrokeLayout {
        dists: [half, half + width],
        row: [width, 0.0, 0.0, width],
        centre: 0.0,
        end_in: 0.0,
        end_out: width,
        end_row: [width; 4],
        end_clamped: false,
        exact_clamp: true,
    };
    let [clip_a, clip_b, clip_r, clip_t] = ui_clip_raw(clip);
    let place = placer(origin_px, rotation);
    let c = glow.color;
    let color = [c[0] * c[3], c[1] * c[3], c[2] * c[3], c[3]];
    let curve = glow_curve_code(glow.curve);
    let vert = |p: Pt, dd: f32| UiPolygonVertexRaw {
        position: place(p),
        color,
        clip_a,
        clip_b,
        clip_r,
        clip_t,
        soft: [dd, width, curve, 1.0],
        outer: [0.0; 4],
    };
    mesh_stroke(
        verts,
        &pts,
        closed && n >= 3,
        stroke.join,
        stroke.round_cap,
        &layout,
        &vert,
    );
}

/// Meshes a deduplicated path of at least two points as strips between `layout`'s rails, with joins and
/// caps; `vert(point, value)` makes each vertex.
fn mesh_stroke(
    verts: &mut Vec<UiPolygonVertexRaw>,
    pts: &[Pt],
    closed: bool,
    join: UiPathJoin,
    round_cap: bool,
    layout: &StrokeLayout,
    vert: &dyn Fn(Pt, f32) -> UiPolygonVertexRaw,
) {
    let n = pts.len();
    let segments = if closed { n } else { n - 1 };
    let dists = layout.dists;
    let (rim, core) = (layout.row[0], layout.row[1]);

    let tri = |verts: &mut Vec<UiPolygonVertexRaw>, t: [(Pt, f32); 3]| {
        verts.extend(t.iter().map(|&(p, c)| vert(p, c)));
    };
    let band = |verts: &mut Vec<UiPolygonVertexRaw>, a: [(Pt, f32); 2], b: [(Pt, f32); 2]| {
        tri(verts, [a[0], a[1], b[1]]);
        tri(verts, [a[0], b[1], b[0]]);
    };
    // The fan from `u0` to `u1` about `p` sweeping `theta` in `nseg` steps: a core triangle each and a
    // fringe quad on the outside.
    let fan =
        |verts: &mut Vec<UiPolygonVertexRaw>, p: Pt, u0: Pt, u1: Pt, theta: f32, nseg: usize| {
            let dir = |k: usize| match k {
                0 => u0,
                k if k == nseg => u1,
                k => rotate(u0, theta * k as f32 / nseg as f32),
            };
            for k in 0..nseg {
                let (d0, d1) = (dir(k), dir(k + 1));
                let (a0, a1) = (mad(p, d0, dists[0]), mad(p, d1, dists[0]));
                let (b0, b1) = (mad(p, d0, dists[1]), mad(p, d1, dists[1]));
                tri(verts, [(p, layout.centre), (a0, core), (a1, core)]);
                band(verts, [(a0, core), (b0, rim)], [(a1, core), (b1, rim)]);
            }
        };

    let dirs: Vec<Pt> = (0..segments)
        .map(|k| {
            let (from, to) = (pts[k], pts[(k + 1) % n]);
            let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
            let len = (dx * dx + dy * dy).sqrt().max(1e-12);
            [dx / len, dy / len]
        })
        .collect();
    let lens: Vec<f32> = (0..segments)
        .map(|k| {
            let (from, to) = (pts[k], pts[(k + 1) % n]);
            ((to[0] - from[0]).powi(2) + (to[1] - from[1]).powi(2)).sqrt()
        })
        .collect();
    let normals: Vec<Pt> = dirs.iter().map(|d| [d[1], -d[0]]).collect();
    let sides = [1.0f32, -1.0];

    // Per vertex, per side, per distance: where the incoming and the outgoing segment's rail ends.
    let mut incoming = vec![[[[0.0f32; 2]; 2]; 2]; n];
    let mut outgoing = incoming.clone();
    // The value on each rail point, per side and distance, where a join may move it off its row value.
    let rail_value = |k: usize| if k == 0 { layout.row[1] } else { layout.row[0] };
    let base = [[rail_value(0), rail_value(1)]; 2];
    let mut values = vec![base; n];
    for i in 0..n {
        let p = pts[i];
        let prev = if i > 0 {
            Some(i - 1)
        } else if closed {
            Some(segments - 1)
        } else {
            None
        };
        let next = (i < segments).then_some(i);
        match (prev, next) {
            (Some(pv), Some(nx)) => {
                let (n0, n1, d0, d1) = (normals[pv], normals[nx], dirs[pv], dirs[nx]);
                let dot = dot2(n0, n1);
                let reversal = 1.0 + dot < 1e-4;
                let miter = if reversal {
                    [0.0, 0.0]
                } else {
                    let k = 1.0 / (1.0 + dot);
                    [(n0[0] + n1[0]) * k, (n0[1] + n1[1]) * k]
                };
                let miter_len = if reversal {
                    f32::INFINITY
                } else {
                    dot2(miter, miter).sqrt()
                };
                let limit = lens[pv].min(lens[nx]);
                let mut sharp_sides = [false; 2];
                for (si, &s) in sides.iter().enumerate() {
                    let outer = if reversal {
                        si == 0
                    } else {
                        s * dot2(d1, n0) < -1e-6
                    };
                    let sharp =
                        outer && (reversal || join != UiPathJoin::Miter || miter_len > MITER_LIMIT);
                    for (k, &dist) in dists.iter().enumerate() {
                        let (a, b) = if sharp || (reversal && !outer) {
                            (mad(p, n0, s * dist), mad(p, n1, s * dist))
                        } else {
                            let mut v = [miter[0] * dist, miter[1] * dist];
                            if !outer && layout.exact_clamp {
                                let scale = glow_slide_scale(v, d0, limit);
                                if scale < 1.0 {
                                    v = [v[0] * scale, v[1] * scale];
                                    let t = (dist * scale - dists[0]) / (dists[1] - dists[0]);
                                    values[i][si][k] =
                                        rail_value(0) + (rail_value(1) - rail_value(0)) * t;
                                }
                            } else if !outer {
                                let len = dot2(v, v).sqrt();
                                if len > limit {
                                    v = [v[0] * limit / len, v[1] * limit / len];
                                }
                            }
                            let q = mad(p, v, s);
                            (q, q)
                        };
                        incoming[i][si][k] = a;
                        outgoing[i][si][k] = b;
                    }
                    if sharp {
                        sharp_sides[si] = true;
                        let (u0, u1) = ([n0[0] * s, n0[1] * s], [n1[0] * s, n1[1] * s]);
                        let theta = if reversal {
                            if cross2(u0, d0) >= 0.0 { PI } else { -PI }
                        } else {
                            ludion_core::math::atan2(cross2(u0, u1), dot2(u0, u1))
                        };
                        let nseg = if join == UiPathJoin::Round {
                            arc_segments(theta, dists[1])
                        } else {
                            1
                        };
                        fan(verts, p, u0, u1, theta, nseg);
                    }
                }
                // A sharp outer side leaves the strips' end edges, which run from its rail to the inner
                // miter point, missing `p`: the two wedges either side of `p` close the gap.
                for si in (0..2).filter(|&si| sharp_sides[si] && !reversal) {
                    let inner = outgoing[i][1 - si][0];
                    for outer in [incoming[i][si][0], outgoing[i][si][0]] {
                        tri(verts, [(p, layout.centre), (outer, core), (inner, core)]);
                    }
                }
            }
            (None, Some(nx)) | (Some(nx), None) => {
                let at_start = prev.is_none();
                let (nm, d) = (normals[nx], dirs[nx]);
                // A butt end is flush: its 1 px fringe straddles the end point, the core starting half
                // a pixel inside it. A round cap is a half-disc about the end point.
                let (inside, beyond) = if round_cap {
                    (0.0, 0.0)
                } else if layout.end_clamped {
                    (
                        layout.end_in.min(lens[nx] * 0.5),
                        layout.end_out.min(lens[nx] * 0.5),
                    )
                } else {
                    (layout.end_in, layout.end_out)
                };
                let (toward, away) = if at_start {
                    (inside, -beyond)
                } else {
                    (-inside, beyond)
                };
                let row = |offset: f32| {
                    let base = mad(p, d, offset);
                    let mut r = [[[0.0f32; 2]; 2]; 2];
                    for (si, &s) in sides.iter().enumerate() {
                        for (k, &dist) in dists.iter().enumerate() {
                            r[si][k] = mad(base, nm, s * dist);
                        }
                    }
                    r
                };
                let rails = row(toward);
                incoming[i] = rails;
                outgoing[i] = rails;
                if round_cap {
                    let u0 = nm;
                    let u1 = [-nm[0], -nm[1]];
                    let theta = if at_start { -PI } else { PI };
                    fan(verts, p, u0, u1, theta, arc_segments(PI, dists[1]));
                } else {
                    let flat = row(away);
                    let pair = |r: &[[[f32; 2]; 2]; 2], c: [f32; 4]| {
                        [
                            (r[0][1], c[0]),
                            (r[0][0], c[1]),
                            (r[1][0], c[2]),
                            (r[1][1], c[3]),
                        ]
                    };
                    let (hi, lo) = (pair(&rails, layout.row), pair(&flat, layout.end_row));
                    if layout.exact_clamp {
                        // A glow's distance is not linear across the corner of the end: the middle band
                        // is exact (distance along the path), each corner a quarter fan about the stroke's
                        // corner, as a box's distance field rounds it.
                        band(verts, [hi[1], hi[2]], [lo[1], lo[2]]);
                        let out_dir = if at_start { [-d[0], -d[1]] } else { d };
                        let reach = dists[1] - dists[0];
                        for (si, &s) in sides.iter().enumerate() {
                            let corner = rails[si][0];
                            let u0 = [nm[0] * s, nm[1] * s];
                            let theta =
                                ludion_core::math::atan2(cross2(u0, out_dir), dot2(u0, out_dir));
                            // Twice the usual steps: a chord holds the rim's value, so its sag dims the halo.
                            let nseg = 2 * arc_segments(theta, reach);
                            for k in 0..nseg {
                                let at = |j: usize| rotate(u0, theta * j as f32 / nseg as f32);
                                tri(
                                    verts,
                                    [
                                        (corner, layout.row[1]),
                                        (mad(corner, at(k), reach), layout.row[0]),
                                        (mad(corner, at(k + 1), reach), layout.row[0]),
                                    ],
                                );
                            }
                        }
                    } else {
                        for j in 0..3 {
                            band(verts, [hi[j], hi[j + 1]], [lo[j], lo[j + 1]]);
                        }
                    }
                }
            }
            (None, None) => {}
        }
    }

    #[allow(clippy::needless_range_loop)]
    for k in 0..segments {
        let j = (k + 1) % n;
        let row = |r: &[[Pt; 2]; 2], v: &[[f32; 2]; 2]| {
            [
                (r[0][1], v[0][1]),
                (r[0][0], v[0][0]),
                (r[1][0], v[1][0]),
                (r[1][1], v[1][1]),
            ]
        };
        let (from, to) = (row(&outgoing[k], &values[k]), row(&incoming[j], &values[j]));
        for q in 0..3 {
            band(verts, [from[q], from[q + 1]], [to[q], to[q + 1]]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SQUARE: [[f32; 2]; 4] = [[-5.0, -5.0], [5.0, -5.0], [5.0, 5.0], [-5.0, 5.0]];
    const TRIANGLES: [[u16; 3]; 2] = [[0, 1, 2], [0, 2, 3]];

    fn square(clip: &UiClip, rotation: &UiRotation) -> Vec<UiPolygonVertexRaw> {
        let mut verts = Vec::new();
        push_ui_polygon_verts(
            &mut verts,
            [0.0, 0.0],
            &SQUARE,
            &TRIANGLES,
            [1.0, 0.5, 0.25, 1.0],
            &UiShapeSoft::NONE,
            clip,
            rotation,
        );
        verts
    }

    #[test]
    fn a_square_has_interior_and_fringe_vertices() {
        let verts = square(&UiClip::NONE, &UiRotation::NONE);
        assert_eq!(verts.len(), 2 * 3 + 4 * 6);
    }

    #[test]
    fn inner_corners_are_inset_and_outer_corners_pushed_out() {
        let verts = square(&UiClip::NONE, &UiRotation::NONE);
        for v in &verts[..6] {
            assert!(
                v.position.iter().all(|c| (c.abs() - 4.5).abs() < 1e-5),
                "{:?}",
                v.position
            );
            assert_eq!(v.color[3], 1.0);
        }
        let outer: Vec<_> = verts[6..].iter().filter(|v| v.color[3] == 0.0).collect();
        assert!(!outer.is_empty());
        for v in outer {
            assert!(
                v.position.iter().all(|c| (c.abs() - 5.5).abs() < 1e-5),
                "{:?}",
                v.position
            );
            assert_eq!(v.color, [0.0; 4]);
        }
    }

    #[test]
    fn the_colour_is_premultiplied() {
        let mut verts = Vec::new();
        push_ui_polygon_verts(
            &mut verts,
            [0.0, 0.0],
            &SQUARE,
            &TRIANGLES,
            [1.0, 0.5, 0.25, 0.5],
            &UiShapeSoft::NONE,
            &UiClip::NONE,
            &UiRotation::NONE,
        );
        assert_eq!(verts[0].color, [0.5, 0.25, 0.125, 0.5]);
    }

    #[test]
    fn the_winding_does_not_change_the_fringe_side() {
        let mut flipped = SQUARE;
        flipped.reverse();
        let mut verts = Vec::new();
        push_ui_polygon_verts(
            &mut verts,
            [0.0, 0.0],
            &flipped,
            &[[0, 1, 2], [0, 2, 3]],
            [1.0; 4],
            &UiShapeSoft::NONE,
            &UiClip::NONE,
            &UiRotation::NONE,
        );
        assert!(
            verts[..6]
                .iter()
                .all(|v| v.position.iter().all(|c| c.abs() < 4.6))
        );
    }

    #[test]
    fn a_quarter_turn_moves_a_vertex_about_the_pivot() {
        let rotation = UiRotation {
            radians: std::f32::consts::FRAC_PI_2,
            pivot_px: [0.0, 0.0],
        };
        let plain = square(&UiClip::NONE, &UiRotation::NONE);
        let turned = square(&UiClip::NONE, &rotation);
        let [x, y] = plain[0].position;
        let [tx, ty] = turned[0].position;
        assert!((tx + y).abs() < 1e-4 && (ty - x).abs() < 1e-4, "{tx} {ty}");
    }

    fn stroke_verts(
        points: &[[f32; 2]],
        closed: bool,
        width_px: f32,
        join: UiPathJoin,
        round_cap: bool,
    ) -> Vec<UiPolygonVertexRaw> {
        let stroke = UiPathStroke {
            width_px,
            color: [1.0; 4],
            join,
            round_cap,
            dash: None,
        };
        verts_of(points, closed, &stroke)
    }

    fn verts_of(
        points: &[[f32; 2]],
        closed: bool,
        stroke: &UiPathStroke,
    ) -> Vec<UiPolygonVertexRaw> {
        let mut verts = Vec::new();
        push_ui_stroke_verts(
            &mut verts,
            [0.0, 0.0],
            points,
            closed,
            stroke,
            &UiShapeSoft::NONE,
            &UiClip::NONE,
            &UiRotation::NONE,
        );
        verts
    }

    #[test]
    fn a_dashed_stroke_packs_the_verts_of_its_runs_stroked_open() {
        let points = [[0.0, 0.0], [20.0, 0.0], [20.0, 20.0]];
        let dashed = UiPathStroke {
            width_px: 4.0,
            color: [1.0; 4],
            join: UiPathJoin::Round,
            round_cap: true,
            dash: Some([12.0, 6.0]),
        };
        let solid = UiPathStroke {
            dash: None,
            ..dashed
        };
        let mut expected = Vec::new();
        for run in crate::ui_dash::ui_dash_runs(&points, false, 12.0, 6.0) {
            expected.extend(verts_of(&run, false, &solid));
        }
        let got = verts_of(&points, false, &dashed);
        assert!(!got.is_empty());
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&got),
            bytemuck::cast_slice::<_, u8>(&expected)
        );
    }

    #[test]
    fn a_dash_run_drops_a_gentle_vertex_near_its_end_and_keeps_a_corner() {
        let facet = trim_short_ends(vec![[0.0, 0.0], [10.0, 0.0], [11.0, 0.1]], 3.0);
        assert_eq!(facet, vec![[0.0, 0.0], [11.0, 0.1]]);
        let corner = vec![[0.0, 0.0], [10.0, 0.0], [10.0, 1.0]];
        assert_eq!(trim_short_ends(corner.clone(), 3.0), corner);
        let far = vec![[0.0, 0.0], [10.0, 0.0], [20.0, 0.1]];
        assert_eq!(trim_short_ends(far.clone(), 3.0), far);
    }

    #[test]
    fn an_undashed_stroke_packs_exactly_the_solid_path() {
        // The vertex count of one butt segment, pinned so a dash-free path can't drift.
        let verts = stroke_verts(
            &[[0.0, 0.0], [20.0, 0.0]],
            false,
            4.0,
            UiPathJoin::Miter,
            false,
        );
        assert_eq!(verts.len(), 54);
    }

    fn near(a: [f32; 2], b: [f32; 2]) -> bool {
        (a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4
    }

    #[test]
    fn a_butt_stroke_has_its_half_coverage_edge_on_the_path_and_its_ends() {
        let verts = stroke_verts(
            &[[0.0, 0.0], [20.0, 0.0]],
            false,
            4.0,
            UiPathJoin::Miter,
            false,
        );
        // Core rails at 1.5 (coverage 1), fringe rails at 2.5 (coverage 0): 0.5 at 2 = half the width.
        for v in &verts {
            let y = v.position[1].abs();
            assert!(
                (v.color[3] == 1.0 && (y - 1.5).abs() < 1e-5)
                    || (v.color[3] == 0.0 && ((y - 2.5).abs() < 1e-5 || (y - 1.5).abs() < 1e-5)),
                "{:?} {}",
                v.position,
                v.color[3]
            );
        }
        // The end fringe straddles the end points: coverage 1 half a pixel inside, 0 half outside.
        let min_x = |covered: bool| {
            verts
                .iter()
                .filter(|v| (v.color[3] == 1.0) == covered)
                .map(|v| v.position[0])
                .fold(f32::INFINITY, f32::min)
        };
        let max_x = |covered: bool| {
            verts
                .iter()
                .filter(|v| (v.color[3] == 1.0) == covered)
                .map(|v| v.position[0])
                .fold(f32::NEG_INFINITY, f32::max)
        };
        assert!((min_x(true) - 0.5).abs() < 1e-5 && (min_x(false) + 0.5).abs() < 1e-5);
        assert!((max_x(true) - 19.5).abs() < 1e-5 && (max_x(false) - 20.5).abs() < 1e-5);
    }

    #[test]
    fn a_right_angle_miter_reaches_the_corner_of_the_offset_box() {
        let verts = stroke_verts(
            &[[-20.0, 0.0], [0.0, 0.0], [0.0, 20.0]],
            false,
            4.0,
            UiPathJoin::Miter,
            false,
        );
        let has = |p: [f32; 2], coverage: f32| {
            verts
                .iter()
                .any(|v| near(v.position, p) && v.color[3] == coverage)
        };
        // h = 2: the 0.5 contour's corner is (h, h) from the vertex, between the rails at 1.5 and 2.5.
        assert!(
            has([1.5, -1.5], 1.0),
            "{:?}",
            verts.iter().map(|v| v.position).collect::<Vec<_>>()
        );
        assert!(has([2.5, -2.5], 0.0));
    }

    #[test]
    fn a_sharp_miter_falls_back_to_the_bevel() {
        // An interior angle of 20 degrees: the miter is 5.8 half-widths long, past the limit of 4.
        let (sin, cos) = ludion_core::math::sin_cos(160f32.to_radians());
        let path = [[0.0, 0.0], [40.0, 0.0], [40.0 + 40.0 * cos, 40.0 * sin]];
        let miter = stroke_verts(&path, false, 4.0, UiPathJoin::Miter, false);
        let bevel = stroke_verts(&path, false, 4.0, UiPathJoin::Bevel, false);
        assert_eq!(miter.len(), bevel.len());
        assert!(
            miter
                .iter()
                .zip(&bevel)
                .all(|(a, b)| near(a.position, b.position))
        );
        // A 90 degree corner stays mitred: no fan triangles beyond the strips and end fringes.
        let right = [[0.0, 0.0], [40.0, 0.0], [40.0, 40.0]];
        assert!(
            stroke_verts(&right, false, 4.0, UiPathJoin::Miter, false).len()
                < stroke_verts(&right, false, 4.0, UiPathJoin::Bevel, false).len()
        );
    }

    #[test]
    fn round_joins_and_caps_follow_the_segment_formula() {
        assert_eq!(arc_segments(0.001, 1.0), 1);
        assert!(arc_segments(PI, 0.6) >= 1);
        assert!(arc_segments(100.0, 1000.0) <= 32);
        let right = [[0.0, 0.0], [60.0, 0.0], [60.0, 60.0]];
        let (round, bevel) = (
            stroke_verts(&right, false, 40.0, UiPathJoin::Round, false),
            stroke_verts(&right, false, 40.0, UiPathJoin::Bevel, false),
        );
        // Nine vertices per fan step (a core triangle and a fringe quad).
        let steps = arc_segments(std::f32::consts::FRAC_PI_2, 20.5);
        assert!(steps > 1);
        assert_eq!(round.len() - bevel.len(), 9 * (steps - 1));
        let capped = stroke_verts(&right[..2], false, 40.0, UiPathJoin::Miter, true);
        let flush = stroke_verts(&right[..2], false, 40.0, UiPathJoin::Miter, false);
        let cap = arc_segments(PI, 20.5);
        // Two caps of nine vertices a step, instead of the two butt-end fringes (18 vertices each).
        assert_eq!(capped.len() + 2 * 18, flush.len() + 2 * 9 * cap);
    }

    #[test]
    fn a_thin_stroke_draws_at_one_pixel_with_scaled_alpha() {
        let path = [[0.0, 0.0], [20.0, 0.0]];
        let thin = stroke_verts(&path, false, 0.5, UiPathJoin::Miter, false);
        let one = stroke_verts(&path, false, 1.0, UiPathJoin::Miter, false);
        assert_eq!(thin.len(), one.len());
        assert!(
            thin.iter()
                .zip(&one)
                .all(|(t, o)| near(t.position, o.position))
        );
        assert!(thin.iter().all(|v| v.color[3] <= 0.5 + 1e-6));
        assert!(thin.iter().any(|v| (v.color[3] - 0.5).abs() < 1e-6));
    }

    #[test]
    fn a_closed_path_has_no_caps_and_a_degenerate_one_draws_nothing() {
        let square = [[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0]];
        let closed = stroke_verts(&square, true, 4.0, UiPathJoin::Miter, true);
        // Four segments of three bands each (18 vertices), nothing else with mitred corners.
        assert_eq!(closed.len(), 4 * 18);
        assert!(
            stroke_verts(
                &[[1.0, 1.0], [1.0, 1.0]],
                false,
                4.0,
                UiPathJoin::Miter,
                false
            )
            .is_empty()
        );
        assert!(stroke_verts(&square, false, 0.0, UiPathJoin::Miter, false).is_empty());
    }

    fn glow(width_px: f32) -> UiShapeGlow {
        UiShapeGlow {
            width_px,
            color: [1.0, 0.5, 0.25, 0.5],
            curve: crate::scene::UiGlowCurve::Smooth,
        }
    }

    fn soft_of(feather_px: f32) -> UiShapeSoft {
        UiShapeSoft {
            feather_px,
            ..UiShapeSoft::NONE
        }
    }

    fn feathered(points: &[[f32; 2]], triangles: &[[u16; 3]], f: f32) -> Vec<UiPolygonVertexRaw> {
        let mut verts = Vec::new();
        push_ui_polygon_verts(
            &mut verts,
            [0.0, 0.0],
            points,
            triangles,
            [1.0; 4],
            &soft_of(f),
            &UiClip::NONE,
            &UiRotation::NONE,
        );
        verts
    }

    #[test]
    fn plain_polygons_and_strokes_leave_the_soft_rows_zero() {
        let fill = square(&UiClip::NONE, &UiRotation::NONE);
        assert!(
            fill.iter()
                .all(|v| v.soft == [0.0; 4] && v.outer == [0.0; 4])
        );
        let stroke = stroke_verts(&SQUARE, true, 4.0, UiPathJoin::Round, true);
        assert!(!stroke.is_empty());
        assert!(
            stroke
                .iter()
                .all(|v| v.soft == [0.0; 4] && v.outer == [0.0; 4])
        );
    }

    #[test]
    fn feather_moves_only_the_inner_rail() {
        let plain = square(&UiClip::NONE, &UiRotation::NONE);
        let soft = feathered(&SQUARE, &TRIANGLES, 2.0);
        assert_eq!(plain.len(), soft.len());
        // The inner rail sits 0.5 + 2 inside the outline; coverage stays 1 there and 0 on the outer rail.
        for v in &soft[..6] {
            assert!(v.position.iter().all(|c| (c.abs() - 2.5).abs() < 1e-5));
            assert_eq!(v.color[3], 1.0);
        }
        for (a, b) in plain.iter().zip(&soft).filter(|(a, _)| a.color[3] == 0.0) {
            assert_eq!(a.position, b.position);
        }
    }

    #[test]
    fn a_thin_feathered_rectangle_folds_no_interior_triangle() {
        let rect = [[-50.0, -2.0], [50.0, -2.0], [50.0, 2.0], [-50.0, 2.0]];
        let verts = feathered(&rect, &TRIANGLES, 6.0);
        let area = |t: &[UiPolygonVertexRaw]| {
            let (a, b, c) = (t[0].position, t[1].position, t[2].position);
            cross2([b[0] - a[0], b[1] - a[1]], [c[0] - a[0], c[1] - a[1]])
        };
        let first = [rect[0], rect[1], rect[2]];
        let original = cross2(
            [first[1][0] - first[0][0], first[1][1] - first[0][1]],
            [first[2][0] - first[0][0], first[2][1] - first[0][1]],
        );
        for t in verts[..6].chunks(3) {
            assert!(
                area(t) * original >= -1e-3,
                "inverted: {t:?}",
                t = t.iter().map(|v| v.position).collect::<Vec<_>>()
            );
        }
        // The rail stops at the middle of the strip, short of a full-coverage core.
        assert!(
            verts[..6]
                .iter()
                .all(|v| v.color[3] < 1.0 && v.color[3] > 0.0)
        );
    }

    #[test]
    fn a_gradient_fill_carries_its_local_point_and_outer_stop() {
        let soft = UiShapeSoft {
            gradient: Some(crate::scene::UiShapeGradient {
                inner: [1.0, 0.0, 0.0, 1.0],
                outer: [0.0, 0.0, 1.0, 0.5],
                radius_px: 9.0,
            }),
            ..UiShapeSoft::NONE
        };
        let mut verts = Vec::new();
        push_ui_polygon_verts(
            &mut verts,
            [100.0, 50.0],
            &SQUARE,
            &TRIANGLES,
            [0.0; 4],
            &soft,
            &UiClip::NONE,
            &UiRotation::NONE,
        );
        let v = verts[0];
        assert_eq!(v.soft, [-4.5, -4.5, 9.0, 2.0]);
        assert_eq!(v.color, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(v.outer, [0.0, 0.0, 0.5, 0.5]);
        assert!(
            verts
                .iter()
                .filter(|v| v.color[3] == 0.0)
                .all(|v| v.outer[3] == 0.0)
        );
    }

    #[test]
    fn a_convex_fill_glow_has_the_stated_vertex_count() {
        let mut verts = Vec::new();
        push_ui_fill_glow(
            &mut verts,
            [0.0, 0.0],
            &SQUARE,
            &TRIANGLES,
            &UiShapeSoft::NONE,
            &glow(6.0),
            0.0,
            &UiClip::NONE,
            &UiRotation::NONE,
        );
        let k = arc_segments(PI / 2.0, 6.0);
        assert_eq!(verts.len(), 3 * 2 + 6 * 4 + 4 * (6 + 3 * k));
        assert!(verts.iter().all(|v| v.soft[3] == 1.0 && v.soft[1] == 6.0));
        // The glow colour premultiplied by its alpha of 0.5.
        assert_eq!(verts[0].color, [0.5, 0.25, 0.125, 0.5]);
        // The distance is 0 on the edge and the glow's width at the band's outer rim.
        let max = verts.iter().map(|v| v.soft[0]).fold(f32::MIN, f32::max);
        assert!((max - 6.0).abs() < 1e-4, "{max}");
    }

    #[test]
    fn a_reflex_corner_glow_ends_its_bands_at_the_outer_miter_point() {
        let l_shape = [
            [0.0, 0.0],
            [20.0, 0.0],
            [20.0, 8.0],
            [8.0, 8.0],
            [8.0, 20.0],
            [0.0, 20.0],
        ];
        let triangles = [[0, 1, 2], [0, 2, 3], [0, 3, 4], [0, 4, 5]];
        let mut verts = Vec::new();
        push_ui_fill_glow(
            &mut verts,
            [0.0, 0.0],
            &l_shape,
            &triangles,
            &UiShapeSoft::NONE,
            &glow(4.0),
            0.0,
            &UiClip::NONE,
            &UiRotation::NONE,
        );
        // Five convex corners fan; the one reflex corner (8, 8) does not.
        let k = arc_segments(PI / 2.0, 4.0);
        assert_eq!(verts.len(), 3 * triangles.len() + 6 * 6 + 5 * (6 + 3 * k));
        // Both bands reach (12, 12): 4 px from each of the two edges.
        assert!(verts.iter().any(|v| near(v.position, [12.0, 12.0])));
    }

    #[test]
    fn a_dashed_stroke_glow_is_the_solid_paths_glow() {
        let points = [[0.0, 0.0], [40.0, 0.0], [40.0, 30.0]];
        let dashed = UiPathStroke {
            width_px: 4.0,
            color: [1.0; 4],
            join: UiPathJoin::Miter,
            round_cap: false,
            dash: Some([8.0, 6.0]),
        };
        let solid = UiPathStroke {
            dash: None,
            ..dashed
        };
        let make = |stroke: &UiPathStroke| {
            let mut verts = Vec::new();
            push_ui_stroke_glow(
                &mut verts,
                [0.0, 0.0],
                &points,
                false,
                stroke,
                &glow(6.0),
                &UiClip::NONE,
                &UiRotation::NONE,
            );
            verts
        };
        let (a, b) = (make(&dashed), make(&solid));
        assert!(!a.is_empty());
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&a),
            bytemuck::cast_slice::<_, u8>(&b)
        );
        // Rails at the stroke's edge (distance 0) and the glow's reach (6).
        let spread = |f: fn(&UiPolygonVertexRaw) -> f32| a.iter().map(f).fold(f32::MIN, f32::max);
        assert!((spread(|v| v.soft[0]) - 6.0).abs() < 1e-4);
        assert!(a.iter().map(|v| v.soft[0]).fold(f32::MAX, f32::min).abs() < 1e-4);
    }

    #[test]
    fn a_feathered_stroke_pulls_its_core_rail_in_and_softens_it() {
        let stroke = UiPathStroke {
            width_px: 10.0,
            color: [1.0; 4],
            join: UiPathJoin::Miter,
            round_cap: false,
            dash: None,
        };
        let mut plain = Vec::new();
        push_ui_stroke_verts(
            &mut plain,
            [0.0, 0.0],
            &[[0.0, 0.0], [30.0, 0.0]],
            false,
            &stroke,
            &UiShapeSoft::NONE,
            &UiClip::NONE,
            &UiRotation::NONE,
        );
        let mut soft = Vec::new();
        push_ui_stroke_verts(
            &mut soft,
            [0.0, 0.0],
            &[[0.0, 0.0], [30.0, 0.0]],
            false,
            &stroke,
            &soft_of(2.0),
            &UiClip::NONE,
            &UiRotation::NONE,
        );
        assert_eq!(plain.len(), soft.len());
        // Half 5: the core rail moves from 4.5 to 2.5 and keeps full coverage (3 px of ramp inward).
        let core: Vec<_> = soft.iter().filter(|v| v.color[3] > 0.999).collect();
        assert!(!core.is_empty());
        assert!(core.iter().all(|v| v.position[1].abs() <= 2.5 + 1e-4));
    }

    #[test]
    fn an_unclipped_polygon_packs_the_identity_clip() {
        let verts = square(&UiClip::NONE, &UiRotation::NONE);
        assert!(verts.iter().all(|v| v.clip_t == [1.0, 0.0, 1.0, 0.0]));
    }

    fn circle(radius: f32, n: usize, from: f32, to: f32) -> Vec<[f32; 2]> {
        (0..n)
            .map(|k| {
                let a = from + (to - from) * k as f32 / n as f32;
                let (sin, cos) = ludion_core::math::sin_cos(a);
                [radius * cos, radius * sin]
            })
            .collect()
    }

    fn radius_of(p: [f32; 2]) -> f32 {
        dot2(p, p).sqrt()
    }

    fn stroke_glow(
        points: &[[f32; 2]],
        closed: bool,
        width_px: f32,
        glow_px: f32,
    ) -> Vec<UiPolygonVertexRaw> {
        let stroke = UiPathStroke {
            width_px,
            color: [1.0; 4],
            join: UiPathJoin::Miter,
            round_cap: false,
            dash: None,
        };
        let mut verts = Vec::new();
        push_ui_stroke_glow(
            &mut verts,
            [0.0, 0.0],
            points,
            closed,
            &stroke,
            &glow(glow_px),
            &UiClip::NONE,
            &UiRotation::NONE,
        );
        verts
    }

    #[test]
    fn a_tessellated_circles_stroke_glow_reaches_its_full_width_inside() {
        let verts = stroke_glow(&circle(40.0, 256, 0.0, 2.0 * PI), true, 4.0, 10.0);
        let inner: Vec<f32> = verts
            .iter()
            .filter(|v| v.soft[0] > 9.999 && radius_of(v.position) < 40.0)
            .map(|v| radius_of(v.position))
            .collect();
        assert!(!inner.is_empty());
        assert!(
            inner.iter().all(|r| (r - 28.0).abs() < 0.05),
            "{:?}",
            inner.iter().fold(f32::MIN, |a, r| a.max(*r))
        );
    }

    #[test]
    fn a_concave_arcs_fill_glow_reaches_its_full_width() {
        // A crescent: an outer half circle of radius 60 and a concave one of radius 40 back along it.
        let mut points = circle(60.0, 64, 0.0, PI);
        points.push([-60.0, 0.0]);
        points.extend(circle(40.0, 64, PI, 0.0));
        points.push([40.0, 0.0]);
        let n = points.len();
        let mut verts = Vec::new();
        push_ui_fill_glow(
            &mut verts,
            [0.0, 0.0],
            &points,
            &[[0, 1, 2]],
            &UiShapeSoft::NONE,
            &glow(10.0),
            0.0,
            &UiClip::NONE,
            &UiRotation::NONE,
        );
        let rails = fill_rails(&points, 0.0);
        // The band quads follow the triangles, six vertices an edge: (i, j, a_j), (i, a_j, a_i).
        let mut reflex = 0;
        for i in 0..n {
            let prev = (i + n - 1) % n;
            let (n0, n1) = (rails.normals[prev], rails.normals[i]);
            // The concave arc's inner corners; its ends are sharp turns.
            if cross2(n0, n1) * rails.sign > 1e-6 || dot2(n0, n1) < 0.9 {
                continue;
            }
            reflex += 1;
            let end = verts[3 + 6 * i + 5].position;
            let from = [end[0] - points[i][0], end[1] - points[i][1]];
            for nn in [n0, n1] {
                assert!(
                    (dot2(nn, from) - 10.0).abs() < 0.05,
                    "vertex {i}: {}",
                    dot2(nn, from)
                );
            }
        }
        assert!(reflex > 60, "{reflex}");
    }

    #[test]
    fn a_sharp_short_armed_inner_turn_cuts_the_glow_without_folding() {
        // A 150 degree turn with 10 px arms: both inner rails' miters would slide past the arm.
        let (sin, cos) = ludion_core::math::sin_cos(150f32.to_radians());
        let path = [[0.0, 0.0], [10.0, 0.0], [10.0 + 10.0 * cos, 10.0 * sin]];
        let verts = stroke_glow(&path, false, 4.0, 10.0);
        // Each is cut to a slide of half the arm along the bisector, short of the other join.
        let (half_sin, half_cos) = ludion_core::math::sin_cos(75f32.to_radians());
        let cut = [5.0, 5.0 * half_cos / half_sin];
        assert!(verts.iter().any(|v| near(v.position, cut)));
        // The strips come last, 18 vertices a segment: the first one's inner band runs from its butt end
        // to the cut without turning over.
        let inner: Vec<f32> = verts[verts.len() - 2 * 18..][..18]
            .chunks(3)
            .filter(|t| t.iter().all(|v| v.position[1] > 0.0))
            .map(|t| {
                assert!(t.iter().all(|v| v.position[0] <= cut[0] + 1e-4));
                let (a, b, c) = (t[0].position, t[1].position, t[2].position);
                cross2([b[0] - a[0], b[1] - a[1]], [c[0] - a[0], c[1] - a[1]])
            })
            .filter(|area| area.abs() > 1e-4)
            .collect();
        assert!(!inner.is_empty());
        assert!(inner.iter().all(|a| a * inner[0] > 0.0), "{inner:?}");
    }

    #[test]
    fn a_sub_pixel_strokes_glow_starts_half_a_pixel_from_the_path() {
        let verts = stroke_glow(&[[0.0, 0.0], [20.0, 0.0]], false, 0.5, 6.0);
        let inner: Vec<_> = verts.iter().filter(|v| v.soft[0] == 0.0).collect();
        assert!(!inner.is_empty());
        assert!(
            inner
                .iter()
                .all(|v| (v.position[1].abs() - 0.5).abs() < 1e-5)
        );
    }
}
