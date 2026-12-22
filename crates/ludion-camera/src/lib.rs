//! Camera rigs: the [`CameraRig`] component and the pure pipeline that advances one a tick and
//! returns the camera pose.
//!
//! A rig poses the scene camera from data. [`step_rig`] runs the stages in a fixed order:
//!
//! 1. **snap or switch** — an implicit snap on the first tick (no `state.last_applied`) or after
//!    [`snap_rig`]; a write to `rig` since the last tick starts a timed blend from the current pose;
//! 2. **advance** (gameplay time only) — trauma decay, target velocity, look-ahead, the vertical
//!    anchor, the `track` pose projected onto a path, then the critically damped springs;
//! 3. **blend** — an interpolation from the frozen source pose to the live rig pose;
//! 4. **collision** — a sphere cast ([`RigCollision`]) from the pivot (the focus, on `track`) to the
//!    eye of the blended pose: a hit pulls the boom in at once, and it eases back out after a hold;
//! 5. **post-aim** — kick, roll and the field-of-view channels, then seeded trauma shake, on the
//!    output only; none feeds back into the state. [`resolved_camera`] reaches it, for the tick and
//!    for a presenter that latches fresher look.
//!
//! The `first_person` mode skips the path and the springs: the game writes look deltas
//! ([`add_look`]), the rig owns yaw and pitch, and [`CameraRig::aim`] reports the pre-shake aim.
//! `chase` and `follow` spring only a pivot toward the focus (look-ahead and anchor shared with
//! `track`) and hang the eye on a boom from it at unsprung angles: `chase` takes them from look
//! deltas, `follow` holds them fixed ([`orbit_eye`]). A game-written [`Framing`] moves the `chase`
//! and `follow` eye before collision, and `chase` can turn back behind the target's motion
//! ([`Recenter`]).
//!
//! The `pan` mode has no target: it looks down at a free focus point on a ground plane from a fixed
//! yaw and pitch ([`PanRig`]). The game writes a stick and zoom notches ([`add_pan`], [`add_zoom`]);
//! the rig scales pan by distance and sim time, clamps the zoom and the focus rectangle
//! ([`PanBounds`]), keeps the visible area inside another ([`PanLimits`]), and keeps focus and
//! distance in its state. With a cursor pixel
//! ([`set_pan_cursor`], [`drag_pan`]) zoom keeps the ground point under it fixed, and a held drag
//! keeps the grabbed point there. [`glide_pan`] asks for a ground point inside a screen rectangle
//! ([`ViewRect`]) and the focus glides to the nearest one that does it; the hand cancels the glide.
//! [`place_pan`] puts the view at a focus and distance at once. [`show_pan`] fits a world rectangle
//! inside a part of the screen, gliding or cutting, on a rig that zooms by height. `pan_xy` ([`PanXyRig`]) does the
//! same on an XY plane seen along -Z, and zooms the orthographic camera's visible height
//! ([`PanHeight`]), as `pan` does when it sets `view_height`. That height can zoom in steps
//! ([`PanSteps`]): chosen heights, or the whole pixel scales of a `pixels_per_unit`.
//!
//! The crate owns the types and the maths. The engine registers the component, resolves the target
//! and the path (a [`ludion_scene::PathSampler`]), calls [`step_rig`] and writes the result to the
//! camera's `Transform` and `Camera`. [`camera_relative`] maps a stick to world directions from the
//! rig's last posed yaw.
//!
//! Component state is `f32` with transcendentals through [`ludion_core::math`], so a rig's state
//! hashes and replays bit-exact across platforms.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod collision;
mod first_person;
mod orbit;
mod pan;
mod relative;
mod rig;
mod shake;
mod spring;
mod step;
mod steps;
mod track;
mod validate;
mod zone;

pub use collision::RigCollision;
pub use first_person::first_person_eye;
pub use orbit::orbit_eye;
pub use relative::{camera_relative, camera_relative_yaw};
pub use rig::{
    Aim, Blend, BlendCurve, BlendIn, CameraRig, ChaseRig, FirstPersonRig, FollowRig, Framing,
    KickConfig, LookAhead, PanBounds, PanGlide, PanGlideRequest, PanGlideZoom, PanHeight,
    PanLimits, PanMargin, PanPlace, PanRig, PanShowRequest, PanSteps, PanTravel, PanXyRig, Pose,
    Recenter, RigCollisionConfig, RigConfig, RigMode, RigState, ShakeConfig, Springs, TrackRig,
    VerticalAnchor, ViewRect, add_fov_kick, add_kick, add_look, add_look_counts, add_pan,
    add_trauma, add_zoom, drag_pan, glide_pan, look_from_counts, place_pan, set_look,
    set_pan_cursor, show_pan, snap_rig,
};
pub use step::{ResolvedCamera, RigInput, RigOutput, resolved_camera, step_rig};
pub use steps::{scale_height, whole_scale};
pub use track::{rig_focus, track_eye};
pub use validate::{invalid_config, invalid_field};
pub use zone::{CameraZone, resolve_zone};
