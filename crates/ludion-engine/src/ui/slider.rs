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
use super::scroll_bar::{rounded_box, thumb_offset};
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
}
