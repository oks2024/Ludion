//! The pan poses: the eye on a boom from a free focus point on a plane, at a fixed authored yaw and
//! pitch (`pan`, a ground plane) or facing -Z (`pan_xy`, an XY plane).
//!
//! The cursor features cast a ray through the live pan pose (the eye [`place`] builds, authored yaw
//! and pitch), so kick, roll, the FOV channels, shake and a running blend are not part of it.

use ludion_core::math::{powf, sin_cos, sqrt, tan};

use crate::orbit::orbit_eye;
use crate::relative::camera_relative_yaw;
use crate::rig::{
    Aim, PanBounds, PanGlide, PanGlideRequest, PanGlideZoom, PanHeight, PanLimits, PanMargin,
    PanPlace, PanRig, PanShowRequest, PanSteps, PanTravel, PanXyRig, RigMode, RigState,
};
use crate::spring::{HALF_LIFE_U, spring_step, wrap180};
use crate::steps::{Scales, containing_height, count_notches, step_height};

const DEG_TO_RAD: f32 = core::f32::consts::PI / 180.0;
/// `sin(1°)`: a ray descending less than this meets the ground too far out to anchor on.
const MIN_DESCENT: f32 = 0.017_452_406;
/// A glide this close (metres, per axis and in height) to its goal arrives on it exactly.
const GLIDE_REST: f32 = 1e-3;
/// A gap under this fraction of the zoom is about a tenth of a pixel on 1080 lines.
const GLIDE_UNSEEN: f32 = 1e-4;
/// A stalled glide farther from its goal than this fraction of the zoom is left running, not jumped.
const GLIDE_STALL_CAP: f32 = 2e-2;
/// Show offsets are computed no higher than this: their determinant overflows near `f32::MAX`.
const SHOW_REFERENCE_HEIGHT: f32 = 1e4;

/// Where the focus lives and how the camera looks at it.
#[derive(Clone, Copy, Debug)]
enum Plane {
    Ground {
        yaw_deg: f32,
        pitch_deg: f32,
        ground_y: f32,
        /// The authored farthest distance, which bounds the aim an entering rig takes its focus
        /// from.
        distance_max: f32,
    },
    Facing {
        plane_z: f32,
    },
}

/// What a notch scales.
#[derive(Clone, Copy, Debug)]
enum Zoom<'a> {
    Distance {
        start: f32,
        min: f32,
        max: f32,
    },
    /// The visible height, with the eye at a fixed `distance`.
    Height {
        range: &'a PanHeight,
        distance: f32,
    },
}

/// What either pan mode says, as the one shape the math reads.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PanView<'a> {
    plane: Plane,
    zoom: Zoom<'a>,
    focus: [f32; 2],
    pan_speed: f32,
    zoom_step: f32,
    glide_half_life: f32,
    bounds: Option<PanBounds>,
    limits: Option<PanLimits>,
}

impl<'a> From<&'a PanRig> for PanView<'a> {
    fn from(pan: &'a PanRig) -> Self {
        Self {
            plane: Plane::Ground {
                yaw_deg: pan.yaw_deg,
                pitch_deg: pan.pitch_deg,
                ground_y: pan.ground_y,
                distance_max: pan.distance_max,
            },
            zoom: pan.view_height.as_ref().map_or(
                Zoom::Distance {
                    start: pan.distance,
                    min: pan.distance_min,
                    max: pan.distance_max,
                },
                |range| Zoom::Height {
                    range,
                    distance: pan.distance,
                },
            ),
            focus: pan.focus,
            pan_speed: pan.pan_speed,
            zoom_step: pan.zoom_step,
            glide_half_life: pan.glide_half_life,
            bounds: pan.bounds,
            limits: pan.limits,
        }
    }
}

impl<'a> From<&'a PanXyRig> for PanView<'a> {
    fn from(xy: &'a PanXyRig) -> Self {
        Self {
            plane: Plane::Facing {
                plane_z: xy.plane_z,
            },
            zoom: Zoom::Height {
                range: &xy.view_height,
                distance: xy.eye_distance,
            },
            focus: xy.focus,
            pan_speed: xy.pan_speed,
            zoom_step: xy.zoom_step,
            glide_half_life: xy.glide_half_life,
            bounds: xy.bounds,
            limits: xy.limits,
        }
    }
}

impl<'a> PanView<'a> {
    pub(crate) fn of(mode: &'a RigMode) -> Option<Self> {
        match mode {
            RigMode::Pan(pan) => Some(pan.into()),
            RigMode::PanXy(xy) => Some(xy.into()),
            RigMode::Track(_)
            | RigMode::FirstPerson(_)
            | RigMode::Chase(_)
            | RigMode::Follow(_) => None,
        }
    }

    /// The authored yaw a pose is built at.
    pub(crate) fn yaw_deg(&self) -> f32 {
        match self.plane {
            Plane::Ground { yaw_deg, .. } => yaw_deg,
            Plane::Facing { .. } => 0.0,
        }
    }

    /// The zoom in force: the state's, else the authored one.
    fn zoom_of(&self, state: &RigState) -> f32 {
        match self.zoom {
            Zoom::Distance { start, .. } => state.pan_distance.unwrap_or(start),
            Zoom::Height { range, .. } => state.pan_height.unwrap_or(range.start),
        }
    }

    /// The steps of a rig that zooms by height in steps.
    fn steps(&self) -> Option<&'a PanSteps> {
        match self.zoom {
            Zoom::Distance { .. } => None,
            Zoom::Height { range, .. } => range.steps.as_ref(),
        }
    }

    /// Whether the steps are whole pixel scales.
    fn steps_by_scale(&self) -> bool {
        matches!(self.steps(), Some(PanSteps::PixelsPerUnit(_)))
    }

    /// The whole scales at the view's render height, for a rig stepping by them.
    fn scales(&self, view: Option<CursorView>) -> Option<Scales> {
        match (self.zoom, view) {
            (Zoom::Height { range, .. }, Some(view)) => match range.steps {
                Some(PanSteps::PixelsPerUnit(ppu)) => {
                    Some(Scales::new(view.height as u32, ppu, range.min, range.max))
                }
                Some(PanSteps::Heights(_)) | None => None,
            },
            _ => None,
        }
    }

    /// `zoom` inside its limits (`min` wins over a reversed range, which validation rejects). The
    /// heights of the end scales count as inside, so a scale is never clipped.
    fn clamp_zoom(&self, view: Option<CursorView>, zoom: f32) -> f32 {
        let (mut min, mut max) = match self.zoom {
            Zoom::Distance { min, max, .. } => (min, max),
            Zoom::Height { range, .. } => (range.min, range.max),
        };
        if let Some(scales) = self.scales(view) {
            let (farthest, closest) = scales.ends();
            (min, max) = (
                min.min(scales.height(closest)),
                max.max(scales.height(farthest)),
            );
        }
        zoom.min(max).max(min)
    }
}

/// Where the zoom is with no shown rectangle gliding, and the whole scale that goes with it: a rig
/// stepping by scales rests on the one it holds, else on the one drawn at its height. A held scale
/// out of range is returned as held and shows the nearest one.
fn rested(pan: &PanView, state: &RigState, view: Option<CursorView>) -> (f32, Option<u32>) {
    let height = pan.zoom_of(state);
    let Some(scales) = pan.scales(view) else {
        // Without a view no scale can be chosen, and a held one is kept.
        return (height, state.pan_scale.filter(|_| pan.steps_by_scale()));
    };
    let shown = state.pan_glide.is_some_and(|glide| glide.zoom.is_some());
    let scale = state
        .pan_scale
        .filter(|_| !shown)
        .map_or_else(|| scales.drawn(height), |held| held as f32);
    (scales.height(scales.fit(scale)), Some(scale as u32))
}

/// The game's intents for one pan tick.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PanIntents {
    pub(crate) stick: [f32; 2],
    pub(crate) notches: f32,
    pub(crate) cursor: Option<[f32; 2]>,
    pub(crate) drag: bool,
    pub(crate) glide: Option<PanGlideRequest>,
    pub(crate) place: Option<PanPlace>,
    pub(crate) show: Option<PanShowRequest>,
}

#[derive(Clone, Copy, Debug)]
enum Lens {
    Perspective {
        tan_half_fov: f32,
    },
    Orthographic {
        half_height: f32,
    },
    /// Orthographic at half the zoom in force, for a rig that drives the visible height.
    Zoomed,
}

/// The lens and render extent a cursor ray is cast through.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CursorView {
    lens: Lens,
    width: f32,
    height: f32,
}

impl CursorView {
    /// Orthographic when `ortho_height` is given, else perspective from `fov_y_deg`; `None`
    /// without a usable lens or a non-empty `viewport`.
    pub(crate) fn new(
        viewport: Option<(u32, u32)>,
        ortho_height: Option<f32>,
        fov_y_deg: Option<f32>,
    ) -> Option<Self> {
        let (width, height) = viewport.filter(|&(w, h)| w > 0 && h > 0)?;
        let lens = match ortho_height {
            Some(view_height) => {
                (view_height > 0.0 && view_height.is_finite()).then_some(Lens::Orthographic {
                    half_height: view_height * 0.5,
                })?
            }
            None => {
                let fov = fov_y_deg.filter(|&fov| fov > 0.0 && fov < 180.0)?;
                Lens::Perspective {
                    tan_half_fov: tan(fov * DEG_TO_RAD * 0.5),
                }
            }
        };
        Some(Self {
            lens,
            width: width as f32,
            height: height as f32,
        })
    }

    /// The view of a rig that drives the visible height, which needs only the `viewport`.
    pub(crate) fn zoomed(viewport: Option<(u32, u32)>) -> Option<Self> {
        let (width, height) = viewport.filter(|&(w, h)| w > 0 && h > 0)?;
        Some(Self {
            lens: Lens::Zoomed,
            width: width as f32,
            height: height as f32,
        })
    }
}

/// Where the ray through `cursor` meets the focus plane, as an offset from the focus of a pan view
/// at `zoom`; it does not depend on where the focus is. `None` for a ray descending under 1° onto a
/// ground plane.
fn cursor_offset(pan: &PanView, view: CursorView, cursor: [f32; 2], zoom: f32) -> Option<[f32; 2]> {
    let nx = 2.0 * cursor[0] / view.width - 1.0;
    let ny = 1.0 - 2.0 * cursor[1] / view.height;
    let aspect = view.width / view.height;
    let (yaw_deg, pitch_deg, ground_y) = match pan.plane {
        Plane::Ground {
            yaw_deg,
            pitch_deg,
            ground_y,
            ..
        } => (yaw_deg, pitch_deg, ground_y),
        Plane::Facing { .. } => {
            let half = match view.lens {
                Lens::Zoomed => zoom * 0.5,
                Lens::Orthographic { half_height } => half_height,
                Lens::Perspective { .. } => return None,
            };
            let hit = [nx * half * aspect, ny * half];
            return hit.iter().all(|v| v.is_finite()).then_some(hit);
        }
    };
    let yaw = wrap180(yaw_deg);
    let (sy, cy) = sin_cos(yaw * DEG_TO_RAD);
    let (sp, cp) = sin_cos(pitch_deg * DEG_TO_RAD);
    let forward = [-sy * cp, -sp, -cy * cp];
    let right = [cy, 0.0, -sy];
    let up = [-sy * sp, cp, -cy * sp];
    let across = |base: [f32; 3], x: f32, y: f32| -> [f32; 3] {
        std::array::from_fn(|i| base[i] + x * right[i] + y * up[i])
    };
    let pivot = [0.0, ground_y, 0.0];
    // Every parallel ray along the boom is the same line, so an orthographic origin stays at the
    // focus and the hit is exactly the same at any distance.
    let parallel = |h: f32| (across(pivot, nx * h * aspect, ny * h), forward);
    let (origin, dir) = match view.lens {
        Lens::Perspective { tan_half_fov: t } => (
            orbit_eye(pivot, yaw, pitch_deg, zoom),
            across(forward, nx * t * aspect, ny * t),
        ),
        Lens::Orthographic { half_height } => parallel(half_height),
        Lens::Zoomed => parallel(zoom * 0.5),
    };
    let length = sqrt(dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]);
    let descent = dir[1] / length;
    if descent >= -MIN_DESCENT || descent.is_nan() {
        return None;
    }
    let s = (ground_y - origin[1]) / dir[1];
    let hit = [origin[0] + s * dir[0], origin[2] + s * dir[2]];
    hit.iter().all(|v| v.is_finite()).then_some(hit)
}

/// The nearest focus, at `zoom`, that puts the request's point inside its rectangle, clamped to
/// the bounds; `focus` itself when it already does. `None` when a corner of the rectangle meets no
/// ground (no view, or a ray descending under 1°).
///
/// The rectangle's corners, as plane offsets from the focus, form a quad `Q0`; the point is inside
/// iff `point - focus` is in it, so the focus must lie in `T = point - Q0`: it stays when inside `T`
/// and otherwise moves to the closest point on `T`'s edges.
fn glide_goal(
    pan: &PanView,
    view: Option<CursorView>,
    request: PanGlideRequest,
    focus: [f32; 2],
    zoom: f32,
) -> Option<[f32; 2]> {
    let view = view?;
    let (min, max) = (request.rect.min, request.rect.max);
    let corners = [
        [min[0], min[1]],
        [max[0], min[1]],
        [max[0], max[1]],
        [min[0], max[1]],
    ];
    let mut quad = [[0.0; 2]; 4];
    for (slot, corner) in quad.iter_mut().zip(corners) {
        let px = [corner[0] * view.width, corner[1] * view.height];
        let offset = cursor_offset(pan, view, px, zoom)?;
        *slot = [request.point[0] - offset[0], request.point[1] - offset[1]];
    }
    let edge = |i: usize| (quad[i], quad[(i + 1) % 4]);
    let cross = |a: [f32; 2], b: [f32; 2]| a[0] * b[1] - a[1] * b[0];
    let area = (0..4).map(|i| {
        let (a, b) = edge(i);
        cross(a, b)
    });
    let doubled_area = area.sum::<f32>().abs();
    let sides: [f32; 4] = std::array::from_fn(|i| {
        let (a, b) = edge(i);
        cross(
            [b[0] - a[0], b[1] - a[1]],
            [focus[0] - a[0], focus[1] - a[1]],
        )
    });
    let inside =
        doubled_area > 1e-9 && (sides.iter().all(|&c| c >= 0.0) || sides.iter().all(|&c| c <= 0.0));
    let goal = if inside {
        focus
    } else {
        let mut best = (f32::INFINITY, focus);
        for i in 0..4 {
            let (a, b) = edge(i);
            let ab = [b[0] - a[0], b[1] - a[1]];
            let length_sq = ab[0] * ab[0] + ab[1] * ab[1];
            let t = if length_sq > 0.0 {
                (((focus[0] - a[0]) * ab[0] + (focus[1] - a[1]) * ab[1]) / length_sq)
                    .clamp(0.0, 1.0)
            } else {
                0.0
            };
            let at = [a[0] + t * ab[0], a[1] + t * ab[1]];
            let (dx, dz) = (at[0] - focus[0], at[1] - focus[1]);
            let gap = dx * dx + dz * dz;
            if gap < best.0 {
                best = (gap, at);
            }
        }
        best.1
    };
    goal.iter()
        .all(|v| v.is_finite())
        .then(|| clamp_focus(pan, Some(view), goal, zoom))
}

/// How near its goal a glide that no longer moves counts as arrived. Far from the origin the spring's
/// step rounds away short of [`GLIDE_REST`]: within `ulp(goal) / (y * dt)` of the goal, `y` its rate.
fn stalled_reach(goal: f32, zoom: f32, half_life: f32, dt: f32) -> f32 {
    let ulp = goal.abs().next_up() - goal.abs();
    let stall = ulp * half_life / (HALF_LIFE_U * dt);
    (GLIDE_UNSEEN * zoom).max(stall.min(GLIDE_STALL_CAP * zoom))
}

/// The smallest height in the range `..=max` at which the screen box of the request's four corners
/// fits its `rect`. A side of zero length asks for nothing on its axis; a `rect` side of zero length
/// holds no longer side, which gives the greatest height. A rig with steps takes the first step that
/// holds that height, else the greatest.
fn show_height(pan: &PanView, view: CursorView, request: PanShowRequest, max: f32) -> Option<f32> {
    // An orthographic offset is linear in the pixel and in the height, so the offsets of one
    // half-view right and up at any one height describe it; a great one keeps precision.
    let at = max.min(SHOW_REFERENCE_HEIGHT);
    let a = cursor_offset(pan, view, [view.width, 0.5 * view.height], at)?;
    let b = cursor_offset(pan, view, [0.5 * view.width, 0.0], at)?;
    let det = (a[0] * b[1] - a[1] * b[0]).abs();
    let e = [0, 1].map(|i| 0.5 * request.max[i] - 0.5 * request.min[i]);
    // The corner box's sides as fractions of the view at `at`.
    let sides = [
        (b[1].abs() * e[0] + b[0].abs() * e[1]) / det,
        (a[1].abs() * e[0] + a[0].abs() * e[1]) / det,
    ];
    let need = [0, 1].map(|i| {
        if sides[i] > 0.0 {
            at * sides[i] / (request.rect.max[i] - request.rect.min[i])
        } else {
            0.0
        }
    });
    let need = need[0].max(need[1]);
    Some(match (pan.steps(), pan.scales(Some(view))) {
        (Some(PanSteps::Heights(heights)), _) => {
            pan.clamp_zoom(Some(view), containing_height(heights, need))
        }
        (_, Some(scales)) => scales.height(scales.containing(need)),
        (_, None) => pan.clamp_zoom(Some(view), need),
    })
}

/// The focus and visible height that show the request's rectangle: [`show_height`], with the
/// rectangle's centre on the centre of `rect` as far as the bounds and limits let it. `None` for a
/// rig that zooms by distance, without a view, or for a ground ray descending under 1°.
fn show_goal(
    pan: &PanView,
    view: Option<CursorView>,
    request: PanShowRequest,
) -> Option<([f32; 2], f32)> {
    let Zoom::Height { range, .. } = pan.zoom else {
        return None;
    };
    let view = view?;
    let height = show_height(pan, view, request, range.max)?;
    let rect = request.rect;
    let pixel = [
        view.width * (0.5 * rect.min[0] + 0.5 * rect.max[0]),
        view.height * (0.5 * rect.min[1] + 0.5 * rect.max[1]),
    ];
    let offset = cursor_offset(pan, view, pixel, height)?;
    let focus = [0, 1].map(|i| 0.5 * request.min[i] + 0.5 * request.max[i] - offset[i]);
    let focus = clamp_focus(pan, Some(view), focus, height);
    (height.is_finite() && focus.iter().all(|v| v.is_finite())).then_some((focus, height))
}

/// The focus a rig entering a pan mode without pan state starts on: the point of its plane under
/// `aim`, else the authored focus. On the ground, a hit farther from the eye than a fully
/// zoomed-out pan eye is from its focus height (`distance_max / sin(pitch_deg)`) counts as none: a
/// nearly level aim meets the ground kilometres away. On an XY plane, so does one farther sideways
/// from the eye than the farthest visible height.
pub(crate) fn entering_focus(pan: &PanView, aim: Option<Aim>) -> [f32; 2] {
    aim.and_then(|aim| {
        let forward = aim.forward();
        match pan.plane {
            Plane::Ground {
                pitch_deg,
                ground_y,
                distance_max,
                ..
            } => {
                let reach = distance_max / sin_cos(pitch_deg * DEG_TO_RAD).0;
                let along = (ground_y - aim.eye[1]) / forward[1];
                (forward[1] < 0.0 && (0.0..=reach).contains(&along)).then(|| {
                    [
                        aim.eye[0] + forward[0] * along,
                        aim.eye[2] + forward[2] * along,
                    ]
                })
            }
            Plane::Facing { plane_z } => {
                let along = (plane_z - aim.eye[2]) / forward[2];
                if !(forward[2] < 0.0 && along >= 0.0) {
                    return None;
                }
                let [dx, dy] = [forward[0] * along, forward[1] * along];
                let reach = match pan.zoom {
                    Zoom::Height { range, .. } => range.max,
                    Zoom::Distance { max, .. } => max,
                };
                (sqrt(dx * dx + dy * dy) <= reach).then(|| [aim.eye[0] + dx, aim.eye[1] + dy])
            }
        }
    })
    .filter(|hit| hit.iter().all(|v| v.is_finite()))
    .unwrap_or(pan.focus)
}

/// The least and greatest plane offsets from the focus over the view less its `margin`, at `zoom`;
/// `None` when a corner of it meets no ground. The offsets do not depend on the focus, so this box
/// is all a clamp of the focus needs, at any yaw and lens.
fn clear_box(
    pan: &PanView,
    view: CursorView,
    margin: PanMargin,
    zoom: f32,
) -> Option<([f32; 2], [f32; 2])> {
    let across = [margin.left * view.width, (1.0 - margin.right) * view.width];
    let down = [
        margin.top * view.height,
        (1.0 - margin.bottom) * view.height,
    ];
    let mut lo = [f32::INFINITY; 2];
    let mut hi = [f32::NEG_INFINITY; 2];
    for x in across {
        for y in down {
            let offset = cursor_offset(pan, view, [x, y], zoom)?;
            lo = [0, 1].map(|i| lo[i].min(offset[i]));
            hi = [0, 1].map(|i| hi[i].max(offset[i]));
        }
    }
    Some((lo, hi))
}

/// `focus` inside the bounds rectangle, then moved so that the view at `zoom` stays inside the
/// limits, which win over the bounds. An axis on which the view does not fit the limits centres
/// them in it. The limits are skipped without a `view`, or when its [`clear_box`] does not exist.
fn clamp_focus(pan: &PanView, view: Option<CursorView>, focus: [f32; 2], zoom: f32) -> [f32; 2] {
    let focus = pan.bounds.map_or(focus, |bounds| {
        [0, 1].map(|i| focus[i].min(bounds.max[i]).max(bounds.min[i]))
    });
    let clear = pan
        .limits
        .zip(view)
        .and_then(|(limits, view)| Some((limits, clear_box(pan, view, limits.margin, zoom)?)));
    let Some((limits, (lo, hi))) = clear else {
        return focus;
    };
    [0, 1].map(|i| {
        let (from, to) = (limits.min[i] - lo[i], limits.max[i] - hi[i]);
        if from > to {
            0.5 * (from + to)
        } else {
            focus[i].min(to).max(from)
        }
    })
}

/// Clamps `zoom` and `focus`, puts the state's eye, yaw and pitch on them and stores the whole
/// `scale` that goes with the zoom. Returns whether the limits had to be skipped because a corner
/// of the view meets no ground.
fn place(
    state: &mut RigState,
    pan: &PanView,
    view: Option<CursorView>,
    focus: [f32; 2],
    zoom: f32,
    scale: Option<u32>,
) -> bool {
    let zoom = pan.clamp_zoom(view, zoom);
    let focus = clamp_focus(pan, view, focus, zoom);
    state.pan_focus = Some(focus);
    state.pan_scale = scale;
    let distance = match pan.zoom {
        Zoom::Distance { .. } => {
            state.pan_distance = Some(zoom);
            state.pan_height = None;
            zoom
        }
        Zoom::Height { distance, .. } => {
            state.pan_distance = None;
            state.pan_height = Some(zoom);
            distance
        }
    };
    match pan.plane {
        Plane::Ground {
            yaw_deg,
            pitch_deg,
            ground_y,
            ..
        } => {
            state.yaw_deg = wrap180(yaw_deg);
            state.pitch_deg = pitch_deg;
            state.eye = orbit_eye(
                [focus[0], ground_y, focus[1]],
                state.yaw_deg,
                state.pitch_deg,
                distance,
            );
        }
        Plane::Facing { plane_z } => {
            state.yaw_deg = 0.0;
            state.pitch_deg = 0.0;
            state.eye = [focus[0], focus[1], plane_z + distance];
        }
    }
    pan.limits
        .zip(view)
        .is_some_and(|(limits, view)| clear_box(pan, view, limits.margin, zoom).is_none())
}

/// The snap or switch into a pan mode: a state already panning carries its focus and zoom, any other
/// starts on the plane under `aim` at the authored zoom.
pub(crate) fn rest(state: &mut RigState, pan: &PanView, aim: Option<Aim>) {
    let focus = state.pan_focus.unwrap_or_else(|| entering_focus(pan, aim));
    let zoom = pan.zoom_of(state);
    // No viewport here: `drive` applies the limits before the pose is taken, and picks the scale.
    place(state, pan, None, focus, zoom, None);
    state.pan_notches = 0.0;
    state.eye_velocity = [0.0; 3];
    state.yaw_velocity = 0.0;
    state.pitch_velocity = 0.0;
    state.pivot = None;
    state.pivot_velocity = [0.0; 3];
}

/// What one tick of [`drive`] has to tell the engine.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Driven {
    /// The limits had to be skipped because a corner of the view meets no ground.
    pub(crate) limits_skipped: bool,
    /// A rig stepping by whole scales has none inside its range.
    pub(crate) no_whole_scale: bool,
    /// A place or a cutting show was carried out.
    pub(crate) cut: bool,
}

/// One tick of the game's intents: the notches zoom (toward the cursor, when it meets the plane),
/// the stick moves the focus at `pan_speed` zooms a second (mapped through `yaw_deg` on the ground,
/// directly onto `[x, y]` on an XY plane), and a held drag overrides both to keep the grabbed point
/// under the cursor. With `steps` a whole notch moves one step and partial ones add up. A glide
/// request, ignored on a tick the hand (stick, notches, drag) is on, starts a spring to the nearest
/// focus that shows its point inside its rectangle; the hand also cancels a running glide. A gliding
/// show request goes before it and springs focus and height together. The glide springs run on sim
/// `dt`. The bounds, then the limits at the tick's new zoom, clamp last and never move the grab. A
/// place wins the tick, then a show that cuts: each cuts to its focus and zoom, dropping the glide,
/// the grab and any blend.
pub(crate) fn drive(
    state: &mut RigState,
    pan: &PanView,
    intents: PanIntents,
    view: Option<CursorView>,
    yaw_deg: f32,
    dt: f32,
) -> Driven {
    let scales = pan.scales(view);
    let mut driven = Driven {
        no_whole_scale: scales.is_some_and(|scales| !scales.any()),
        ..Driven::default()
    };
    let (resting, _) = rested(pan, state, view);
    let shown = intents
        .show
        .and_then(|request| Some((request.travel, show_goal(pan, view, request)?)));
    let cut = match (intents.place, shown) {
        (Some(at), _) => Some((at.focus, at.distance.unwrap_or(resting))),
        (None, Some((PanTravel::Cut, goal))) => Some(goal),
        _ => None,
    };
    if let Some((focus, mut zoom)) = cut {
        state.pan_glide = None;
        state.pan_grab = None;
        state.pan_notches = 0.0;
        state.blend = None;
        let scale = scales.map(|scales| {
            let scale = scales.fit(scales.drawn(pan.clamp_zoom(view, zoom)));
            zoom = scales.height(scale);
            scale as u32
        });
        driven.limits_skipped = place(state, pan, view, focus, zoom, scale);
        driven.cut = true;
        return driven;
    }
    // A height glide outlives a config write that leaves nothing to glide.
    if matches!(pan.zoom, Zoom::Distance { .. })
        && state.pan_glide.is_some_and(|glide| glide.zoom.is_some())
    {
        state.pan_glide = None;
    }
    let hand = intents.stick != [0.0; 2] || intents.notches != 0.0 || intents.drag;
    if hand {
        state.pan_glide = None;
    } else if let Some((PanTravel::Glide, (goal, height))) = shown {
        let focus = state.pan_focus.unwrap_or(pan.focus);
        let running = state.pan_glide;
        let now = if running.is_some_and(|glide| glide.zoom.is_some()) {
            pan.zoom_of(state)
        } else {
            resting
        };
        state.pan_notches = 0.0;
        state.pan_glide = (goal != focus || height != now).then(|| PanGlide {
            goal,
            velocity: running.map_or([0.0; 2], |glide| glide.velocity),
            zoom: Some(PanGlideZoom {
                goal: height,
                velocity: running
                    .and_then(|glide| glide.zoom)
                    .map_or(0.0, |zoom| zoom.velocity),
            }),
        });
        // A met show starts no glide and leaves the held scale, which a resize on this tick needs.
        if state.pan_glide.is_some() {
            state.pan_scale = None;
        }
    } else if let Some(request) = intents.glide {
        let focus = state.pan_focus.unwrap_or(pan.focus);
        let at = pan.clamp_zoom(view, resting);
        let goal = glide_goal(pan, view, request, focus, at);
        // The latest valid request wins: one already met ends the glide, a dropped one is ignored.
        if let Some(goal) = goal {
            state.pan_glide = (goal != focus).then(|| PanGlide {
                goal,
                velocity: state.pan_glide.map_or([0.0; 2], |glide| glide.velocity),
                zoom: None,
            });
        }
    }
    // A shown rectangle's glide owns the height; with none it rests.
    let mut height_glide = state.pan_glide.and_then(|glide| glide.zoom);
    let (d0, mut scale) = if height_glide.is_some() {
        (pan.zoom_of(state), None)
    } else {
        rested(pan, state, view)
    };
    let mut zoom = match pan.steps() {
        None => pan.clamp_zoom(view, d0 * powf(1.0 - pan.zoom_step, intents.notches)),
        Some(steps) => {
            let (whole, rest) = count_notches(state.pan_notches, intents.notches);
            state.pan_notches = rest;
            let from = pan.clamp_zoom(view, d0);
            match (steps, scales) {
                (PanSteps::Heights(heights), _) => {
                    pan.clamp_zoom(view, step_height(heights, from, whole))
                }
                (PanSteps::PixelsPerUnit(_), Some(scales)) if whole != 0.0 => {
                    let held = scale.map_or_else(|| scales.drawn(from), |held| held as f32);
                    let next = scales.fit(scales.fit(held) + whole);
                    scale = Some(next as u32);
                    scales.height(next)
                }
                (PanSteps::PixelsPerUnit(_), _) => from,
            }
        }
    };
    // A shown rectangle's glide moves the height first: all that follows is at the new one.
    let height_goal = height_glide.map(|height| match scales {
        Some(scales) => scales.height(scales.containing(height.goal)),
        None => pan.clamp_zoom(view, height.goal),
    });
    // Without a view a scale cannot be chosen, so the height waits.
    let waiting = pan.steps_by_scale() && scales.is_none();
    let height_before = zoom;
    if let Some((glide, goal)) = height_glide.as_mut().zip(height_goal)
        && !waiting
    {
        let (next, velocity) = spring_step(zoom, glide.velocity, goal, pan.glide_half_life, dt);
        zoom = pan.clamp_zoom(view, next);
        glide.velocity = velocity;
    }
    let offset = |at: f32| {
        view.zip(intents.cursor)
            .and_then(|(view, cursor)| cursor_offset(pan, view, cursor, at))
    };
    let start = state.pan_focus.unwrap_or(pan.focus);
    let mut focus = start;
    if intents.notches != 0.0
        && let (Some(before), Some(after)) = (offset(d0), offset(zoom))
    {
        focus = [0, 1].map(|i| focus[i] + (before[i] - after[i]));
    }
    let [x, z] = match pan.plane {
        Plane::Ground { .. } => {
            let [x, _, z] = camera_relative_yaw(intents.stick, yaw_deg);
            [x, z]
        }
        Plane::Facing { .. } => intents.stick,
    };
    let reach = pan.pan_speed * zoom * dt;
    focus = [focus[0] + x * reach, focus[1] + z * reach];

    if intents.drag && intents.cursor.is_some() {
        let under = offset(zoom);
        let grab = state.pan_grab.or_else(|| {
            let at = clamp_focus(pan, view, focus, zoom);
            under.map(|off| [0, 1].map(|i| at[i] + off[i]))
        });
        if let Some(grab) = grab {
            // The press tick takes the same expression, so a still cursor moves no bit.
            focus = under.map_or(start, |off| [0, 1].map(|i| grab[i] - off[i]));
        }
        state.pan_grab = grab;
    } else {
        state.pan_grab = None;
    }
    if let Some(glide) = state.pan_glide {
        let goal = clamp_focus(pan, view, glide.goal, zoom);
        let mut next = focus;
        let mut velocity = glide.velocity;
        for i in 0..2 {
            (next[i], velocity[i]) =
                spring_step(focus[i], velocity[i], goal[i], pan.glide_half_life, dt);
        }
        let still = next == focus && zoom == height_before;
        let rests = |goal: f32, at: f32| {
            let gap = (goal - at).abs();
            gap < GLIDE_REST || still && gap <= stalled_reach(goal, zoom, pan.glide_half_life, dt)
        };
        let arrived = (0..2).all(|i| rests(goal[i], next[i]))
            && height_goal.is_none_or(|height| !waiting && rests(height, zoom));
        // While the height glides the requested goal is kept: clamped at a wider view it would be
        // lost to the limits.
        state.pan_glide = (!arrived).then_some(PanGlide {
            goal: if height_glide.is_some() {
                glide.goal
            } else {
                goal
            },
            velocity,
            zoom: height_glide,
        });
        focus = if !arrived {
            next
        } else if let Some(height) = height_goal {
            zoom = height;
            scale = scales.map(|scales| scales.drawn(height) as u32);
            clamp_focus(pan, view, glide.goal, height)
        } else {
            goal
        };
    }
    driven.limits_skipped = place(state, pan, view, focus, zoom, scale);
    driven
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rig::PanBounds;

    fn aim(eye: [f32; 3], pitch_deg: f32) -> Option<Aim> {
        Some(Aim {
            eye,
            yaw_deg: 0.0,
            pitch_deg,
        })
    }

    #[test]
    fn the_entering_focus_is_the_ground_under_the_aim() {
        let pan = PanRig {
            focus: [7.0, 8.0],
            ground_y: 1.0,
            ..PanRig::default()
        };
        let pan = PanView::from(&pan);
        let hit = entering_focus(&pan, aim([2.0, 11.0, 5.0], 45.0));
        assert!(
            (hit[0] - 2.0).abs() < 1e-4 && (hit[1] + 5.0).abs() < 1e-4,
            "{hit:?}"
        );
        assert_eq!(entering_focus(&pan, None), pan.focus);
        // A level look, an upward one and a downward one from under the ground never reach it.
        assert_eq!(entering_focus(&pan, aim([0.0, 5.0, 0.0], 0.0)), pan.focus);
        assert_eq!(entering_focus(&pan, aim([0.0, 5.0, 0.0], -30.0)), pan.focus);
        assert_eq!(entering_focus(&pan, aim([0.0, -5.0, 0.0], 30.0)), pan.focus);
    }

    fn lenses() -> [CursorView; 2] {
        [(None, Some(60.0)), (Some(12.0), None)]
            .map(|(ortho, fov)| CursorView::new(Some((1280, 720)), ortho, fov).expect("a lens"))
    }

    #[test]
    fn the_centre_pixel_is_the_focus() {
        let pan = PanRig {
            yaw_deg: 137.0,
            ground_y: 1.5,
            ..PanRig::default()
        };
        let pan = PanView::from(&pan);
        for view in lenses() {
            let off = cursor_offset(&pan, view, [640.0, 360.0], 20.0).expect("looking down");
            assert!(off.iter().all(|v| v.abs() < 1e-4), "{off:?}");
        }
    }

    #[test]
    fn a_ray_above_the_horizon_meets_nothing() {
        let pan = PanRig {
            pitch_deg: 10.0,
            ..PanRig::default()
        };
        let pan = PanView::from(&pan);
        let [perspective, _] = lenses();
        assert_eq!(cursor_offset(&pan, perspective, [640.0, 0.0], 20.0), None);
        // Orthographic rays are parallel: only the pitch decides.
        let level = PanRig {
            pitch_deg: 0.5,
            ..PanRig::default()
        };
        let level = PanView::from(&level);
        for view in lenses() {
            assert_eq!(cursor_offset(&level, view, [640.0, 360.0], 20.0), None);
        }
    }

    #[test]
    fn an_orthographic_offset_ignores_the_distance() {
        let rig = PanRig::default();
        let pan = PanView::from(&rig);
        let [_, ortho] = lenses();
        let at = |distance| cursor_offset(&pan, ortho, [100.0, 650.0], distance);
        assert!(at(8.0).is_some());
        assert_eq!(at(8.0), at(40.0));
    }

    #[test]
    fn a_degenerate_lens_or_viewport_casts_nothing() {
        let size = Some((1280, 720));
        assert!(CursorView::new(None, None, Some(60.0)).is_none());
        assert!(CursorView::new(Some((0, 720)), None, Some(60.0)).is_none());
        assert!(CursorView::new(size, None, None).is_none());
        assert!(CursorView::new(size, None, Some(180.0)).is_none());
        assert!(CursorView::new(size, None, Some(f32::NAN)).is_none());
        assert!(CursorView::new(size, Some(0.0), Some(60.0)).is_none());
        assert!(CursorView::new(size, Some(f32::INFINITY), None).is_none());
    }

    fn request(point: [f32; 2], min: [f32; 2], max: [f32; 2]) -> PanGlideRequest {
        PanGlideRequest {
            point,
            rect: crate::rig::ViewRect { min, max },
        }
    }

    #[test]
    fn a_point_at_the_centre_of_the_full_view_needs_no_move() {
        let rig = PanRig::default();
        let pan = PanView::from(&rig);
        for view in lenses() {
            let goal = glide_goal(
                &pan,
                Some(view),
                request([3.0, 4.0], [0.0, 0.3], [1.0, 1.0]),
                [3.0, 4.0],
                20.0,
            );
            assert_eq!(goal, Some([3.0, 4.0]));
        }
    }

    #[test]
    fn a_single_point_rect_puts_the_point_on_it() {
        let pan = PanRig {
            yaw_deg: 137.0,
            ..PanRig::default()
        };
        let pan = PanView::from(&pan);
        for view in lenses() {
            let centre = request([20.0, -8.0], [0.5, 0.5], [0.5, 0.5]);
            let goal = glide_goal(&pan, Some(view), centre, [0.0, 0.0], 20.0).expect("a goal");
            let off = cursor_offset(&pan, view, CENTRE_PX, 20.0).expect("looking down");
            assert!(off.iter().all(|v| v.abs() < 1e-4));
            assert!(
                (goal[0] - 20.0).abs() < 1e-3 && (goal[1] + 8.0).abs() < 1e-3,
                "{goal:?}"
            );
        }
    }

    #[test]
    fn a_rect_corner_above_the_horizon_has_no_goal() {
        let pan = PanRig {
            pitch_deg: 30.0,
            ..PanRig::default()
        };
        let pan = PanView::from(&pan);
        let [perspective, _] = lenses();
        let top = request([0.0, 0.0], [0.2, 0.0], [0.8, 0.7]);
        assert_eq!(
            glide_goal(&pan, Some(perspective), top, [5.0, 5.0], 20.0),
            None
        );
        assert_eq!(glide_goal(&pan, None, top, [5.0, 5.0], 20.0), None);
    }

    const CENTRE_PX: [f32; 2] = [640.0, 360.0];

    #[test]
    fn a_nearly_level_aim_enters_on_the_authored_focus_inside_the_bounds() {
        let pan = PanRig {
            focus: [90.0, -4.0],
            bounds: Some(PanBounds {
                min: [-50.0, -50.0],
                max: [50.0, 50.0],
            }),
            ..PanRig::default()
        };
        let pan = PanView::from(&pan);
        let mut state = RigState::default();
        // 1 degree down from 10 m meets the ground some 570 m out.
        rest(&mut state, &pan, aim([0.0, 10.0, 0.0], 1.0));
        assert_eq!(state.pan_focus, Some([50.0, -4.0]));
    }
}
