//! The `UiScrollBar` track and thumb: where they sit in a scroller's box ([`bar_boxes`]), where in
//! the draw order ([`bar_keys`], [`DrawKey`]) and the rows extract draws and `ui_hit` tests
//! ([`bar_rows`]), so a bar hits exactly where it draws.

use std::any::TypeId;
use std::collections::BTreeMap;

use ludion_components::ui::{UiLayout, UiScrollBar};
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_ecs::World;
use ludion_renderer::{UiClip, UiInstance, UiRotation, UiShapeGeometry, UiShapeSoft};

use super::group::{GroupXf, MAX_GROUP_DEPTH, UiGroups, cos_sin};
use super::hud::{HudFrame, UiEntry, apply_group};
use super::layout::{ScrollRange, UiLayoutResult, clean};
use super::pixel_scale;
use super::scroll::counted_groups_from;
use super::slider::drawn_slider;
use crate::components::{UiList, UiRadial, UiRect, UiShape, UiSlider, UiText};
use crate::entity_list::EntityList;
use crate::hierarchy::WorldAffines;

/// Where a drawn row sorts: the element's `(order, id)` and a third place, 0 for an element and
/// `1 + MAX_GROUP_DEPTH - depth` for a bar, so an outer bar draws over an inner one that shares its
/// topmost row.
pub(crate) type DrawKey = (i32, EntityId, u32);

/// The track and thumb of one bar, `[x, y, w, h]` in canvas units from the group box's top-left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BarBoxes {
    pub track: [f32; 4],
    pub thumb: [f32; 4],
}

/// Which part of a bar a point is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BarPart {
    Thumb,
    Track,
}

/// The thumb's offset from the track start for a scroll `fraction` of 0..=1.
pub(crate) fn thumb_offset(track: f32, thumb: f32, fraction: f32) -> f32 {
    (track - thumb).max(0.0) * fraction
}

/// The scroll fraction a thumb at `offset` from the track start stands for, clamped to 0..=1; 0 when
/// the thumb has no travel.
pub(crate) fn fraction_at(track: f32, thumb: f32, offset: f32) -> f32 {
    let travel = track - thumb;
    if travel > 0.0 {
        (offset / travel).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// `point` (render pixels) in canvas units from the top-left of the group box `xf` resolved: the
/// inverse of how [`bar_rows`] places a canvas point, undoing offset, rotation and scale.
pub(crate) fn canvas_point(point: [f32; 2], xf: &GroupXf, pixel_scale: f32) -> [f32; 2] {
    let (c, s) = cos_sin(xf.rotation);
    let (dx, dy) = (
        (point[0] - xf.offset[0]) / xf.scale,
        (point[1] - xf.offset[1]) / xf.scale,
    );
    let layout = [c * dx + s * dy, -s * dx + c * dy];
    [
        (layout[0] - xf.box_px[0]) / pixel_scale,
        (layout[1] - xf.box_px[1]) / pixel_scale,
    ]
}

/// The boxes of `bar` on a scroller laid out as `result`, or `None` while nothing overflows or the
/// bar has no room to draw.
pub(crate) fn bar_boxes(
    bar: &UiScrollBar,
    layout: &UiLayout,
    result: &UiLayoutResult,
) -> Option<BarBoxes> {
    let range = ScrollRange::of(layout, result);
    let width = clean(bar.width);
    if !range.overflows() || width <= 0.0 || range.view <= 0.0 {
        return None;
    }
    let (axis, cross) = (range.axis, 1 - range.axis);
    let padding = clean(layout.padding);
    let view = range.view;
    let across = result.size[cross] - padding - width;
    let length = (view * view / (view + range.max))
        .max(clean(bar.min_thumb))
        .min(view);
    let along = padding + thumb_offset(view, length, range.scroll / range.max);
    let place = |start: f32, extent: f32| {
        if axis == 1 {
            [across, start, width, extent]
        } else {
            [start, across, extent, width]
        }
    };
    Some(BarBoxes {
        track: place(padding, view),
        thumb: place(along, length),
    })
}

/// The keys of every scroll bar in `ids`, from the elements `ids` holds.
pub(crate) fn keys_of(world: &World, ids: &EntityList) -> BTreeMap<EntityId, (i32, EntityId)> {
    let elements = ids.with_any(
        world,
        &[
            TypeId::of::<UiRect>(),
            TypeId::of::<UiText>(),
            TypeId::of::<UiList>(),
            TypeId::of::<UiRadial>(),
            TypeId::of::<UiShape>(),
            TypeId::of::<UiSlider>(),
        ],
    );
    bar_keys(world, elements.into_iter().map(|(_, id)| id))
}

/// The greatest `(order, id)` of the visible elements each group holds, for every group up an
/// element's chain that carries a `UiScrollBar`. A hidden group ends the chain, so a hidden subtree
/// counts for nothing; a culled row still counts, so the key does not change while scrolling.
fn bar_keys(
    world: &World,
    elements: impl IntoIterator<Item = EntityId>,
) -> BTreeMap<EntityId, (i32, EntityId)> {
    let mut keys: BTreeMap<EntityId, (i32, EntityId)> = BTreeMap::new();
    for element in elements {
        let named = [
            world
                .get::<UiRect>(element)
                .ok()
                .flatten()
                .filter(|c| c.visible)
                .map(|c| {
                    (
                        c.order,
                        (!c.fill || c.fill_group).then_some(c.group).flatten(),
                    )
                }),
            world
                .get::<UiText>(element)
                .ok()
                .flatten()
                .filter(|c| c.visible)
                .map(|c| (c.order, c.group)),
            world
                .get::<UiList>(element)
                .ok()
                .flatten()
                .filter(|c| c.visible)
                .map(|c| (c.order, c.group)),
            world
                .get::<UiShape>(element)
                .ok()
                .flatten()
                .filter(|c| c.visible)
                .map(|c| (c.order, c.group)),
            world
                .get::<UiRadial>(element)
                .ok()
                .flatten()
                .filter(|c| c.visible)
                .map(|c| (c.order, c.group)),
            // The slider's own group starts the chain, so a hidden one counts for nothing.
            drawn_slider(world, element).map(|(slider, _)| (slider.order, Some(element))),
        ];
        for (order, group) in named.into_iter().flatten() {
            let key = (order, element);
            for at in counted_groups_from(world, group) {
                if world.has::<UiScrollBar>(at) {
                    let top = keys.entry(at).or_insert(key);
                    *top = (*top).max(key);
                }
            }
        }
    }
    keys
}

/// The key a bar on scroller `id`, resolved as `xf`, sorts under: right after its topmost element,
/// or `(0, id)` when it holds none.
pub(crate) fn draw_key(
    keys: &BTreeMap<EntityId, (i32, EntityId)>,
    id: EntityId,
    xf: &GroupXf,
) -> DrawKey {
    let (order, row) = keys.get(&id).copied().unwrap_or((0, id));
    (order, row, 1 + (MAX_GROUP_DEPTH - xf.depth) as u32)
}

/// A filled rounded box keyed `key`, at `canvas` (`[x, y, w, h]` in canvas units from the top-left
/// of `box_px`), its `corner_radius` at most half of each side. Not yet placed by the group.
pub(crate) fn rounded_box(
    key: (i32, EntityId),
    box_px: [f32; 4],
    pixel_scale: f32,
    canvas: [f32; 4],
    corner_radius: f32,
    color: [f32; 4],
) -> UiEntry {
    let ps = pixel_scale;
    let (x, y) = (box_px[0] + canvas[0] * ps, box_px[1] + canvas[1] * ps);
    let half_size = [canvas[2] * ps * 0.5, canvas[3] * ps * 0.5];
    let radius = (clean(corner_radius) * ps)
        .min(half_size[0])
        .min(half_size[1]);
    (
        key.0,
        key.1,
        UiInstance::Shape {
            origin_px: [x + half_size[0], y + half_size[1]],
            geometry: UiShapeGeometry::RoundedBox { half_size, radius },
            fill: Some(color),
            stroke: None,
            soft: UiShapeSoft::NONE,
            clip: UiClip::NONE,
            rotation: UiRotation::NONE,
        },
    )
}

/// The track row then the thumb row of scroller `id`, drawn as `key` with the scroller's clip,
/// scale, rotation and opacity. Empty while the group does not resolve, is hidden or has no bar to
/// draw. The scroller's own tween is already in its resolved box, so the rows are not tweened again.
pub(crate) fn bar_rows(
    frame: &HudFrame<'_>,
    poses: &mut WorldAffines,
    groups: &mut UiGroups,
    id: EntityId,
    bar: &UiScrollBar,
    key: (i32, EntityId),
    degraded: &mut Vec<(String, Diagnostic)>,
) -> Vec<UiEntry> {
    let Some(xf) = groups.resolve(frame, poses, id, degraded) else {
        return Vec::new();
    };
    let Some(boxes) = groups.bar(id).filter(|_| xf.visible) else {
        return Vec::new();
    };
    if let Some(anchor) = xf.anchor {
        frame.record_element(key.1, anchor);
    }
    let ps = pixel_scale(frame.viewport);
    let row = |canvas, color| rounded_box(key, xf.box_px, ps, canvas, bar.corner_radius, color);
    let mut rows = vec![
        row(boxes.track, bar.track_color),
        row(boxes.thumb, bar.thumb_color),
    ];
    apply_group(&mut rows, 0, Some(xf));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::layout::lay_out;
    use ludion_components::ui::UiLayoutDirection;

    fn column(gap: f32, padding: f32, scroll: f32) -> UiLayout {
        UiLayout {
            gap,
            padding,
            scroll,
            ..UiLayout::default()
        }
    }

    fn bar() -> UiScrollBar {
        UiScrollBar::default()
    }

    fn boxes(layout: &UiLayout, bar: &UiScrollBar, group: [f32; 2], rows: usize) -> BarBoxes {
        let gutter = super::super::layout_draw::gutter_of(layout, Some(bar));
        let children = vec![[100.0, 40.0]; rows];
        let result = lay_out(layout, gutter, group, &children, &[]);
        bar_boxes(bar, layout, &result).expect("overflows")
    }

    #[test]
    fn column_boxes_follow_the_scroll() {
        // 10 rows of 40 with gap 4 and padding 6: content 436, view 188 in a 200 tall box.
        let (view, content) = (188.0f32, 436.0f32);
        let max = content - view;
        let length = view * view / (view + max);
        for (scroll, fraction) in [(0.0, 0.0), (max / 2.0, 0.5), (max, 1.0)] {
            let b = boxes(&column(4.0, 6.0, scroll), &bar(), [120.0, 200.0], 10);
            // The cross axis: 120 wide, padding 6, the bar 8 wide on the trailing edge.
            assert_eq!(b.track, [106.0, 6.0, 8.0, view]);
            assert_eq!(b.thumb[0], 106.0);
            assert_eq!(b.thumb[2], 8.0);
            assert!((b.thumb[3] - length).abs() < 1e-3, "{b:?}");
            let offset = (view - length) * fraction;
            assert!((b.thumb[1] - (6.0 + offset)).abs() < 1e-3, "{b:?}");
        }
    }

    #[test]
    fn row_boxes_run_along_x() {
        let layout = UiLayout {
            direction: UiLayoutDirection::Row,
            gap: 2.0,
            padding: 5.0,
            scroll: 1e9,
            ..UiLayout::default()
        };
        let gutter = super::super::layout_draw::gutter_of(&layout, Some(&bar()));
        let result = lay_out(&layout, gutter, [100.0, 60.0], &[[50.0, 20.0]; 6], &[]);
        let b = bar_boxes(&bar(), &layout, &result).unwrap();
        let view = 90.0;
        assert_eq!(b.track, [5.0, 47.0, view, 8.0]);
        // At the maximum the thumb ends where the track ends.
        assert!(
            (b.thumb[0] + b.thumb[2] - (5.0 + view)).abs() < 1e-3,
            "{b:?}"
        );
        assert_eq!([b.thumb[1], b.thumb[3]], [47.0, 8.0]);
    }

    #[test]
    fn min_thumb_floors_a_long_list_and_is_capped_by_the_view() {
        let long = boxes(&column(0.0, 0.0, 0.0), &bar(), [100.0, 100.0], 200);
        assert_eq!(long.thumb[3], 24.0);
        let wide = UiScrollBar {
            min_thumb: 500.0,
            ..bar()
        };
        let capped = boxes(&column(0.0, 0.0, 30.0), &wide, [100.0, 100.0], 10);
        assert_eq!(capped.thumb[3], capped.track[3]);
        assert_eq!(capped.thumb[1], capped.track[1]);
    }

    #[test]
    fn the_thumb_offset_and_its_inverse_agree() {
        for fraction in [0.0, 0.5, 1.0] {
            let offset = thumb_offset(200.0, 40.0, fraction);
            assert_eq!(fraction_at(200.0, 40.0, offset), fraction);
        }
        assert_eq!(fraction_at(200.0, 40.0, -5.0), 0.0);
        assert_eq!(fraction_at(200.0, 40.0, 999.0), 1.0);
        assert_eq!(fraction_at(40.0, 40.0, 10.0), 0.0);
    }

    #[test]
    fn a_canvas_point_round_trips_through_a_scaled_rotated_group() {
        let xf = GroupXf {
            box_px: [40.0, 30.0, 200.0, 100.0],
            scale: 2.0,
            rotation: 30f32.to_radians(),
            offset: [310.0, -25.0],
            opacity: 1.0,
            visible: true,
            depth: 1,
            clip: UiClip::NONE,
            anchor: None,
            panel: None,
        };
        let ps = 1.5;
        let (c, s) = cos_sin(xf.rotation);
        for canvas in [[0.0f32, 0.0], [12.0, 80.0], [-7.5, 3.25]] {
            let p = [xf.box_px[0] + canvas[0] * ps, xf.box_px[1] + canvas[1] * ps];
            let drawn = [
                xf.scale * (c * p[0] - s * p[1]) + xf.offset[0],
                xf.scale * (s * p[0] + c * p[1]) + xf.offset[1],
            ];
            let back = canvas_point(drawn, &xf, ps);
            assert!(
                (back[0] - canvas[0]).abs() < 1e-3 && (back[1] - canvas[1]).abs() < 1e-3,
                "{canvas:?} -> {back:?}"
            );
        }
    }

    #[test]
    fn nothing_draws_without_overflow_or_width() {
        let layout = column(0.0, 0.0, 0.0);
        let result = lay_out(&layout, 8.0, [100.0, 100.0], &[[50.0, 20.0]; 2], &[]);
        assert_eq!(bar_boxes(&bar(), &layout, &result), None);
        let result = lay_out(&layout, 0.0, [100.0, 100.0], &[[50.0, 20.0]; 20], &[]);
        let flat = UiScrollBar {
            width: 0.0,
            ..bar()
        };
        assert_eq!(bar_boxes(&flat, &layout, &result), None);
    }

    #[test]
    fn the_part_under_a_point_names_the_thumb_before_the_track() {
        use crate::components::{Camera, Transform, UiClipShape, UiGroup};
        use crate::ui::hit::HitScene;
        use ludion_core::time::{SimTime, TickRate};

        let mut world = World::new();
        let camera = world.spawn();
        world
            .insert(
                camera,
                Transform {
                    translation: [0.0, 0.0, 10.0],
                    ..Transform::default()
                },
            )
            .unwrap();
        world.insert(camera, Camera::default()).unwrap();
        let scroller = world.spawn();
        let group = UiGroup {
            offset: [100.0, 100.0],
            size: [200.0, 100.0],
            clip: UiClipShape::Rect,
            ..UiGroup::default()
        };
        world.insert(scroller, group).unwrap();
        world.insert(scroller, UiLayout::default()).unwrap();
        world.insert(scroller, bar()).unwrap();
        for _ in 0..5 {
            let row = world.spawn();
            let rect = UiRect {
                size: [100.0, 50.0],
                group: Some(scroller),
                ..UiRect::default()
            };
            world.insert(row, rect).unwrap();
        }
        let now = SimTime::from_ticks(0, TickRate::DEFAULT);
        let mut scene = HitScene::new(&world, (1920, 1080), now, None).expect("a camera");
        // 250 of content in a 100 view: a 40 tall thumb at the top of the 100 tall track.
        assert_eq!(
            scene.bar_part(scroller, [296.0, 120.0]),
            Some(BarPart::Thumb)
        );
        assert_eq!(
            scene.bar_part(scroller, [296.0, 180.0]),
            Some(BarPart::Track)
        );
        assert_eq!(scene.bar_part(scroller, [150.0, 120.0]), None);
    }
}
