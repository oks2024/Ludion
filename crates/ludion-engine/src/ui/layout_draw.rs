//! `UiLayout` at draw time (`Plan/ui-panels.md` L3–L6): which entities a laid-out group places, how
//! big each one is, and the slot boxes [`UiGroups`](super::group::UiGroups) hands its children.
//!
//! Built lazily, once per extract or hit test, and only when the world holds a `UiLayout`; without
//! one nothing here runs and every element takes the plain group path.

use std::any::TypeId;
use std::collections::{BTreeMap, BTreeSet};

use ludion_components::ui::{
    UiGroup, UiLayout, UiLayoutDirection, UiLayoutFit, UiScrollBar, UiSlot, UiSpan, UiWorldAnchor,
};
use ludion_core::ids::EntityId;
use ludion_core::math::glam::Mat4;
use ludion_core::time::TickRate;
use ludion_ecs::World;

use super::group::MAX_GROUP_DEPTH;
use super::hud::HudFrame;
use super::hud::face_of;
use super::layout::{UiLayoutResult, clean, lay_out};
use super::{CANVAS_HEIGHT, canvas_width, measure_ui_list, ui_text_extent};
use crate::components::{UiList, UiRect, UiText};
use crate::entity_list::EntityList;
use crate::fonts::FontLibrary;

/// The frame a layout is measured under outside drawing: no camera, the authored 1080p canvas.
pub(crate) fn layout_frame<'w>(
    world: &'w World,
    rate: TickRate,
    fonts: Option<&'w FontLibrary>,
    locale: Option<&'w str>,
) -> HudFrame<'w> {
    HudFrame {
        world,
        view: Mat4::IDENTITY,
        projection: Mat4::IDENTITY,
        viewport: (1920, 1080),
        real_frame: 0,
        game_frame: 0,
        rate,
        anchor_views: Default::default(),
        anchor_record: None,
        fonts,
        locale,
    }
}

/// The cross-axis space a scroll bar reserves: its `width` and the layout's `gap`, 0 without a bar
/// or when its width is unusable.
pub(crate) fn gutter_of(layout: &UiLayout, bar: Option<&UiScrollBar>) -> f32 {
    match bar.map(|bar| clean(bar.width)) {
        Some(width) if width > 0.0 => width + clean(layout.gap),
        _ => 0.0,
    }
}

/// A laid-out child: its entity, its authored (or fitted) size and its `UiSlot.grow`.
pub(crate) type SlotChild = (EntityId, [f32; 2], f32);

/// `fit` without the axes sized from outside (a `UiSpan` or a grown slot), which win over it.
pub(crate) fn unfit(fit: UiLayoutFit, axes: [bool; 2]) -> UiLayoutFit {
    match (fit.fits_x() && !axes[0], fit.fits_y() && !axes[1]) {
        (true, true) => UiLayoutFit::Both,
        (true, false) => UiLayoutFit::Width,
        (false, true) => UiLayoutFit::Height,
        (false, false) => UiLayoutFit::None,
    }
}

/// Lays `id`'s children out with the gutter of the `UiScrollBar` on the same entity. Every layout
/// consumer goes through it, so draw, focus and scroll agree on the slots.
pub(crate) fn lay_out_group(
    world: &World,
    id: EntityId,
    layout: &UiLayout,
    size: [f32; 2],
    children: &[SlotChild],
) -> UiLayoutResult {
    let bar = world.get::<UiScrollBar>(id).ok().flatten();
    let sizes: Vec<[f32; 2]> = children.iter().map(|&(_, size, _)| size).collect();
    let grow: Vec<f32> = children.iter().map(|&(_, _, grow)| grow).collect();
    lay_out(layout, gutter_of(layout, bar), size, &sizes, &grow)
}

/// One extract's layout memo: the children index, measured group sizes and the slot of every
/// laid-out `(group, child)` pair in layout pixels.
pub(crate) struct LayoutMemo {
    /// Group → the entities naming it in a `UiRect`, `UiText`, `UiList` or `UiGroup`, in slot order:
    /// `UiSlot.order` (absent → 0), then ascending id.
    children: BTreeMap<EntityId, Vec<EntityId>>,
    /// A nested group's authored or fitted size, `None` while it is being measured.
    sizes: BTreeMap<EntityId, Option<[f32; 2]>>,
    pub slots: BTreeMap<(EntityId, EntityId), [f32; 4]>,
    /// The main axis and canvas length of every slot grown by `UiSlot.grow`.
    pub grown: BTreeMap<(EntityId, EntityId), (usize, f32)>,
    pub culled: BTreeSet<(EntityId, EntityId)>,
}

impl LayoutMemo {
    pub(crate) fn new(world: &World) -> Self {
        let mut children: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let carriers = EntityList::carriers_any(
            world,
            &[
                TypeId::of::<UiRect>(),
                TypeId::of::<UiText>(),
                TypeId::of::<UiList>(),
                TypeId::of::<UiGroup>(),
            ],
        );
        for &id in carriers.iter() {
            let named = [
                world.get::<UiRect>(id).ok().flatten().and_then(|c| c.group),
                world.get::<UiText>(id).ok().flatten().and_then(|c| c.group),
                world.get::<UiList>(id).ok().flatten().and_then(|c| c.group),
                world
                    .get::<UiGroup>(id)
                    .ok()
                    .flatten()
                    .and_then(|c| c.group),
            ];
            for (i, group) in named.iter().enumerate() {
                if let Some(group) = *group
                    && !named[..i].contains(&Some(group))
                {
                    children.entry(group).or_default().push(id);
                }
            }
        }
        let order = |id: EntityId| {
            world
                .get::<UiSlot>(id)
                .ok()
                .flatten()
                .map_or(0, |slot| slot.order)
        };
        for list in children.values_mut() {
            list.sort_unstable_by_key(|&id| (order(id), id));
        }
        LayoutMemo {
            children,
            sizes: BTreeMap::new(),
            slots: BTreeMap::new(),
            grown: BTreeMap::new(),
            culled: BTreeSet::new(),
        }
    }

    /// The children `group` lays out, in slot order, each with its authored size and grow weight; a child that draws
    /// nothing or is placed against the group box (a `fill`/`fill_group` rect naming `group`, a world
    /// anchor) is left out.
    pub(crate) fn child_sizes(&mut self, frame: &HudFrame<'_>, group: EntityId) -> Vec<SlotChild> {
        let ids = self.children.get(&group).cloned().unwrap_or_default();
        ids.into_iter()
            .filter_map(|child| {
                let size = self.child_size(frame, group, child)?;
                let grow = frame
                    .world
                    .get::<UiSlot>(child)
                    .ok()
                    .flatten()
                    .map_or(0.0, |slot| slot.grow);
                (size != [0.0, 0.0]).then_some((child, size, grow))
            })
            .collect()
    }

    /// Lays `id` out on the reference canvas, where the sim's UI state is measured so it never
    /// depends on the render extent: a `UiSpan` resolves against the parent's reference size or the
    /// 1920×1080 canvas, and a grown group takes its slot's length. `frame` is a [`layout_frame`].
    pub(crate) fn reference_layout(
        &mut self,
        frame: &HudFrame<'_>,
        id: EntityId,
        layout: &UiLayout,
        children: &[SlotChild],
    ) -> UiLayoutResult {
        self.reference_layout_at(frame, id, layout, children, 0)
    }

    fn reference_layout_at(
        &mut self,
        frame: &HudFrame<'_>,
        id: EntityId,
        layout: &UiLayout,
        children: &[SlotChild],
        depth: usize,
    ) -> UiLayoutResult {
        let (size, outside) = self.reference_size(frame, id, depth);
        let layout = UiLayout {
            fit: unfit(layout.fit, outside),
            ..layout.clone()
        };
        lay_out_group(frame.world, id, &layout, size, children)
    }

    /// Group `id`'s given size on the reference canvas, and the axes sized from outside. A group past
    /// [`MAX_GROUP_DEPTH`] keeps its authored size.
    fn reference_size(
        &mut self,
        frame: &HudFrame<'_>,
        id: EntityId,
        depth: usize,
    ) -> ([f32; 2], [bool; 2]) {
        let world = frame.world;
        let Some(group) = world.get::<UiGroup>(id).ok().flatten() else {
            return ([0.0, 0.0], [false, false]);
        };
        let mut size = group.size;
        let mut outside = [false, false];
        if depth >= MAX_GROUP_DEPTH {
            return (size, outside);
        }
        let parent = group.group.filter(|&outer| {
            world.is_alive(outer) && world.get::<UiGroup>(outer).ok().flatten().is_some()
        });
        let laid = parent.and_then(|outer| {
            let layout = world.get::<UiLayout>(outer).ok().flatten()?;
            Some((outer, layout))
        });
        if let Some((outer, layout)) = laid {
            // The slot places a laid-out child; only its grow sizes it.
            if layout.direction != UiLayoutDirection::Grid {
                let children = self.child_sizes(frame, outer);
                let index = children
                    .iter()
                    .position(|&(child, _, grow)| child == id && clean(grow) > 0.0);
                if let Some(index) = index {
                    let axis = usize::from(layout.direction != UiLayoutDirection::Row);
                    let result =
                        self.reference_layout_at(frame, outer, layout, &children, depth + 1);
                    size[axis] = result.slots[index][2 + axis];
                    outside[axis] = true;
                }
            }
        } else if let Some(span) = world.get::<UiSpan>(id).ok().flatten() {
            let within = match parent {
                Some(outer) => self.reference_size(frame, outer, depth + 1).0,
                None => [canvas_width(frame.viewport), CANVAS_HEIGHT],
            };
            for (axis, insets) in [span.x, span.y].into_iter().enumerate() {
                if let Some([start, end]) = insets {
                    size[axis] = (within[axis] - start - end).max(0.0);
                    outside[axis] = true;
                }
            }
        }
        (size, outside)
    }

    fn child_size(
        &mut self,
        frame: &HudFrame<'_>,
        group: EntityId,
        child: EntityId,
    ) -> Option<[f32; 2]> {
        let world = frame.world;
        if !world.is_alive(child) || world.get::<UiWorldAnchor>(child).ok().flatten().is_some() {
            return None;
        }
        let rect = world.get::<UiRect>(child).ok().flatten();
        if rect.is_some_and(|r| r.group == Some(group) && (r.fill || r.fill_group)) {
            return None;
        }
        let (fonts, locale) = (frame.fonts, frame.locale);
        let mut size = [0.0f32, 0.0];
        let mut grow = |s: [f32; 2]| size = [size[0].max(s[0]), size[1].max(s[1])];
        if let Some(rect) = rect.filter(|r| r.group == Some(group) && r.visible) {
            grow(rect.size);
        }
        if let Some(text) = world.get::<UiText>(child).ok().flatten()
            && text.group == Some(group)
            && text.visible
            && !text.shown().is_empty()
        {
            grow(ui_text_extent(
                face_of(fonts, text.font.as_deref(), locale),
                text,
            ));
        }
        if let Some(list) = world.get::<UiList>(child).ok().flatten()
            && list.group == Some(group)
            && list.visible
            && !list.items.is_empty()
        {
            grow(measure_ui_list(
                face_of(fonts, list.font.as_deref(), locale),
                list,
            ));
        }
        if let Some(inner) = world.get::<UiGroup>(child).ok().flatten()
            && inner.group == Some(group)
            && inner.visible
            && let Some(inner_size) = self.group_size(frame, child, inner)
        {
            grow(inner_size);
        }
        Some(size)
    }

    /// A nested group's size as its parent lays it out: `size`, or its fitted size when it carries a
    /// fitting `UiLayout`. `None` only on a cycle.
    fn group_size(
        &mut self,
        frame: &HudFrame<'_>,
        id: EntityId,
        group: &UiGroup,
    ) -> Option<[f32; 2]> {
        let world = frame.world;
        if let Some(done) = self.sizes.get(&id) {
            return *done;
        }
        let layout = world.get::<UiLayout>(id).ok().flatten();
        let Some(layout) = layout.filter(|l| !l.fit.is_none()) else {
            return Some(group.size);
        };
        self.sizes.insert(id, None);
        let children = self.child_sizes(frame, id);
        let size = lay_out_group(world, id, layout, group.size, &children).size;
        self.sizes.insert(id, Some(size));
        Some(size)
    }
}

#[cfg(test)]
mod tests {
    use ludion_components::ui::UiSlot;
    use ludion_core::rng::DeterministicRng;

    use super::*;

    fn random_world(rng: &mut DeterministicRng) -> World {
        let mut world = World::new();
        let groups: Vec<EntityId> = (0..3).map(|_| world.spawn()).collect();
        let mut spawned = Vec::new();
        for i in 0..200 {
            let id = if i < 120 {
                world.spawn()
            } else {
                world.spawn_presentation()
            };
            spawned.push(id);
            let mut pick = || {
                let at = rng.gen_range_u32(0..4) as usize;
                groups.get(at).copied()
            };
            let (rect, text, list, group) = (pick(), pick(), pick(), pick());
            if rng.gen_range_u32(0..5) == 0 {
                let c = UiRect {
                    group: rect,
                    ..UiRect::default()
                };
                world.insert(id, c).unwrap();
            }
            if rng.gen_range_u32(0..5) == 0 {
                let c = UiText {
                    group: text,
                    ..UiText::default()
                };
                world.insert(id, c).unwrap();
            }
            if rng.gen_range_u32(0..8) == 0 {
                let c = UiList {
                    group: list,
                    ..UiList::default()
                };
                world.insert(id, c).unwrap();
            }
            if rng.gen_range_u32(0..8) == 0 {
                let c = UiGroup {
                    group,
                    ..UiGroup::default()
                };
                world.insert(id, c).unwrap();
            }
            // Few distinct values, so ties are common.
            if rng.gen_range_u32(0..3) == 0 {
                let order = rng.gen_range_u32(0..3) as i32 - 1;
                let slot = UiSlot {
                    order,
                    ..UiSlot::default()
                };
                world.insert(id, slot).unwrap();
            }
        }
        for id in spawned {
            if rng.gen_range_u32(0..10) == 0 {
                world.despawn(id).unwrap();
            }
        }
        world
    }

    /// The index as a walk of every live entity builds it.
    fn walked(world: &World) -> BTreeMap<EntityId, Vec<EntityId>> {
        let mut children: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        for id in world.entities().chain(world.presentation_entities()) {
            let named = [
                world.get::<UiRect>(id).unwrap().and_then(|c| c.group),
                world.get::<UiText>(id).unwrap().and_then(|c| c.group),
                world.get::<UiList>(id).unwrap().and_then(|c| c.group),
                world.get::<UiGroup>(id).unwrap().and_then(|c| c.group),
            ];
            for (i, group) in named.iter().enumerate() {
                if let Some(group) = *group
                    && !named[..i].contains(&Some(group))
                {
                    children.entry(group).or_default().push(id);
                }
            }
        }
        for list in children.values_mut() {
            list.sort_by_key(|&id| {
                let slot = world.get::<UiSlot>(id).unwrap();
                (slot.map_or(0, |s| s.order), id)
            });
        }
        children
    }

    #[test]
    fn the_index_over_carriers_equals_the_walk_of_every_entity() {
        let mut rng = DeterministicRng::new(23);
        for _ in 0..40 {
            let world = random_world(&mut rng);
            let memo = LayoutMemo::new(&world);
            assert!(!memo.children.is_empty());
            assert_eq!(memo.children, walked(&world));
        }
    }
}
