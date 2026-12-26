//! The rig pipeline, tick by tick, on hand-built paths.

use ludion_camera::{
    Blend, BlendCurve, BlendIn, CameraRig, ChaseRig, FirstPersonRig, FollowRig, Framing,
    KickConfig, LookAhead, PanBounds, PanHeight, PanLimits, PanMargin, PanPlace, PanRig, PanSteps,
    PanTravel, PanXyRig, Recenter, RigCollision, RigCollisionConfig, RigConfig, RigInput, RigMode,
    RigOutput, Springs, TrackRig, ViewRect, add_fov_kick, add_kick, add_look, add_look_counts,
    add_pan, add_trauma, add_zoom, camera_relative, camera_relative_yaw, drag_pan, glide_pan,
    look_from_counts, orbit_eye, place_pan, resolved_camera, scale_height, set_look,
    set_pan_cursor, show_pan, snap_rig, step_rig, whole_scale,
};
use ludion_core::math::{euler_xyz_degrees_to_quat, quat_rotate};
use ludion_core::time::FrameIndex;
use ludion_scene::{PathDocument, PathInterpolation, PathSampler};

const DT: f32 = 1.0 / 60.0;

fn sampler(points: &[[f64; 3]], interpolation: PathInterpolation, closed: bool) -> PathSampler {
    PathSampler::new(&PathDocument {
        interpolation,
        closed,
        points: points.to_vec(),
        ..PathDocument::default()
    })
}

/// A straight path running −Z for 100 m: tangent −Z, right +X, back +Z.
fn straight() -> PathSampler {
    sampler(
        &[[0.0, 0.0, 0.0], [0.0, 0.0, -100.0]],
        PathInterpolation::Linear,
        false,
    )
}

fn rigid(offset: [f32; 3]) -> RigConfig {
    RigConfig {
        mode: RigMode::Track(TrackRig {
            offset,
            ..TrackRig::default()
        }),
        springs: Springs {
            position_half_life: 0.0,
            rotation_half_life: 0.0,
        },
        look_ahead: LookAhead {
            distance: 0.0,
            ..LookAhead::default()
        },
        ..RigConfig::default()
    }
}

fn rig_with(cfg: RigConfig) -> CameraRig {
    CameraRig {
        rig: cfg,
        ..CameraRig::default()
    }
}

/// One tick of gameplay at frame `frame`.
fn tick(rig: &mut CameraRig, path: &PathSampler, target: [f32; 3], frame: u64) -> RigOutput {
    let input = RigInput {
        target: Some(target),
        path: Some(path),
        game_dt: DT,
        dt: DT,
        game_frame: FrameIndex::new(frame),
        camera_fov_y_deg: None,
        viewport: None,
        camera_ortho_height: None,
        collision: None,
    };
    step_rig(rig, &input).expect("target and path present")
}

fn near(a: [f32; 3], b: [f32; 3], eps: f32) -> bool {
    (0..3).all(|i| (a[i] - b[i]).abs() <= eps)
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

// ── track offsets ────────────────────────────────────────────────────────────────────────────────

#[test]
fn offsets_land_behind_beside_and_in_front_on_a_straight_path() {
    let path = straight();
    for (offset, eye) in [
        ([0.0, 2.2, 4.5], [0.0, 2.2, -15.5]),
        ([6.0, 1.5, 0.0], [6.0, 1.5, -20.0]),
        ([0.0, 2.0, -5.0], [0.0, 2.0, -25.0]),
    ] {
        let mut rig = rig_with(rigid(offset));
        let out = tick(&mut rig, &path, [0.0, 1.0, -20.0], 0);
        assert!(
            near(out.translation, eye, 1e-4),
            "{offset:?}: {:?}",
            out.translation
        );
    }
}

#[test]
fn the_camera_keeps_zero_roll_on_a_curve() {
    let path = sampler(
        &[
            [0.0, 0.0, 0.0],
            [0.0, 0.0, -20.0],
            [20.0, 0.0, -40.0],
            [40.0, 0.0, -40.0],
        ],
        PathInterpolation::CatmullRom,
        false,
    );
    let mut rig = rig_with(RigConfig::default());
    let length = path.length() as f32;
    for k in 0..300 {
        let s = (k as f32 / 300.0) * length;
        let p = path.point_at(f64::from(s));
        let out = tick(&mut rig, &path, [p[0] as f32, 0.0, p[2] as f32], k);
        let right = quat_rotate(euler_xyz_degrees_to_quat(out.rotation_deg), [1.0, 0.0, 0.0]);
        assert!(right[1].abs() < 1e-5, "tick {k}: right.y {}", right[1]);
    }
}

// ── projection continuity ────────────────────────────────────────────────────────────────────────

#[test]
fn the_projection_stays_on_its_leg_through_a_switchback() {
    let path = sampler(
        &[
            [0.0, 0.0, 0.0],
            [20.0, 0.0, 0.0],
            [20.0, 0.0, 3.0],
            [0.0, 0.0, 3.0],
            [0.0, 0.0, 6.0],
            [20.0, 0.0, 6.0],
        ],
        PathInterpolation::Linear,
        false,
    );
    let mut rig = rig_with(rigid([0.0, 1.0, 0.0]));
    let mut last_eye = None;
    let mut s = 0.0_f64;
    let mut frame = 0;
    while s < path.length() {
        let p = path.point_at(s);
        tick(&mut rig, &path, [p[0] as f32, 0.0, p[2] as f32], frame);
        let param = f64::from(rig.state.param.unwrap());
        assert!((param - s).abs() < 0.05, "param {param} vs s {s}");
        if let Some(prev) = last_eye {
            assert!(dist(prev, rig.state.eye) < 0.11, "eye jumped at s {s}");
        }
        last_eye = Some(rig.state.eye);
        s += 0.1;
        frame += 1;
    }
}

#[test]
fn the_projection_wraps_around_a_closed_loop() {
    let path = sampler(
        &[
            [-20.0, 0.0, -20.0],
            [20.0, 0.0, -20.0],
            [20.0, 0.0, 20.0],
            [-20.0, 0.0, 20.0],
        ],
        PathInterpolation::CatmullRom,
        true,
    );
    let length = path.length();
    let mut rig = rig_with(rigid([0.0, 1.0, 3.0]));
    let mut last_eye = None;
    let mut s = 0.0_f64;
    for frame in 0..((length * 1.3 / 0.1) as u64) {
        let p = path.point_at(s.rem_euclid(length));
        tick(&mut rig, &path, [p[0] as f32, 0.0, p[2] as f32], frame);
        let param = f64::from(rig.state.param.unwrap());
        let gap = (param - s.rem_euclid(length)).abs();
        assert!(gap.min(length - gap) < 0.15, "param {param} vs s {s}");
        if let Some(prev) = last_eye {
            assert!(dist(prev, rig.state.eye) < 0.3, "eye jumped at s {s}");
        }
        last_eye = Some(rig.state.eye);
        s += 0.1;
    }
}

// ── look-ahead and the vertical anchor ───────────────────────────────────────────────────────────

fn look_ahead_after(speed: f32) -> [f32; 2] {
    let path = straight();
    let mut cfg = rigid([0.0, 2.0, 4.0]);
    cfg.look_ahead = LookAhead {
        distance: 1.0,
        full_speed: 6.0,
        half_life: 0.05,
    };
    let mut rig = rig_with(cfg);
    let mut z = -10.0;
    for frame in 0..180 {
        tick(&mut rig, &path, [0.0, 0.0, z], frame);
        z -= speed * DT;
    }
    rig.state.look_ahead
}

#[test]
fn look_ahead_clamps_at_its_distance_and_scales_with_speed() {
    let full = look_ahead_after(12.0);
    assert!(
        full[0].abs() < 1e-3 && (full[1] + 1.0).abs() < 1e-3,
        "{full:?}"
    );
    let half = look_ahead_after(3.0);
    assert!(
        half[0].abs() < 1e-3 && (half[1] + 0.5).abs() < 1e-3,
        "{half:?}"
    );
    assert_eq!(look_ahead_after(0.0), [0.0, 0.0]);
}

fn anchored(grounded: bool, y: f32, ticks: u64, rig: &mut CameraRig, path: &PathSampler) {
    rig.grounded = grounded;
    for k in 0..ticks {
        tick(rig, path, [0.0, y, -20.0], k);
    }
}

#[test]
fn the_anchor_holds_in_the_air_and_follows_on_landing_or_past_the_slack() {
    let path = straight();
    let mut rig = rig_with(rigid([0.0, 2.0, 4.0]));
    anchored(true, 0.0, 5, &mut rig, &path);
    assert_eq!(rig.state.anchor_y, 0.0);

    anchored(false, 1.0, 120, &mut rig, &path);
    assert_eq!(
        rig.state.anchor_y, 0.0,
        "a jump inside the up slack leaves the anchor"
    );

    anchored(true, 2.0, 240, &mut rig, &path);
    assert!(
        (rig.state.anchor_y - 2.0).abs() < 1e-3,
        "landing higher moves it"
    );

    anchored(false, 5.0, 240, &mut rig, &path);
    assert!(
        (rig.state.anchor_y - 3.5).abs() < 1e-3,
        "past up_slack it follows: {}",
        rig.state.anchor_y
    );

    anchored(false, -3.0, 240, &mut rig, &path);
    assert!(
        (rig.state.anchor_y - -2.0).abs() < 1e-3,
        "past down_slack it follows: {}",
        rig.state.anchor_y
    );
}

// ── blend ────────────────────────────────────────────────────────────────────────────────────────

fn blended_cfg(offset: [f32; 3], seconds: f32) -> RigConfig {
    RigConfig {
        mode: RigMode::Track(TrackRig {
            offset,
            ..TrackRig::default()
        }),
        blend_in: BlendIn {
            seconds,
            curve: BlendCurve::EaseInOut,
        },
        ..RigConfig::default()
    }
}

#[test]
fn a_config_write_blends_from_the_previous_pose_to_the_new_one() {
    let path = straight();
    let target = [0.0, 1.0, -20.0];
    let mut rig = rig_with(blended_cfg([0.0, 2.2, 4.5], 1.0));
    let mut previous = tick(&mut rig, &path, target, 0);
    for frame in 1..30 {
        previous = tick(&mut rig, &path, target, frame);
    }

    rig.rig = blended_cfg([6.0, 1.5, 0.0], 1.0);
    let mut frame = 30;
    let first = tick(&mut rig, &path, target, frame);
    assert_eq!(
        first, previous,
        "tick 0 of a blend is the previous output, bit for bit"
    );

    let mut last = first;
    let mut ticks = 0;
    while rig.state.blend.is_some() {
        frame += 1;
        ticks += 1;
        let out = tick(&mut rig, &path, target, frame);
        assert!(
            dist(last.translation, out.translation) < 0.25,
            "no cut mid-blend (tick {ticks})"
        );
        last = out;
        assert!(ticks < 80, "the blend must end");
    }
    assert!((59..=61).contains(&ticks), "1 s at 60 Hz, got {ticks}");
    assert_eq!(
        last.translation, rig.state.eye,
        "the blend ends on the rig pose itself"
    );
    assert!(near(rig.state.eye, [6.0, 1.5, -20.0], 1e-3));
}

fn wrapped(degrees: f32) -> f32 {
    degrees - 360.0 * ((degrees + 180.0) / 360.0).floor()
}

#[test]
fn a_half_turn_blend_keeps_its_arc_when_the_live_yaw_crosses_the_seam() {
    let path = straight();
    let cut = |offset| RigConfig {
        springs: Springs {
            position_half_life: 0.0,
            rotation_half_life: 0.0,
        },
        ..blended_cfg(offset, 1.0)
    };
    // The target drifts across x = 0, which flips the front rig's live yaw between ±180.
    let target = |k: u64| [-0.5 + k as f32 / 60.0, 1.0, -20.0];
    let mut rig = rig_with(cut([0.0, 2.2, 4.5]));
    tick(&mut rig, &path, target(0), 0);
    rig.rig = cut([0.0, 2.0, -5.0]);
    let mut last = rig.state.pose.as_ref().unwrap().yaw_deg;
    let mut ticks = 0;
    let mut frame = 1;
    loop {
        tick(&mut rig, &path, target(frame), frame);
        let yaw = rig.state.pose.as_ref().unwrap().yaw_deg;
        assert!(
            wrapped(yaw - last).abs() < 10.0,
            "tick {ticks}: yaw jumped {last} -> {yaw}"
        );
        last = yaw;
        if rig.state.blend.is_none() {
            break;
        }
        frame += 1;
        ticks += 1;
        assert!(ticks < 80, "the blend must end");
    }
    assert_eq!(
        last, rig.state.yaw_deg,
        "the blend ends on the rig pose itself"
    );
}

#[test]
fn a_blend_stamped_in_the_future_snaps_instead_of_freezing() {
    let path = straight();
    let target = [0.0, 1.0, -20.0];
    let mut rig = rig_with(blended_cfg([0.0, 2.2, 4.5], 1.0));
    tick(&mut rig, &path, target, 0);
    rig.rig = blended_cfg([6.0, 1.5, 0.0], 1.0);
    for frame in 100..110 {
        tick(&mut rig, &path, target, frame);
    }
    assert!(rig.state.blend.is_some());

    // A scene saved mid-blend and reloaded: the game clock restarts below the blend's stamp.
    let mut reloaded: CameraRig =
        serde_json::from_value(serde_json::to_value(&rig).unwrap()).unwrap();
    let out = tick(&mut reloaded, &path, target, 0);
    assert!(reloaded.state.blend.is_none(), "the stale blend is dropped");
    assert!(near(out.translation, [6.0, 1.5, -20.0], 1e-3), "{out:?}");
}

#[test]
fn an_unusable_blend_snaps_instead_of_freezing() {
    let path = straight();
    let target = [0.0, 1.0, -20.0];
    type Corrupt = fn(&mut Blend);
    let corruptions: [(&str, Corrupt); 4] = [
        ("negative seconds", |b| b.seconds = -1.0),
        ("zero seconds", |b| b.seconds = 0.0),
        ("NaN seconds", |b| b.seconds = f32::NAN),
        ("infinite from.eye", |b| b.from.eye[0] = f32::INFINITY),
    ];
    for (name, corrupt) in corruptions {
        let mut rig = rig_with(blended_cfg([0.0, 2.2, 4.5], 1.0));
        tick(&mut rig, &path, target, 0);
        rig.rig = blended_cfg([6.0, 1.5, 0.0], 1.0);
        for frame in 1..4 {
            tick(&mut rig, &path, target, frame);
        }
        corrupt(rig.state.blend.as_mut().expect("a blend is running"));
        let out = tick(&mut rig, &path, target, 4);
        assert!(rig.state.blend.is_none(), "{name}: the blend is dropped");
        assert!(
            near(out.translation, [6.0, 1.5, -20.0], 1e-3),
            "{name}: {out:?}"
        );
    }
}

#[test]
fn a_write_mid_blend_starts_from_the_blended_pose() {
    let path = straight();
    let target = [0.0, 1.0, -20.0];
    let mut rig = rig_with(blended_cfg([0.0, 2.2, 4.5], 1.0));
    tick(&mut rig, &path, target, 0);
    rig.rig = blended_cfg([6.0, 1.5, 0.0], 1.0);
    let mut out = tick(&mut rig, &path, target, 1);
    for frame in 2..22 {
        out = tick(&mut rig, &path, target, frame);
    }
    assert!(rig.state.blend.is_some());

    rig.rig = blended_cfg([-6.0, 1.0, 0.0], 0.5);
    let next = tick(&mut rig, &path, target, 22);
    assert_eq!(
        next.translation, out.translation,
        "the new blend starts where the old one was"
    );
    assert!(dist(next.translation, out.translation) < 1e-6);
}

#[test]
fn a_zero_second_blend_cuts() {
    let path = straight();
    let target = [0.0, 1.0, -20.0];
    let mut rig = rig_with(blended_cfg([0.0, 2.2, 4.5], 1.0));
    tick(&mut rig, &path, target, 0);
    rig.rig = blended_cfg([6.0, 1.5, 0.0], 0.0);
    let out = tick(&mut rig, &path, target, 1);
    assert!(rig.state.blend.is_none());
    assert!(near(out.translation, [6.0, 1.5, -20.0], 1e-4));
}

#[test]
fn a_snap_cuts_in_one_tick_with_no_residual_blend() {
    let path = straight();
    let cfg = blended_cfg([0.0, 2.2, 4.5], 1.0);
    let mut rig = rig_with(cfg.clone());
    tick(&mut rig, &path, [0.0, 0.0, -10.0], 0);
    for frame in 1..40 {
        tick(&mut rig, &path, [0.0, 0.0, -10.0 - frame as f32], frame);
    }
    rig.rig = blended_cfg([6.0, 1.5, 0.0], 1.0);
    tick(&mut rig, &path, [0.0, 0.0, -50.0], 40);
    assert!(rig.state.blend.is_some());

    let far = [0.0, 3.0, -80.0];
    snap_rig(&mut rig);
    let out = tick(&mut rig, &path, far, 41);
    assert!(rig.state.blend.is_none() && !rig.state.snap);

    let mut twin = rig_with(rig.rig.clone());
    twin.grounded = rig.grounded;
    let expected = tick(&mut twin, &path, far, 0);
    assert_eq!(out, expected, "a snap equals a rig's first tick");
}

// ── shake ────────────────────────────────────────────────────────────────────────────────────────

fn shaken(seed: u64, trauma: f32, ticks: u64) -> (CameraRig, Vec<RigOutput>) {
    let path = straight();
    let mut rig = rig_with(RigConfig::default());
    rig.shake.seed = seed;
    rig.trauma = trauma;
    let outs = (0..ticks)
        .map(|k| tick(&mut rig, &path, [0.0, 0.0, -10.0 - k as f32 * 0.05], k))
        .collect();
    (rig, outs)
}

#[test]
fn shake_is_deterministic_and_seeded() {
    let (_, a) = shaken(7, 0.8, 20);
    let (_, b) = shaken(7, 0.8, 20);
    let (_, c) = shaken(8, 0.8, 20);
    assert_eq!(a, b);
    assert_ne!(a, c);
}

#[test]
fn zero_trauma_is_bit_identical_to_a_never_shaken_twin_and_never_moves_yaw() {
    let (shaken_rig, shaken_outs) = shaken(1, 0.5, 60);
    let (twin_rig, twin_outs) = shaken(1, 0.0, 60);
    assert_ne!(
        shaken_outs[0], twin_outs[0],
        "the shake does something while trauma lasts"
    );
    assert_eq!(
        shaken_rig.trauma, 0.0,
        "0.5 trauma at 1.2/s is gone within 60 ticks"
    );
    // Once trauma has hit zero the shaken rig's output is the twin's, bit for bit.
    assert_eq!(shaken_outs[59], twin_outs[59]);
    assert_eq!(shaken_rig.yaw_deg().to_bits(), twin_rig.yaw_deg().to_bits());
    assert_eq!(shaken_rig.state.pose, twin_rig.state.pose);
}

#[test]
fn trauma_decays_to_zero_in_one_over_its_rate() {
    let path = straight();
    let mut rig = rig_with(RigConfig::default());
    rig.shake.decay_per_second = 2.0;
    rig.trauma = 1.0;
    for k in 0..28 {
        tick(&mut rig, &path, [0.0, 0.0, -10.0], k);
    }
    assert!(rig.trauma > 0.0);
    for k in 28..32 {
        tick(&mut rig, &path, [0.0, 0.0, -10.0], k);
    }
    assert_eq!(rig.trauma, 0.0, "1.0 at 2/s is gone after 0.5 s, ±1 tick");
}

#[test]
fn add_trauma_clamps_and_ignores_non_finite() {
    let mut rig = CameraRig::default();
    add_trauma(&mut rig, 0.7);
    add_trauma(&mut rig, 0.7);
    assert_eq!(rig.trauma, 1.0);
    add_trauma(&mut rig, f32::NAN);
    add_trauma(&mut rig, f32::INFINITY);
    assert_eq!(rig.trauma, 1.0);
    add_trauma(&mut rig, -5.0);
    assert_eq!(rig.trauma, 0.0);
}

// ── hold ─────────────────────────────────────────────────────────────────────────────────────────

/// Drives a rig through a mid-blend, mid-shake window; `held` ticks of frozen time sit between
/// gameplay tick 12 and 13.
fn run(held: u64) -> CameraRig {
    let path = straight();
    let mut rig = rig_with(blended_cfg([0.0, 2.2, 4.5], 1.0));
    rig.trauma = 0.9;
    let target = |k: u64| [0.0, 0.0, -10.0 - k as f32 * 0.1];
    for k in 0..12 {
        tick(&mut rig, &path, target(k), k);
    }
    rig.rig = blended_cfg([6.0, 1.5, 0.0], 1.0);
    tick(&mut rig, &path, target(12), 12);
    let frozen = serde_json::to_value(&rig).unwrap();
    for _ in 0..held {
        let input = RigInput {
            target: Some(target(12)),
            path: Some(&path),
            game_dt: 0.0,
            dt: DT,
            game_frame: FrameIndex::new(12),
            camera_fov_y_deg: None,
            viewport: None,
            camera_ortho_height: None,
            collision: None,
        };
        step_rig(&mut rig, &input).unwrap();
        assert_eq!(
            serde_json::to_value(&rig).unwrap(),
            frozen,
            "a held tick changes no state"
        );
    }
    for k in 13..40 {
        tick(&mut rig, &path, target(k), k);
    }
    rig
}

#[test]
fn a_held_clock_freezes_the_rig_and_the_run_resumes_identically() {
    assert_eq!(
        serde_json::to_value(run(9)).unwrap(),
        serde_json::to_value(run(0)).unwrap()
    );
}

// ── camera_relative ──────────────────────────────────────────────────────────────────────────────

#[test]
fn camera_relative_maps_the_stick_through_the_yaw() {
    let cases = [
        (0.0, [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]),
        (90.0, [0.0, 0.0, -1.0], [-1.0, 0.0, 0.0]),
        (180.0, [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
    ];
    for (yaw, right, forward) in cases {
        assert!(
            near(camera_relative_yaw([1.0, 0.0], yaw), right, 1e-5),
            "right at {yaw}"
        );
        assert!(
            near(camera_relative_yaw([0.0, 1.0], yaw), forward, 1e-5),
            "forward at {yaw}"
        );
        let mapped = camera_relative_yaw([0.6, 0.8], yaw);
        let length = (mapped[0] * mapped[0] + mapped[2] * mapped[2]).sqrt();
        assert!((length - 1.0).abs() < 1e-5, "magnitude at {yaw}");
        assert_eq!(mapped[1], 0.0);
    }
    assert_eq!(camera_relative_yaw([0.0, 0.0], 37.0), [0.0; 3]);
}

#[test]
fn camera_relative_reads_the_rigs_posed_yaw_before_shake() {
    let path = straight();
    let mut rig = rig_with(rigid([0.0, 2.0, 4.0]));
    assert_eq!(
        camera_relative([0.0, 1.0], &rig),
        [0.0, 0.0, -1.0],
        "no pose yet is yaw 0"
    );
    rig.trauma = 1.0;
    tick(&mut rig, &path, [0.0, 0.0, -10.0], 0);
    let yaw = rig.yaw_deg();
    assert!(yaw.abs() < 1e-3, "looking down the path: {yaw}");
    assert_eq!(
        camera_relative([0.0, 1.0], &rig),
        camera_relative_yaw([0.0, 1.0], yaw)
    );
}

/// A chase rig stepped until its framing (a 35 degree peek) is fully applied.
fn peeking_chase(weight: f32) -> CameraRig {
    let mut rig = chase_rig(ChaseRig::default());
    fp_tick(&mut rig, [0.0; 3], 0);
    rig.framing = Framing {
        yaw_offset_deg: 35.0,
        ..framed(weight)
    };
    for k in 1..400 {
        fp_tick(&mut rig, [0.0; 3], k);
    }
    rig
}

#[test]
fn camera_relative_at_framing_weight_zero_is_the_posed_yaw_bit_for_bit() {
    let rig = peeking_chase(0.0);
    assert_eq!(rig.state.framing_weight, 0.0);
    for stick in [[0.0, 1.0], [1.0, 0.0], [0.6, 0.8]] {
        assert_eq!(
            camera_relative(stick, &rig),
            camera_relative_yaw(stick, rig.yaw_deg())
        );
    }
}

#[test]
fn camera_relative_under_a_chase_peek_maps_through_the_unframed_yaw() {
    for rig in [peeking_chase(1.0), {
        let mut rig = rig_with(boom_cfg(RigMode::Follow(FollowRig::default()), 0.0));
        fp_tick(&mut rig, [0.0; 3], 0);
        rig.framing = Framing {
            yaw_offset_deg: 35.0,
            ..framed(1.0)
        };
        for k in 1..400 {
            fp_tick(&mut rig, [0.0; 3], k);
        }
        rig
    }] {
        assert_eq!(rig.state.framing_weight, 1.0);
        assert!(
            (rig.yaw_deg() - rig.state.yaw_deg - 35.0).abs() < 1e-3,
            "the posed yaw carries the peek: {} vs {}",
            rig.yaw_deg(),
            rig.state.yaw_deg
        );
        assert_eq!(
            camera_relative([0.0, 1.0], &rig),
            camera_relative_yaw([0.0, 1.0], rig.state.yaw_deg)
        );
        assert_ne!(
            camera_relative([0.0, 1.0], &rig),
            camera_relative_yaw([0.0, 1.0], rig.yaw_deg())
        );
    }
}

#[test]
fn camera_relative_on_a_track_or_first_person_rig_ignores_the_framing_weight() {
    let path = straight();
    let mut track = rig_with(rigid([0.0, 2.0, 4.0]));
    tick(&mut track, &path, [0.0, 0.0, -10.0], 0);
    let mut first_person = fp_rig();
    fp_tick(&mut first_person, [0.0; 3], 0);
    for mut rig in [track, first_person] {
        rig.state.framing_weight = 1.0;
        assert_eq!(
            camera_relative([0.0, 1.0], &rig),
            camera_relative_yaw([0.0, 1.0], rig.yaw_deg())
        );
    }
}

// ── degenerate and absent inputs ─────────────────────────────────────────────────────────────────

#[test]
fn a_coincident_focus_and_eye_keep_the_last_rotation() {
    let path = straight();
    let mut rig = rig_with(rigid([0.0, 2.0, 4.0]));
    tick(&mut rig, &path, [0.0, 0.0, -10.0], 0);
    let (yaw, pitch) = (rig.state.yaw_deg, rig.state.pitch_deg);
    assert!(pitch > 1.0, "the first look is downward: {pitch}");

    rig.rig.mode = RigMode::Track(TrackRig {
        offset: [0.0; 3],
        ..TrackRig::default()
    });
    rig.rig.blend_in.seconds = 0.0;
    let out = tick(&mut rig, &path, [0.0, 0.0, -10.0], 1);
    assert!(
        out.translation
            .iter()
            .chain(&out.rotation_deg)
            .all(|v| v.is_finite())
    );
    assert_eq!((rig.state.yaw_deg, rig.state.pitch_deg), (yaw, pitch));
}

#[test]
fn no_target_or_no_path_returns_none_and_touches_nothing() {
    let path = straight();
    let mut rig = rig_with(RigConfig::default());
    tick(&mut rig, &path, [0.0, 0.0, -10.0], 0);
    let before = rig.clone();
    let mut input = RigInput {
        target: None,
        path: Some(&path),
        game_dt: DT,
        dt: DT,
        game_frame: FrameIndex::new(1),
        camera_fov_y_deg: None,
        viewport: None,
        camera_ortho_height: None,
        collision: None,
    };
    assert_eq!(step_rig(&mut rig, &input), None);
    input.target = Some([0.0; 3]);
    input.path = None;
    assert_eq!(step_rig(&mut rig, &input), None);
    assert_eq!(rig, before);
}

// ── serde ────────────────────────────────────────────────────────────────────────────────────────

#[test]
fn an_empty_document_is_the_defaults_and_the_spec_example_round_trips() {
    let empty: CameraRig = serde_json::from_value(serde_json::json!({})).unwrap();
    assert_eq!(empty, CameraRig::default());

    let doc = serde_json::json!({
        "rig": {
            "mode": { "track": { "path": "paths/behind-1.path.yaml", "offset": [0.0, 2.2, 4.5], "search_window": 3.0 } },
            "focus_offset": [0.0, 0.5, 0.0],
            "springs": { "position_half_life": 0.15, "rotation_half_life": 0.10 },
            "look_ahead": { "distance": 1.0, "full_speed": 6.0, "half_life": 0.3 },
            "vertical_anchor": { "up_slack": 1.5, "down_slack": 1.0, "half_life": 0.25 },
            "fov_y_deg": 55.0,
            "blend_in": { "seconds": 1.0, "curve": "ease_in_out" }
        },
        "shake": {
            "max_offset": [0.15, 0.15, 0.0],
            "max_angle_deg": [1.5, 1.5, 2.0],
            "frequency": 18.0,
            "decay_per_second": 1.2,
            "exponent": 2.0,
            "seed": 1
        },
        "trauma": 0.0,
        "grounded": true
    });
    let rig: CameraRig = serde_json::from_value(doc).unwrap();
    assert_eq!(rig.rig.fov_y_deg, Some(55.0));
    assert_eq!(rig.rig.blend_in.curve, BlendCurve::EaseInOut);
    let RigMode::Track(track) = &rig.rig.mode else {
        panic!("track mode")
    };
    assert_eq!(track.path, "paths/behind-1.path.yaml");
    let again: CameraRig = serde_json::from_value(serde_json::to_value(&rig).unwrap()).unwrap();
    assert_eq!(again, rig);
}

#[test]
fn a_restored_rig_resumes_bit_exact_mid_blend() {
    let path = straight();
    let target = |k: u64| [0.0, 0.0, -10.0 - k as f32 * 0.1];
    let mut rig = rig_with(blended_cfg([0.0, 2.2, 4.5], 1.0));
    rig.trauma = 0.6;
    for k in 0..10 {
        tick(&mut rig, &path, target(k), k);
    }
    rig.rig = blended_cfg([6.0, 1.5, 0.0], 1.0);
    for k in 10..25 {
        tick(&mut rig, &path, target(k), k);
    }
    let mut restored: CameraRig =
        serde_json::from_value(serde_json::to_value(&rig).unwrap()).unwrap();
    assert_eq!(restored, rig);
    for k in 25..60 {
        let a = tick(&mut rig, &path, target(k), k);
        let b = tick(&mut restored, &path, target(k), k);
        assert_eq!(a, b, "tick {k}");
    }
}

// ── first person ─────────────────────────────────────────────────────────────────────────────────

fn fp_cfg(blend_seconds: f32) -> RigConfig {
    RigConfig {
        mode: RigMode::FirstPerson(FirstPersonRig::default()),
        blend_in: BlendIn {
            seconds: blend_seconds,
            curve: BlendCurve::Linear,
        },
        ..RigConfig::default()
    }
}

fn fp_tick_dt(rig: &mut CameraRig, target: [f32; 3], frame: u64, game_dt: f32) -> RigOutput {
    let input = RigInput {
        target: Some(target),
        path: None,
        game_dt,
        dt: DT,
        game_frame: FrameIndex::new(frame),
        camera_fov_y_deg: None,
        viewport: None,
        camera_ortho_height: None,
        collision: None,
    };
    step_rig(rig, &input).expect("target present")
}

fn fp_tick(rig: &mut CameraRig, target: [f32; 3], frame: u64) -> RigOutput {
    fp_tick_dt(rig, target, frame, DT)
}

fn fp_rig() -> CameraRig {
    rig_with(fp_cfg(0.0))
}

#[test]
fn first_person_pitch_clamps_and_yaw_wraps() {
    let mut rig = fp_rig();
    add_look(&mut rig, 0.0, 500.0);
    fp_tick(&mut rig, [0.0; 3], 0);
    assert_eq!(rig.state.pitch_deg, 89.0);
    add_look(&mut rig, 0.0, -1000.0);
    fp_tick(&mut rig, [0.0; 3], 1);
    assert_eq!(rig.state.pitch_deg, -89.0);
    set_look(&mut rig, 170.0, 0.0);
    add_look(&mut rig, 20.0, 0.0);
    fp_tick(&mut rig, [0.0; 3], 2);
    assert!((rig.state.yaw_deg + 170.0).abs() < 1e-4);
}

#[test]
fn first_person_look_is_consumed_and_empty_look_is_not_serialized() {
    let mut rig = fp_rig();
    assert!(
        serde_json::to_value(&rig)
            .unwrap()
            .get("look_deg")
            .is_none()
    );
    add_look(&mut rig, 5.0, 3.0);
    add_look(&mut rig, f32::NAN, f32::INFINITY);
    assert_eq!(rig.look_deg, [5.0, 3.0]);
    assert!(
        serde_json::to_value(&rig)
            .unwrap()
            .get("look_deg")
            .is_some()
    );
    fp_tick(&mut rig, [0.0; 3], 0);
    assert_eq!(rig.look_deg, [0.0; 2]);
    assert!(
        serde_json::to_value(&rig)
            .unwrap()
            .get("look_deg")
            .is_none()
    );
}

#[test]
fn first_person_eye_follows_the_target_in_the_yaw_frame() {
    let mut rig = rig_with(RigConfig {
        mode: RigMode::FirstPerson(FirstPersonRig {
            eye_offset: [1.0, 1.6, 0.0],
            ..FirstPersonRig::default()
        }),
        ..fp_cfg(0.0)
    });
    set_look(&mut rig, 90.0, 20.0);
    let out = fp_tick(&mut rig, [3.0, 0.0, -2.0], 0);
    // Yaw 90: the right vector points to -Z; pitch does not tilt the offset.
    assert!(
        near(out.translation, [3.0, 1.6, -3.0], 1e-5),
        "{:?}",
        out.translation
    );
    let out = fp_tick(&mut rig, [4.0, 1.0, -2.0], 1);
    assert!(near(out.translation, [4.0, 2.6, -3.0], 1e-5));
}

#[test]
fn first_person_runs_are_bit_identical_and_aim_matches_the_pose() {
    let run = || {
        let mut rig = fp_rig();
        let mut outs = Vec::new();
        for k in 0..300u64 {
            let kf = k as f32;
            add_look(
                &mut rig,
                ludion_core::math::sin(kf * 0.37) * 4.0,
                ludion_core::math::cos(kf * 0.11) * 2.5,
            );
            let out = fp_tick(&mut rig, [kf * 0.01, 0.0, -kf * 0.02], k);
            let aim = rig.aim().expect("posed");
            assert_eq!(aim.rotation_deg(), out.rotation_deg, "tick {k}");
            outs.push(out);
        }
        outs
    };
    let (a, b) = (run(), run());
    for (x, y) in a.iter().zip(&b) {
        let bits = |o: &RigOutput| {
            o.translation
                .iter()
                .chain(&o.rotation_deg)
                .map(|v| v.to_bits())
                .collect::<Vec<_>>()
        };
        assert_eq!(bits(x), bits(y));
    }
}

#[test]
fn aim_forward_is_unit_and_matches_yaw_and_pitch() {
    let mut rig = fp_rig();
    set_look(&mut rig, 90.0, 0.0);
    fp_tick(&mut rig, [0.0; 3], 0);
    let f = rig.aim().unwrap().forward();
    assert!(near(f, [-1.0, 0.0, 0.0], 1e-5), "{f:?}");
    set_look(&mut rig, 0.0, 90.0 - 1e-3);
    fp_tick(&mut rig, [0.0; 3], 1);
    assert!(rig.aim().unwrap().forward()[1] < -0.99);
}

#[test]
fn switching_from_track_blends_and_keeps_the_yaw() {
    let path = straight();
    let mut rig = rig_with(rigid([0.0, 2.2, 4.5]));
    for k in 0..5 {
        tick(&mut rig, &path, [0.0, 0.0, -10.0], k);
    }
    let yaw = rig.state.yaw_deg;
    rig.rig = fp_cfg(1.0);
    let out = fp_tick(&mut rig, [0.0, 0.0, -10.0], 5);
    assert_eq!(rig.state.yaw_deg, yaw);
    assert!(rig.state.blend.is_some());
    let first_eye = [0.0, 1.6, -10.0];
    assert!(
        dist(out.translation, first_eye) > 0.5,
        "starts at the old pose"
    );
    for k in 6..70 {
        fp_tick(&mut rig, [0.0, 0.0, -10.0], k);
    }
    let out = fp_tick(&mut rig, [0.0, 0.0, -10.0], 70);
    assert!(rig.state.blend.is_none());
    assert!(near(out.translation, first_eye, 1e-5));
}

#[test]
fn snap_keeps_the_look() {
    let mut rig = fp_rig();
    set_look(&mut rig, 40.0, 10.0);
    fp_tick(&mut rig, [0.0; 3], 0);
    snap_rig(&mut rig);
    fp_tick(&mut rig, [5.0, 0.0, 0.0], 1);
    assert_eq!((rig.state.yaw_deg, rig.state.pitch_deg), (40.0, 10.0));
    assert!(near(rig.state.eye, [5.0, 1.6, 0.0], 1e-5));
}

#[test]
fn a_held_clock_still_looks_and_freezes_trauma() {
    let mut rig = fp_rig();
    rig.trauma = 0.5;
    fp_tick(&mut rig, [0.0; 3], 0);
    let shake_time = rig.state.shake_time;
    add_look(&mut rig, 10.0, 5.0);
    let out = fp_tick_dt(&mut rig, [2.0, 0.0, 0.0], 0, 0.0);
    assert_eq!((rig.state.yaw_deg, rig.state.pitch_deg), (10.0, 5.0));
    assert_eq!(rig.trauma, 0.5);
    assert_eq!(rig.state.shake_time, shake_time);
    assert!(
        (out.translation[1] - 1.6).abs() < 0.3,
        "eye rides the target while held"
    );
    assert_eq!(rig.aim().unwrap().eye[0], 2.0);
}

#[test]
fn camera_relative_follows_the_look_yaw() {
    let mut rig = fp_rig();
    set_look(&mut rig, 90.0, 0.0);
    fp_tick(&mut rig, [0.0; 3], 0);
    let forward = camera_relative([0.0, 1.0], &rig);
    assert!(near(forward, [-1.0, 0.0, 0.0], 1e-5), "{forward:?}");
}

#[test]
fn shake_never_moves_the_aim() {
    let mut shaken = fp_rig();
    shaken.trauma = 1.0;
    let mut calm = fp_rig();
    let mut moved = false;
    for k in 0..30u64 {
        for rig in [&mut shaken, &mut calm] {
            add_look(rig, 1.0, 0.5);
        }
        let a = fp_tick(&mut shaken, [0.0; 3], k);
        let b = fp_tick(&mut calm, [0.0; 3], k);
        moved |= a.rotation_deg != b.rotation_deg;
        assert_eq!(shaken.aim(), calm.aim(), "tick {k}");
    }
    assert!(moved, "the shake did move the output");
}

#[test]
fn first_person_needs_no_path_and_a_document_round_trips() {
    let rig: CameraRig = serde_json::from_value(serde_json::json!({
        "rig": { "mode": { "first_person": { "pitch_limit_deg": 80.0 } } },
        "look_deg": [1.0, 2.0],
    }))
    .unwrap();
    let RigMode::FirstPerson(fp) = &rig.rig.mode else {
        panic!("first_person mode")
    };
    assert_eq!((fp.pitch_limit_deg, fp.eye_offset), (80.0, [0.0, 1.6, 0.0]));
    let again: CameraRig = serde_json::from_value(serde_json::to_value(&rig).unwrap()).unwrap();
    assert_eq!(again, rig);
}

// ── kick and roll ────────────────────────────────────────────────────────────────────────────────

fn bits3(v: [f32; 3]) -> [u32; 3] {
    v.map(f32::to_bits)
}

#[test]
fn a_pitch_kick_moves_the_output_but_never_the_aim() {
    let mut rig = fp_rig();
    let mut twin = fp_rig();
    add_look(&mut rig, 30.0, 10.0);
    add_look(&mut twin, 30.0, 10.0);
    add_kick(&mut rig, 0.0, -3.0, 0.0);
    let out = fp_tick(&mut rig, [0.0; 3], 0);
    let base = fp_tick(&mut twin, [0.0; 3], 0);
    assert_ne!(out.rotation_deg, base.rotation_deg);
    assert_eq!(rig.aim(), twin.aim());
    assert_eq!(rig.yaw_deg().to_bits(), twin.yaw_deg().to_bits());
    assert_eq!(rig.state.pose, twin.state.pose);
    assert_eq!(
        camera_relative([0.0, 1.0], &rig).map(f32::to_bits),
        camera_relative([0.0, 1.0], &twin).map(f32::to_bits)
    );
}

#[test]
fn a_kick_decays_to_exactly_zero_and_rejoins_its_twin() {
    let mut rig = fp_rig();
    let mut twin = fp_rig();
    add_kick(&mut rig, 1.0, -2.0, 0.5);
    add_fov_kick(&mut rig, 3.0);
    let mut frame = 0;
    while rig.kick_deg != [0.0; 3] || rig.fov_kick_deg != 0.0 {
        fp_tick(&mut rig, [0.0; 3], frame);
        fp_tick(&mut twin, [0.0; 3], frame);
        frame += 1;
        assert!(frame < 600, "a kick rests within a bounded tick count");
    }
    let a = fp_tick(&mut rig, [0.0; 3], frame);
    let b = fp_tick(&mut twin, [0.0; 3], frame);
    assert_eq!(bits3(a.rotation_deg), bits3(b.rotation_deg));
    assert_eq!(rig, twin, "at rest the whole component is the twin's");
}

#[test]
fn a_scripted_look_and_kick_run_is_bit_identical() {
    let run = || {
        let mut rig = fp_rig();
        (0..90)
            .map(|k| {
                add_look(&mut rig, 0.7, -0.2);
                if k % 17 == 0 {
                    add_kick(&mut rig, 0.3, -1.5, 0.4);
                    add_fov_kick(&mut rig, 2.0);
                }
                let out = fp_tick(&mut rig, [0.0, 0.0, -(k as f32)], k);
                (bits3(out.rotation_deg), bits3(out.translation))
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(run(), run());
}

#[test]
fn a_held_clock_freezes_the_decay_and_still_shows_a_new_kick() {
    let mut rig = fp_rig();
    add_kick(&mut rig, 0.0, -4.0, 0.0);
    fp_tick(&mut rig, [0.0; 3], 0);
    fp_tick(&mut rig, [0.0; 3], 1);
    let frozen = rig.kick_deg;
    assert!(frozen[1] < 0.0 && frozen[1] > -4.0, "it has decayed some");
    let before = fp_tick_dt(&mut rig, [0.0; 3], 1, 0.0).rotation_deg;
    fp_tick_dt(&mut rig, [0.0; 3], 1, 0.0);
    assert_eq!(bits3(rig.kick_deg), bits3(frozen));
    add_kick(&mut rig, 0.0, -1.0, 0.0);
    let during = fp_tick_dt(&mut rig, [0.0; 3], 1, 0.0).rotation_deg;
    assert_ne!(during, before, "a kick added in a hold shows at once");
    // Resuming decays from the held value exactly as a rig holding that value would.
    let mut twin = rig.clone();
    fp_tick(&mut rig, [0.0; 3], 2);
    fp_tick(&mut twin, [0.0; 3], 2);
    assert_eq!(bits3(rig.kick_deg), bits3(twin.kick_deg));
    assert!(rig.kick_deg[1].abs() < (frozen[1] - 1.0).abs());
}

#[test]
fn positive_roll_raises_the_right_vector_and_persists() {
    let mut rig = fp_rig();
    let right =
        |out: &RigOutput| quat_rotate(euler_xyz_degrees_to_quat(out.rotation_deg), [1.0, 0.0, 0.0]);
    let level = fp_tick(&mut rig, [0.0; 3], 0);
    assert!(right(&level)[1].abs() < 1e-6);
    rig.roll_deg = 10.0;
    for k in 1..5 {
        let out = fp_tick(&mut rig, [0.0; 3], k);
        assert!(right(&out)[1] > 0.1, "tick {k}");
        assert_eq!(rig.roll_deg, 10.0, "the rig never consumes roll");
    }
    let mut twin = fp_rig();
    for k in 0..5 {
        fp_tick(&mut twin, [0.0; 3], k);
    }
    assert_eq!(rig.aim(), twin.aim());
    let mut kicked = fp_rig();
    add_kick(&mut kicked, 0.0, 0.0, 10.0);
    assert!(right(&fp_tick(&mut kicked, [0.0; 3], 0))[1] > 0.1);
}

#[test]
fn fov_channels_add_clamp_and_decay() {
    let cfg = RigConfig {
        fov_y_deg: Some(90.0),
        ..fp_cfg(0.0)
    };
    let mut rig = rig_with(cfg);
    rig.fov_offset_deg = 8.0;
    add_fov_kick(&mut rig, 4.0);
    let first = fp_tick(&mut rig, [0.0; 3], 0).fov_y_deg.unwrap();
    assert_eq!(first, 102.0, "a kick shows on the tick it is added");
    let mut last = first;
    for k in 1..200 {
        last = fp_tick(&mut rig, [0.0; 3], k).fov_y_deg.unwrap();
    }
    assert_eq!(last, 98.0);
    rig.fov_offset_deg = 500.0;
    assert_eq!(fp_tick(&mut rig, [0.0; 3], 200).fov_y_deg, Some(179.0));
    rig.fov_offset_deg = -500.0;
    assert_eq!(fp_tick(&mut rig, [0.0; 3], 201).fov_y_deg, Some(1.0));

    let mut inert = fp_rig();
    inert.fov_offset_deg = 8.0;
    add_fov_kick(&mut inert, 4.0);
    assert_eq!(fp_tick(&mut inert, [0.0; 3], 0).fov_y_deg, None);
}

#[test]
fn a_first_person_kick_clamps_at_the_pitch_limit() {
    let mut rig = fp_rig();
    add_look(&mut rig, 0.0, 85.0);
    add_kick(&mut rig, 0.0, 30.0, 0.0);
    let out = fp_tick(&mut rig, [0.0; 3], 0);
    let mut twin = fp_rig();
    add_look(&mut twin, 0.0, 89.0);
    let limit = fp_tick(&mut twin, [0.0; 3], 0);
    assert_eq!(bits3(out.rotation_deg), bits3(limit.rotation_deg));
}

#[test]
fn a_track_rig_is_bit_identical_at_zero_and_rolls_when_asked() {
    let path = straight();
    let run = |roll: f32| {
        let mut rig = rig_with(blended_cfg([0.0, 2.2, 4.5], 1.0));
        rig.roll_deg = roll;
        (0..30)
            .map(|k| tick(&mut rig, &path, [0.0, 0.0, -10.0 - k as f32 * 0.1], k))
            .collect::<Vec<_>>()
    };
    let plain = run(0.0);
    assert_eq!(plain, run(0.0));
    assert_ne!(run(8.0)[29].rotation_deg, plain[29].rotation_deg);
}

#[test]
fn a_switch_mid_kick_blends_from_the_unkicked_pose() {
    let mut rig = rig_with(fp_cfg(1.0));
    add_kick(&mut rig, 5.0, -5.0, 5.0);
    fp_tick(&mut rig, [0.0; 3], 0);
    fp_tick(&mut rig, [0.0; 3], 1);
    rig.rig = RigConfig {
        mode: RigMode::FirstPerson(FirstPersonRig {
            eye_offset: [0.0, 1.0, 0.0],
            ..FirstPersonRig::default()
        }),
        ..fp_cfg(1.0)
    };
    fp_tick(&mut rig, [0.0; 3], 2);
    let blend = rig.state.blend.as_ref().expect("a blend started");
    assert_eq!(blend.from.yaw_deg, 0.0);
    assert_eq!(blend.from.pitch_deg, 0.0);
    assert_ne!(rig.kick_deg, [0.0; 3], "a switch leaves the kick alone");
}

#[test]
fn snap_keeps_the_kick() {
    let mut rig = fp_rig();
    add_kick(&mut rig, 1.0, 2.0, 3.0);
    add_fov_kick(&mut rig, 4.0);
    fp_tick(&mut rig, [0.0; 3], 0);
    let kept = (rig.kick_deg, rig.fov_kick_deg);
    snap_rig(&mut rig);
    fp_tick_dt(&mut rig, [0.0; 3], 1, 0.0);
    assert_eq!((rig.kick_deg, rig.fov_kick_deg), kept);
}

#[test]
fn the_new_channels_serialize_only_when_off_rest() {
    let keys = [
        "kick",
        "kick_deg",
        "fov_kick_deg",
        "roll_deg",
        "fov_offset_deg",
    ];
    let at_rest = serde_json::to_value(CameraRig::default()).unwrap();
    for key in keys {
        assert!(at_rest.get(key).is_none(), "{key}");
    }
    let mut rig = CameraRig {
        roll_deg: 3.0,
        fov_offset_deg: 8.0,
        kick: KickConfig {
            half_life: 0.2,
            fov_half_life: 0.3,
        },
        ..CameraRig::default()
    };
    add_kick(&mut rig, 1.0, -2.0, 0.5);
    add_fov_kick(&mut rig, 4.0);
    let value = serde_json::to_value(&rig).unwrap();
    for key in keys {
        assert!(value.get(key).is_some(), "{key}");
    }
    let back: CameraRig = serde_json::from_value(value).unwrap();
    assert_eq!(back, rig);
    add_kick(&mut rig, f32::NAN, f32::INFINITY, 0.0);
    add_fov_kick(&mut rig, f32::NAN);
    assert_eq!((rig.kick_deg, rig.fov_kick_deg), ([1.0, -2.0, 0.5], 4.0));
}

fn out_bits(o: &RigOutput) -> Vec<u32> {
    o.translation
        .iter()
        .chain(&o.rotation_deg)
        .chain(&o.fov_y_deg)
        .map(|v| v.to_bits())
        .collect()
}

#[test]
fn resolved_camera_with_no_extra_look_is_the_ticks_camera_bit_for_bit() {
    let mut rig = fp_rig();
    rig.rig.fov_y_deg = Some(70.0);
    rig.trauma = 0.6;
    for k in 0..40u64 {
        let kf = k as f32;
        add_look(&mut rig, ludion_core::math::sin(kf * 0.3) * 3.0, 0.7);
        add_kick(&mut rig, 0.2, -1.0, 0.5);
        add_fov_kick(&mut rig, 1.5);
        let target = [kf * 0.05, 0.0, -kf * 0.03];
        let out = fp_tick(&mut rig, target, k);
        let resolved = resolved_camera(&rig, target, [0.0; 2]).unwrap();
        assert_eq!(out_bits(&resolved.view), out_bits(&out), "tick {k}");
        let aim = rig.aim().unwrap();
        assert_eq!(resolved.aim, aim);
    }
    let path = straight();
    let mut track = rig_with(rigid([0.0, 2.2, 4.5]));
    track.trauma = 0.5;
    for k in 0..20 {
        let target = [0.0, 0.0, -10.0 - k as f32];
        let out = tick(&mut track, &path, target, k);
        let resolved = resolved_camera(&track, target, [0.0; 2]).unwrap();
        assert_eq!(out_bits(&resolved.view), out_bits(&out), "track tick {k}");
    }
}

#[test]
fn resolved_camera_is_none_before_the_first_pose() {
    assert!(resolved_camera(&fp_rig(), [0.0; 3], [0.0; 2]).is_none());
}

#[test]
fn extra_look_equals_the_look_applied_on_a_held_tick() {
    let mut rig = fp_rig();
    rig.trauma = 0.4;
    add_kick(&mut rig, 0.3, -2.0, 1.0);
    let target = [1.0, 0.0, -2.0];
    for k in 0..10u64 {
        add_look(&mut rig, 1.5, 0.5);
        fp_tick(&mut rig, target, k);
    }
    for extra in [[10.0, 500.0], [-30.0, -20.0], [200.0, 0.0]] {
        let latched = resolved_camera(&rig, target, extra).unwrap();
        let mut reference = rig.clone();
        add_look(&mut reference, extra[0], extra[1]);
        let out = fp_tick_dt(&mut reference, target, 10, 0.0);
        assert_eq!(out_bits(&latched.view), out_bits(&out), "{extra:?}");
        assert_eq!(Some(latched.aim), reference.aim());
    }
}

#[test]
fn extra_look_is_ignored_on_track_rigs_and_during_a_blend() {
    let path = straight();
    let mut track = rig_with(rigid([0.0, 2.2, 4.5]));
    tick(&mut track, &path, [0.0, 0.0, -10.0], 0);
    let base = resolved_camera(&track, [0.0, 0.0, -10.0], [0.0; 2]).unwrap();
    let looked = resolved_camera(&track, [0.0, 0.0, -10.0], [30.0, 10.0]).unwrap();
    assert_eq!(base, looked);

    let mut rig = fp_rig();
    fp_tick(&mut rig, [0.0; 3], 0);
    rig.rig.fov_y_deg = Some(50.0);
    fp_tick(&mut rig, [0.0; 3], 1);
    assert!(rig.state.blend.is_none());
    rig.rig = fp_cfg(1.0);
    rig.rig.fov_y_deg = Some(60.0);
    fp_tick(&mut rig, [0.0; 3], 2);
    assert!(rig.state.blend.is_some());
    let base = resolved_camera(&rig, [0.0; 3], [0.0; 2]).unwrap();
    let looked = resolved_camera(&rig, [0.0; 3], [30.0, 10.0]).unwrap();
    assert_eq!(base, looked);
}

#[test]
fn counts_convert_through_the_rigs_one_sensitivity() {
    let mut rig = fp_rig();
    assert_eq!(CameraRig::DEFAULT_LOOK_DEG_PER_COUNT, 0.1);
    rig.look_deg_per_count = 0.25;
    add_look_counts(&mut rig, 8.0, 4.0);
    assert_eq!(rig.look_deg, [-2.0, 1.0]);
    assert_eq!(look_from_counts(&rig, 8.0, 4.0), [-2.0, 1.0]);
    add_look_counts(&mut rig, f32::NAN, 4.0);
    assert_eq!(rig.look_deg, [-2.0, 2.0]);
}

#[test]
fn sensitivity_is_serialized_only_off_the_default() {
    let mut rig = fp_rig();
    assert!(
        serde_json::to_value(&rig)
            .unwrap()
            .get("look_deg_per_count")
            .is_none()
    );
    rig.look_deg_per_count = 0.05;
    let value = serde_json::to_value(&rig).unwrap();
    assert_eq!(value["look_deg_per_count"], 0.05f32);
    let back: CameraRig = serde_json::from_value(value).unwrap();
    assert_eq!(back.look_deg_per_count, 0.05);
    rig.look_deg_per_count = f32::NAN;
    assert_eq!(
        ludion_camera::invalid_field(&rig)
            .map(|(p, _)| p)
            .as_deref(),
        Some("/look_deg_per_count")
    );
}

// ── chase and follow ─────────────────────────────────────────────────────────────────────────────

fn boom_cfg(mode: RigMode, blend_seconds: f32) -> RigConfig {
    RigConfig {
        mode,
        blend_in: BlendIn {
            seconds: blend_seconds,
            curve: BlendCurve::Linear,
        },
        look_ahead: LookAhead {
            distance: 0.0,
            ..LookAhead::default()
        },
        ..RigConfig::default()
    }
}

fn chase_rig(chase: ChaseRig) -> CameraRig {
    rig_with(boom_cfg(RigMode::Chase(chase), 0.0))
}

fn follow_rig() -> CameraRig {
    rig_with(boom_cfg(RigMode::Follow(FollowRig::default()), 0.0))
}

#[test]
fn chase_pivot_springs_to_the_orbit_eye_at_rest() {
    let mut rig = chase_rig(ChaseRig::default());
    fp_tick(&mut rig, [0.0; 3], 0);
    assert_eq!(rig.state.pivot, Some([0.0; 3]));
    let target = [3.0, 0.0, -5.0];
    let mut out = fp_tick(&mut rig, target, 1);
    // One tick behind the target: the spring, not the boom, lags.
    assert!(dist(out.translation, orbit_eye(target, 0.0, 20.0, 6.0)) > 0.5);
    for k in 2..400 {
        out = fp_tick(&mut rig, target, k);
    }
    let want = orbit_eye(target, 0.0, 20.0, 6.0);
    assert!(
        near(out.translation, want, 1e-3),
        "{:?} {want:?}",
        out.translation
    );
    let aim = rig.aim().unwrap();
    assert_eq!((aim.yaw_deg, aim.pitch_deg), (0.0, 20.0));
}

#[test]
fn chase_yaw_is_continuous_across_the_seam_under_steady_look() {
    let mut rig = chase_rig(ChaseRig::default());
    set_look(&mut rig, 170.0, 20.0);
    let mut last = fp_tick(&mut rig, [0.0; 3], 0).translation;
    let mut crossed = false;
    for k in 1..40 {
        add_look(&mut rig, 3.0, 0.0);
        let eye = fp_tick(&mut rig, [0.0; 3], k).translation;
        // A 3 degree turn moves a 6 m boom at most ~0.32 m.
        assert!(dist(eye, last) < 0.4, "tick {k}: {last:?} -> {eye:?}");
        crossed |= rig.state.yaw_deg < 0.0;
        last = eye;
    }
    assert!(crossed, "the yaw wrapped through the seam");
}

#[test]
fn equal_pitch_limits_fix_the_pitch_against_look() {
    let mut rig = chase_rig(ChaseRig {
        pitch_min_deg: 35.0,
        pitch_max_deg: 35.0,
        pitch_deg: 35.0,
        ..ChaseRig::default()
    });
    for k in 0..5 {
        add_look(&mut rig, 1.0, 20.0 * (k as f32 - 2.0));
        fp_tick(&mut rig, [0.0; 3], k);
        assert_eq!(rig.state.pitch_deg, 35.0);
    }
    assert!((rig.state.yaw_deg - 5.0).abs() < 1e-4, "yaw still turns");
}

#[test]
fn follow_sits_exactly_on_its_boom_and_consumes_look() {
    let mut rig = follow_rig();
    let target = [3.0, 1.0, -5.0];
    let out = fp_tick(&mut rig, target, 0);
    assert_eq!(rig.state.eye, orbit_eye(target, 0.0, 45.0, 10.0));
    assert_eq!(out.translation, orbit_eye(target, 0.0, 45.0, 10.0));
    add_look(&mut rig, 30.0, 10.0);
    fp_tick(&mut rig, target, 1);
    assert_eq!(rig.look_deg, [0.0; 2], "look is consumed");
    assert_eq!(rig.state.eye, orbit_eye(target, 0.0, 45.0, 10.0));
    assert_eq!(rig.aim().unwrap().yaw_deg, 0.0);
}

#[test]
fn chase_to_first_person_keeps_the_yaw_and_enters_at_the_pitch() {
    let mut rig = chase_rig(ChaseRig::default());
    set_look(&mut rig, 70.0, 20.0);
    fp_tick(&mut rig, [0.0; 3], 0);
    rig.rig = RigConfig {
        mode: RigMode::FirstPerson(FirstPersonRig {
            enter_pitch_deg: Some(-5.0),
            ..FirstPersonRig::default()
        }),
        ..fp_cfg(0.0)
    };
    fp_tick(&mut rig, [0.0; 3], 1);
    assert_eq!(rig.state.yaw_deg, 70.0);
    assert_eq!(rig.state.pitch_deg, -5.0);
    assert_eq!(rig.state.pivot, None);
    // Without `enter_pitch_deg` the pitch is carried.
    let mut rig = chase_rig(ChaseRig::default());
    fp_tick(&mut rig, [0.0; 3], 0);
    rig.rig = fp_cfg(0.0);
    fp_tick(&mut rig, [0.0; 3], 1);
    assert_eq!(rig.state.pitch_deg, 20.0);
}

#[test]
fn first_person_to_chase_keeps_the_yaw_and_resets_the_pitch() {
    let mut rig = fp_rig();
    set_look(&mut rig, -120.0, 60.0);
    fp_tick(&mut rig, [0.0; 3], 0);
    rig.rig = boom_cfg(RigMode::Chase(ChaseRig::default()), 0.0);
    fp_tick(&mut rig, [0.0; 3], 1);
    assert_eq!(rig.state.yaw_deg, -120.0);
    assert_eq!(rig.state.pitch_deg, 20.0);
    // An authored yaw wins over the carried one.
    rig.rig = boom_cfg(
        RigMode::Chase(ChaseRig {
            yaw_deg: Some(30.0),
            ..ChaseRig::default()
        }),
        0.0,
    );
    fp_tick(&mut rig, [0.0; 3], 2);
    assert_eq!(rig.state.yaw_deg, 30.0);
}

#[test]
fn a_held_tick_applies_chase_look_with_a_frozen_pivot() {
    let mut rig = chase_rig(ChaseRig::default());
    fp_tick(&mut rig, [0.0; 3], 0);
    fp_tick(&mut rig, [4.0, 0.0, 0.0], 1);
    let pivot = rig.state.pivot;
    add_look(&mut rig, 12.0, 0.0);
    let out = fp_tick_dt(&mut rig, [4.0, 0.0, 0.0], 1, 0.0);
    assert_eq!(rig.state.pivot, pivot);
    assert_eq!(rig.state.yaw_deg, 12.0);
    assert_eq!(out.translation, orbit_eye(pivot.unwrap(), 12.0, 20.0, 6.0));
}

#[test]
fn resolved_camera_on_chase_equals_look_then_a_held_tick() {
    let mut rig = chase_rig(ChaseRig::default());
    for k in 0..30 {
        fp_tick(&mut rig, [k as f32 * 0.1, 0.0, -2.0], k);
    }
    let target = [2.9, 0.0, -2.0];
    let latched = resolved_camera(&rig, target, [25.0, -7.0]).unwrap();
    let mut held = rig.clone();
    add_look(&mut held, 25.0, -7.0);
    let out = fp_tick_dt(&mut held, target, 30, 0.0);
    assert_eq!(latched.view, out);
    assert_eq!(latched.aim, held.aim().unwrap());
    assert_eq!(
        resolved_camera(&rig, target, [0.0; 2]).unwrap().view,
        fp_tick_dt(&mut rig.clone(), target, 30, 0.0)
    );
}

#[test]
fn resolved_camera_ignores_the_look_mid_blend_and_on_follow() {
    let mut rig = fp_rig();
    fp_tick(&mut rig, [0.0; 3], 0);
    rig.rig = boom_cfg(RigMode::Chase(ChaseRig::default()), 1.0);
    fp_tick(&mut rig, [0.0; 3], 1);
    assert!(rig.state.blend.is_some());
    let base = resolved_camera(&rig, [0.0; 3], [0.0; 2]).unwrap();
    assert_eq!(base, resolved_camera(&rig, [0.0; 3], [30.0, 10.0]).unwrap());
    let mut rig = follow_rig();
    fp_tick(&mut rig, [0.0; 3], 0);
    let base = resolved_camera(&rig, [0.0; 3], [0.0; 2]).unwrap();
    assert_eq!(base, resolved_camera(&rig, [0.0; 3], [30.0, 10.0]).unwrap());
}

#[test]
fn the_boom_modes_serialize_and_default_compactly() {
    let value = serde_json::to_value(FirstPersonRig::default()).unwrap();
    assert!(value.get("enter_pitch_deg").is_none());
    let back: FirstPersonRig = serde_json::from_value(value).unwrap();
    assert_eq!(back, FirstPersonRig::default());
    let rig: CameraRig =
        serde_json::from_value(serde_json::json!({"rig": {"mode": {"chase": {"distance": 4.0}}}}))
            .unwrap();
    let RigMode::Chase(chase) = &rig.rig.mode else {
        panic!("chase");
    };
    assert_eq!(
        (chase.distance, chase.pitch_deg, chase.yaw_deg),
        (4.0, 20.0, None)
    );
    let value = serde_json::to_value(fp_rig()).unwrap();
    assert!(value["state"].get("pivot").is_none());
    assert!(value["state"].get("pivot_velocity").is_none());
}

// ── collision, framing and recenter ──────────────────────────────────────────────────────────────

/// An infinite slab of solid between `z0` and `z1`: analytic sphere casts along any direction.
#[derive(Debug)]
struct Slab {
    z0: f32,
    z1: f32,
}

impl RigCollision for Slab {
    fn cast(&self, from: [f32; 3], dir: [f32; 3], max: f32, radius: f32) -> Option<f32> {
        let (lo, hi) = (self.z0 - radius, self.z1 + radius);
        if from[2] > lo && from[2] < hi {
            return Some(0.0);
        }
        let entry = if dir[2] > 0.0 && from[2] <= lo {
            lo
        } else if dir[2] < 0.0 && from[2] >= hi {
            hi
        } else {
            return None;
        };
        let d = (entry - from[2]) / dir[2];
        (d <= max).then_some(d)
    }
}

fn collide_cfg(collision: RigCollisionConfig) -> RigConfig {
    RigConfig {
        collision,
        ..boom_cfg(RigMode::Chase(ChaseRig::default()), 0.0)
    }
}

fn on() -> RigCollisionConfig {
    RigCollisionConfig {
        enabled: true,
        ..RigCollisionConfig::default()
    }
}

fn tick_with(
    rig: &mut CameraRig,
    target: [f32; 3],
    frame: u64,
    game_dt: f32,
    collision: Option<&dyn RigCollision>,
) -> RigOutput {
    let input = RigInput {
        target: Some(target),
        path: None,
        game_dt,
        dt: DT,
        game_frame: FrameIndex::new(frame),
        camera_fov_y_deg: None,
        viewport: None,
        camera_ortho_height: None,
        collision,
    };
    step_rig(rig, &input).expect("target present")
}

fn full_boom() -> f32 {
    6.0
}

#[test]
fn a_hit_pulls_the_boom_in_on_the_same_tick() {
    let wall = Slab { z0: 3.0, z1: 50.0 };
    let mut rig = rig_with(collide_cfg(on()));
    let out = tick_with(&mut rig, [0.0; 3], 0, DT, Some(&wall));
    let boom = rig.state.boom.expect("pulled in");
    assert!(boom < full_boom() - 2.0, "{boom}");
    assert!((dist(out.translation, [0.0; 3]) - boom).abs() < 1e-4);
    // The eye sphere stays clear of the wall.
    assert!(out.translation[2] + 0.3 <= 3.0 + 1e-4);
    assert_eq!(rig.state.boom_hold, 0.15);
    assert!(!out.stuck);
    // Aim reports the collided eye; the uncollided one stays in the state.
    assert_eq!(rig.aim().unwrap().eye, out.translation);
    assert!(rig.state.eye[2] > 3.0);
}

#[test]
fn the_boom_holds_then_eases_back_and_a_held_clock_freezes_the_hold() {
    let wall = Slab { z0: 3.0, z1: 50.0 };
    let far = Slab { z0: 90.0, z1: 91.0 };
    let mut rig = rig_with(collide_cfg(on()));
    tick_with(&mut rig, [0.0; 3], 0, DT, Some(&wall));
    let pulled = rig.state.boom.unwrap();
    // A held clock neither spends the hold nor eases.
    for _ in 0..30 {
        tick_with(&mut rig, [0.0; 3], 0, 0.0, Some(&far));
    }
    assert_eq!((rig.state.boom, rig.state.boom_hold), (Some(pulled), 0.15));
    // The hold spends on gameplay time with the boom unchanged...
    for k in 1..=8 {
        tick_with(&mut rig, [0.0; 3], k, DT, Some(&far));
        assert_eq!(rig.state.boom, Some(pulled), "tick {k}");
    }
    // ...then it eases back out to the full boom and the state returns to default.
    let mut last = pulled;
    let mut grew = false;
    for k in 9..600 {
        tick_with(&mut rig, [0.0; 3], k, DT, Some(&far));
        match rig.state.boom {
            Some(boom) => {
                assert!(boom >= last, "monotone recovery");
                grew |= boom > pulled;
                last = boom;
            }
            None => break,
        }
    }
    assert!(grew);
    assert_eq!((rig.state.boom, rig.state.boom_hold), (None, 0.0));
}

#[test]
fn a_deeper_hit_during_recovery_pulls_in_at_once_and_restarts_the_hold() {
    let near_wall = Slab { z0: 4.0, z1: 50.0 };
    let nearer = Slab { z0: 2.0, z1: 50.0 };
    let mut rig = rig_with(collide_cfg(on()));
    tick_with(&mut rig, [0.0; 3], 0, DT, Some(&near_wall));
    let first = rig.state.boom.unwrap();
    for k in 1..4 {
        tick_with(&mut rig, [0.0; 3], k, DT, Some(&near_wall));
    }
    assert!(rig.state.boom_hold < 0.15);
    tick_with(&mut rig, [0.0; 3], 4, DT, Some(&nearer));
    assert!(rig.state.boom.unwrap() < first);
    assert_eq!(rig.state.boom_hold, 0.15);
}

#[test]
fn starting_inside_retries_from_the_target_then_falls_back_and_reports_stuck() {
    // The pivot sits inside the slab but the target does not: the retry from the target finds the
    // wall between it and the eye.
    let slab = Slab { z0: 2.5, z1: 3.5 };
    let mut rig = rig_with(RigConfig {
        focus_offset: [0.0, 0.0, 3.0],
        ..collide_cfg(on())
    });
    let out = tick_with(&mut rig, [0.0; 3], 0, DT, Some(&slab));
    assert!(!out.stuck);
    let boom = rig.state.boom.expect("pulled in");
    assert!(boom >= 0.6 && boom < full_boom());
    // Both inside: the boom holds at `min_distance` and the tick reports stuck.
    let all = Slab {
        z0: -100.0,
        z1: 100.0,
    };
    let mut rig = rig_with(collide_cfg(on()));
    let out = tick_with(&mut rig, [0.0; 3], 0, DT, Some(&all));
    assert!(out.stuck);
    assert_eq!(rig.state.boom, Some(0.6));
    assert!((dist(out.translation, [0.0; 3]) - 0.6).abs() < 1e-4);
}

#[test]
fn disabled_collision_is_bit_identical_to_no_collision() {
    let wall = Slab { z0: 3.0, z1: 50.0 };
    let mut plain = rig_with(collide_cfg(RigCollisionConfig::default()));
    let mut disabled = plain.clone();
    let mut absent = rig_with(collide_cfg(on()));
    for k in 0..60 {
        for rig in [&mut plain, &mut disabled, &mut absent] {
            add_look(rig, 1.5, 0.2);
        }
        let target = [k as f32 * 0.05, 0.0, -1.0];
        let a = tick_with(&mut plain, target, k, DT, None);
        let b = tick_with(&mut disabled, target, k, DT, Some(&wall));
        let c = tick_with(&mut absent, target, k, DT, None);
        assert_eq!((a, a), (b, c));
    }
    // `last_applied` carries the authored config, which differs by the enabled flag alone.
    let json = |rig: &CameraRig| {
        let mut state = serde_json::to_value(&rig.state).unwrap();
        state.as_object_mut().unwrap().remove("last_applied");
        state
    };
    assert_eq!(json(&plain), json(&disabled));
    assert_eq!(json(&plain), json(&absent));
    assert!(json(&plain).get("boom").is_none());
}

#[test]
fn track_collision_casts_from_the_focus() {
    let path = straight();
    let wall = Slab {
        z0: -17.0,
        z1: -10.0,
    };
    let mut rig = rig_with(RigConfig {
        collision: on(),
        ..rigid([0.0, 0.0, 4.5])
    });
    // Target at z = -20: the focus is on it and the eye 4.5 m behind at z = -15.5, inside the wall.
    let out = tick(&mut rig, &path, [0.0, 1.0, -20.0], 0);
    let _ = out;
    let input = RigInput {
        target: Some([0.0, 1.0, -20.0]),
        path: Some(&path),
        game_dt: DT,
        dt: DT,
        game_frame: FrameIndex::new(1),
        camera_fov_y_deg: None,
        viewport: None,
        camera_ortho_height: None,
        collision: Some(&wall),
    };
    let out = step_rig(&mut rig, &input).unwrap();
    let boom = rig.state.boom.expect("pulled in");
    assert!(boom < 4.5);
    assert!(out.translation[2] + 0.3 <= -17.0 + 1e-3 || out.translation[2] - 0.3 >= -10.0);
}

fn framed(weight: f32) -> Framing {
    Framing {
        weight,
        pivot_offset: [1.0, 0.5, 0.0],
        yaw_offset_deg: 20.0,
        pitch_offset_deg: 5.0,
        distance: Some(4.0),
        half_life: 0.12,
    }
}

#[test]
fn framing_at_weight_zero_is_bit_identical_to_no_framing() {
    let mut plain = chase_rig(ChaseRig::default());
    let mut zero = chase_rig(ChaseRig::default());
    zero.framing = framed(0.0);
    for k in 0..40 {
        add_look(&mut plain, 2.0, 0.5);
        add_look(&mut zero, 2.0, 0.5);
        let target = [k as f32 * 0.1, 0.0, -2.0];
        assert_eq!(
            fp_tick(&mut plain, target, k),
            fp_tick(&mut zero, target, k)
        );
    }
    assert_eq!(plain.state, zero.state);
}

#[test]
fn framing_reaches_full_weight_and_returns_to_exact_rest() {
    let mut rig = chase_rig(ChaseRig::default());
    fp_tick(&mut rig, [0.0; 3], 0);
    rig.framing = framed(1.0);
    for k in 1..400 {
        fp_tick(&mut rig, [0.0; 3], k);
    }
    assert_eq!(rig.state.framing_weight, 1.0);
    let aim = rig.aim().unwrap();
    assert!((aim.yaw_deg - 20.0).abs() < 1e-4);
    assert!((aim.pitch_deg - 25.0).abs() < 1e-4);
    assert_eq!(rig.state.yaw_deg, 0.0, "the unframed orbit yaw stays");
    assert!(near(
        aim.eye,
        orbit_eye([1.0, 0.5, 0.0], 20.0, 25.0, 4.0),
        1e-3
    ));
    // A framed pivot offset rotates with the orbit yaw.
    set_look(&mut rig, 90.0, 20.0);
    fp_tick(&mut rig, [0.0; 3], 401);
    let aim = rig.aim().unwrap();
    assert!(near(
        aim.eye,
        orbit_eye([0.0, 0.5, -1.0], 110.0, 25.0, 4.0),
        1e-3
    ));
    rig.framing.weight = 0.0;
    for k in 402..800 {
        fp_tick(&mut rig, [0.0; 3], k);
    }
    assert_eq!(rig.state.framing_weight, 0.0);
    assert!(
        serde_json::to_value(&rig.state)
            .unwrap()
            .get("framing_weight")
            .is_none()
    );
}

#[test]
fn a_snap_takes_the_framing_weight_at_once() {
    let mut rig = chase_rig(ChaseRig::default());
    rig.framing = framed(1.0);
    fp_tick(&mut rig, [0.0; 3], 0);
    assert_eq!(rig.state.framing_weight, 1.0);
}

#[test]
fn the_latch_with_framing_equals_look_then_a_held_tick() {
    let mut rig = chase_rig(ChaseRig::default());
    fp_tick(&mut rig, [0.0; 3], 0);
    rig.framing = framed(1.0);
    for k in 1..30 {
        fp_tick(&mut rig, [k as f32 * 0.1, 0.0, -2.0], k);
    }
    assert!(rig.state.framing_weight > 0.0 && rig.state.framing_weight < 1.0);
    let target = [2.9, 0.0, -2.0];
    let latched = resolved_camera(&rig, target, [25.0, -7.0]).unwrap();
    let mut held = rig.clone();
    add_look(&mut held, 25.0, -7.0);
    let out = fp_tick_dt(&mut held, target, 30, 0.0);
    assert_eq!(latched.view, out);
    assert_eq!(latched.aim, held.aim().unwrap());
}

fn recenter_rig(min_speed: f32) -> CameraRig {
    chase_rig(ChaseRig {
        recenter: Recenter {
            enabled: true,
            delay: 0.5,
            half_life: 0.2,
            min_speed,
        },
        ..ChaseRig::default()
    })
}

#[test]
fn recenter_turns_behind_the_motion_only_after_the_delay_without_look() {
    let mut rig = recenter_rig(1.0);
    let mut x = 0.0;
    fp_tick(&mut rig, [x, 0.0, 0.0], 0);
    for k in 1..=25 {
        x += 3.0 * DT;
        fp_tick(&mut rig, [x, 0.0, 0.0], k);
        assert_eq!(rig.state.yaw_deg, 0.0, "tick {k}: still inside the delay");
    }
    for k in 26..=120 {
        x += 3.0 * DT;
        fp_tick(&mut rig, [x, 0.0, 0.0], k);
    }
    assert!(
        (rig.state.yaw_deg + 90.0).abs() < 0.5,
        "{}",
        rig.state.yaw_deg
    );
    // A nonzero look restarts the wait.
    add_look(&mut rig, 30.0, 0.0);
    x += 3.0 * DT;
    fp_tick(&mut rig, [x, 0.0, 0.0], 121);
    assert!(rig.state.look_idle < 2.0 * DT);
    let yaw = rig.state.yaw_deg;
    for k in 122..=140 {
        x += 3.0 * DT;
        fp_tick(&mut rig, [x, 0.0, 0.0], k);
    }
    assert_eq!(rig.state.yaw_deg, yaw);
}

#[test]
fn recenter_never_turns_below_min_speed_and_stays_off_by_default() {
    let mut slow = recenter_rig(1.0);
    let mut off = chase_rig(ChaseRig::default());
    let mut x = 0.0;
    for k in 0..200 {
        x += 0.5 * DT;
        fp_tick(&mut slow, [x, 0.0, 0.0], k);
        fp_tick(&mut off, [x * 6.0, 0.0, 0.0], k);
    }
    assert_eq!(slow.state.yaw_deg, 0.0);
    assert_eq!(off.state.yaw_deg, 0.0);
    assert_eq!(off.state.look_idle, 0.0);
}

// ── pan ──────────────────────────────────────────────────────────────────────────────────────────

fn pan_rig(pan: PanRig) -> CameraRig {
    rig_with(boom_cfg(RigMode::Pan(pan), 0.0))
}

/// One tick of a `pan` rig: no target, no path.
fn pan_tick(rig: &mut CameraRig, frame: u64, game_dt: f32) -> RigOutput {
    let input = RigInput {
        target: None,
        path: None,
        game_dt,
        dt: DT,
        game_frame: FrameIndex::new(frame),
        camera_fov_y_deg: None,
        viewport: None,
        camera_ortho_height: None,
        collision: None,
    };
    step_rig(rig, &input).expect("a pan rig needs no target")
}

/// The focus after `ticks` ticks of `stick`.
fn panned(pan: PanRig, stick: [f32; 2], ticks: u64) -> [f32; 2] {
    let mut rig = pan_rig(pan);
    for k in 0..ticks {
        add_pan(&mut rig, stick[0], stick[1]);
        pan_tick(&mut rig, k, DT);
    }
    rig.state.pan_focus.expect("in pan")
}

fn focus_eye(pan: &PanRig, focus: [f32; 2], distance: f32) -> [f32; 3] {
    orbit_eye(
        [focus[0], pan.ground_y, focus[1]],
        pan.yaw_deg,
        pan.pitch_deg,
        distance,
    )
}

#[test]
fn pan_with_no_target_poses_at_the_authored_focus_and_distance_on_the_first_tick() {
    let pan = PanRig {
        focus: [3.0, -4.0],
        ground_y: 1.5,
        yaw_deg: 30.0,
        ..PanRig::default()
    };
    let mut rig = pan_rig(pan.clone());
    let out = pan_tick(&mut rig, 0, DT);
    assert!(near(
        out.translation,
        focus_eye(&pan, pan.focus, 20.0),
        1e-5
    ));
    assert_eq!(rig.state.pan_focus, Some([3.0, -4.0]));
    assert_eq!(rig.state.pan_distance, Some(20.0));
    let aim = rig.aim().unwrap();
    assert_eq!((aim.yaw_deg, aim.pitch_deg), (30.0, 55.0));
    // The authored distance is clamped to the limits.
    let mut far = pan_rig(PanRig {
        distance: 500.0,
        ..PanRig::default()
    });
    pan_tick(&mut far, 0, DT);
    assert_eq!(far.state.pan_distance, Some(60.0));
}

#[test]
fn pan_speed_scales_with_the_distance() {
    let at = |distance| {
        panned(
            PanRig {
                distance,
                ..PanRig::default()
            },
            [1.0, 0.0],
            30,
        )[0]
    };
    let (near_by, far_off) = (at(10.0), at(20.0));
    // 0.75 distances a second for half a second.
    assert!((near_by - 3.75).abs() < 1e-3, "{near_by}");
    assert!((far_off - 2.0 * near_by).abs() < 1e-3, "{far_off}");
}

#[test]
fn a_forward_stick_moves_the_focus_along_the_view_yaw() {
    let at = |yaw_deg| {
        panned(
            PanRig {
                yaw_deg,
                ..PanRig::default()
            },
            [0.0, 1.0],
            30,
        )
    };
    let [x, z] = at(0.0);
    assert!(x.abs() < 1e-4 && z < -7.0, "{x} {z}");
    let [x, z] = at(90.0);
    assert!(x < -7.0 && z.abs() < 1e-4, "{x} {z}");
}

#[test]
fn many_notches_stop_exactly_on_the_distance_limits() {
    let mut rig = pan_rig(PanRig::default());
    add_zoom(&mut rig, 1.0);
    pan_tick(&mut rig, 0, DT);
    let one_in = rig.state.pan_distance.unwrap();
    assert!((one_in - 18.0).abs() < 1e-4, "{one_in}");
    add_zoom(&mut rig, 100.0);
    pan_tick(&mut rig, 1, DT);
    assert_eq!(rig.state.pan_distance, Some(5.0));
    add_zoom(&mut rig, -100.0);
    pan_tick(&mut rig, 2, DT);
    assert_eq!(rig.state.pan_distance, Some(60.0));
}

#[test]
fn a_focus_pushed_past_the_bounds_stops_on_the_edge() {
    let pan = PanRig {
        bounds: Some(PanBounds {
            min: [-2.0, -3.0],
            max: [2.0, 3.0],
        }),
        ..PanRig::default()
    };
    assert_eq!(panned(pan.clone(), [1.0, 1.0], 120), [2.0, -3.0]);
    assert_eq!(panned(pan, [-1.0, -1.0], 120), [-2.0, 3.0]);
}

#[test]
fn the_pan_intents_are_consumed_and_other_modes_drop_them() {
    let mut rig = pan_rig(PanRig::default());
    add_pan(&mut rig, 1.0, 0.0);
    add_pan(&mut rig, f32::NAN, 0.5);
    add_zoom(&mut rig, 1.0);
    add_zoom(&mut rig, f32::INFINITY);
    assert_eq!((rig.pan, rig.zoom_notches), ([1.0, 0.5], 1.0));
    add_look(&mut rig, 4.0, 4.0);
    pan_tick(&mut rig, 0, DT);
    assert_eq!((rig.pan, rig.zoom_notches), ([0.0; 2], 0.0));
    assert_eq!(rig.look_deg, [0.0; 2]);

    let mut follow = follow_rig();
    let mut twin = follow_rig();
    add_pan(&mut follow, 1.0, 1.0);
    add_zoom(&mut follow, 3.0);
    let out = fp_tick(&mut follow, [0.0; 3], 0);
    assert_eq!(out, fp_tick(&mut twin, [0.0; 3], 0));
    assert_eq!(follow, twin);
}

#[test]
fn a_tick_that_poses_nothing_still_consumes_the_pan_intents() {
    let mut rig = follow_rig();
    add_pan(&mut rig, 1.0, 1.0);
    add_zoom(&mut rig, 3.0);
    let input = RigInput {
        target: None,
        path: None,
        game_dt: DT,
        dt: DT,
        game_frame: FrameIndex::ZERO,
        camera_fov_y_deg: None,
        viewport: None,
        camera_ortho_height: None,
        collision: None,
    };
    assert_eq!(step_rig(&mut rig, &input), None);
    assert_eq!((rig.pan, rig.zoom_notches), ([0.0; 2], 0.0));
}

#[test]
fn a_held_clock_still_pans_by_sim_time_and_freezes_trauma() {
    let mut rig = pan_rig(PanRig::default());
    pan_tick(&mut rig, 0, DT);
    add_trauma(&mut rig, 0.5);
    add_pan(&mut rig, 1.0, 0.0);
    pan_tick(&mut rig, 0, 0.0);
    let [x, _] = rig.state.pan_focus.unwrap();
    assert!((x - 0.75 * 20.0 * DT).abs() < 1e-5, "{x}");
    assert_eq!(rig.trauma, 0.5);
    assert_eq!(rig.state.shake_time, 0.0);
    pan_tick(&mut rig, 1, DT);
    assert!(rig.trauma < 0.5);
}

#[test]
fn a_snap_keeps_the_focus_and_distance_and_a_yaw_rewrite_blends() {
    let mut rig = pan_rig(PanRig::default());
    add_pan(&mut rig, 1.0, 1.0);
    add_zoom(&mut rig, 3.0);
    for k in 0..10 {
        pan_tick(&mut rig, k, DT);
    }
    let held = (rig.state.pan_focus, rig.state.pan_distance);
    snap_rig(&mut rig);
    pan_tick(&mut rig, 10, DT);
    assert_eq!((rig.state.pan_focus, rig.state.pan_distance), held);
    assert!(rig.state.blend.is_none());

    let before = rig.aim().unwrap().eye;
    rig.rig = boom_cfg(
        RigMode::Pan(PanRig {
            yaw_deg: 90.0,
            focus: [100.0, 100.0],
            distance: 55.0,
            ..PanRig::default()
        }),
        1.0,
    );
    let out = pan_tick(&mut rig, 11, DT);
    assert_eq!((rig.state.pan_focus, rig.state.pan_distance), held);
    assert!(rig.state.blend.is_some());
    assert!(
        near(out.translation, before, 1e-5),
        "starts at the old pose"
    );
    for k in 12..80 {
        pan_tick(&mut rig, k, DT);
    }
    assert!(rig.state.blend.is_none());
    assert_eq!(rig.aim().unwrap().yaw_deg, 90.0);
}

#[test]
fn chase_to_pan_blends_and_starts_under_the_old_aim() {
    let target = [4.0, 1.0, -6.0];
    let mut rig = chase_rig(ChaseRig::default());
    for k in 0..5 {
        fp_tick(&mut rig, target, k);
    }
    let old = rig.aim().unwrap();
    let forward = old.forward();
    let along = -old.eye[1] / forward[1];
    let under = [
        old.eye[0] + forward[0] * along,
        old.eye[2] + forward[2] * along,
    ];
    rig.rig = boom_cfg(RigMode::Pan(PanRig::default()), 1.0);
    let out = fp_tick(&mut rig, target, 5);
    assert_eq!(rig.state.pan_focus, Some(under));
    assert_eq!(rig.state.pan_distance, Some(20.0));
    assert!(rig.state.pivot.is_none());
    assert!(
        near(out.translation, old.eye, 1e-5),
        "starts at the old pose"
    );
    for k in 6..80 {
        fp_tick(&mut rig, target, k);
    }
    let out = fp_tick(&mut rig, target, 80);
    assert!(near(
        out.translation,
        focus_eye(&PanRig::default(), under, 20.0),
        1e-4
    ));
}

#[test]
fn pan_to_follow_blends_from_the_pan_pose_and_drops_the_pan_state() {
    let mut rig = pan_rig(PanRig::default());
    add_pan(&mut rig, 1.0, 0.0);
    for k in 0..10 {
        pan_tick(&mut rig, k, DT);
    }
    let old = rig.aim().unwrap().eye;
    rig.rig = boom_cfg(RigMode::Follow(FollowRig::default()), 1.0);
    let out = fp_tick(&mut rig, [0.0; 3], 10);
    assert!(near(out.translation, old, 1e-5), "starts at the old pose");
    assert!(rig.state.blend.is_some());
    assert_eq!(rig.state.pan_focus, None);
    assert_eq!(rig.state.pan_distance, None);
}

#[test]
fn pan_keeps_the_anchor_at_the_target_height_for_the_next_mode() {
    let target = [0.0, 5.0, 0.0];
    let mut rig = pan_rig(PanRig::default());
    for k in 0..3 {
        fp_tick(&mut rig, [0.0; 3], k);
    }
    // The target climbs while the rig pans.
    for k in 3..6 {
        fp_tick(&mut rig, target, k);
    }
    rig.rig = boom_cfg(RigMode::Follow(FollowRig::default()), 0.0);
    fp_tick(&mut rig, target, 6);
    let offset = rig.rig.focus_offset;
    let focus = [offset[0], target[1] + offset[1], offset[2]];
    assert_eq!(rig.state.pivot, Some(focus));

    let mut rig = fp_rig();
    fp_tick(&mut rig, [0.0; 3], 0);
    fp_tick(&mut rig, target, 1);
    rig.rig = boom_cfg(RigMode::Follow(FollowRig::default()), 0.0);
    fp_tick(&mut rig, target, 2);
    assert_eq!(rig.state.pivot, Some(focus));

    // A scene that starts in pan takes the height on its first tick, a held one included.
    let mut rig = pan_rig(PanRig::default());
    fp_tick(&mut rig, target, 0);
    assert_eq!(rig.state.anchor_y, target[1]);
}

#[test]
fn trauma_and_roll_move_the_pan_output_but_never_the_aim() {
    let mut rig = pan_rig(PanRig::default());
    let calm = pan_tick(&mut rig, 0, DT);
    let aim = rig.aim().unwrap();
    add_trauma(&mut rig, 1.0);
    rig.roll_deg = 10.0;
    let shaken = pan_tick(&mut rig, 1, DT);
    assert_ne!(shaken, calm);
    assert_eq!(rig.aim().unwrap(), aim);
}

#[test]
fn a_restored_pan_rig_resumes_bit_exact_mid_pan() {
    let mut rig = pan_rig(PanRig::default());
    let drive = |rig: &mut CameraRig, k: u64| {
        add_pan(rig, 0.3, 0.9);
        add_zoom(rig, if k.is_multiple_of(5) { -1.0 } else { 0.0 });
        pan_tick(rig, k, DT)
    };
    for k in 0..25 {
        drive(&mut rig, k);
    }
    let mut restored: CameraRig =
        serde_json::from_value(serde_json::to_value(&rig).unwrap()).unwrap();
    assert_eq!(restored, rig);
    for k in 25..60 {
        assert_eq!(drive(&mut rig, k), drive(&mut restored, k), "tick {k}");
    }
    assert_eq!(restored, rig);
}

#[test]
fn an_empty_document_has_no_pan_keys_and_a_pan_document_round_trips() {
    let empty = serde_json::to_value(CameraRig::default()).unwrap();
    for pointer in [
        "/pan",
        "/zoom_notches",
        "/state/pan_focus",
        "/state/pan_distance",
        "/cursor",
        "/drag",
        "/state/pan_grab",
        "/glide",
        "/state/pan_glide",
        "/place",
    ] {
        assert_eq!(empty.pointer(pointer), None, "{pointer}");
    }
    let rig: CameraRig = serde_json::from_value(serde_json::json!({
        "rig": { "mode": { "pan": {} } }
    }))
    .unwrap();
    assert_eq!(rig.rig.mode, RigMode::Pan(PanRig::default()));
    let written = serde_json::to_value(&rig).unwrap();
    assert_eq!(written.pointer("/rig/mode/pan/bounds"), None);
    assert_eq!(
        written.pointer("/rig/mode/pan/pitch_deg"),
        Some(&55.0.into())
    );
    let bounded = pan_rig(PanRig {
        bounds: Some(PanBounds {
            min: [-1.0, -1.0],
            max: [1.0, 1.0],
        }),
        ..PanRig::default()
    });
    let again: CameraRig = serde_json::from_value(serde_json::to_value(&bounded).unwrap()).unwrap();
    assert_eq!(again, bounded);
    let mut placed = bounded;
    place_pan(&mut placed, [1.0, 0.0], None);
    let written = serde_json::to_value(&placed).unwrap();
    assert_eq!(written.pointer("/place/distance"), None);
    let again: CameraRig = serde_json::from_value(written).unwrap();
    assert_eq!(again, placed);
}

// ── pan_xy ───────────────────────────────────────────────────────────────────────────────────────

fn xy_rig(xy: PanXyRig) -> CameraRig {
    rig_with(boom_cfg(RigMode::PanXy(xy), 0.0))
}

#[test]
fn pan_xy_poses_facing_minus_z_at_the_authored_focus_and_height_on_the_first_tick() {
    let mut rig = xy_rig(PanXyRig {
        focus: [3.0, -4.0],
        plane_z: 2.0,
        eye_distance: 7.0,
        ..PanXyRig::default()
    });
    let out = pan_tick(&mut rig, 0, DT);
    assert_eq!(out.translation, [3.0, -4.0, 9.0]);
    assert_eq!(out.rotation_deg, [0.0; 3]);
    assert_eq!(out.ortho_height, Some(12.0));
    assert_eq!(rig.state.pan_focus, Some([3.0, -4.0]));
    assert_eq!(rig.state.pan_height, Some(12.0));
    assert_eq!(rig.state.pan_distance, None);
}

#[test]
fn a_pan_xy_stick_moves_the_focus_by_x_and_y_at_a_speed_scaled_by_the_height() {
    let moved = |start: f32, stick: [f32; 2]| {
        let mut rig = xy_rig(PanXyRig {
            view_height: PanHeight {
                start,
                min: 1.0,
                max: 100.0,
                steps: None,
            },
            ..PanXyRig::default()
        });
        for k in 0..30 {
            add_pan(&mut rig, stick[0], stick[1]);
            pan_tick(&mut rig, k, DT);
        }
        rig.state.pan_focus.expect("in pan_xy")
    };
    let up = moved(12.0, [0.0, 1.0]);
    assert!(up[0] == 0.0 && up[1] > 1.0, "{up:?}");
    let right = moved(12.0, [1.0, 0.0]);
    assert!(right[0] > 1.0 && right[1] == 0.0, "{right:?}");
    let tall = moved(24.0, [0.0, 1.0]);
    assert!((tall[1] - 2.0 * up[1]).abs() < 1e-4, "{tall:?} {up:?}");
}

#[test]
fn pan_xy_notches_stop_on_both_limits_and_a_clamped_zoom_moves_nothing() {
    let mut rig = xy_rig(PanXyRig::default());
    let zoom = |rig: &mut CameraRig, notches: f32, frame: u64| {
        set_pan_cursor(rig, [900.0, 500.0]);
        add_zoom(rig, notches);
        pan_cursor_tick(rig, frame, DT, Some(12.0))
    };
    zoom(&mut rig, 0.0, 0);
    zoom(&mut rig, 100.0, 1);
    assert_eq!(rig.state.pan_height, Some(4.0));
    let held = rig.state.pan_focus;
    zoom(&mut rig, 1.0, 2);
    assert_eq!(rig.state.pan_focus, held);
    zoom(&mut rig, -100.0, 3);
    assert_eq!(rig.state.pan_height, Some(40.0));
    let held = rig.state.pan_focus;
    zoom(&mut rig, -1.0, 4);
    assert_eq!(rig.state.pan_focus, held);
}

#[test]
fn a_switch_between_the_pan_planes_does_not_carry_the_focus() {
    let mut rig = pan_rig(PanRig::default());
    add_pan(&mut rig, 1.0, 1.0);
    pan_tick(&mut rig, 0, DT);
    add_pan(&mut rig, 1.0, 1.0);
    pan_tick(&mut rig, 1, DT);
    assert_ne!(rig.state.pan_focus, Some([0.0, 0.0]));
    // A plane behind the old eye: the aim cannot reach it, so only a carried focus could differ from
    // the authored one.
    rig.rig = boom_cfg(
        RigMode::PanXy(PanXyRig {
            focus: [5.0, 6.0],
            plane_z: 100.0,
            ..PanXyRig::default()
        }),
        0.0,
    );
    pan_tick(&mut rig, 2, DT);
    assert_eq!(rig.state.pan_focus, Some([5.0, 6.0]));
    assert_eq!(rig.state.pan_distance, None);
    assert_eq!(rig.state.pan_height, Some(12.0));
    rig.rig = boom_cfg(RigMode::Pan(PanRig::default()), 0.0);
    pan_tick(&mut rig, 3, DT);
    assert_eq!(rig.state.pan_focus, Some([0.0, 0.0]));
    assert_eq!(rig.state.pan_height, None);
}

#[test]
fn toggling_view_height_on_pan_keeps_the_focus() {
    let mut rig = pan_rig(PanRig {
        focus: [2.0, 3.0],
        ..PanRig::default()
    });
    pan_tick(&mut rig, 0, DT);
    let range = PanHeight {
        start: 9.0,
        min: 1.0,
        max: 20.0,
        steps: None,
    };
    rig.rig = boom_cfg(
        RigMode::Pan(PanRig {
            view_height: Some(range),
            ..PanRig::default()
        }),
        0.0,
    );
    pan_tick(&mut rig, 1, DT);
    assert_eq!(rig.state.pan_focus, Some([2.0, 3.0]));
    assert_eq!(rig.state.pan_height, Some(9.0));
    assert_eq!(rig.state.pan_distance, None);
}

#[test]
fn a_follow_rig_switched_to_pan_xy_blends_the_height_from_the_cameras() {
    let mut rig = rig_with(boom_cfg(RigMode::Follow(FollowRig::default()), 0.0));
    let tick = |rig: &mut CameraRig, frame: u64| {
        let input = RigInput {
            target: Some([0.0; 3]),
            path: None,
            game_dt: DT,
            dt: DT,
            game_frame: FrameIndex::new(frame),
            camera_fov_y_deg: None,
            viewport: None,
            camera_ortho_height: Some(20.0),
            collision: None,
        };
        step_rig(rig, &input).expect("a target")
    };
    assert_eq!(tick(&mut rig, 0).ortho_height, None);
    rig.rig = boom_cfg(RigMode::PanXy(PanXyRig::default()), 1.0);
    assert_eq!(tick(&mut rig, 1).ortho_height, Some(20.0));
    let mid = tick(&mut rig, 31).ortho_height.expect("blending");
    assert!((mid - 16.0).abs() < 1e-3, "{mid}");
    assert_eq!(tick(&mut rig, 100).ortho_height, Some(12.0));
}

#[test]
fn a_restored_pan_xy_rig_resumes_bit_exact_mid_drag() {
    let mut rig = xy_rig(PanXyRig::default());
    let drive = |rig: &mut CameraRig, k: u64| {
        let at = [700.0 + k as f32 * 3.0, 300.0];
        drag_pan(rig, at);
        add_zoom(rig, if k.is_multiple_of(5) { 1.0 } else { 0.0 });
        pan_cursor_tick(rig, k, DT, Some(12.0))
    };
    for k in 0..25 {
        drive(&mut rig, k);
    }
    assert!(rig.state.pan_grab.is_some());
    let mut restored: CameraRig =
        serde_json::from_value(serde_json::to_value(&rig).unwrap()).unwrap();
    assert_eq!(restored, rig);
    for k in 25..60 {
        assert_eq!(drive(&mut rig, k), drive(&mut restored, k), "tick {k}");
    }
    assert_eq!(restored, rig);
}

#[test]
fn a_pan_rig_without_view_height_serializes_no_height_key() {
    let mut rig = pan_rig(PanRig::default());
    pan_cursor_tick(&mut rig, 0, DT, Some(12.0));
    let turned = PanRig {
        yaw_deg: 90.0,
        ..PanRig::default()
    };
    rig.rig = boom_cfg(RigMode::Pan(turned), 1.0);
    pan_cursor_tick(&mut rig, 1, DT, Some(12.0));
    assert!(rig.state.blend.is_some());
    let written = serde_json::to_value(&rig).unwrap();
    for pointer in [
        "/rig/mode/pan/view_height",
        "/state/pan_height",
        "/state/pose/ortho_height",
        "/state/blend/from/ortho_height",
        "/state/last_applied/mode/pan/view_height",
    ] {
        assert_eq!(written.pointer(pointer), None, "{pointer}");
    }
    assert!(written.pointer("/state/blend/from").is_some());
}

// ── pan: cursor drag and zoom ────────────────────────────────────────────────────────────────────

const VIEWPORT: (u32, u32) = (1280, 720);
const CENTRE: [f32; 2] = [640.0, 360.0];

/// One tick of a `pan` rig that can cast a cursor: a 60° lens, or an orthographic one.
fn pan_cursor_tick(rig: &mut CameraRig, frame: u64, game_dt: f32, ortho: Option<f32>) -> RigOutput {
    let input = RigInput {
        target: None,
        path: None,
        game_dt,
        dt: DT,
        game_frame: FrameIndex::new(frame),
        camera_fov_y_deg: Some(60.0),
        viewport: Some(VIEWPORT),
        camera_ortho_height: ortho,
        collision: None,
    };
    step_rig(rig, &input).expect("a pan rig needs no target")
}

/// A rig already posed, at frame 0.
fn posed_pan(pan: PanRig) -> CameraRig {
    let mut rig = pan_rig(pan);
    pan_cursor_tick(&mut rig, 0, DT, None);
    rig
}

fn drag_tick(rig: &mut CameraRig, frame: u64, pixel: [f32; 2]) {
    drag_pan(rig, pixel);
    pan_cursor_tick(rig, frame, DT, None);
}

fn focus_bits(rig: &CameraRig) -> [u32; 2] {
    rig.state.pan_focus.expect("in pan").map(f32::to_bits)
}

#[test]
fn a_press_grabs_and_a_tick_without_drag_releases() {
    let mut rig = posed_pan(PanRig::default());
    drag_tick(&mut rig, 1, [900.0, 500.0]);
    assert!(rig.state.pan_grab.is_some());
    assert_eq!((rig.cursor, rig.drag), (None, false));
    set_pan_cursor(&mut rig, [900.0, 500.0]);
    pan_cursor_tick(&mut rig, 2, DT, None);
    assert_eq!(rig.state.pan_grab, None);
    assert_eq!((rig.cursor, rig.drag), (None, false));

    drag_pan(&mut rig, [f32::NAN, 0.0]);
    set_pan_cursor(&mut rig, [0.0, f32::INFINITY]);
    assert_eq!((rig.cursor, rig.drag), (None, false));

    let mut follow = follow_rig();
    drag_pan(&mut follow, [10.0, 10.0]);
    fp_tick(&mut follow, [0.0; 3], 0);
    assert_eq!((follow.cursor, follow.drag), (None, false));
    assert_eq!(follow.state.pan_grab, None);
}

#[test]
fn a_still_cursor_leaves_the_focus_unchanged_bit_for_bit() {
    let mut rig = posed_pan(PanRig {
        focus: [3.3, -7.7],
        yaw_deg: 37.0,
        ..PanRig::default()
    });
    drag_tick(&mut rig, 1, [211.0, 613.0]);
    let pressed = focus_bits(&rig);
    for k in 2..20 {
        drag_tick(&mut rig, k, [211.0, 613.0]);
        assert_eq!(focus_bits(&rig), pressed, "tick {k}");
    }
}

#[test]
fn zoom_goes_toward_the_cursor_and_the_centre_is_no_cursor() {
    let zoomed = |cursor: Option<[f32; 2]>, notches: f32| {
        let mut rig = posed_pan(PanRig::default());
        if let Some(cursor) = cursor {
            set_pan_cursor(&mut rig, cursor);
        }
        add_zoom(&mut rig, notches);
        pan_cursor_tick(&mut rig, 1, DT, None);
        rig.state.pan_focus.unwrap()
    };
    let plain = zoomed(None, 2.0);
    let centred = zoomed(Some(CENTRE), 2.0);
    assert!(
        (0..2).all(|i| (plain[i] - centred[i]).abs() < 1e-4),
        "{centred:?}"
    );
    let [x, z] = zoomed(Some([1200.0, 360.0]), 2.0);
    assert!(x > 0.5 && z.abs() < 1e-3, "{x} {z}");
    let [x, _] = zoomed(Some([1200.0, 360.0]), -2.0);
    assert!(x < -0.5, "{x}");
    // An orthographic zoom changes the distance only.
    let mut rig = posed_pan(PanRig::default());
    pan_cursor_tick(&mut rig, 1, DT, Some(20.0));
    let before = focus_bits(&rig);
    set_pan_cursor(&mut rig, [1200.0, 100.0]);
    add_zoom(&mut rig, 2.0);
    pan_cursor_tick(&mut rig, 2, DT, Some(20.0));
    assert_eq!(focus_bits(&rig), before);
}

#[test]
fn a_zoom_past_the_limit_shifts_nothing() {
    let mut rig = posed_pan(PanRig::default());
    add_zoom(&mut rig, 100.0);
    pan_cursor_tick(&mut rig, 1, DT, None);
    assert_eq!(rig.state.pan_distance, Some(5.0));
    let before = focus_bits(&rig);
    set_pan_cursor(&mut rig, [1200.0, 100.0]);
    add_zoom(&mut rig, 3.0);
    pan_cursor_tick(&mut rig, 2, DT, None);
    assert_eq!(focus_bits(&rig), before);
}

#[test]
fn a_drag_past_the_bounds_stops_on_the_edge_and_keeps_the_grab() {
    let mut rig = posed_pan(PanRig {
        bounds: Some(PanBounds {
            min: [-2.0, -3.0],
            max: [2.0, 3.0],
        }),
        ..PanRig::default()
    });
    drag_tick(&mut rig, 1, CENTRE);
    let grab = rig.state.pan_grab;
    drag_tick(&mut rig, 2, [0.0, 360.0]);
    assert_eq!(rig.state.pan_focus.unwrap()[0], 2.0);
    assert_eq!(rig.state.pan_grab, grab);
}

#[test]
fn a_held_grab_ignores_the_stick() {
    let mut rig = posed_pan(PanRig::default());
    drag_tick(&mut rig, 1, [800.0, 500.0]);
    let pressed = focus_bits(&rig);
    for k in 2..10 {
        add_pan(&mut rig, 1.0, 1.0);
        drag_tick(&mut rig, k, [800.0, 500.0]);
    }
    assert_eq!(focus_bits(&rig), pressed);
    // Nor does it move while the cursor is over the sky.
    let mut level = posed_pan(PanRig {
        pitch_deg: 10.0,
        ..PanRig::default()
    });
    drag_tick(&mut level, 1, [640.0, 600.0]);
    let (grab, held) = (level.state.pan_grab, focus_bits(&level));
    add_pan(&mut level, 1.0, 1.0);
    drag_tick(&mut level, 2, [640.0, 0.0]);
    assert_eq!((level.state.pan_grab, focus_bits(&level)), (grab, held));
}

#[test]
fn a_held_clock_still_drags() {
    let mut rig = posed_pan(PanRig::default());
    drag_tick(&mut rig, 1, CENTRE);
    drag_pan(&mut rig, [800.0, 500.0]);
    pan_cursor_tick(&mut rig, 1, 0.0, None);
    let [x, z] = rig.state.pan_focus.unwrap();
    assert!(x < -0.5 && z < -0.5, "{x} {z}");
}

#[test]
fn a_snap_keeps_the_grab_and_leaving_pan_drops_it() {
    let mut rig = posed_pan(PanRig::default());
    drag_tick(&mut rig, 1, [800.0, 500.0]);
    let grab = rig.state.pan_grab;
    snap_rig(&mut rig);
    drag_tick(&mut rig, 2, [800.0, 500.0]);
    assert_eq!(rig.state.pan_grab, grab);

    rig.rig = boom_cfg(RigMode::Follow(FollowRig::default()), 1.0);
    fp_tick(&mut rig, [0.0; 3], 3);
    assert_eq!(rig.state.pan_grab, None);
}

#[test]
fn a_restored_pan_rig_resumes_bit_exact_mid_drag() {
    let mut rig = posed_pan(PanRig::default());
    let drive = |rig: &mut CameraRig, k: u64| {
        let t = k as f32;
        drag_pan(rig, [400.0 + 7.0 * t, 300.0 + 3.0 * t]);
        add_zoom(rig, if k.is_multiple_of(5) { -1.0 } else { 0.0 });
        pan_cursor_tick(rig, k, DT, None)
    };
    for k in 1..25 {
        drive(&mut rig, k);
    }
    assert!(rig.state.pan_grab.is_some());
    let mut restored: CameraRig =
        serde_json::from_value(serde_json::to_value(&rig).unwrap()).unwrap();
    assert_eq!(restored, rig);
    for k in 25..60 {
        assert_eq!(drive(&mut rig, k), drive(&mut restored, k), "tick {k}");
    }
    assert_eq!(restored, rig);
}

const SHOWN: ViewRect = ViewRect {
    min: [0.2, 0.1],
    max: [0.8, 0.7],
};

fn glide_tick(rig: &mut CameraRig, frame: u64, point: [f32; 2], rect: ViewRect) -> RigOutput {
    glide_pan(rig, point, rect);
    pan_cursor_tick(rig, frame, DT, None)
}

/// Ticks with no request until the glide clears; the tick count.
fn settle(rig: &mut CameraRig, from: u64) -> u64 {
    let mut k = from;
    while rig.state.pan_glide.is_some() {
        pan_cursor_tick(rig, k, DT, None);
        k += 1;
        assert!(k < from + 180, "a glide must arrive within 3 s");
    }
    k
}

#[test]
fn a_point_already_in_the_rect_moves_nothing() {
    let mut rig = posed_pan(PanRig::default());
    let before = focus_bits(&rig);
    for k in 1..31 {
        glide_tick(&mut rig, k, [0.0, 0.0], SHOWN);
        assert_eq!(rig.state.pan_glide, None);
        assert_eq!(focus_bits(&rig), before);
    }
}

#[test]
fn a_point_outside_glides_monotonically_and_arrives_exactly() {
    let mut rig = posed_pan(PanRig::default());
    let start = rig.state.pan_focus.unwrap();
    glide_tick(&mut rig, 1, [30.0, -10.0], SHOWN);
    let glide = rig.state.pan_glide.expect("a glide runs");
    let towards = [0, 1].map(|i| (glide.goal[i] - start[i]).signum());
    let mut gap = [f32::INFINITY; 2];
    let mut k = 2;
    while rig.state.pan_glide.is_some() {
        let focus = rig.state.pan_focus.unwrap();
        for i in 0..2 {
            let left = (glide.goal[i] - focus[i]) * towards[i];
            assert!(left >= 0.0, "overshoot on axis {i} at tick {k}");
            assert!(left <= gap[i], "moved away on axis {i} at tick {k}");
            gap[i] = left;
        }
        pan_cursor_tick(&mut rig, k, DT, None);
        k += 1;
        assert!(k < 182, "arrives within 3 s");
    }
    assert_eq!(rig.state.pan_focus, Some(glide.goal));
    assert!(glide.goal != start);
}

#[test]
fn the_hand_cancels_a_glide_and_beats_a_request_on_its_tick() {
    let running = || {
        let mut rig = posed_pan(PanRig::default());
        glide_tick(&mut rig, 1, [30.0, 0.0], SHOWN);
        glide_tick(&mut rig, 2, [30.0, 0.0], SHOWN);
        assert!(rig.state.pan_glide.is_some());
        rig
    };
    let mut rig = running();
    add_pan(&mut rig, 1.0, 0.0);
    pan_cursor_tick(&mut rig, 3, DT, None);
    assert_eq!(rig.state.pan_glide, None);
    let mut rig = running();
    add_zoom(&mut rig, 1.0);
    pan_cursor_tick(&mut rig, 3, DT, None);
    assert_eq!(rig.state.pan_glide, None);
    let mut rig = running();
    drag_pan(&mut rig, [700.0, 400.0]);
    pan_cursor_tick(&mut rig, 3, DT, None);
    assert_eq!(rig.state.pan_glide, None);
    // A request on the tick of a stick is ignored.
    let mut rig = posed_pan(PanRig::default());
    add_pan(&mut rig, 0.0, 1.0);
    glide_pan(&mut rig, [30.0, 0.0], SHOWN);
    pan_cursor_tick(&mut rig, 1, DT, None);
    assert_eq!(rig.state.pan_glide, None);
}

#[test]
fn a_second_request_replaces_the_goal_and_keeps_the_velocity() {
    let mut rig = posed_pan(PanRig::default());
    glide_tick(&mut rig, 1, [30.0, 0.0], SHOWN);
    for k in 2..12 {
        pan_cursor_tick(&mut rig, k, DT, None);
    }
    let old = rig.state.pan_glide.expect("running");
    assert!(old.velocity[0] > 0.0);
    let mut at_rest = rig.clone();
    at_rest.state.pan_glide.as_mut().unwrap().velocity = [0.0; 2];
    glide_tick(&mut rig, 12, [-30.0, 0.0], SHOWN);
    glide_tick(&mut at_rest, 12, [-30.0, 0.0], SHOWN);
    let new = rig.state.pan_glide.expect("replaced");
    assert!(new.goal[0] < 0.0 && new.goal != old.goal);
    assert_ne!(rig.state.pan_focus, at_rest.state.pan_focus);
}

#[test]
fn a_glide_ends_on_the_bounds_edge() {
    let pan = PanRig {
        bounds: Some(PanBounds {
            min: [-5.0, -5.0],
            max: [5.0, 5.0],
        }),
        ..PanRig::default()
    };
    let mut rig = posed_pan(pan);
    glide_tick(&mut rig, 1, [40.0, 0.0], SHOWN);
    assert_eq!(rig.state.pan_glide.map(|g| g.goal[0]), Some(5.0));
    settle(&mut rig, 2);
    assert_eq!(rig.state.pan_focus.map(|f| f[0]), Some(5.0));
}

#[test]
fn a_zero_half_life_arrives_on_the_request_tick() {
    let mut rig = posed_pan(PanRig {
        glide_half_life: 0.0,
        ..PanRig::default()
    });
    let before = focus_bits(&rig);
    glide_tick(&mut rig, 1, [30.0, 0.0], SHOWN);
    assert_eq!(rig.state.pan_glide, None);
    assert_ne!(focus_bits(&rig), before);
}

#[test]
fn the_latest_valid_request_wins_a_met_one_ends_the_glide_a_dropped_one_is_ignored() {
    let mut rig = posed_pan(PanRig::default());
    glide_tick(&mut rig, 1, [30.0, 0.0], SHOWN);
    glide_tick(&mut rig, 2, [30.0, 0.0], SHOWN);
    assert!(rig.state.pan_glide.is_some());
    let focus = rig.state.pan_focus.unwrap();
    glide_tick(&mut rig, 3, focus, SHOWN);
    assert_eq!(rig.state.pan_glide, None, "a met request ends the glide");

    let top = ViewRect {
        min: [0.2, 0.0],
        max: [0.8, 0.7],
    };
    let shallow = PanRig {
        pitch_deg: 30.0,
        ..PanRig::default()
    };
    let mut rig = posed_pan(shallow);
    let low = ViewRect {
        min: [0.2, 0.3],
        ..top
    };
    glide_tick(&mut rig, 1, [30.0, 0.0], low);
    let running = rig.state.pan_glide.expect("a glide runs");
    glide_tick(&mut rig, 2, [-30.0, 0.0], top);
    let after = rig
        .state
        .pan_glide
        .expect("a dropped request leaves it running");
    assert_eq!(after.goal, running.goal);
}

#[test]
fn a_held_tick_still_glides() {
    let mut rig = posed_pan(PanRig::default());
    glide_pan(&mut rig, [30.0, 0.0], SHOWN);
    pan_cursor_tick(&mut rig, 1, 0.0, None);
    for k in 2..40 {
        pan_cursor_tick(&mut rig, k, 0.0, None);
    }
    let focus = rig.state.pan_focus.unwrap();
    assert!(focus[0] > 1.0, "{focus:?}");
}

#[test]
fn a_request_without_a_view_or_reaching_the_horizon_is_dropped() {
    let mut rig = posed_pan(PanRig::default());
    let before = focus_bits(&rig);
    glide_pan(&mut rig, [30.0, 0.0], SHOWN);
    pan_tick(&mut rig, 1, DT);
    assert_eq!((rig.state.pan_glide, focus_bits(&rig)), (None, before));

    let top = ViewRect {
        min: [0.2, 0.0],
        max: [0.8, 0.7],
    };
    let shallow = PanRig {
        pitch_deg: 30.0,
        ..PanRig::default()
    };
    let mut rig = posed_pan(shallow.clone());
    let before = focus_bits(&rig);
    glide_tick(&mut rig, 1, [30.0, 0.0], top);
    assert_eq!((rig.state.pan_glide, focus_bits(&rig)), (None, before));
    let mut rig = posed_pan(shallow);
    glide_tick(
        &mut rig,
        1,
        [30.0, 0.0],
        ViewRect {
            min: [0.2, 0.3],
            ..top
        },
    );
    assert!(rig.state.pan_glide.is_some());
    let mut rig = posed_pan(PanRig {
        pitch_deg: 55.0,
        ..PanRig::default()
    });
    glide_tick(&mut rig, 1, [30.0, 0.0], top);
    assert!(rig.state.pan_glide.is_some());
}

#[test]
fn leaving_pan_clears_the_glide_and_a_restore_resumes_bit_exact() {
    let mut rig = posed_pan(PanRig::default());
    glide_tick(&mut rig, 1, [30.0, 0.0], SHOWN);
    for k in 2..10 {
        pan_cursor_tick(&mut rig, k, DT, None);
    }
    assert!(rig.state.pan_glide.is_some());
    let mut restored: CameraRig =
        serde_json::from_value(serde_json::to_value(&rig).unwrap()).unwrap();
    assert_eq!(restored, rig);
    for k in 10..60 {
        assert_eq!(
            pan_cursor_tick(&mut rig, k, DT, None),
            pan_cursor_tick(&mut restored, k, DT, None),
            "tick {k}"
        );
    }
    assert_eq!(restored, rig);

    let mut rig = posed_pan(PanRig::default());
    glide_tick(&mut rig, 1, [30.0, 0.0], SHOWN);
    rig.rig = boom_cfg(RigMode::Follow(FollowRig::default()), 1.0);
    fp_tick(&mut rig, [0.0; 3], 3);
    assert_eq!(rig.state.pan_glide, None);
}

#[test]
fn the_glide_intent_is_consumed_in_every_mode() {
    let mut rig = posed_pan(PanRig::default());
    glide_pan(&mut rig, [30.0, 0.0], SHOWN);
    pan_cursor_tick(&mut rig, 1, DT, None);
    assert_eq!(rig.glide, None);
    let mut rig = rig_with(boom_cfg(RigMode::Follow(FollowRig::default()), 0.0));
    glide_pan(&mut rig, [30.0, 0.0], SHOWN);
    fp_tick(&mut rig, [0.0; 3], 0);
    assert_eq!(rig.glide, None);
}

#[test]
fn a_place_mid_glide_cuts_to_the_placed_view_and_keeps_the_rest() {
    let pan = PanRig::default();
    let mut rig = posed_pan(pan.clone());
    glide_tick(&mut rig, 1, [30.0, 0.0], SHOWN);
    for k in 2..6 {
        pan_cursor_tick(&mut rig, k, DT, None);
    }
    add_trauma(&mut rig, 0.6);
    assert!(rig.state.pan_glide.is_some());
    let mut twin = rig.clone();
    place_pan(&mut rig, [7.0, -3.0], Some(12.0));
    pan_cursor_tick(&mut rig, 6, DT, None);
    pan_cursor_tick(&mut twin, 6, DT, None);
    assert_eq!(rig.state.pan_focus, Some([7.0, -3.0]));
    assert_eq!(rig.state.pan_distance, Some(12.0));
    assert_eq!(rig.state.pan_glide, None);
    assert_eq!(rig.state.blend, None);
    assert_eq!(rig.aim().unwrap().eye, focus_eye(&pan, [7.0, -3.0], 12.0));
    assert_eq!(rig.place, None);
    assert_eq!(rig.trauma, twin.trauma);
    assert_eq!(rig.state.shake_time, twin.state.shake_time);
    assert_eq!(rig.state.last_applied, twin.state.last_applied);
}

#[test]
fn a_place_clamps_to_the_bounds_and_the_limits_and_none_keeps_the_distance() {
    let mut rig = posed_pan(PanRig {
        bounds: Some(PanBounds {
            min: [-10.0, -10.0],
            max: [10.0, 10.0],
        }),
        ..PanRig::default()
    });
    place_pan(&mut rig, [50.0, -50.0], Some(1000.0));
    pan_cursor_tick(&mut rig, 1, DT, None);
    assert_eq!(rig.state.pan_focus, Some([10.0, -10.0]));
    assert_eq!(rig.state.pan_distance, Some(60.0));
    add_zoom(&mut rig, 3.0);
    pan_cursor_tick(&mut rig, 2, DT, None);
    let zoomed = rig.state.pan_distance;
    assert_ne!(zoomed, Some(60.0));
    place_pan(&mut rig, [0.0, 0.0], None);
    pan_cursor_tick(&mut rig, 3, DT, None);
    assert_eq!(rig.state.pan_focus, Some([0.0, 0.0]));
    assert_eq!(rig.state.pan_distance, zoomed);
}

#[test]
fn a_place_beats_a_glide_drag_and_stick_on_its_tick() {
    let mut rig = posed_pan(PanRig::default());
    drag_tick(&mut rig, 1, [900.0, 500.0]);
    glide_pan(&mut rig, [30.0, 0.0], SHOWN);
    drag_pan(&mut rig, [700.0, 400.0]);
    add_pan(&mut rig, 1.0, 1.0);
    add_zoom(&mut rig, 2.0);
    place_pan(&mut rig, [4.0, 5.0], Some(25.0));
    pan_cursor_tick(&mut rig, 2, DT, None);
    assert_eq!(rig.state.pan_focus, Some([4.0, 5.0]));
    assert_eq!(rig.state.pan_distance, Some(25.0));
    assert_eq!(rig.state.pan_glide, None);
    assert_eq!(rig.state.pan_grab, None);
    drag_tick(&mut rig, 3, [700.0, 400.0]);
    assert!(rig.state.pan_grab.is_some());
    assert_eq!(rig.state.pan_focus, Some([4.0, 5.0]));
}

#[test]
fn a_place_drops_a_running_blend() {
    let mut rig = posed_pan(PanRig::default());
    let turned = PanRig {
        yaw_deg: 90.0,
        ..PanRig::default()
    };
    rig.rig = boom_cfg(RigMode::Pan(turned), 1.0);
    pan_cursor_tick(&mut rig, 1, DT, None);
    assert!(rig.state.blend.is_some());
    place_pan(&mut rig, [2.0, 2.0], None);
    pan_cursor_tick(&mut rig, 2, DT, None);
    assert_eq!(rig.state.blend, None);
    assert_eq!(rig.aim().unwrap().yaw_deg, 90.0);
}

#[test]
fn every_mode_consumes_a_place_and_only_pan_reads_it() {
    let mut rig = rig_with(boom_cfg(RigMode::Follow(FollowRig::default()), 0.0));
    let mut twin = rig.clone();
    place_pan(&mut rig, [30.0, 0.0], Some(12.0));
    fp_tick(&mut rig, [0.0; 3], 0);
    fp_tick(&mut twin, [0.0; 3], 0);
    assert_eq!(rig.place, None);
    assert_eq!(rig, twin);
}

#[test]
fn a_non_finite_place_is_ignored() {
    let mut rig = CameraRig::default();
    place_pan(&mut rig, [f32::NAN, 0.0], None);
    place_pan(&mut rig, [0.0, 0.0], Some(f32::INFINITY));
    assert_eq!(rig.place, None);
    place_pan(&mut rig, [1.0, 2.0], None);
    place_pan(&mut rig, [0.0, f32::NAN], None);
    assert_eq!(
        rig.place,
        Some(PanPlace {
            focus: [1.0, 2.0],
            distance: None,
        })
    );
}

#[test]
fn a_restored_pan_rig_resumes_bit_exact_across_a_place() {
    let mut rig = posed_pan(PanRig::default());
    glide_tick(&mut rig, 1, [30.0, 0.0], SHOWN);
    place_pan(&mut rig, [-6.0, 8.0], Some(14.0));
    let mut restored: CameraRig =
        serde_json::from_value(serde_json::to_value(&rig).unwrap()).unwrap();
    assert_eq!(restored, rig);
    for k in 2..30 {
        assert_eq!(
            pan_cursor_tick(&mut rig, k, DT, None),
            pan_cursor_tick(&mut restored, k, DT, None),
            "tick {k}"
        );
    }
    assert_eq!(restored, rig);
}

// ── pan: limits on the visible area ──────────────────────────────────────────────────────────────

const MAP: [[f32; 2]; 2] = [[0.0, 0.0], [100.0, 60.0]];
const HUD: PanMargin = PanMargin {
    left: 0.25,
    top: 0.0,
    right: 0.1,
    bottom: 0.2,
};

fn limits(min: [f32; 2], max: [f32; 2], margin: PanMargin) -> Option<PanLimits> {
    Some(PanLimits { min, max, margin })
}

/// A `pan_xy` rig at `focus` inside [`MAP`], posed at frame 0 on a 1280x720 view.
fn limited(focus: [f32; 2], margin: PanMargin) -> CameraRig {
    let mut rig = xy_rig(PanXyRig {
        focus,
        limits: limits(MAP[0], MAP[1], margin),
        ..PanXyRig::default()
    });
    pan_cursor_tick(&mut rig, 0, DT, None);
    rig
}

fn sized_tick(rig: &mut CameraRig, frame: u64, viewport: Option<(u32, u32)>) -> RigOutput {
    let input = RigInput {
        target: None,
        path: None,
        game_dt: DT,
        dt: DT,
        game_frame: FrameIndex::new(frame),
        camera_fov_y_deg: Some(60.0),
        viewport,
        camera_ortho_height: None,
        collision: None,
    };
    step_rig(rig, &input).expect("a pan rig needs no target")
}

/// The least and greatest `[x, y]` the clear part of a `pan_xy` view shows.
fn clear(rig: &CameraRig, margin: PanMargin, (w, h): (u32, u32)) -> [[f32; 2]; 2] {
    let [x, y] = rig.state.pan_focus.expect("in pan_xy");
    let half_y = rig.state.pan_height.expect("zoomed by height") * 0.5;
    let half_x = half_y * w as f32 / h as f32;
    [
        [
            x - half_x + 2.0 * half_x * margin.left,
            y - half_y + 2.0 * half_y * margin.bottom,
        ],
        [
            x + half_x - 2.0 * half_x * margin.right,
            y + half_y - 2.0 * half_y * margin.top,
        ],
    ]
}

fn assert_inside(rig: &CameraRig, margin: PanMargin) {
    let [lo, hi] = clear(rig, margin, VIEWPORT);
    for i in 0..2 {
        assert!(
            lo[i] >= MAP[0][i] - 1e-3 && hi[i] <= MAP[1][i] + 1e-3,
            "{lo:?}..{hi:?}"
        );
    }
}

#[test]
fn a_push_past_each_edge_stops_with_the_clear_part_on_the_limit() {
    for margin in [PanMargin::default(), HUD] {
        for (stick, axis, side) in [
            ([-1.0, 0.0], 0, 0),
            ([1.0, 0.0], 0, 1),
            ([0.0, -1.0], 1, 0),
            ([0.0, 1.0], 1, 1),
        ] {
            let mut rig = limited([50.0, 30.0], margin);
            for k in 1..=900 {
                add_pan(&mut rig, stick[0], stick[1]);
                pan_cursor_tick(&mut rig, k, DT, None);
                assert_inside(&rig, margin);
            }
            let edge = clear(&rig, margin, VIEWPORT)[side][axis];
            assert!((edge - MAP[side][axis]).abs() < 1e-3, "{stick:?}: {edge}");
        }
    }
}

#[test]
fn zooming_out_at_an_edge_is_inside_on_the_same_tick() {
    let mut rig = limited([100.0, 30.0], HUD);
    for k in 1..6 {
        add_zoom(&mut rig, -2.0);
        pan_cursor_tick(&mut rig, k, DT, None);
        assert_inside(&rig, HUD);
        let right = clear(&rig, HUD, VIEWPORT)[1][0];
        assert!((right - 100.0).abs() < 1e-3, "tick {k}: {right}");
    }
}

#[test]
fn a_view_too_big_for_the_limits_centres_them_on_each_axis_on_its_own() {
    let mut rig = xy_rig(PanXyRig {
        focus: [70.0, 0.0],
        limits: limits([0.0, 0.0], [100.0, 8.0], HUD),
        ..PanXyRig::default()
    });
    pan_cursor_tick(&mut rig, 0, DT, None);
    // A clear height of 9.6 does not fit 8, while the width still does.
    let [lo, hi] = clear(&rig, HUD, VIEWPORT);
    assert!((0.5 * (lo[1] + hi[1]) - 4.0).abs() < 1e-4, "{lo:?} {hi:?}");
    assert_eq!(rig.state.pan_focus.map(|f| f[0]), Some(70.0));
    add_zoom(&mut rig, -100.0);
    pan_cursor_tick(&mut rig, 1, DT, None);
    add_pan(&mut rig, 1.0, 1.0);
    pan_cursor_tick(&mut rig, 2, DT, None);
    let [lo, hi] = clear(&rig, HUD, VIEWPORT);
    assert!((0.5 * (lo[1] + hi[1]) - 4.0).abs() < 1e-4, "{lo:?} {hi:?}");
    assert!(lo[0] >= -1e-3 && hi[0] <= 100.0 + 1e-3, "{lo:?} {hi:?}");
    rig.rig = boom_cfg(
        RigMode::PanXy(PanXyRig {
            limits: limits([0.0, 0.0], [10.0, 10.0], HUD),
            ..PanXyRig::default()
        }),
        0.0,
    );
    pan_cursor_tick(&mut rig, 3, DT, None);
    let [lo, hi] = clear(&rig, HUD, VIEWPORT);
    for i in 0..2 {
        assert!((0.5 * (lo[i] + hi[i]) - 5.0).abs() < 1e-4, "{lo:?} {hi:?}");
    }
}

#[test]
fn zooming_toward_a_cursor_at_an_edge_obeys_the_limits() {
    let mut rig = limited([100.0, 0.0], HUD);
    for k in 1..8 {
        set_pan_cursor(&mut rig, [1280.0, 720.0]);
        add_zoom(&mut rig, if k < 4 { 2.0 } else { -3.0 });
        pan_cursor_tick(&mut rig, k, DT, None);
        assert_inside(&rig, HUD);
    }
}

#[test]
fn a_drag_past_the_edge_keeps_the_grab_and_picks_it_up_on_return() {
    let mut rig = limited([80.0, 30.0], PanMargin::default());
    drag_tick(&mut rig, 1, CENTRE);
    let (grab, pressed) = (rig.state.pan_grab, rig.state.pan_focus);
    drag_tick(&mut rig, 2, [0.0, 360.0]);
    assert_eq!(rig.state.pan_grab, grab);
    assert_inside(&rig, PanMargin::default());
    let right = clear(&rig, PanMargin::default(), VIEWPORT)[1][0];
    assert!((right - 100.0).abs() < 1e-3, "{right}");
    drag_tick(&mut rig, 3, CENTRE);
    assert_eq!(rig.state.pan_grab, grab);
    assert_eq!(rig.state.pan_focus, pressed);
}

#[test]
fn a_glide_and_a_place_aimed_outside_end_inside() {
    let mut rig = limited([50.0, 30.0], HUD);
    glide_tick(&mut rig, 1, [400.0, -90.0], SHOWN);
    assert!(rig.state.pan_glide.is_some());
    settle(&mut rig, 2);
    assert_inside(&rig, HUD);
    place_pan(&mut rig, [-50.0, 500.0], Some(30.0));
    pan_cursor_tick(&mut rig, 300, DT, None);
    assert_inside(&rig, HUD);
    let [lo, hi] = clear(&rig, HUD, VIEWPORT);
    assert!(lo[0].abs() < 1e-3 && (hi[1] - 60.0).abs() < 1e-3);
}

#[test]
fn a_new_viewport_is_corrected_on_the_next_tick_with_no_input() {
    let mut rig = limited([100.0, 60.0], HUD);
    for (frame, size) in [(1, (720, 1280)), (2, (2560, 720)), (3, VIEWPORT)] {
        sized_tick(&mut rig, frame, Some(size));
        let [lo, hi] = clear(&rig, HUD, size);
        assert!(lo[0] >= -1e-3 && lo[1] >= -1e-3, "{size:?}: {lo:?}");
        assert!(
            hi[0] <= 100.0 + 1e-3 && hi[1] <= 60.0 + 1e-3,
            "{size:?}: {hi:?}"
        );
    }
}

#[test]
fn without_a_viewport_the_limits_are_skipped_silently() {
    let mut rig = xy_rig(PanXyRig {
        focus: [-30.0, 90.0],
        limits: limits(MAP[0], MAP[1], HUD),
        ..PanXyRig::default()
    });
    let out = sized_tick(&mut rig, 0, None);
    assert!(!out.limits_skipped);
    assert_eq!(rig.state.pan_focus, Some([-30.0, 90.0]));
}

#[test]
fn limits_apply_after_bounds() {
    let mut rig = xy_rig(PanXyRig {
        bounds: Some(PanBounds {
            min: [0.0, 0.0],
            max: [2.0, 2.0],
        }),
        limits: limits(MAP[0], MAP[1], HUD),
        ..PanXyRig::default()
    });
    pan_cursor_tick(&mut rig, 0, DT, None);
    let [x, y] = rig.state.pan_focus.expect("in pan_xy");
    assert!(x > 2.0 && y > 2.0, "{x} {y}");
    assert_inside(&rig, HUD);
}

#[test]
fn a_view_that_meets_the_horizon_skips_the_limits_and_keeps_the_bounds() {
    let level = |margin: PanMargin| {
        let mut rig = pan_rig(PanRig {
            pitch_deg: 30.0,
            focus: [500.0, 0.0],
            bounds: Some(PanBounds {
                min: [-200.0, -200.0],
                max: [200.0, 200.0],
            }),
            limits: limits([-100.0, -100.0], [100.0, 100.0], margin),
            ..PanRig::default()
        });
        let out = sized_tick(&mut rig, 0, Some(VIEWPORT));
        (out.limits_skipped, rig.state.pan_focus.expect("in pan"))
    };
    // The top of a 60 degree view at 30 degrees of pitch is level.
    let (skipped, [x, _]) = level(PanMargin::default());
    assert!(skipped);
    assert_eq!(x, 200.0);
    let (skipped, [x, _]) = level(PanMargin {
        top: 0.25,
        ..PanMargin::default()
    });
    assert!(!skipped);
    assert!(x < 100.0, "{x}");
}

#[test]
fn a_rig_without_limits_serializes_no_new_key() {
    for mode in [
        RigMode::Pan(PanRig::default()),
        RigMode::PanXy(PanXyRig::default()),
    ] {
        let text = serde_json::to_string(&boom_cfg(mode, 0.0)).unwrap();
        assert!(!text.contains("limits"), "{text}");
    }
    let bare = PanLimits {
        min: [0.0; 2],
        max: [1.0; 2],
        margin: PanMargin::default(),
    };
    let text = serde_json::to_string(&bare).unwrap();
    assert!(!text.contains("margin"), "{text}");
}

#[test]
fn an_idle_rig_at_an_edge_moves_no_bit() {
    let perspective = || {
        let mut rig = posed_pan(PanRig {
            focus: [900.0, -900.0],
            yaw_deg: 137.0,
            limits: limits([-40.0, -40.0], [40.0, 40.0], HUD),
            ..PanRig::default()
        });
        pan_cursor_tick(&mut rig, 1, DT, None);
        rig
    };
    for mut rig in [limited([100.0, 60.0], HUD), perspective()] {
        let held = (focus_bits(&rig), rig.state.eye.map(f32::to_bits));
        for k in 2..22 {
            pan_cursor_tick(&mut rig, k, DT, None);
            assert_eq!(
                (focus_bits(&rig), rig.state.eye.map(f32::to_bits)),
                held,
                "tick {k}"
            );
        }
    }
}

// ── show a rectangle ─────────────────────────────────────────────────────────────────────────────

const FULL: ViewRect = ViewRect {
    min: [0.0; 2],
    max: [1.0; 2],
};

/// A `pan_xy` rig at the origin, height 12 in `4..=40`, posed at frame 0 on a 1280x720 view.
fn showing(xy: PanXyRig) -> CameraRig {
    let mut rig = xy_rig(xy);
    pan_cursor_tick(&mut rig, 0, DT, None);
    rig
}

fn height(rig: &CameraRig) -> f32 {
    rig.state.pan_height.expect("zoomed by height")
}

fn focus(rig: &CameraRig) -> [f32; 2] {
    rig.state.pan_focus.expect("in a pan mode")
}

/// Cuts to the rectangle and returns the height and focus.
fn cut_to(min: [f32; 2], max: [f32; 2], rect: ViewRect) -> (f32, [f32; 2]) {
    let mut rig = showing(PanXyRig::default());
    show_pan(&mut rig, min, max, rect, PanTravel::Cut);
    pan_cursor_tick(&mut rig, 1, DT, None);
    assert_eq!(rig.state.pan_glide, None);
    (height(&rig), focus(&rig))
}

/// Starts a glide to a rectangle 32 by 18 around `[40, 20]`, whose height is 18.
fn show_tick(rig: &mut CameraRig, frame: u64) {
    show_pan(rig, [24.0, 11.0], [56.0, 29.0], FULL, PanTravel::Glide);
    pan_cursor_tick(rig, frame, DT, None);
}

/// A rig four ticks into [`show_tick`]'s glide.
fn mid_show() -> CameraRig {
    let mut rig = showing(PanXyRig::default());
    show_tick(&mut rig, 1);
    for k in 2..5 {
        pan_cursor_tick(&mut rig, k, DT, None);
    }
    assert!(rig.state.pan_glide.and_then(|g| g.zoom).is_some());
    rig
}

#[test]
fn a_show_takes_the_smallest_height_that_holds_both_sides() {
    let (h, at) = cut_to([0.0, 0.0], [32.0, 9.0], FULL);
    assert!((h - 18.0).abs() < 1e-4, "the width decides: {h}");
    assert!((at[0] - 16.0).abs() < 1e-4 && (at[1] - 4.5).abs() < 1e-4);
    let (h, _) = cut_to([0.0, 0.0], [8.0, 9.0], FULL);
    assert!((h - 9.0).abs() < 1e-4, "the height decides: {h}");
}

#[test]
fn a_side_of_zero_length_asks_for_nothing_on_its_axis() {
    let (h, _) = cut_to([0.0, 2.0], [32.0, 2.0], FULL);
    assert!((h - 18.0).abs() < 1e-4, "{h}");
    let (h, _) = cut_to([3.0, 0.0], [3.0, 9.0], FULL);
    assert!((h - 9.0).abs() < 1e-4, "{h}");
    // A point is shown at the closest height.
    assert_eq!(cut_to([3.0, 2.0], [3.0, 2.0], FULL), (4.0, [3.0, 2.0]));
    // A `rect` side of zero length holds no longer side.
    let flat = ViewRect {
        min: [0.0, 0.5],
        max: [1.0, 0.5],
    };
    assert_eq!(cut_to([0.0, 0.0], [8.0, 9.0], flat).0, 40.0);
    // Both zero on one axis: that axis asks for nothing.
    let (h, _) = cut_to([0.0, 2.0], [32.0, 2.0], flat);
    assert!((h - 18.0).abs() < 1e-4, "{h}");
    let dot = ViewRect {
        min: [0.5, 0.5],
        max: [0.5, 0.5],
    };
    assert_eq!(cut_to([3.0, 2.0], [3.0, 2.0], dot), (4.0, [3.0, 2.0]));
}

#[test]
fn a_rectangle_too_big_for_the_range_is_centred_at_the_greatest_height() {
    let (h, at) = cut_to([-400.0, -100.0], [600.0, 500.0], FULL);
    assert_eq!(h, 40.0);
    assert_eq!(at, [100.0, 200.0]);
}

#[test]
fn a_show_springs_height_and_focus_and_arrives_on_both_at_once() {
    let mut rig = showing(PanXyRig::default());
    show_tick(&mut rig, 1);
    let glide = rig.state.pan_glide.expect("a glide runs");
    let goal_height = glide.zoom.expect("with the height").goal;
    let (mut last_height, mut last_focus) = (12.0, [0.0_f32; 2]);
    let mut k = 2;
    while rig.state.pan_glide.is_some() {
        let (h, at) = (height(&rig), focus(&rig));
        assert!(h >= last_height && h <= goal_height, "tick {k}: {h}");
        for i in 0..2 {
            assert!(at[i] >= last_focus[i] && at[i] <= glide.goal[i], "tick {k}");
        }
        (last_height, last_focus) = (h, at);
        pan_cursor_tick(&mut rig, k, DT, None);
        k += 1;
        assert!(k < 240, "arrives within 4 s");
    }
    assert_eq!(height(&rig), goal_height);
    assert_eq!(focus(&rig), glide.goal);
}

#[test]
fn a_show_with_no_half_life_arrives_on_its_tick() {
    let mut rig = showing(PanXyRig {
        glide_half_life: 0.0,
        ..PanXyRig::default()
    });
    show_tick(&mut rig, 1);
    assert_eq!(rig.state.pan_glide, None);
    assert!((height(&rig) - 18.0).abs() < 1e-4);
    assert_eq!(focus(&rig), [40.0, 20.0]);
}

#[test]
fn a_show_already_met_moves_no_bit() {
    let mut rig = showing(PanXyRig::default());
    show_pan(&mut rig, [24.0, 11.0], [56.0, 29.0], FULL, PanTravel::Cut);
    pan_cursor_tick(&mut rig, 1, DT, None);
    let before = (height(&rig).to_bits(), focus_bits(&rig));
    for k in 2..6 {
        show_tick(&mut rig, k);
        assert_eq!(rig.state.pan_glide, None);
        assert_eq!((height(&rig).to_bits(), focus_bits(&rig)), before);
    }
}

#[test]
fn the_fit_is_not_redone_for_a_new_viewport() {
    let mut rig = mid_show();
    let goal = rig.state.pan_glide.expect("running");
    sized_tick(&mut rig, 5, Some((720, 1280)));
    let after = rig.state.pan_glide.expect("running");
    assert_eq!(after.goal, goal.goal);
    assert_eq!(after.zoom.map(|z| z.goal), goal.zoom.map(|z| z.goal));
}

#[test]
fn the_hand_cancels_a_show_where_it_is_and_beats_a_new_one() {
    let hands: [fn(&mut CameraRig); 3] = [
        |rig| add_pan(rig, 1.0, 0.0),
        |rig| add_zoom(rig, 1.0),
        |rig| drag_pan(rig, [700.0, 400.0]),
    ];
    for hand in hands {
        let mut rig = mid_show();
        let before = height(&rig);
        hand(&mut rig);
        show_pan(&mut rig, [0.0, 0.0], [8.0, 8.0], FULL, PanTravel::Glide);
        pan_cursor_tick(&mut rig, 5, DT, None);
        assert_eq!(rig.state.pan_glide, None);
        assert!(height(&rig) <= before, "the height stopped");
    }
}

#[test]
fn a_place_beats_a_cut_show_and_a_cut_show_beats_the_hand() {
    let mut rig = mid_show();
    show_pan(&mut rig, [0.0, 0.0], [32.0, 9.0], FULL, PanTravel::Cut);
    place_pan(&mut rig, [-7.0, 3.0], Some(20.0));
    pan_cursor_tick(&mut rig, 5, DT, None);
    assert_eq!((height(&rig), focus(&rig)), (20.0, [-7.0, 3.0]));
    assert_eq!(rig.state.pan_glide, None);

    let mut rig = mid_show();
    add_pan(&mut rig, 1.0, 1.0);
    add_zoom(&mut rig, 3.0);
    drag_pan(&mut rig, [700.0, 400.0]);
    show_pan(&mut rig, [3.0, 2.0], [3.0, 2.0], FULL, PanTravel::Cut);
    pan_cursor_tick(&mut rig, 5, DT, None);
    assert_eq!((height(&rig), focus(&rig)), (4.0, [3.0, 2.0]));
    assert_eq!((rig.state.pan_glide, rig.state.pan_grab), (None, None));
}

#[test]
fn a_gliding_show_beats_a_glide_request_and_replaces_a_running_glide() {
    let mut rig = showing(PanXyRig::default());
    glide_pan(&mut rig, [-90.0, 0.0], SHOWN);
    show_tick(&mut rig, 1);
    let glide = rig.state.pan_glide.expect("running");
    assert_eq!(glide.goal, [40.0, 20.0]);
    assert!(glide.zoom.is_some());

    let mut rig = showing(PanXyRig::default());
    glide_tick(&mut rig, 1, [-90.0, 0.0], SHOWN);
    assert!(rig.state.pan_glide.is_some_and(|g| g.zoom.is_none()));
    show_tick(&mut rig, 2);
    assert_eq!(rig.state.pan_glide.map(|g| g.goal), Some([40.0, 20.0]));
}

#[test]
fn a_second_show_keeps_both_velocities() {
    let mut rig = mid_show();
    let old = rig.state.pan_glide.expect("running");
    let old_zoom = old.zoom.expect("with the height");
    assert!(old.velocity[0] > 0.0 && old_zoom.velocity > 0.0);
    let mut at_rest = rig.clone();
    let glide = at_rest.state.pan_glide.as_mut().unwrap();
    glide.velocity = [0.0; 2];
    glide.zoom.as_mut().unwrap().velocity = 0.0;
    for rig in [&mut rig, &mut at_rest] {
        show_pan(rig, [-60.0, -40.0], [-59.0, -39.0], FULL, PanTravel::Glide);
        pan_cursor_tick(rig, 5, DT, None);
    }
    assert!(height(&rig) > height(&at_rest));
    assert!(focus(&rig)[0] > focus(&at_rest)[0]);
}

#[test]
fn a_glide_that_replaces_a_show_keeps_the_focus_velocity_and_stops_the_height() {
    let mut rig = mid_show();
    let (h, velocity) = (height(&rig), rig.state.pan_glide.unwrap().velocity);
    let mut at_rest = rig.clone();
    at_rest.state.pan_glide.as_mut().unwrap().velocity = [0.0; 2];
    assert!(velocity[0] > 0.0);
    glide_tick(&mut rig, 5, [-90.0, 0.0], SHOWN);
    glide_tick(&mut at_rest, 5, [-90.0, 0.0], SHOWN);
    assert_eq!(height(&rig), h);
    assert_eq!(rig.state.pan_glide.and_then(|g| g.zoom), None);
    assert!(focus(&rig)[0] > focus(&at_rest)[0]);
}

#[test]
fn a_narrower_range_or_bounds_mid_show_still_ends() {
    let mut rig = mid_show();
    rig.rig = boom_cfg(
        RigMode::PanXy(PanXyRig {
            view_height: PanHeight {
                start: 12.0,
                min: 4.0,
                max: 14.0,
                steps: None,
            },
            bounds: Some(PanBounds {
                min: [-5.0, -5.0],
                max: [5.0, 5.0],
            }),
            ..PanXyRig::default()
        }),
        0.0,
    );
    settle(&mut rig, 5);
    assert_eq!((height(&rig), focus(&rig)), (14.0, [5.0, 5.0]));
}

/// `pan` with a `view_height`, at `pitch_deg`.
fn zoomed_pan(pitch_deg: f32) -> PanRig {
    PanRig {
        pitch_deg,
        view_height: Some(PanHeight {
            start: 12.0,
            min: 4.0,
            max: 40.0,
            steps: None,
        }),
        ..PanRig::default()
    }
}

#[test]
fn a_config_that_drops_view_height_mid_show_ends_it() {
    let mut rig = posed_pan(zoomed_pan(65.0));
    show_tick(&mut rig, 1);
    assert!(rig.state.pan_glide.and_then(|g| g.zoom).is_some());
    let pan = PanRig::default();
    let distance = pan.distance;
    rig.rig = boom_cfg(RigMode::Pan(pan), 0.0);
    pan_cursor_tick(&mut rig, 2, DT, None);
    assert_eq!(rig.state.pan_glide, None);
    assert_eq!(rig.state.pan_height, None);
    assert_eq!(rig.state.pan_distance, Some(distance));
}

#[test]
fn a_show_on_a_rig_that_zooms_by_distance_changes_nothing() {
    for travel in [PanTravel::Glide, PanTravel::Cut] {
        let mut rig = posed_pan(PanRig::default());
        glide_tick(&mut rig, 1, [30.0, 0.0], SHOWN);
        assert!(rig.state.pan_glide.is_some());
        let mut twin = rig.clone();
        show_pan(&mut rig, [0.0, 0.0], [8.0, 8.0], FULL, travel);
        pan_cursor_tick(&mut rig, 2, DT, None);
        pan_cursor_tick(&mut twin, 2, DT, None);
        assert_eq!(rig, twin);
    }
}

#[test]
fn a_show_without_a_view_or_a_steep_enough_pitch_is_dropped() {
    for travel in [PanTravel::Glide, PanTravel::Cut] {
        let mut rig = showing(PanXyRig::default());
        show_pan(&mut rig, [0.0, 0.0], [32.0, 9.0], FULL, travel);
        sized_tick(&mut rig, 1, None);
        assert_eq!((rig.state.pan_glide, rig.show), (None, None));
        assert_eq!((height(&rig), focus(&rig)), (12.0, [0.0; 2]));

        let mut rig = posed_pan(zoomed_pan(0.5));
        show_pan(&mut rig, [0.0, 0.0], [32.0, 9.0], FULL, travel);
        pan_cursor_tick(&mut rig, 1, DT, None);
        assert_eq!((rig.state.pan_glide, height(&rig)), (None, 12.0));
    }
}

#[test]
fn a_show_call_with_a_non_finite_number_is_ignored() {
    let mut rig = CameraRig::default();
    show_pan(&mut rig, [f32::NAN, 0.0], [1.0, 1.0], FULL, PanTravel::Cut);
    show_pan(
        &mut rig,
        [0.0; 2],
        [1.0, f32::INFINITY],
        FULL,
        PanTravel::Cut,
    );
    assert_eq!(rig.show, None);
}

#[test]
fn another_mode_drops_a_show_unread() {
    let mut rig = follow_rig();
    show_pan(&mut rig, [0.0; 2], [8.0, 8.0], FULL, PanTravel::Cut);
    fp_tick(&mut rig, [0.0; 3], 0);
    assert_eq!(rig.show, None);
}

#[test]
fn no_show_or_zoom_key_is_serialized_without_the_feature() {
    let mut rig = posed_pan(PanRig::default());
    glide_tick(&mut rig, 1, [30.0, 0.0], SHOWN);
    let value = serde_json::to_value(&rig).unwrap();
    assert!(value.get("show").is_none());
    let glide = &value["state"]["pan_glide"];
    assert!(glide.is_object() && glide.get("zoom").is_none());
}

#[test]
fn a_glide_from_a_view_the_limits_centre_still_reaches_its_corner() {
    let xy = || PanXyRig {
        limits: limits(MAP[0], MAP[1], PanMargin::default()),
        ..PanXyRig::default()
    };
    let corner = |rig: &mut CameraRig, travel| {
        show_pan(rig, [90.0, 50.0], [98.0, 58.0], FULL, travel);
    };
    let mut direct = showing(xy());
    corner(&mut direct, PanTravel::Cut);
    pan_cursor_tick(&mut direct, 1, DT, None);

    // The widest view is centred on the map, where the goal clamped at this height would stay.
    let mut rig = showing(xy());
    show_pan(&mut rig, MAP[0], MAP[1], FULL, PanTravel::Cut);
    pan_cursor_tick(&mut rig, 1, DT, None);
    corner(&mut rig, PanTravel::Glide);
    pan_cursor_tick(&mut rig, 2, DT, None);
    settle(&mut rig, 3);
    assert_eq!(height(&rig), height(&direct));
    assert_eq!(focus(&rig), focus(&direct));
}

#[test]
fn a_cut_show_drops_a_running_blend() {
    let mut rig = showing(PanXyRig::default());
    rig.rig = boom_cfg(
        RigMode::PanXy(PanXyRig {
            plane_z: 3.0,
            ..PanXyRig::default()
        }),
        1.0,
    );
    pan_cursor_tick(&mut rig, 1, DT, None);
    assert!(rig.state.blend.is_some());
    show_pan(&mut rig, [0.0, 0.0], [32.0, 9.0], FULL, PanTravel::Cut);
    pan_cursor_tick(&mut rig, 2, DT, None);
    assert_eq!(rig.state.blend, None);
}

/// Steps at 4, 8, 16 and 32.
fn chosen() -> PanSteps {
    PanSteps::Heights(vec![4.0, 8.0, 16.0, 32.0])
}

/// The whole scales of 16 texels a unit: at 720 lines `k` in `2..=11` shows `45 / k`.
const SCALED: PanSteps = PanSteps::PixelsPerUnit(16.0);

fn stepped_xy(steps: Option<PanSteps>, start: f32, min: f32, max: f32) -> PanXyRig {
    PanXyRig {
        view_height: PanHeight {
            start,
            min,
            max,
            steps,
        },
        ..PanXyRig::default()
    }
}

/// A `pan_xy` rig in `4..=40`, posed at frame 0 on 1280x720.
fn stepped(steps: PanSteps, start: f32) -> CameraRig {
    showing(stepped_xy(Some(steps), start, 4.0, 40.0))
}

fn notch(rig: &mut CameraRig, frame: u64, notches: f32) -> RigOutput {
    add_zoom(rig, notches);
    sized_tick(rig, frame, Some(VIEWPORT))
}

/// The height of scale `k` at 720 lines.
fn at_scale(k: f32) -> f32 {
    scale_height(k, 720, 16.0)
}

fn assert_on_scale(rig: &CameraRig, k: u32) {
    assert_eq!(rig.state.pan_scale, Some(k));
    assert_eq!(height(rig).to_bits(), at_scale(k as f32).to_bits());
}

#[test]
fn a_notch_is_one_step_and_partial_notches_add_up_in_both_forms() {
    for (steps, start, ladder) in [
        (chosen(), 16.0, [32.0, 16.0, 8.0, 4.0]),
        (
            SCALED,
            at_scale(4.0),
            [at_scale(2.0), at_scale(4.0), at_scale(5.0), at_scale(11.0)],
        ),
    ] {
        let [farthest, second, third, closest] = ladder;
        let mut rig = stepped(steps, start);
        assert_eq!(height(&rig), second);
        for k in 1..10 {
            notch(&mut rig, k, 0.1);
            assert_eq!(height(&rig), second, "tick {k}");
        }
        notch(&mut rig, 10, 0.1);
        assert_eq!(height(&rig), third);
        assert_eq!(rig.state.pan_notches, 0.0);
        // A reversal drops what was held.
        notch(&mut rig, 11, 0.6);
        notch(&mut rig, 12, -0.5);
        assert_eq!((height(&rig), rig.state.pan_notches), (third, -0.5));
        notch(&mut rig, 13, -0.5);
        assert_eq!(height(&rig), second);
        // So does a place.
        notch(&mut rig, 14, 0.9);
        place_pan(&mut rig, [0.0; 2], None);
        sized_tick(&mut rig, 15, Some(VIEWPORT));
        assert_eq!(rig.state.pan_notches, 0.0);
        notch(&mut rig, 16, 0.5);
        assert_eq!(height(&rig), second);
        // Several notches in one event cross several steps; the last step holds.
        notch(&mut rig, 17, -0.5);
        notch(&mut rig, 18, -20.0);
        assert_eq!(height(&rig), farthest);
        notch(&mut rig, 19, 20.0);
        assert_eq!(height(&rig), closest);
        set_pan_cursor(&mut rig, [100.0, 100.0]);
        let held = (focus_bits(&rig), height(&rig).to_bits());
        notch(&mut rig, 20, 1.0);
        assert_eq!((focus_bits(&rig), height(&rig).to_bits()), held);
    }
    let mut rig = stepped(SCALED, at_scale(4.0));
    notch(&mut rig, 1, 3.0);
    assert_on_scale(&rig, 7);
}

#[test]
fn a_height_between_chosen_steps_goes_to_the_next_one_in_the_notch_direction() {
    let from = |start: f32, notches: f32| {
        let mut rig = stepped(chosen(), start);
        assert_eq!(height(&rig), start);
        notch(&mut rig, 1, notches);
        height(&rig)
    };
    assert_eq!(from(12.0, 1.0), 8.0);
    assert_eq!(from(12.0, -1.0), 16.0);
    // No step that way: it stays.
    assert_eq!(from(36.0, -1.0), 36.0);
    assert_eq!(from(36.0, 1.0), 32.0);
    assert_eq!(from(5.0, -1.0), 8.0);
    let mut rig = showing(stepped_xy(
        Some(PanSteps::Heights(vec![8.0, 16.0])),
        5.0,
        4.0,
        40.0,
    ));
    notch(&mut rig, 1, 1.0);
    assert_eq!(height(&rig), 5.0);
}

#[test]
fn a_start_and_a_place_take_the_drawn_scale() {
    // `pixel_snap` draws 12 at scale 4.
    let mut rig = stepped(SCALED, 12.0);
    assert_on_scale(&rig, 4);
    place_pan(&mut rig, [1.0, 2.0], Some(10.0));
    sized_tick(&mut rig, 1, Some(VIEWPORT));
    assert_on_scale(&rig, whole_scale(10.0, 720, 16.0) as u32);
    // Chosen heights keep the exact one.
    let mut rig = stepped(chosen(), 12.0);
    assert_eq!(height(&rig), 12.0);
    place_pan(&mut rig, [1.0, 2.0], Some(10.0));
    sized_tick(&mut rig, 1, Some(VIEWPORT));
    assert_eq!((height(&rig), rig.state.pan_scale), (10.0, None));
}

/// A scaled rig three ticks into a glide from scale 4 toward scale 2.
fn mid_scaled_show() -> CameraRig {
    let mut rig = stepped(SCALED, 12.0);
    show_tick(&mut rig, 1);
    for k in 2..5 {
        pan_cursor_tick(&mut rig, k, DT, None);
    }
    assert!(rig.state.pan_glide.and_then(|g| g.zoom).is_some());
    assert_eq!(rig.state.pan_scale, None);
    let h = height(&rig);
    assert!(h > at_scale(4.0) && h < at_scale(2.0), "{h}");
    rig
}

#[test]
fn a_cancelled_show_takes_the_drawn_scale() {
    type Cancel = fn(&mut CameraRig);
    let hands: [(&str, Cancel); 4] = [
        ("stick", |rig| add_pan(rig, 1.0, 0.0)),
        ("partial notch", |rig| add_zoom(rig, 0.25)),
        ("drag", |rig| drag_pan(rig, CENTRE)),
        ("glide", |rig| glide_pan(rig, [0.0, 0.0], FULL)),
    ];
    for (name, cancel) in hands {
        let mut rig = mid_scaled_show();
        let drawn = whole_scale(height(&rig), 720, 16.0) as u32;
        cancel(&mut rig);
        sized_tick(&mut rig, 5, Some(VIEWPORT));
        assert_eq!(rig.state.pan_glide.and_then(|g| g.zoom), None, "{name}");
        assert_on_scale(&rig, drawn);
    }
}

#[test]
fn a_resize_keeps_the_scale_and_a_range_that_cannot_hold_it_remembers_it() {
    let small = Some((640, 360));
    let mut rig = stepped(SCALED, 12.0);
    // In range at both sizes.
    sized_tick(&mut rig, 1, small);
    assert_eq!(rig.state.pan_scale, Some(4));
    assert_eq!(height(&rig), scale_height(4.0, 360, 16.0));
    notch(&mut rig, 2, 20.0);
    assert_on_scale(&rig, 11);
    // At 360 lines 5 is the closest scale.
    sized_tick(&mut rig, 3, small);
    assert_eq!(rig.state.pan_scale, Some(11));
    assert_eq!(height(&rig), scale_height(5.0, 360, 16.0));
    sized_tick(&mut rig, 4, Some(VIEWPORT));
    assert_on_scale(&rig, 11);
    // A notch at the small size forgets it.
    sized_tick(&mut rig, 5, small);
    add_zoom(&mut rig, -1.0);
    sized_tick(&mut rig, 6, small);
    assert_eq!(rig.state.pan_scale, Some(4));
    sized_tick(&mut rig, 7, Some(VIEWPORT));
    assert_on_scale(&rig, 4);
}

#[test]
fn a_range_with_no_whole_scale_takes_the_greatest_that_shows_min() {
    // At 720 lines only scales 1.5 to 1.875 fit 24..30.
    let mut rig = showing(stepped_xy(Some(SCALED), 27.0, 24.0, 30.0));
    let out = notch(&mut rig, 1, 1.0);
    assert!(out.no_whole_scale);
    assert_on_scale(&rig, 1);
    for (frame, notches) in [(2, -3.0), (3, 3.0)] {
        notch(&mut rig, frame, notches);
        assert_on_scale(&rig, 1);
    }
    let out = sized_tick(&mut rig, 4, Some((1280, 1)));
    assert!(out.no_whole_scale);
    assert_eq!(height(&rig), scale_height(1.0, 1, 16.0));
    assert!(out.translation.iter().all(|v| v.is_finite()));
    assert!(focus(&rig).iter().all(|v| v.is_finite()));
    let mut rig = stepped(SCALED, 12.0);
    assert!(!notch(&mut rig, 1, 1.0).no_whole_scale);
}

#[test]
fn a_resize_mid_show_ends_on_the_first_scale_that_contains_the_goal() {
    // The shown height is 18, and the step holding it at 720 lines is 22.5.
    let mut rig = mid_scaled_show();
    assert_eq!(
        rig.state.pan_glide.and_then(|g| g.zoom).map(|z| z.goal),
        Some(at_scale(2.0))
    );
    let short = Some((1280, 600));
    let mut frame = 5;
    while rig.state.pan_glide.is_some() {
        sized_tick(&mut rig, frame, short);
        frame += 1;
        assert!(frame < 600, "the glide never ended");
    }
    assert_eq!(rig.state.pan_scale, Some(1));
    assert_eq!(height(&rig), scale_height(1.0, 600, 16.0));
    // Without a viewport the height stays put.
    let mut rig = mid_scaled_show();
    let held = height(&rig);
    for k in 5..60 {
        sized_tick(&mut rig, k, None);
        assert_eq!(height(&rig), held);
    }
    assert!(rig.state.pan_glide.is_some());
}

#[test]
fn a_show_takes_the_first_step_that_holds_the_rectangle() {
    let shown = |steps: PanSteps, min: [f32; 2], max: [f32; 2], travel: PanTravel| {
        let mut rig = stepped(steps, 12.0);
        show_pan(&mut rig, min, max, FULL, travel);
        sized_tick(&mut rig, 1, Some(VIEWPORT));
        let mut frame = 2;
        while rig.state.pan_glide.is_some() {
            sized_tick(&mut rig, frame, Some(VIEWPORT));
            frame += 1;
            assert!(frame < 600, "the glide never ended");
        }
        (height(&rig), focus(&rig), rig.state.pan_scale)
    };
    for travel in [PanTravel::Cut, PanTravel::Glide] {
        // 32 by 18 needs 18: 16 and scale 3 (15) are too close.
        let (min, max) = ([24.0, 11.0], [56.0, 29.0]);
        let (h, at, scale) = shown(chosen(), min, max, travel);
        assert_eq!((h.to_bits(), scale), (32.0f32.to_bits(), None));
        assert!((at[0] - 40.0).abs() < 1e-3 && (at[1] - 20.0).abs() < 1e-3);
        let (h, _, scale) = shown(SCALED, min, max, travel);
        assert_eq!((h.to_bits(), scale), (at_scale(2.0).to_bits(), Some(2)));
        // Nothing holds it: the greatest step, centred.
        let (min, max) = ([0.0, 0.0], [200.0, 100.0]);
        let (h, at, _) = shown(chosen(), min, max, travel);
        assert_eq!(h, 32.0);
        assert!((at[0] - 100.0).abs() < 1e-3 && (at[1] - 50.0).abs() < 1e-3);
        let (h, _, scale) = shown(SCALED, min, max, travel);
        assert_eq!((h, scale), (at_scale(2.0), Some(2)));
        // A point takes the closest step.
        assert_eq!(shown(chosen(), [3.0; 2], [3.0; 2], travel).0, 4.0);
        assert_eq!(shown(SCALED, [3.0; 2], [3.0; 2], travel).2, Some(11));
    }
}

#[test]
fn limits_hold_on_the_tick_of_a_step_out_and_of_a_resize_at_an_edge() {
    for steps in [chosen(), SCALED] {
        let mut xy = stepped_xy(Some(steps), 8.0, 4.0, 40.0);
        xy.limits = limits(MAP[0], MAP[1], PanMargin::default());
        let mut rig = showing(xy);
        place_pan(&mut rig, MAP[1], None);
        sized_tick(&mut rig, 1, Some(VIEWPORT));
        let inside = |rig: &CameraRig, viewport| {
            let [lo, hi] = clear(rig, PanMargin::default(), viewport);
            assert!(
                lo[0] >= -1e-3 && lo[1] >= -1e-3 && hi[0] <= 100.001 && hi[1] <= 60.001,
                "{lo:?} {hi:?}"
            );
        };
        inside(&rig, VIEWPORT);
        notch(&mut rig, 2, -1.0);
        inside(&rig, VIEWPORT);
        sized_tick(&mut rig, 3, Some((1600, 700)));
        inside(&rig, (1600, 700));
    }
}

/// Runs a show to its end from `frame`.
fn run_show(rig: &mut CameraRig, mut frame: u64) {
    while rig.state.pan_glide.is_some() {
        sized_tick(rig, frame, Some(VIEWPORT));
        frame += 1;
        assert!(frame < 600, "the glide never ended");
    }
}

#[test]
fn a_config_write_changes_steps_at_rest() {
    let write = |rig: &mut CameraRig, frame: u64, steps: Option<PanSteps>| {
        let RigMode::PanXy(xy) = &mut rig.rig.mode else {
            unreachable!("a pan_xy rig")
        };
        xy.view_height.steps = steps;
        sized_tick(rig, frame, Some(VIEWPORT));
    };
    let mut rig = showing(stepped_xy(None, 12.0, 4.0, 40.0));
    write(&mut rig, 1, Some(chosen()));
    assert_eq!((height(&rig), rig.state.pan_scale), (12.0, None));
    write(&mut rig, 2, Some(SCALED));
    assert_on_scale(&rig, 4);
    write(&mut rig, 3, Some(PanSteps::PixelsPerUnit(10.0)));
    assert_eq!(rig.state.pan_scale, Some(6));
    assert_eq!(height(&rig), scale_height(6.0, 720, 10.0));
    write(&mut rig, 4, None);
    assert_eq!(rig.state.pan_scale, None);
    assert_eq!(height(&rig), scale_height(6.0, 720, 10.0));
    // The remainder goes with the write.
    write(&mut rig, 5, Some(SCALED));
    notch(&mut rig, 6, 0.5);
    write(&mut rig, 7, Some(chosen()));
    assert_eq!(rig.state.pan_notches, 0.0);
    notch(&mut rig, 8, 0.5);
    write(&mut rig, 9, None);
    assert_eq!(rig.state.pan_notches, 0.0);
}

#[test]
fn a_config_write_changes_steps_mid_show() {
    let rewrite = |rig: &mut CameraRig, steps: Option<PanSteps>| {
        let RigMode::PanXy(xy) = &mut rig.rig.mode else {
            unreachable!("a pan_xy rig")
        };
        xy.view_height.steps = steps;
    };
    // Smooth to scales: it ends on the step holding the fitted height.
    let mut rig = mid_show();
    rewrite(&mut rig, Some(SCALED));
    run_show(&mut rig, 5);
    assert_on_scale(&rig, 2);
    // Smooth to chosen heights: the goal stays, between steps.
    let mut rig = mid_show();
    let goal = rig
        .state
        .pan_glide
        .and_then(|g| g.zoom)
        .expect("a height")
        .goal;
    rewrite(&mut rig, Some(chosen()));
    run_show(&mut rig, 5);
    assert_eq!(height(&rig), goal);
    // Scales to another `pixels_per_unit`, to none and to chosen heights.
    let mut rig = mid_scaled_show();
    rewrite(&mut rig, Some(PanSteps::PixelsPerUnit(10.0)));
    run_show(&mut rig, 5);
    assert_eq!(height(&rig), scale_height(3.0, 720, 10.0));
    assert_eq!(rig.state.pan_scale, Some(3));
    for steps in [None, Some(chosen())] {
        let mut rig = mid_scaled_show();
        rewrite(&mut rig, steps);
        run_show(&mut rig, 5);
        assert_eq!((height(&rig), rig.state.pan_scale), (at_scale(2.0), None));
    }
}

#[test]
fn only_a_stepped_rig_serializes_step_keys() {
    let keys = |rig: &CameraRig| serde_json::to_string(rig).expect("a rig serializes");
    let mut rig = showing(PanXyRig::default());
    notch(&mut rig, 1, 0.5);
    let text = keys(&rig);
    for key in ["steps", "pan_scale", "pan_notches"] {
        assert!(!text.contains(key), "{key} in {text}");
    }
    let mut rig = stepped(SCALED, 12.0);
    notch(&mut rig, 1, 0.5);
    let text = keys(&rig);
    for key in [
        r#""steps":{"pixels_per_unit":16.0}"#,
        r#""pan_scale":4"#,
        r#""pan_notches":0.5"#,
    ] {
        assert!(text.contains(key), "{key} not in {text}");
    }
    assert_eq!(
        serde_json::from_str::<CameraRig>(&text).expect("it reads back"),
        rig
    );
}

#[test]
fn a_show_on_the_tick_of_a_resize_ends_on_the_scale_that_holds_it() {
    let tall = Some((1920, 1080));
    // Met at once: scale 4 shows 11.25 at 720 lines and 16.875 at 1080, which holds 16 by 16.
    let mut rig = stepped(SCALED, 12.0);
    assert_on_scale(&rig, 4);
    show_pan(&mut rig, [-8.0; 2], [8.0; 2], FULL, PanTravel::Glide);
    sized_tick(&mut rig, 1, tall);
    assert_eq!(rig.state.pan_glide, None);
    assert_eq!(rig.state.pan_scale, Some(4));
    assert_eq!(
        height(&rig).to_bits(),
        scale_height(4.0, 1080, 16.0).to_bits()
    );
    let held = (focus_bits(&rig), height(&rig).to_bits(), rig.state.eye);
    sized_tick(&mut rig, 2, tall);
    assert_eq!(
        (focus_bits(&rig), height(&rig).to_bits(), rig.state.eye),
        held
    );
    // Not met: it glides to the scale that holds the rectangle at the new render height.
    let mut rig = stepped(SCALED, 12.0);
    show_pan(&mut rig, [24.0, 11.0], [56.0, 29.0], FULL, PanTravel::Glide);
    sized_tick(&mut rig, 1, tall);
    let mut frame = 2;
    while rig.state.pan_glide.is_some() {
        sized_tick(&mut rig, frame, tall);
        frame += 1;
        assert!(frame < 600, "the glide never ended");
    }
    assert_eq!(rig.state.pan_scale, Some(3));
    assert_eq!(
        height(&rig).to_bits(),
        scale_height(3.0, 1080, 16.0).to_bits()
    );
}

#[test]
fn only_a_rewrite_with_no_blend_reports_a_hard_switch() {
    let path = straight();
    let mut rig = rig_with(rigid([0.0, 2.0, 4.0]));
    let target = [0.0, 0.0, -10.0];
    assert!(!tick(&mut rig, &path, target, 0).hard_switch, "the load");
    assert!(!tick(&mut rig, &path, target, 1).hard_switch, "unchanged");
    rig.rig.blend_in.seconds = 0.5;
    assert!(!tick(&mut rig, &path, target, 2).hard_switch, "blended");
    rig.rig.blend_in.seconds = 0.0;
    assert!(tick(&mut rig, &path, target, 3).hard_switch);
    assert!(!tick(&mut rig, &path, target, 4).hard_switch, "unchanged");
}
