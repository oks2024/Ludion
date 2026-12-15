//! The `pan` pose: the eye on a boom from a free focus point on a ground plane, at a fixed authored
//! yaw and pitch.

use ludion_core::math::{powf, sin_cos};

use crate::orbit::orbit_eye;
use crate::relative::camera_relative_yaw;
use crate::rig::{Aim, PanRig, RigState};
use crate::spring::wrap180;

const DEG_TO_RAD: f32 = core::f32::consts::PI / 180.0;

/// The focus a rig entering `pan` without pan state starts on: the ground point under `aim`, else
/// the authored focus. A hit farther from the eye than a fully zoomed-out pan eye is from its focus
/// height (`distance_max / sin(pitch_deg)`) counts as none: a nearly level aim meets the ground
/// kilometres away.
pub(crate) fn entering_focus(pan: &PanRig, aim: Option<Aim>) -> [f32; 2] {
    aim.and_then(|aim| {
        let forward = aim.forward();
        let reach = pan.distance_max / sin_cos(pan.pitch_deg * DEG_TO_RAD).0;
        let along = (pan.ground_y - aim.eye[1]) / forward[1];
        (forward[1] < 0.0 && (0.0..=reach).contains(&along)).then(|| {
            [
                aim.eye[0] + forward[0] * along,
                aim.eye[2] + forward[2] * along,
            ]
        })
    })
    .filter(|hit| hit.iter().all(|v| v.is_finite()))
    .unwrap_or(pan.focus)
}

/// `distance` inside the zoom limits (`min` wins over a reversed range, which validation rejects).
fn clamp_distance(pan: &PanRig, distance: f32) -> f32 {
    distance.min(pan.distance_max).max(pan.distance_min)
}

/// `focus` inside the bounds rectangle, when there is one.
fn clamp_focus(pan: &PanRig, focus: [f32; 2]) -> [f32; 2] {
    pan.bounds.map_or(focus, |bounds| {
        [0, 1].map(|i| focus[i].min(bounds.max[i]).max(bounds.min[i]))
    })
}

/// Clamps `focus` and `distance` and puts the state's eye, yaw and pitch on them.
fn place(state: &mut RigState, pan: &PanRig, focus: [f32; 2], distance: f32) {
    let focus = clamp_focus(pan, focus);
    let distance = clamp_distance(pan, distance);
    state.pan_focus = Some(focus);
    state.pan_distance = Some(distance);
    state.yaw_deg = wrap180(pan.yaw_deg);
    state.pitch_deg = pan.pitch_deg;
    state.eye = orbit_eye(
        [focus[0], pan.ground_y, focus[1]],
        state.yaw_deg,
        state.pitch_deg,
        distance,
    );
}

/// The snap or switch into `pan`: a state already panning carries its focus and distance, any other
/// starts on the ground under `aim` at the authored distance.
pub(crate) fn rest(state: &mut RigState, pan: &PanRig, aim: Option<Aim>) {
    let focus = state.pan_focus.unwrap_or_else(|| entering_focus(pan, aim));
    let distance = state.pan_distance.unwrap_or(pan.distance);
    place(state, pan, focus, distance);
    state.eye_velocity = [0.0; 3];
    state.yaw_velocity = 0.0;
    state.pitch_velocity = 0.0;
    state.pivot = None;
    state.pivot_velocity = [0.0; 3];
}

/// One tick of the game's intents: the notches zoom, then the stick, mapped through `yaw_deg`, moves
/// the focus at `pan_speed` distances a second.
pub(crate) fn drive(
    state: &mut RigState,
    pan: &PanRig,
    stick: [f32; 2],
    notches: f32,
    yaw_deg: f32,
    dt: f32,
) {
    let zoomed = state.pan_distance.unwrap_or(pan.distance) * powf(1.0 - pan.zoom_step, notches);
    let distance = clamp_distance(pan, zoomed);
    let [x, _, z] = camera_relative_yaw(stick, yaw_deg);
    let reach = pan.pan_speed * distance * dt;
    let [fx, fz] = state.pan_focus.unwrap_or(pan.focus);
    place(state, pan, [fx + x * reach, fz + z * reach], distance);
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
        let mut state = RigState::default();
        // 1 degree down from 10 m meets the ground some 570 m out.
        rest(&mut state, &pan, aim([0.0, 10.0, 0.0], 1.0));
        assert_eq!(state.pan_focus, Some([50.0, -4.0]));
    }
}
