//! The `UiSlider` track, fill and thumb: where they sit in the group's box ([`slider_boxes`]), the
//! rows extract draws ([`slider_rows`]) and the box `ui_hit` tests ([`slider_hit_row`]), placed by
//! the same group transform.

use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_ecs::World;
use ludion_renderer::{SpriteInstance, UiClip, UiInstance, UiRotation};

use super::group::UiGroups;
use super::hud::{HudFrame, UiEntry, apply_group};
use super::layout::clean;
use super::pixel_scale;
use super::scroll_bar::{fraction_at, rounded_box, thumb_offset};
use crate::components::{UiGroup, UiSlider, UiSliderDirection, UiValue};
use crate::hierarchy::WorldAffines;

/// The three parts of one slider, `[x, y, w, h]` in canvas units from the group box's top-left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SliderBoxes {
    pub track: [f32; 4],
    pub fill: [f32; 4],
    pub thumb: [f32; 4],
}

/// The parts of `slider` in a box of `size` at a value `fraction` of 0..=1, all inside the box. The
/// track is the thumb centre's travel, so its start and length are what a drag maps onto the value.
pub(crate) fn slider_boxes(slider: &UiSlider, size: [f32; 2], fraction: f32) -> SliderBoxes {
    let vertical = slider.direction == UiSliderDirection::Vertical;
    let axis = usize::from(vertical);
    let (length, across) = (clean(size[axis]), clean(size[1 - axis]));
    let thumb_along = clean(slider.thumb_size[0]).min(length);
    let travel = length - thumb_along;
    let at = thumb_offset(length, thumb_along, fraction);
    let place = |start: f32, extent: f32, width: f32| {
        let width = clean(width).min(across);
        let side = (across - width) * 0.5;
        if vertical {
            // The minimum is at the bottom.
            [side, length - start - extent, width, extent]
        } else {
            [start, side, extent, width]
        }
    };
    SliderBoxes {
        track: place(thumb_along * 0.5, travel, slider.track_width),
        fill: place(thumb_along * 0.5, at, slider.track_width),
        thumb: place(at, thumb_along, slider.thumb_size[1]),
    }
}

/// Within this many canvas units of where the thumb is drawn, a drag leaves the value alone.
const DEAD_BAND: f32 = 1e-3;

/// The thumb's run along the axis, canvas units from the minimum end of the box: the left of a
/// horizontal slider, the bottom of a vertical one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SliderRun {
    /// How far the thumb can move.
    pub travel: f32,
    /// The thumb's length.
    pub thumb: f32,
    /// Where the drawn thumb starts.
    pub at: f32,
}

impl SliderRun {
    /// The run of `slider` as [`slider_boxes`] draws it.
    pub(crate) fn of(slider: &UiSlider, size: [f32; 2], fraction: f32) -> SliderRun {
        let boxes = slider_boxes(slider, size, fraction);
        let axis = usize::from(slider.direction == UiSliderDirection::Vertical);
        let (start, thumb) = (boxes.thumb[axis], boxes.thumb[2 + axis]);
        SliderRun {
            travel: boxes.track[2 + axis],
            thumb,
            at: if axis == 1 {
                clean(size[1]) - start - thumb
            } else {
                start
            },
        }
    }

    /// The distance from the thumb's start to the pointer for a press at `along`: kept while
    /// `along` is within the thumb, else half the thumb, which centres it there.
    pub(crate) fn grab(&self, along: f32) -> f32 {
        if along >= self.at && along <= self.at + self.thumb {
            along - self.at
        } else {
            self.thumb * 0.5
        }
    }

    /// The value that puts the thumb `grab` under a pointer at `along`, or `None` to leave it: no
    /// travel, a locked control, a thumb already there or the same value.
    pub(crate) fn value_at(&self, control: &UiValue, along: f32, grab: f32) -> Option<f64> {
        let offset = along - grab;
        if self.travel <= 0.0 || control.is_locked() || (offset - self.at).abs() <= DEAD_BAND {
            return None;
        }
        let fraction = fraction_at(self.travel + self.thumb, self.thumb, offset);
        Some(control.at_fraction(f64::from(fraction))).filter(|&value| value != control.value)
    }
}

/// The slider entity `id` draws: alive, with `UiSlider`, `UiValue` and `UiGroup`.
pub(crate) fn drawn_slider(world: &World, id: EntityId) -> Option<(&UiSlider, &UiValue)> {
    if !world.is_alive(id) {
        return None;
    }
    let slider = world.get::<UiSlider>(id).ok().flatten()?;
    let value = world.get::<UiValue>(id).ok().flatten()?;
    world.get::<UiGroup>(id).ok().flatten()?;
    Some((slider, value))
}

/// The track, fill and thumb rows of the slider on `id`, keyed `(slider.order, id)` with the group's
/// clip, scale, rotation and opacity; a part with no extent has no row. Empty while the group does
/// not resolve or is hidden. The group's own tween is already in its resolved box.
pub(crate) fn slider_rows(
    frame: &HudFrame<'_>,
    poses: &mut WorldAffines,
    groups: &mut UiGroups,
    id: EntityId,
    slider: &UiSlider,
    value: &UiValue,
    degraded: &mut Vec<(String, Diagnostic)>,
) -> Vec<UiEntry> {
    let Some(xf) = groups
        .resolve(frame, poses, id, degraded)
        .filter(|xf| xf.visible)
    else {
        return Vec::new();
    };
    if let Some(anchor) = xf.anchor {
        frame.record_element(id, anchor);
    }
    let ps = pixel_scale(frame.viewport);
    let size = [xf.box_px[2] / ps, xf.box_px[3] / ps];
    let boxes = slider_boxes(slider, size, value.fraction() as f32);
    let alpha = if !value.enabled || value.is_locked() {
        clean(slider.disabled_opacity).min(1.0)
    } else {
        1.0
    };
    let mut rows: Vec<UiEntry> = [
        (boxes.track, slider.track_color),
        (boxes.fill, slider.fill_color),
        (boxes.thumb, slider.thumb_color),
    ]
    .into_iter()
    .filter(|(part, _)| part[2] > 0.0 && part[3] > 0.0)
    .map(|(part, color)| {
        // A live write may leave a channel non-finite.
        let [r, g, b, a] = color.map(clean);
        rounded_box(
            (slider.order, id),
            xf.box_px,
            ps,
            part,
            slider.corner_radius,
            [r, g, b, a * alpha],
        )
    })
    .collect();
    apply_group(&mut rows, 0, Some(xf));
    rows
}

/// The whole group box of the slider on `id`, placed like its parts: what a hit test reads. Empty
/// while the group does not resolve, is hidden or has no area.
pub(crate) fn slider_hit_row(
    frame: &HudFrame<'_>,
    poses: &mut WorldAffines,
    groups: &mut UiGroups,
    id: EntityId,
    slider: &UiSlider,
    degraded: &mut Vec<(String, Diagnostic)>,
) -> Vec<UiEntry> {
    let Some(xf) = groups
        .resolve(frame, poses, id, degraded)
        .filter(|xf| xf.visible && clean(xf.box_px[2]) > 0.0 && clean(xf.box_px[3]) > 0.0)
    else {
        return Vec::new();
    };
    let row = UiInstance::Rect {
        rect_px: xf.box_px,
        texture: None,
        color: slider.track_color,
        uv: SpriteInstance::FULL_UV,
        clip: UiClip::NONE,
        view: None,
        rotation: UiRotation::NONE,
    };
    let mut rows = vec![(slider.order, id, row)];
    apply_group(&mut rows, 0, Some(xf));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vertical() -> UiSlider {
        UiSlider {
            direction: UiSliderDirection::Vertical,
            ..UiSlider::default()
        }
    }

    #[test]
    fn horizontal_parts_follow_the_fraction() {
        let slider = UiSlider::default();
        for (fraction, at, fill) in [(0.0, 0.0, 0.0), (0.5, 92.0, 92.0), (1.0, 184.0, 184.0)] {
            let b = slider_boxes(&slider, [200.0, 24.0], fraction);
            assert_eq!(b.track, [8.0, 8.0, 184.0, 8.0]);
            assert_eq!(b.fill, [8.0, 8.0, fill, 8.0]);
            assert_eq!(b.thumb, [at, 4.0, 16.0, 16.0]);
        }
    }

    #[test]
    fn vertical_parts_grow_from_the_bottom() {
        for (fraction, y, fill_y, fill) in [
            (0.0, 184.0, 192.0, 0.0),
            (0.5, 92.0, 100.0, 92.0),
            (1.0, 0.0, 8.0, 184.0),
        ] {
            let b = slider_boxes(&vertical(), [24.0, 200.0], fraction);
            assert_eq!(b.track, [8.0, 8.0, 8.0, 184.0]);
            assert_eq!(b.fill, [8.0, fill_y, 8.0, fill]);
            assert_eq!(b.thumb, [4.0, y, 16.0, 16.0]);
        }
    }

    #[test]
    fn every_extent_is_capped_by_the_box() {
        let big = UiSlider {
            track_width: 90.0,
            thumb_size: [500.0, 500.0],
            ..UiSlider::default()
        };
        let b = slider_boxes(&big, [100.0, 20.0], 1.0);
        assert_eq!(b.thumb, [0.0, 0.0, 100.0, 20.0]);
        assert_eq!(b.track, [50.0, 0.0, 0.0, 20.0]);
        assert_eq!(b.fill, [50.0, 0.0, 0.0, 20.0]);
        let flat = slider_boxes(&big, [f32::NAN, f32::INFINITY], 0.5);
        for part in [flat.track, flat.fill, flat.thumb] {
            assert_eq!(part, [0.0; 4]);
        }
    }

    fn held(at: f64) -> UiValue {
        UiValue {
            value: at,
            ..UiValue::default()
        }
    }

    #[test]
    fn the_run_is_measured_from_the_minimum_end_of_either_axis() {
        for (slider, size) in [
            (UiSlider::default(), [200.0, 24.0]),
            (vertical(), [24.0, 200.0]),
        ] {
            for (fraction, at) in [(0.0, 0.0), (0.25, 46.0), (1.0, 184.0)] {
                let run = SliderRun::of(&slider, size, fraction);
                assert_eq!((run.travel, run.thumb, run.at), (184.0, 16.0, at));
            }
        }
    }

    #[test]
    fn a_press_keeps_its_grab_on_the_thumb_and_centres_it_elsewhere() {
        let run = SliderRun::of(&UiSlider::default(), [200.0, 24.0], 0.5);
        for (along, grab) in [(92.0, 0.0), (95.0, 3.0), (108.0, 16.0)] {
            assert_eq!(run.grab(along), grab);
        }
        for along in [91.9, 108.1, -40.0, 500.0] {
            assert_eq!(run.grab(along), 8.0, "{along}");
        }
    }

    #[test]
    fn a_drag_maps_the_pointer_onto_the_range_and_past_both_ends() {
        let run = SliderRun::of(&UiSlider::default(), [200.0, 24.0], 0.5);
        let control = held(50.0);
        assert_eq!(run.value_at(&control, 100.0 + 18.4, 8.0), Some(60.0));
        assert_eq!(run.value_at(&control, -300.0, 8.0), Some(0.0));
        assert_eq!(run.value_at(&control, 900.0, 8.0), Some(100.0));
        let end = SliderRun::of(&UiSlider::default(), [200.0, 24.0], 1.0);
        assert_eq!(
            end.value_at(&held(100.0), 900.0, 8.0),
            None,
            "there already"
        );
    }

    #[test]
    fn a_still_thumb_no_travel_and_a_locked_range_leave_the_value() {
        // Off the grid: writing would snap it.
        let control = UiValue {
            step: 10.0,
            ..held(12.5)
        };
        let run = SliderRun::of(&UiSlider::default(), [200.0, 24.0], 0.125);
        assert_eq!(run.value_at(&control, run.at + 5.0, 5.0), None);
        assert_eq!(run.value_at(&control, run.at + 5.0005, 5.0), None);
        assert_eq!(run.value_at(&control, run.at + 6.0, 5.0), Some(10.0));
        let short = SliderRun::of(&UiSlider::default(), [16.0, 24.0], 0.125);
        assert_eq!(short.value_at(&control, 900.0, 8.0), None);
        let locked = UiValue {
            max: 0.0,
            ..held(0.0)
        };
        assert_eq!(run.value_at(&locked, 900.0, 8.0), None);
    }

    #[test]
    fn a_huge_range_settles_under_a_still_pointer() {
        let mut control = UiValue {
            max: 1e9,
            ..held(0.0)
        };
        let run = SliderRun::of(&UiSlider::default(), [200.0, 24.0], 0.0);
        control.value = run.value_at(&control, 131.3, 8.0).expect("moved");
        let moved = SliderRun::of(
            &UiSlider::default(),
            [200.0, 24.0],
            control.fraction() as f32,
        );
        assert_eq!(moved.value_at(&control, 131.3, 8.0), None);
    }
}
