//! Behavioral proof for the copyable skinned foot-IK example
//! (`crates/ludion/examples/skinned_foot_ik.rs`): both feet land on their slope targets while
//! `idle` plays, the raised knee flexes toward the figure's facing, the feet stay at rest without
//! targets, and two fresh builds pose the same bits.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/skinned_foot_ik.rs"]
#[allow(dead_code)]
mod example;

use example::{ANKLE_HEIGHT, HIP_X, ankle_y, build, joint_world, named, place_feet, slope_y};
use ludion::prelude::*;

fn planted() -> (Engine, EntityId) {
    let mut engine = build().expect("the example builds");
    let figure = named(&engine, "figure").expect("the scene names a figure");
    place_feet(&mut engine, figure);
    (engine, figure)
}

fn stepped(engine: &mut Engine, ticks: usize) {
    for _ in 0..ticks {
        engine.advance_live();
    }
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    (0..3).map(|i| (a[i] - b[i]).abs()).fold(0.0, f32::max)
}

#[test]
fn both_feet_land_on_their_targets_while_idle_plays() {
    let (mut engine, figure) = planted();
    for _ in 0..6 {
        stepped(&mut engine, 5);
        for (joint, hip_x) in [("foot_l", -HIP_X), ("foot_r", HIP_X)] {
            let target = [hip_x, ankle_y(slope_y(hip_x)), 0.0];
            let foot = joint_world(&engine, figure, joint);
            assert!(
                distance(foot, target) <= 1e-3,
                "{joint} at {foot:?}, target {target:?}"
            );
        }
    }
}

#[test]
fn the_raised_knee_flexes_toward_the_facing() {
    let (mut engine, figure) = planted();
    stepped(&mut engine, 5);
    let hip = joint_world(&engine, figure, "upper_leg_r");
    let knee = joint_world(&engine, figure, "lower_leg_r");
    let foot = joint_world(&engine, figure, "foot_r");
    assert!(
        knee[2] < (hip[2] + foot[2]) / 2.0 - 1e-3,
        "the figure faces -Z, so the knee bends toward -Z: hip {hip:?}, knee {knee:?}, foot {foot:?}"
    );
}

#[test]
fn without_targets_the_feet_sit_at_rest_ankle_height() {
    let mut engine = build().expect("the example builds");
    let figure = named(&engine, "figure").expect("the scene names a figure");
    stepped(&mut engine, 5);
    for joint in ["foot_l", "foot_r"] {
        let foot = joint_world(&engine, figure, joint);
        // `idle` sways the pelvis a little; the feet stay within it of rest ankle height.
        assert!(
            (foot[1] - ANKLE_HEIGHT).abs() < 0.02,
            "{joint} at {foot:?} without a target"
        );
    }
}

#[test]
fn two_fresh_builds_pose_identical_feet() {
    let (mut first, figure_first) = planted();
    let (mut second, figure_second) = planted();
    stepped(&mut first, 12);
    stepped(&mut second, 12);
    for joint in ["foot_l", "foot_r", "lower_leg_l", "lower_leg_r"] {
        let a = joint_world(&first, figure_first, joint).map(f32::to_bits);
        let b = joint_world(&second, figure_second, joint).map(f32::to_bits);
        assert_eq!(a, b, "{joint}");
    }
}
