//! A pan glide ends wherever on the plane it runs, and a shown rectangle is fitted whatever the
//! height range.

use ludion_camera::{
    CameraRig, PanSteps, PanTravel, PanXyRig, RigInput, RigMode, ViewRect, glide_pan, show_pan,
    step_rig,
};
use ludion_core::time::FrameIndex;

const DT: f32 = 1.0 / 60.0;
const CENTRE: ViewRect = ViewRect {
    min: [0.5, 0.5],
    max: [0.5, 0.5],
};
const FULL: ViewRect = ViewRect {
    min: [0.0, 0.0],
    max: [1.0, 1.0],
};

fn tick(rig: &mut CameraRig, frame: u64) {
    step_rig(
        rig,
        &RigInput {
            target: None,
            path: None,
            game_dt: DT,
            dt: DT,
            game_frame: FrameIndex::new(frame),
            camera_fov_y_deg: None,
            viewport: Some((1920, 1080)),
            camera_ortho_height: None,
            collision: None,
        },
    )
    .expect("a pose");
}

/// A `pan_xy` rig at rest on `focus`.
fn rig_at(focus: [f32; 2], half_life: f32, steps: Option<PanSteps>) -> CameraRig {
    let mut xy = PanXyRig {
        focus,
        glide_half_life: half_life,
        ..PanXyRig::default()
    };
    xy.view_height.steps = steps;
    let mut rig = CameraRig::default();
    rig.rig.mode = RigMode::PanXy(xy);
    tick(&mut rig, 0);
    rig
}

/// Ticks until the glide ends, at most a minute and a half of them: the number taken and a fold of
/// every focus and height bit on the way.
fn settle(rig: &mut CameraRig) -> (u64, u64) {
    let mut fold = 0u64;
    for n in 1..=5400 {
        tick(rig, n);
        let [x, y] = rig.state.pan_focus.expect("a focus");
        for value in [x, y, rig.state.pan_height.expect("a height")] {
            fold = fold.rotate_left(7) ^ u64::from(value.to_bits());
        }
        if rig.state.pan_glide.is_none() {
            return (n, fold);
        }
    }
    panic!("the glide never ended: {:?}", rig.state);
}

fn glide_to(goal: f32, half_life: f32) {
    let mut rig = rig_at([goal - 20.0, goal - 7.0], half_life, None);
    glide_pan(&mut rig, [goal, goal], CENTRE);
    settle(&mut rig);
    assert_eq!(rig.state.pan_focus, Some([goal, goal]));
}

#[test]
fn a_glide_to_6000_ends_on_its_goal() {
    glide_to(6000.0, 0.25);
}

#[test]
fn a_slow_glide_to_3000_ends_on_its_goal() {
    glide_to(3000.0, 1.0);
}

fn show_at(centre: f32) {
    let steps = Some(PanSteps::PixelsPerUnit(16.0));
    let mut rig = rig_at([centre - 20.0, centre - 7.0], 0.25, steps);
    show_pan(
        &mut rig,
        [centre - 10.0, centre - 5.0],
        [centre + 10.0, centre + 5.0],
        FULL,
        PanTravel::Glide,
    );
    settle(&mut rig);
    assert_eq!(rig.state.pan_focus, Some([centre, centre]));
    assert_eq!(rig.state.pan_scale, Some(6));
}

#[test]
fn a_show_at_6000_ends_on_a_whole_scale() {
    show_at(6000.0);
}

#[test]
fn a_show_at_50_000_ends_on_a_whole_scale() {
    show_at(50_000.0);
}

#[test]
fn a_first_tick_too_small_to_move_the_focus_does_not_jump() {
    let start = [5980.0, 5980.0];
    let mut rig = rig_at(start, 10.0, None);
    glide_pan(&mut rig, [6000.0, 6000.0], CENTRE);
    tick(&mut rig, 1);
    assert_eq!(rig.state.pan_focus, Some(start));
    assert!(rig.state.pan_glide.is_some());
}

#[test]
fn a_glide_near_the_origin_takes_the_same_ticks_and_bits() {
    let run = |half_life, steps: Option<PanSteps>| {
        let mut rig = rig_at([0.0, 0.0], half_life, steps);
        show_pan(&mut rig, [4.0, 1.0], [24.0, 11.0], FULL, PanTravel::Glide);
        settle(&mut rig)
    };
    let scales = Some(PanSteps::PixelsPerUnit(16.0));
    assert_eq!([run(0.25, None), run(1.0, None), run(0.25, scales)], PINNED);
}

#[test]
fn a_huge_height_range_fits_a_show_like_an_ordinary_one() {
    for max in [1e6, 1e20, f32::MAX] {
        let mut rig = rig_at([0.0, 0.0], 0.25, None);
        let RigMode::PanXy(xy) = &mut rig.rig.mode else {
            unreachable!()
        };
        xy.view_height.max = max;
        show_pan(&mut rig, [0.0, 0.0], [40.0, 20.0], FULL, PanTravel::Cut);
        tick(&mut rig, 1);
        let height = rig.state.pan_height.expect("a height");
        assert!((height - 22.5).abs() < 1e-3, "max {max:e}: {height}");
    }
}
/// Ticks to arrive and the fold of the run, taken before the stalled-glide rule.
const PINNED: [(u64, u64); 3] = [
    (109, 15_091_983_485_011_493_795),
    (434, 4_320_675_729_293_217_685),
    (109, 8_123_634_121_266_356_967),
];
