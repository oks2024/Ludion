//! Range rules for [`CameraRig`] (`L1304`): the document validator and the runtime check.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_ecs::SemanticValidate;
use serde_json::Value;

use crate::rig::{
    CameraRig, PanHeight, PanLimits, PanMargin, PanRig, PanSteps, PanXyRig, RigConfig, RigMode,
    ViewRect,
};

const NOT_NEGATIVE: &str = "must be a finite number, not negative";
const POSITIVE: &str = "must be a finite number above 0";
const FINITE: &str = "must be a finite number";
const FRACTION: &str = "must be at least 0 and below 1";
const NO_AREA: &str = "leaves no visible area: the two margins must add up to less than 1";
const INSIDE_PITCH: &str = "must be between -90 and 90 degrees, exclusive";

/// Every field of `config` that breaks a range rule, as `(JSON Pointer relative to the config, rule)`
/// in declaration order.
fn config_violations(config: &RigConfig) -> Vec<(&'static str, &'static str)> {
    let mut found = Vec::new();
    let mut non_negative = |pointer, value: f32| {
        if !value.is_finite() || value < 0.0 {
            found.push((pointer, NOT_NEGATIVE));
        }
    };
    non_negative(
        "/springs/position_half_life",
        config.springs.position_half_life,
    );
    non_negative(
        "/springs/rotation_half_life",
        config.springs.rotation_half_life,
    );
    non_negative("/look_ahead/distance", config.look_ahead.distance);
    non_negative("/look_ahead/half_life", config.look_ahead.half_life);
    non_negative("/vertical_anchor/up_slack", config.vertical_anchor.up_slack);
    non_negative(
        "/vertical_anchor/down_slack",
        config.vertical_anchor.down_slack,
    );
    non_negative(
        "/vertical_anchor/half_life",
        config.vertical_anchor.half_life,
    );
    non_negative("/blend_in/seconds", config.blend_in.seconds);
    let mut positive = |pointer, value: f32| {
        if !value.is_finite() || value <= 0.0 {
            found.push((pointer, POSITIVE));
        }
    };
    if let RigMode::Track(track) = &config.mode {
        positive("/mode/track/search_window", track.search_window);
    }
    positive("/look_ahead/full_speed", config.look_ahead.full_speed);
    let mut finite = |pointer, value: f32| {
        if !value.is_finite() {
            found.push((pointer, FINITE));
        }
    };
    match &config.mode {
        RigMode::Track(track) => {
            for (axis, value) in track.offset.into_iter().enumerate() {
                finite(
                    [
                        "/mode/track/offset/0",
                        "/mode/track/offset/1",
                        "/mode/track/offset/2",
                    ][axis],
                    value,
                );
            }
        }
        RigMode::FirstPerson(fp) => {
            for (axis, value) in fp.eye_offset.into_iter().enumerate() {
                finite(
                    [
                        "/mode/first_person/eye_offset/0",
                        "/mode/first_person/eye_offset/1",
                        "/mode/first_person/eye_offset/2",
                    ][axis],
                    value,
                );
            }
        }
        RigMode::Chase(_) | RigMode::Follow(_) | RigMode::Pan(_) | RigMode::PanXy(_) => {}
    }
    for (axis, value) in config.focus_offset.into_iter().enumerate() {
        finite(
            ["/focus_offset/0", "/focus_offset/1", "/focus_offset/2"][axis],
            value,
        );
    }
    if let RigMode::FirstPerson(fp) = &config.mode {
        if !(fp.pitch_limit_deg > 0.0 && fp.pitch_limit_deg < 90.0) {
            found.push((
                "/mode/first_person/pitch_limit_deg",
                "must be between 0 and 90 degrees, exclusive",
            ));
        }
        if fp.enter_pitch_deg.is_some_and(|v| !v.is_finite()) {
            found.push(("/mode/first_person/enter_pitch_deg", FINITE));
        }
    }
    let inside_pitch = |v: f32| v > -90.0 && v < 90.0;
    match &config.mode {
        RigMode::Chase(chase) => {
            if !(chase.distance.is_finite() && chase.distance > 0.0) {
                found.push(("/mode/chase/distance", POSITIVE));
            }
            if !chase.pitch_min_deg.is_finite() || !inside_pitch(chase.pitch_min_deg) {
                found.push(("/mode/chase/pitch_min_deg", INSIDE_PITCH));
            }
            if !chase.pitch_max_deg.is_finite() || !inside_pitch(chase.pitch_max_deg) {
                found.push(("/mode/chase/pitch_max_deg", INSIDE_PITCH));
            } else if chase.pitch_max_deg < chase.pitch_min_deg {
                found.push((
                    "/mode/chase/pitch_max_deg",
                    "must be at least `pitch_min_deg`",
                ));
            }
            if !chase.pitch_deg.is_finite() {
                found.push(("/mode/chase/pitch_deg", FINITE));
            }
            if chase.yaw_deg.is_some_and(|v| !v.is_finite()) {
                found.push(("/mode/chase/yaw_deg", FINITE));
            }
        }
        RigMode::Follow(follow) => {
            if !(follow.distance.is_finite() && follow.distance > 0.0) {
                found.push(("/mode/follow/distance", POSITIVE));
            }
            if !follow.pitch_deg.is_finite() || !inside_pitch(follow.pitch_deg) {
                found.push(("/mode/follow/pitch_deg", INSIDE_PITCH));
            }
            if !follow.yaw_deg.is_finite() {
                found.push(("/mode/follow/yaw_deg", FINITE));
            }
        }
        RigMode::Pan(pan) => pan_violations(pan, &mut found),
        RigMode::PanXy(xy) => pan_xy_violations(xy, &mut found),
        RigMode::Track(_) | RigMode::FirstPerson(_) => {}
    }
    if let Some(fov) = config.fov_y_deg
        && !(fov.is_finite() && fov > 0.0 && fov < 180.0)
    {
        found.push(("/fov_y_deg", "must be between 0 and 180 degrees, exclusive"));
    }
    let collision = &config.collision;
    if !(collision.radius.is_finite() && collision.radius > 0.0) {
        found.push(("/collision/radius", POSITIVE));
    }
    for (pointer, value) in [
        ("/collision/min_distance", collision.min_distance),
        ("/collision/skin", collision.skin),
        ("/collision/recover_delay", collision.recover_delay),
        ("/collision/recover_half_life", collision.recover_half_life),
    ] {
        if !value.is_finite() || value < 0.0 {
            found.push((pointer, NOT_NEGATIVE));
        }
    }
    if let RigMode::Chase(chase) = &config.mode {
        let recenter = &chase.recenter;
        for (pointer, value) in [
            ("/mode/chase/recenter/delay", recenter.delay),
            ("/mode/chase/recenter/half_life", recenter.half_life),
            ("/mode/chase/recenter/min_speed", recenter.min_speed),
        ] {
            if !value.is_finite() || value < 0.0 {
                found.push((pointer, NOT_NEGATIVE));
            }
        }
    }
    found
}

/// The `pan` mode's range rules, appended to `found`.
fn pan_violations(pan: &PanRig, found: &mut Vec<(&'static str, &'static str)>) {
    if !(pan.pitch_deg > 0.0 && pan.pitch_deg < 90.0) {
        found.push((
            "/mode/pan/pitch_deg",
            "must be between 0 and 90 degrees, exclusive",
        ));
    }
    for (pointer, value) in [
        ("/mode/pan/yaw_deg", pan.yaw_deg),
        ("/mode/pan/focus/0", pan.focus[0]),
        ("/mode/pan/focus/1", pan.focus[1]),
        ("/mode/pan/ground_y", pan.ground_y),
    ] {
        if !value.is_finite() {
            found.push((pointer, FINITE));
        }
    }
    for (pointer, value) in [
        ("/mode/pan/distance", pan.distance),
        ("/mode/pan/distance_min", pan.distance_min),
    ] {
        if !(value.is_finite() && value > 0.0) {
            found.push((pointer, POSITIVE));
        }
    }
    if !pan.distance_max.is_finite() {
        found.push(("/mode/pan/distance_max", FINITE));
    } else if pan.distance_max < pan.distance_min {
        found.push(("/mode/pan/distance_max", "must be at least `distance_min`"));
    }
    if !(pan.pan_speed.is_finite() && pan.pan_speed >= 0.0) {
        found.push(("/mode/pan/pan_speed", NOT_NEGATIVE));
    }
    if !(pan.zoom_step >= 0.0 && pan.zoom_step < 1.0) {
        found.push(("/mode/pan/zoom_step", "must be at least 0 and below 1"));
    }
    if !(pan.glide_half_life.is_finite() && pan.glide_half_life >= 0.0) {
        found.push(("/mode/pan/glide_half_life", NOT_NEGATIVE));
    }
    if let Some(height) = &pan.view_height {
        height_violations(
            height,
            [
                "/mode/pan/view_height/start",
                "/mode/pan/view_height/min",
                "/mode/pan/view_height/max",
                "/mode/pan/view_height/steps/heights",
                "/mode/pan/view_height/steps/pixels_per_unit",
            ],
            found,
        );
    }
    bounds_violations(
        pan.bounds.map(|b| (b.min, b.max)),
        ["/mode/pan/bounds/min/0", "/mode/pan/bounds/min/1"],
        ["/mode/pan/bounds/max/0", "/mode/pan/bounds/max/1"],
        found,
    );
    limits_violations(
        pan.limits.as_ref(),
        ["/mode/pan/limits/min/0", "/mode/pan/limits/min/1"],
        ["/mode/pan/limits/max/0", "/mode/pan/limits/max/1"],
        [
            "/mode/pan/limits/margin/left",
            "/mode/pan/limits/margin/top",
            "/mode/pan/limits/margin/right",
            "/mode/pan/limits/margin/bottom",
        ],
        found,
    );
}

/// The `pan_xy` mode's range rules, appended to `found`.
fn pan_xy_violations(xy: &PanXyRig, found: &mut Vec<(&'static str, &'static str)>) {
    for (pointer, value) in [
        ("/mode/pan_xy/focus/0", xy.focus[0]),
        ("/mode/pan_xy/focus/1", xy.focus[1]),
        ("/mode/pan_xy/plane_z", xy.plane_z),
    ] {
        if !value.is_finite() {
            found.push((pointer, FINITE));
        }
    }
    height_violations(
        &xy.view_height,
        [
            "/mode/pan_xy/view_height/start",
            "/mode/pan_xy/view_height/min",
            "/mode/pan_xy/view_height/max",
            "/mode/pan_xy/view_height/steps/heights",
            "/mode/pan_xy/view_height/steps/pixels_per_unit",
        ],
        found,
    );
    if !(xy.eye_distance.is_finite() && xy.eye_distance > 0.0) {
        found.push(("/mode/pan_xy/eye_distance", POSITIVE));
    }
    if !(xy.pan_speed.is_finite() && xy.pan_speed >= 0.0) {
        found.push(("/mode/pan_xy/pan_speed", NOT_NEGATIVE));
    }
    if !(xy.zoom_step >= 0.0 && xy.zoom_step < 1.0) {
        found.push(("/mode/pan_xy/zoom_step", "must be at least 0 and below 1"));
    }
    if !(xy.glide_half_life.is_finite() && xy.glide_half_life >= 0.0) {
        found.push(("/mode/pan_xy/glide_half_life", NOT_NEGATIVE));
    }
    bounds_violations(
        xy.bounds.map(|b| (b.min, b.max)),
        ["/mode/pan_xy/bounds/min/0", "/mode/pan_xy/bounds/min/1"],
        ["/mode/pan_xy/bounds/max/0", "/mode/pan_xy/bounds/max/1"],
        found,
    );
    limits_violations(
        xy.limits.as_ref(),
        ["/mode/pan_xy/limits/min/0", "/mode/pan_xy/limits/min/1"],
        ["/mode/pan_xy/limits/max/0", "/mode/pan_xy/limits/max/1"],
        [
            "/mode/pan_xy/limits/margin/left",
            "/mode/pan_xy/limits/margin/top",
            "/mode/pan_xy/limits/margin/right",
            "/mode/pan_xy/limits/margin/bottom",
        ],
        found,
    );
}

/// The rules of a visible-height range, at the pointers of `start`, `min`, `max` and the two forms
/// of `steps`.
fn height_violations(
    height: &PanHeight,
    [start_at, min_at, max_at, heights_at, ppu_at]: [&'static str; 5],
    found: &mut Vec<(&'static str, &'static str)>,
) {
    for (pointer, value) in [(start_at, height.start), (min_at, height.min)] {
        if !(value.is_finite() && value > 0.0) {
            found.push((pointer, POSITIVE));
        }
    }
    if !height.max.is_finite() {
        found.push((max_at, FINITE));
    } else if height.max < height.min {
        found.push((max_at, "must be at least `min`"));
    }
    match &height.steps {
        Some(PanSteps::Heights(steps)) => {
            let outside = |h: &f32| !(h.is_finite() && *h >= height.min && *h <= height.max);
            let rule = if steps.is_empty() {
                Some("must hold at least one height")
            } else if steps.iter().any(outside) {
                Some("must hold only finite heights inside `min`..`max`")
            } else if steps.windows(2).any(|pair| pair[1] <= pair[0]) {
                Some("must be in ascending order, each height above the one before")
            } else {
                None
            };
            found.extend(rule.map(|rule| (heights_at, rule)));
        }
        Some(PanSteps::PixelsPerUnit(ppu)) => {
            if !(ppu.is_finite() && *ppu > 0.0) {
                found.push((ppu_at, POSITIVE));
            }
        }
        None => {}
    }
}

/// The rules of a rectangle of the focus plane, given as its `(min, max)`.
fn bounds_violations(
    rectangle: Option<([f32; 2], [f32; 2])>,
    min_at: [&'static str; 2],
    max_at: [&'static str; 2],
    found: &mut Vec<(&'static str, &'static str)>,
) {
    let Some((lowest, highest)) = rectangle else {
        return;
    };
    for axis in 0..2 {
        let (min, max) = (lowest[axis], highest[axis]);
        if !min.is_finite() {
            found.push((min_at[axis], FINITE));
        }
        if !max.is_finite() {
            found.push((max_at[axis], FINITE));
        } else if max < min {
            found.push((max_at[axis], "must be at least `min`"));
        }
    }
}

/// The rules of the visible-area limits, the margins at the pointers of `left`, `top`, `right` and
/// `bottom`.
fn limits_violations(
    limits: Option<&PanLimits>,
    min_at: [&'static str; 2],
    max_at: [&'static str; 2],
    [left_at, top_at, right_at, bottom_at]: [&'static str; 4],
    found: &mut Vec<(&'static str, &'static str)>,
) {
    let Some(limits) = limits else {
        return;
    };
    bounds_violations(Some((limits.min, limits.max)), min_at, max_at, found);
    let PanMargin {
        left,
        top,
        right,
        bottom,
    } = limits.margin;
    let fraction = |value: f32| (0.0..1.0).contains(&value);
    for (pointer, value) in [
        (left_at, left),
        (top_at, top),
        (right_at, right),
        (bottom_at, bottom),
    ] {
        if !fraction(value) {
            found.push((pointer, FRACTION));
        }
    }
    for (pointer, near, far) in [(right_at, left, right), (bottom_at, top, bottom)] {
        if fraction(near) && fraction(far) && near + far >= 1.0 {
            found.push((pointer, NO_AREA));
        }
    }
}

/// The rules of the `rect` of the request at `/{request}`.
fn view_rect_violations(request: &str, rect: &ViewRect, found: &mut Vec<(String, &'static str)>) {
    let (min, max) = (rect.min, rect.max);
    for axis in 0..2 {
        for (name, value) in [("min", min[axis]), ("max", max[axis])] {
            if !(0.0..=1.0).contains(&value) {
                found.push((
                    format!("/{request}/rect/{name}/{axis}"),
                    "must be between 0 and 1",
                ));
            }
        }
        if min[axis] > max[axis] {
            found.push((
                format!("/{request}/rect/max/{axis}"),
                "must be at least `min`",
            ));
        }
    }
}

/// Every field of `rig` that breaks a range rule, as `(JSON Pointer, rule)` in declaration order.
fn violations(rig: &CameraRig) -> Vec<(String, &'static str)> {
    let mut found: Vec<(String, &'static str)> = config_violations(&rig.rig)
        .into_iter()
        .map(|(pointer, rule)| (format!("/rig{pointer}"), rule))
        .collect();
    let mut non_negative = |pointer: String, value: f32| {
        if !value.is_finite() || value < 0.0 {
            found.push((pointer, NOT_NEGATIVE));
        }
    };
    non_negative(
        "/shake/decay_per_second".to_string(),
        rig.shake.decay_per_second,
    );
    for (axis, value) in rig.shake.max_offset.into_iter().enumerate() {
        non_negative(format!("/shake/max_offset/{axis}"), value);
    }
    for (axis, value) in rig.shake.max_angle_deg.into_iter().enumerate() {
        non_negative(format!("/shake/max_angle_deg/{axis}"), value);
    }
    for (pointer, value) in [
        ("/shake/frequency", rig.shake.frequency),
        ("/shake/exponent", rig.shake.exponent),
    ] {
        if !value.is_finite() || value <= 0.0 {
            found.push((pointer.to_string(), POSITIVE));
        }
    }
    for (axis, value) in rig.look_deg.into_iter().enumerate() {
        if !value.is_finite() {
            found.push((format!("/look_deg/{axis}"), FINITE));
        }
    }
    for (axis, value) in rig.pan.into_iter().enumerate() {
        if !value.is_finite() {
            found.push((format!("/pan/{axis}"), FINITE));
        }
    }
    if !rig.zoom_notches.is_finite() {
        found.push(("/zoom_notches".to_string(), FINITE));
    }
    for (axis, value) in rig.cursor.into_iter().flatten().enumerate() {
        if !value.is_finite() {
            found.push((format!("/cursor/{axis}"), FINITE));
        }
    }
    if let Some(at) = &rig.place {
        for (axis, value) in at.focus.into_iter().enumerate() {
            if !value.is_finite() {
                found.push((format!("/place/focus/{axis}"), FINITE));
            }
        }
        if at.distance.is_some_and(|d| !d.is_finite()) {
            found.push(("/place/distance".to_string(), FINITE));
        }
    }
    if let Some(glide) = &rig.glide {
        for (axis, value) in glide.point.into_iter().enumerate() {
            if !value.is_finite() {
                found.push((format!("/glide/point/{axis}"), FINITE));
            }
        }
        view_rect_violations("glide", &glide.rect, &mut found);
    }
    if let Some(show) = &rig.show {
        for axis in 0..2 {
            let (min, max) = (show.min[axis], show.max[axis]);
            if !min.is_finite() {
                found.push((format!("/show/min/{axis}"), FINITE));
            }
            if !max.is_finite() {
                found.push((format!("/show/max/{axis}"), FINITE));
            } else if max < min {
                found.push((format!("/show/max/{axis}"), "must be at least `min`"));
            }
        }
        view_rect_violations("show", &show.rect, &mut found);
    }
    for (pointer, value) in [
        ("/kick/half_life", rig.kick.half_life),
        ("/kick/fov_half_life", rig.kick.fov_half_life),
    ] {
        if !value.is_finite() || value < 0.0 {
            found.push((pointer.to_string(), NOT_NEGATIVE));
        }
    }
    for (axis, value) in rig.kick_deg.into_iter().enumerate() {
        if !value.is_finite() {
            found.push((format!("/kick_deg/{axis}"), FINITE));
        }
    }
    for (pointer, value) in [
        ("/look_deg_per_count", rig.look_deg_per_count),
        ("/fov_kick_deg", rig.fov_kick_deg),
        ("/roll_deg", rig.roll_deg),
        ("/fov_offset_deg", rig.fov_offset_deg),
    ] {
        if !value.is_finite() {
            found.push((pointer.to_string(), FINITE));
        }
    }
    let framing = &rig.framing;
    for (pointer, value) in [
        ("/framing/weight", framing.weight),
        ("/framing/yaw_offset_deg", framing.yaw_offset_deg),
        ("/framing/pitch_offset_deg", framing.pitch_offset_deg),
    ] {
        if !value.is_finite() {
            found.push((pointer.to_string(), FINITE));
        }
    }
    for (axis, value) in framing.pivot_offset.into_iter().enumerate() {
        if !value.is_finite() {
            found.push((format!("/framing/pivot_offset/{axis}"), FINITE));
        }
    }
    if framing
        .distance
        .is_some_and(|v| !(v.is_finite() && v > 0.0))
    {
        found.push(("/framing/distance".to_string(), POSITIVE));
    }
    if !framing.half_life.is_finite() || framing.half_life < 0.0 {
        found.push(("/framing/half_life".to_string(), NOT_NEGATIVE));
    }
    if !(0.0..=1.0).contains(&rig.trauma) {
        found.push(("/trauma".to_string(), "must be between 0 and 1"));
    }
    found
}

/// The first field of `config` that breaks a range rule, as `(JSON Pointer relative to the config,
/// rule)`. For a game that embeds a [`RigConfig`] in its own component.
pub fn invalid_config(config: &RigConfig) -> Option<(&'static str, &'static str)> {
    config_violations(config).into_iter().next()
}

/// The first field of `rig` that breaks a range rule, as `(JSON Pointer, rule)`. The runtime check
/// for a rig built in Rust (`L1304`); the document validator reports every field.
pub fn invalid_field(rig: &CameraRig) -> Option<(String, &'static str)> {
    violations(rig).into_iter().next()
}

fn diagnostic(what: &str, pointer: &str, rule: &str) -> Diagnostic {
    Diagnostic::new(
        code::CAMERA_RIG_INVALID,
        format!("`{what}` `{pointer}` {rule}"),
    )
    .with_path(pointer.to_string())
    .with_help(
        "keep half-lives, slacks and shake limits non-negative, `search_window`, \
         `full_speed`, `frequency` and `exponent` above 0, `fov_y_deg` inside (0, 180) \
         `trauma` in [0, 1], `pitch_limit_deg` inside (0, 90), a `chase` or `follow` `distance` \
         above 0, their pitches inside (-90, 90) with `pitch_min_deg` <= `pitch_max_deg`, and \
         `eye_offset`, `enter_pitch_deg`, chase and follow `yaw_deg` and `pitch_deg`, `look_deg`, \
         `look_deg_per_count`, `kick_deg`, `fov_kick_deg`, `roll_deg` and `fov_offset_deg` finite, \
         `collision.radius` and `framing.distance` above 0, the other `collision`, `recenter` and \
         `framing.half_life` fields non-negative, and `framing.weight` and its offsets finite; for \
         `pan`, `pitch_deg` inside (0, 90), `distance` and `distance_min` above 0, `distance_max` \
         at least `distance_min`, `pan_speed` non-negative, `zoom_step` in [0, 1), `glide_half_life` \
         non-negative, `bounds.min` <= `bounds.max`, `limits.min` <= `limits.max`, each \
         `limits.margin` side in [0, 1) with `left` + `right` and `top` + `bottom` below 1, a \
         `glide` or `show` rect inside [0, 1] with `min` <= `max`, `show.min` <= `show.max`, and `yaw_deg`, `focus`, `ground_y`, \
         `bounds`, `limits`, `pan`, `zoom_notches`, `cursor`, the `glide` point, the `show` \
         corners and the `place` focus and distance finite; for `pan_xy` and `pan.view_height`, `view_height.start`, \
         `view_height.min` and `eye_distance` above 0, `view_height.max` at least `view_height.min`, \
         `view_height.steps.heights` at least one height, each inside `min`..`max` and above the one before, \
         `view_height.steps.pixels_per_unit` above 0, `focus` and \
         `plane_z` finite, and the rest as for `pan`",
    )
}

impl SemanticValidate for RigConfig {
    /// Rejects every out-of-range field (`L1304`) at its pointer relative to the config, which a
    /// component embedding one nests under its own field name. A value that does not deserialize is
    /// left to the schema.
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let Ok(config) = serde_json::from_value::<RigConfig>(value.clone()) else {
            return Vec::new();
        };
        config_violations(&config)
            .into_iter()
            .map(|(pointer, rule)| diagnostic("RigConfig", pointer, rule))
            .collect()
    }
}

impl SemanticValidate for CameraRig {
    /// Rejects every out-of-range field (`L1304`) at its pointer under `/rig/…` or `/shake/…`:
    /// half-lives, `look_ahead.distance`, slacks, `blend_in.seconds`, `decay_per_second` and the shake
    /// maxima negative or not finite; `search_window`, `full_speed`, `frequency`, `exponent` not
    /// positive; `kick` half-lives negative or not finite; offsets, `look_deg`, `look_deg_per_count`, `kick_deg`, `fov_kick_deg`,
    /// `roll_deg` and `fov_offset_deg` not finite; `pitch_limit_deg` outside `(0, 90)`; a `chase`
    /// or `follow` `distance` not positive, their pitches outside `(-90, 90)`, `pitch_max_deg`
    /// below `pitch_min_deg`; `enter_pitch_deg` and their yaws not finite; `fov_y_deg`
    /// outside `(0, 180)`; `trauma` outside `[0, 1]`; `collision.radius` or `framing.distance` not
    /// positive; the other `collision` fields, the `recenter` fields and `framing.half_life`
    /// negative or not finite; `framing.weight` and its offsets not finite; `pan` `pitch_deg` outside
    /// `(0, 90)`, `distance` or `distance_min` not positive, `distance_max` below `distance_min`,
    /// `pan_speed` negative, `zoom_step` outside `[0, 1)`, `glide_half_life` negative, `bounds.min`
    /// above `bounds.max`, `limits.min` above `limits.max`, a `limits.margin` side outside `[0, 1)`
    /// or two opposite ones adding up to 1 or more, its other fields, `pan`, `zoom_notches`,
    /// `cursor`, the `glide` point, the `show` corners and the `place` focus and distance not finite;
    /// `show.min` above `show.max`; a `glide` or `show` rect outside `[0, 1]` or with `min` above
    /// `max`. A value that does not deserialize is left to
    /// the schema.
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let Ok(rig) = serde_json::from_value::<CameraRig>(value.clone()) else {
            return Vec::new();
        };
        violations(&rig)
            .into_iter()
            .map(|(pointer, rule)| diagnostic("CameraRig", &pointer, rule))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pointers(value: Value) -> Vec<(String, Option<String>)> {
        CameraRig::validate_semantics(&value)
            .into_iter()
            .map(|d| (d.code.as_str().to_string(), d.path))
            .collect()
    }

    #[test]
    fn defaults_validate_clean() {
        assert!(CameraRig::validate_semantics(&json!({})).is_empty());
        assert!(invalid_field(&CameraRig::default()).is_none());
    }

    #[test]
    fn each_bad_field_names_its_pointer() {
        for (value, pointer) in [
            (
                json!({"rig": {"springs": {"position_half_life": -0.1}}}),
                "/rig/springs/position_half_life",
            ),
            (
                json!({"rig": {"springs": {"rotation_half_life": -1.0}}}),
                "/rig/springs/rotation_half_life",
            ),
            (
                json!({"rig": {"look_ahead": {"distance": -1.0}}}),
                "/rig/look_ahead/distance",
            ),
            (
                json!({"rig": {"look_ahead": {"half_life": -1.0}}}),
                "/rig/look_ahead/half_life",
            ),
            (
                json!({"rig": {"look_ahead": {"full_speed": 0.0}}}),
                "/rig/look_ahead/full_speed",
            ),
            (
                json!({"rig": {"vertical_anchor": {"up_slack": -1.0}}}),
                "/rig/vertical_anchor/up_slack",
            ),
            (
                json!({"rig": {"vertical_anchor": {"down_slack": -1.0}}}),
                "/rig/vertical_anchor/down_slack",
            ),
            (
                json!({"rig": {"vertical_anchor": {"half_life": -1.0}}}),
                "/rig/vertical_anchor/half_life",
            ),
            (
                json!({"rig": {"blend_in": {"seconds": -1.0}}}),
                "/rig/blend_in/seconds",
            ),
            (
                json!({"rig": {"mode": {"track": {"search_window": 0.0}}}}),
                "/rig/mode/track/search_window",
            ),
            (
                json!({"rig": {"mode": {"first_person": {"pitch_limit_deg": 90.0}}}}),
                "/rig/mode/first_person/pitch_limit_deg",
            ),
            (
                json!({"rig": {"mode": {"first_person": {"pitch_limit_deg": 0.0}}}}),
                "/rig/mode/first_person/pitch_limit_deg",
            ),
            (
                json!({"rig": {"mode": {"chase": {"distance": 0.0}}}}),
                "/rig/mode/chase/distance",
            ),
            (
                json!({"rig": {"mode": {"chase": {"pitch_min_deg": -90.0}}}}),
                "/rig/mode/chase/pitch_min_deg",
            ),
            (
                json!({"rig": {"mode": {"chase": {"pitch_max_deg": 90.0}}}}),
                "/rig/mode/chase/pitch_max_deg",
            ),
            (
                json!({"rig": {"mode": {"chase": {"pitch_min_deg": 10.0, "pitch_max_deg": 5.0}}}}),
                "/rig/mode/chase/pitch_max_deg",
            ),
            (
                json!({"rig": {"mode": {"follow": {"distance": -1.0}}}}),
                "/rig/mode/follow/distance",
            ),
            (
                json!({"rig": {"mode": {"follow": {"pitch_deg": 90.0}}}}),
                "/rig/mode/follow/pitch_deg",
            ),
            (json!({"rig": {"fov_y_deg": 0.0}}), "/rig/fov_y_deg"),
            (json!({"rig": {"fov_y_deg": 180.0}}), "/rig/fov_y_deg"),
            (
                json!({"shake": {"decay_per_second": -1.0}}),
                "/shake/decay_per_second",
            ),
            (
                json!({"shake": {"max_offset": [0.0, -1.0, 0.0]}}),
                "/shake/max_offset/1",
            ),
            (
                json!({"shake": {"max_angle_deg": [0.0, 0.0, -1.0]}}),
                "/shake/max_angle_deg/2",
            ),
            (json!({"shake": {"frequency": 0.0}}), "/shake/frequency"),
            (json!({"shake": {"exponent": -2.0}}), "/shake/exponent"),
            (json!({"kick": {"half_life": -0.1}}), "/kick/half_life"),
            (
                json!({"kick": {"fov_half_life": -0.1}}),
                "/kick/fov_half_life",
            ),
            (json!({"trauma": 1.5}), "/trauma"),
            (json!({"trauma": -0.1}), "/trauma"),
        ] {
            assert_eq!(
                pointers(value.clone()),
                vec![("L1304".to_string(), Some(pointer.to_string()))],
                "{value}"
            );
        }
    }

    #[test]
    fn a_non_finite_field_is_refused_in_rust() {
        let mut rig = CameraRig::default();
        rig.rig.springs.position_half_life = f32::NAN;
        assert_eq!(
            invalid_field(&rig).map(|(pointer, _)| pointer).as_deref(),
            Some("/rig/springs/position_half_life")
        );
        let mut rig = CameraRig::default();
        rig.rig.focus_offset = [0.0, f32::INFINITY, 0.0];
        assert_eq!(
            invalid_field(&rig).map(|(pointer, _)| pointer).as_deref(),
            Some("/rig/focus_offset/1")
        );
        let mut rig = CameraRig::default();
        rig.rig.mode = RigMode::Track(crate::TrackRig {
            offset: [f32::NAN, 0.0, 0.0],
            ..Default::default()
        });
        assert_eq!(
            invalid_field(&rig).map(|(pointer, _)| pointer).as_deref(),
            Some("/rig/mode/track/offset/0")
        );
    }

    #[test]
    fn first_person_fields_are_checked_in_rust() {
        let mut rig = CameraRig::default();
        rig.rig.mode = RigMode::FirstPerson(crate::FirstPersonRig {
            eye_offset: [0.0, f32::NAN, 0.0],
            ..Default::default()
        });
        assert_eq!(
            invalid_field(&rig).map(|(pointer, _)| pointer).as_deref(),
            Some("/rig/mode/first_person/eye_offset/1")
        );
        let rig = CameraRig {
            look_deg: [0.0, f32::INFINITY],
            ..CameraRig::default()
        };
        assert_eq!(
            invalid_field(&rig).map(|(pointer, _)| pointer).as_deref(),
            Some("/look_deg/1")
        );
        for (rig, pointer) in [
            (
                CameraRig {
                    kick_deg: [0.0, 0.0, f32::NAN],
                    ..CameraRig::default()
                },
                "/kick_deg/2",
            ),
            (
                CameraRig {
                    fov_kick_deg: f32::INFINITY,
                    ..CameraRig::default()
                },
                "/fov_kick_deg",
            ),
            (
                CameraRig {
                    roll_deg: f32::NAN,
                    ..CameraRig::default()
                },
                "/roll_deg",
            ),
            (
                CameraRig {
                    fov_offset_deg: f32::NAN,
                    ..CameraRig::default()
                },
                "/fov_offset_deg",
            ),
        ] {
            assert_eq!(
                invalid_field(&rig).map(|(pointer, _)| pointer).as_deref(),
                Some(pointer)
            );
        }
    }

    #[test]
    fn collision_framing_and_recenter_fields_name_their_pointers() {
        for (value, pointer) in [
            (
                json!({"rig": {"collision": {"radius": 0.0}}}),
                "/rig/collision/radius",
            ),
            (
                json!({"rig": {"collision": {"min_distance": -1.0}}}),
                "/rig/collision/min_distance",
            ),
            (
                json!({"rig": {"collision": {"skin": -1.0}}}),
                "/rig/collision/skin",
            ),
            (
                json!({"rig": {"collision": {"recover_delay": -1.0}}}),
                "/rig/collision/recover_delay",
            ),
            (
                json!({"rig": {"collision": {"recover_half_life": -1.0}}}),
                "/rig/collision/recover_half_life",
            ),
            (
                json!({"rig": {"mode": {"chase": {"recenter": {"delay": -1.0}}}}}),
                "/rig/mode/chase/recenter/delay",
            ),
            (
                json!({"rig": {"mode": {"chase": {"recenter": {"half_life": -1.0}}}}}),
                "/rig/mode/chase/recenter/half_life",
            ),
            (
                json!({"rig": {"mode": {"chase": {"recenter": {"min_speed": -1.0}}}}}),
                "/rig/mode/chase/recenter/min_speed",
            ),
            (json!({"framing": {"distance": 0.0}}), "/framing/distance"),
            (
                json!({"framing": {"half_life": -1.0}}),
                "/framing/half_life",
            ),
        ] {
            assert_eq!(
                pointers(value.clone())
                    .first()
                    .and_then(|(_, p)| p.as_deref()),
                Some(pointer),
                "{value}"
            );
        }
        for (framing, pointer) in [
            (
                crate::Framing {
                    weight: f32::NAN,
                    ..Default::default()
                },
                "/framing/weight",
            ),
            (
                crate::Framing {
                    pivot_offset: [0.0, f32::INFINITY, 0.0],
                    ..Default::default()
                },
                "/framing/pivot_offset/1",
            ),
            (
                crate::Framing {
                    yaw_offset_deg: f32::NAN,
                    ..Default::default()
                },
                "/framing/yaw_offset_deg",
            ),
            (
                crate::Framing {
                    pitch_offset_deg: f32::NAN,
                    ..Default::default()
                },
                "/framing/pitch_offset_deg",
            ),
        ] {
            let rig = CameraRig {
                framing,
                ..CameraRig::default()
            };
            assert_eq!(
                invalid_field(&rig).map(|(pointer, _)| pointer).as_deref(),
                Some(pointer)
            );
        }
    }

    #[test]
    fn boom_fields_are_checked_in_rust() {
        let chase = |chase: crate::ChaseRig| {
            let mut rig = CameraRig::default();
            rig.rig.mode = RigMode::Chase(chase);
            invalid_field(&rig).map(|(pointer, _)| pointer)
        };
        let base = crate::ChaseRig::default;
        assert_eq!(
            chase(crate::ChaseRig {
                pitch_deg: f32::NAN,
                ..base()
            })
            .as_deref(),
            Some("/rig/mode/chase/pitch_deg")
        );
        assert_eq!(
            chase(crate::ChaseRig {
                yaw_deg: Some(f32::INFINITY),
                ..base()
            })
            .as_deref(),
            Some("/rig/mode/chase/yaw_deg")
        );
        let mut rig = CameraRig::default();
        rig.rig.mode = RigMode::Follow(crate::FollowRig {
            yaw_deg: f32::NAN,
            ..Default::default()
        });
        assert_eq!(
            invalid_field(&rig).map(|(pointer, _)| pointer).as_deref(),
            Some("/rig/mode/follow/yaw_deg")
        );
        rig.rig.mode = RigMode::FirstPerson(crate::FirstPersonRig {
            enter_pitch_deg: Some(f32::NAN),
            ..Default::default()
        });
        assert_eq!(
            invalid_field(&rig).map(|(pointer, _)| pointer).as_deref(),
            Some("/rig/mode/first_person/enter_pitch_deg")
        );
    }

    fn glide(point: [f32; 2], min: [f32; 2], max: [f32; 2]) -> crate::PanGlideRequest {
        crate::PanGlideRequest {
            point,
            rect: crate::ViewRect { min, max },
        }
    }

    fn show(min: [f32; 2], max: [f32; 2], lo: [f32; 2], hi: [f32; 2]) -> crate::PanShowRequest {
        crate::PanShowRequest {
            min,
            max,
            rect: crate::ViewRect { min: lo, max: hi },
            travel: crate::PanTravel::Glide,
        }
    }

    #[test]
    fn zoom_steps_are_checked_in_both_modes() {
        let height = |steps: Value| json!({"start": 12.0, "min": 4.0, "max": 40.0, "steps": steps});
        for mode in ["pan", "pan_xy"] {
            let found = |steps: Value| {
                let value = json!({"rig": {"mode": {mode: {"view_height": height(steps)}}}});
                pointers(value)
                    .into_iter()
                    .map(|(_, path)| path.expect("a pointer"))
                    .collect::<Vec<_>>()
            };
            for steps in [
                json!({"heights": [4.0, 8.0, 40.0]}),
                json!({"heights": [10.0]}),
                json!({"pixels_per_unit": 16.0}),
            ] {
                assert!(found(steps.clone()).is_empty(), "{mode} {steps}");
            }
            for (steps, form) in [
                (json!({"heights": []}), "heights"),
                (json!({"heights": [3.0, 8.0]}), "heights"),
                (json!({"heights": [8.0, 41.0]}), "heights"),
                (json!({"heights": [8.0, 8.0]}), "heights"),
                (json!({"heights": [16.0, 8.0]}), "heights"),
                (json!({"pixels_per_unit": 0.0}), "pixels_per_unit"),
                (json!({"pixels_per_unit": -16.0}), "pixels_per_unit"),
            ] {
                let at = format!("/rig/mode/{mode}/view_height/steps/{form}");
                assert_eq!(found(steps.clone()), [at], "{steps}");
            }
        }
        // JSON has no NaN or infinity: a rig built in Rust does.
        for (steps, form) in [
            (PanSteps::Heights(vec![8.0, f32::NAN]), "heights"),
            (PanSteps::PixelsPerUnit(f32::INFINITY), "pixels_per_unit"),
        ] {
            let mut xy = PanXyRig::default();
            xy.view_height.steps = Some(steps);
            let mut rig = CameraRig::default();
            rig.rig.mode = RigMode::PanXy(xy);
            assert_eq!(
                invalid_field(&rig).map(|(pointer, _)| pointer),
                Some(format!("/rig/mode/pan_xy/view_height/steps/{form}"))
            );
        }
    }

    #[test]
    fn pan_fields_are_checked() {
        for (pan, pointer) in [
            (json!({"pitch_deg": 90.0}), "/rig/mode/pan/pitch_deg"),
            (json!({"pitch_deg": 0.0}), "/rig/mode/pan/pitch_deg"),
            (json!({"distance": 0.0}), "/rig/mode/pan/distance"),
            (json!({"distance_min": -1.0}), "/rig/mode/pan/distance_min"),
            (
                json!({"distance_min": 8.0, "distance_max": 7.0}),
                "/rig/mode/pan/distance_max",
            ),
            (json!({"pan_speed": -0.5}), "/rig/mode/pan/pan_speed"),
            (json!({"zoom_step": 1.0}), "/rig/mode/pan/zoom_step"),
            (
                json!({"glide_half_life": -0.1}),
                "/rig/mode/pan/glide_half_life",
            ),
            (
                json!({"bounds": {"min": [0.0, 2.0], "max": [1.0, 1.0]}}),
                "/rig/mode/pan/bounds/max/1",
            ),
        ] {
            let value = json!({"rig": {"mode": {"pan": pan}}});
            let found = pointers(value.clone());
            assert_eq!(found.len(), 1, "{value}");
            assert_eq!(found[0].1.as_deref(), Some(pointer), "{value}");
        }
        assert!(pointers(json!({"rig": {"mode": {"pan": {}}}})).is_empty());
        assert!(pointers(json!({"rig": {"mode": {"pan_xy": {}}}})).is_empty());
        let height =
            |start: f32, min: f32, max: f32| json!({"start": start, "min": min, "max": max});
        for (mode, xy, pointer) in [
            (
                "pan",
                json!({"view_height": height(0.0, 4.0, 40.0)}),
                "view_height/start",
            ),
            (
                "pan",
                json!({"view_height": height(12.0, 4.0, 3.0)}),
                "view_height/max",
            ),
            (
                "pan_xy",
                json!({"view_height": height(12.0, -1.0, 40.0)}),
                "view_height/min",
            ),
            ("pan_xy", json!({"eye_distance": 0.0}), "eye_distance"),
            ("pan_xy", json!({"pan_speed": -0.5}), "pan_speed"),
            ("pan_xy", json!({"zoom_step": 1.0}), "zoom_step"),
            (
                "pan_xy",
                json!({"glide_half_life": -0.1}),
                "glide_half_life",
            ),
            (
                "pan_xy",
                json!({"bounds": {"min": [2.0, 0.0], "max": [1.0, 1.0]}}),
                "bounds/max/0",
            ),
        ] {
            let value = json!({"rig": {"mode": {mode: xy}}});
            let found = pointers(value.clone());
            assert_eq!(found.len(), 1, "{value}");
            let at = format!("/rig/mode/{mode}/{pointer}");
            assert_eq!(found[0].1.as_deref(), Some(at.as_str()), "{value}");
        }
        for (xy, pointer) in [
            (
                PanXyRig {
                    focus: [0.0, f32::NAN],
                    ..PanXyRig::default()
                },
                "/rig/mode/pan_xy/focus/1",
            ),
            (
                PanXyRig {
                    plane_z: f32::INFINITY,
                    ..PanXyRig::default()
                },
                "/rig/mode/pan_xy/plane_z",
            ),
        ] {
            let mut rig = CameraRig::default();
            rig.rig.mode = RigMode::PanXy(xy);
            assert_eq!(
                invalid_field(&rig).map(|(pointer, _)| pointer).as_deref(),
                Some(pointer)
            );
        }
        for (rig, pointer) in [
            (
                CameraRig {
                    pan: [0.0, f32::NAN],
                    ..CameraRig::default()
                },
                "/pan/1",
            ),
            (
                CameraRig {
                    zoom_notches: f32::INFINITY,
                    ..CameraRig::default()
                },
                "/zoom_notches",
            ),
            (
                CameraRig {
                    cursor: Some([0.0, f32::NAN]),
                    ..CameraRig::default()
                },
                "/cursor/1",
            ),
            (
                CameraRig {
                    glide: Some(glide([0.0, f32::NAN], [0.2, 0.2], [0.8, 0.8])),
                    ..CameraRig::default()
                },
                "/glide/point/1",
            ),
            (
                CameraRig {
                    glide: Some(glide([0.0, 0.0], [0.6, 0.2], [0.4, 0.8])),
                    ..CameraRig::default()
                },
                "/glide/rect/max/0",
            ),
            (
                CameraRig {
                    glide: Some(glide([0.0, 0.0], [0.2, 0.2], [0.8, 1.5])),
                    ..CameraRig::default()
                },
                "/glide/rect/max/1",
            ),
            (
                CameraRig {
                    place: Some(crate::PanPlace {
                        focus: [f32::NAN, 0.0],
                        distance: None,
                    }),
                    ..CameraRig::default()
                },
                "/place/focus/0",
            ),
            (
                CameraRig {
                    place: Some(crate::PanPlace {
                        focus: [0.0, 0.0],
                        distance: Some(f32::INFINITY),
                    }),
                    ..CameraRig::default()
                },
                "/place/distance",
            ),
            (
                CameraRig {
                    show: Some(show([f32::NAN, 0.0], [1.0, 1.0], [0.0, 0.0], [1.0, 1.0])),
                    ..CameraRig::default()
                },
                "/show/min/0",
            ),
            (
                CameraRig {
                    show: Some(show(
                        [0.0, 0.0],
                        [1.0, f32::INFINITY],
                        [0.0, 0.0],
                        [1.0, 1.0],
                    )),
                    ..CameraRig::default()
                },
                "/show/max/1",
            ),
            (
                CameraRig {
                    show: Some(show([2.0, 0.0], [1.0, 1.0], [0.0, 0.0], [1.0, 1.0])),
                    ..CameraRig::default()
                },
                "/show/max/0",
            ),
            (
                CameraRig {
                    show: Some(show([0.0, 0.0], [1.0, 1.0], [-0.1, 0.0], [1.0, 1.0])),
                    ..CameraRig::default()
                },
                "/show/rect/min/0",
            ),
            (
                CameraRig {
                    show: Some(show([0.0, 0.0], [1.0, 1.0], [0.0, 0.8], [1.0, 0.2])),
                    ..CameraRig::default()
                },
                "/show/rect/max/1",
            ),
        ] {
            assert_eq!(
                invalid_field(&rig).map(|(pointer, _)| pointer).as_deref(),
                Some(pointer)
            );
        }
        let mut rig = CameraRig::default();
        rig.rig.mode = RigMode::Pan(PanRig {
            yaw_deg: f32::NAN,
            ..PanRig::default()
        });
        assert_eq!(
            invalid_field(&rig).map(|(pointer, _)| pointer).as_deref(),
            Some("/rig/mode/pan/yaw_deg")
        );
    }

    #[test]
    fn limits_are_ruled_in_both_pan_modes() {
        for mode in ["pan", "pan_xy"] {
            let found = |limits: Value| {
                pointers(json!({"rig": {"mode": {mode: {"limits": limits}}}}))
                    .into_iter()
                    .map(|(code, path)| {
                        assert_eq!(code, "L1304");
                        path.expect("a pointer")
                    })
                    .collect::<Vec<_>>()
            };
            let at = |field: &str| format!("/rig/mode/{mode}/limits/{field}");
            let area = |margin: Value| {
                found(json!({"min": [0.0, 0.0], "max": [10.0, 10.0], "margin": margin}))
            };
            assert!(found(json!({"min": [0.0, 0.0], "max": [0.0, 0.0]})).is_empty());
            assert_eq!(
                found(json!({"min": [2.0, 3.0], "max": [1.0, 2.0]})),
                [at("max/0"), at("max/1")]
            );
            assert!(area(json!({"left": 0.5, "right": 0.49, "top": 0.99})).is_empty());
            for side in ["left", "top", "right", "bottom"] {
                for value in [-0.1, 1.0] {
                    assert_eq!(area(json!({side: value})), [at(&format!("margin/{side}"))]);
                }
            }
            assert_eq!(
                area(json!({"left": 0.5, "right": 0.5})),
                [at("margin/right")]
            );
            assert_eq!(
                area(json!({"top": 0.75, "bottom": 0.25})),
                [at("margin/bottom")]
            );
        }
        for value in [f32::NAN, f32::INFINITY] {
            let mut rig = CameraRig::default();
            rig.rig.mode = RigMode::PanXy(PanXyRig {
                limits: Some(PanLimits {
                    min: [value, 0.0],
                    max: [1.0, 1.0],
                    margin: PanMargin::default(),
                }),
                ..PanXyRig::default()
            });
            assert_eq!(
                invalid_field(&rig).map(|(pointer, _)| pointer).as_deref(),
                Some("/rig/mode/pan_xy/limits/min/0")
            );
            rig.rig.mode = RigMode::Pan(PanRig {
                limits: Some(PanLimits {
                    min: [0.0, 0.0],
                    max: [1.0, 1.0],
                    margin: PanMargin {
                        left: value,
                        ..PanMargin::default()
                    },
                }),
                ..PanRig::default()
            });
            assert_eq!(
                invalid_field(&rig).map(|(pointer, _)| pointer).as_deref(),
                Some("/rig/mode/pan/limits/margin/left")
            );
        }
    }

    #[test]
    fn an_embedded_config_reports_pointers_relative_to_itself() {
        let mut config = RigConfig::default();
        assert!(invalid_config(&config).is_none());
        assert!(RigConfig::validate_semantics(&json!({})).is_empty());
        config.springs.position_half_life = -1.0;
        assert_eq!(
            invalid_config(&config).map(|(pointer, _)| pointer),
            Some("/springs/position_half_life")
        );
        let found =
            RigConfig::validate_semantics(&json!({"springs": {"position_half_life": -1.0}}));
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].path.as_deref(),
            Some("/springs/position_half_life")
        );
    }

    #[test]
    fn a_wrongly_shaped_document_is_left_to_the_schema() {
        assert!(CameraRig::validate_semantics(&json!({"trauma": "loud"})).is_empty());
    }
}
