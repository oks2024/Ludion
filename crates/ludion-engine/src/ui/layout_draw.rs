//! `UiLayout` at draw time (`Plan/ui-panels.md` L3–L6): which entities a laid-out group places, how
//! big each one is, and the slot boxes [`UiGroups`](super::group::UiGroups) hands its children.
//!
//! Built lazily, once per extract or hit test, and only when the world holds a `UiLayout`; without
//! one nothing here runs and every element takes the plain group path.

use std::collections::{BTreeMap, BTreeSet};

use ludion_components::ui::{UiGroup, UiLayout, UiScrollBar, UiSlot, UiWorldAnchor};
use ludion_core::ids::EntityId;
use ludion_core::math::glam::Mat4;
use ludion_core::time::TickRate;
use ludion_ecs::World;

use super::hud::HudFrame;
use super::hud::face_of;
use super::layout::{UiLayoutResult, clean, lay_out};
use super::{measure_ui_list, ui_text_extent};
use crate::components::{UiList, UiRect, UiText};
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

/// Lays `id`'s children out with the gutter of the `UiScrollBar` on the same entity. Every layout
/// consumer goes through it, so draw, focus and scroll agree on the slots.
pub(crate) fn lay_out_group(
    world: &World,
    id: EntityId,
    layout: &UiLayout,
    size: [f32; 2],
    children: &[[f32; 2]],
) -> UiLayoutResult {
    let bar = world.get::<UiScrollBar>(id).ok().flatten();
    lay_out(layout, gutter_of(layout, bar), size, children)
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
    pub culled: BTreeSet<(EntityId, EntityId)>,
}

impl LayoutMemo {
    pub(crate) fn new(world: &World) -> Self {
        let mut children: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        for id in world.entities().chain(world.presentation_entities()) {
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
            culled: BTreeSet::new(),
        }
    }

    /// The children `group` lays out, in slot order, each with its authored size; a child that draws
    /// nothing or is placed against the group box (a `fill`/`fill_group` rect naming `group`, a world
    /// anchor) is left out.
    pub(crate) fn child_sizes(
        &mut self,
        frame: &HudFrame<'_>,
        group: EntityId,
    ) -> Vec<(EntityId, [f32; 2])> {
        let ids = self.children.get(&group).cloned().unwrap_or_default();
        ids.into_iter()
            .filter_map(|child| {
                let size = self.child_size(frame, group, child)?;
                (size != [0.0, 0.0]).then_some((child, size))
            })
            .collect()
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
        let sizes: Vec<[f32; 2]> = self
            .child_sizes(frame, id)
            .into_iter()
            .map(|(_, size)| size)
            .collect();
        let size = lay_out_group(world, id, layout, group.size, &sizes).size;
        self.sizes.insert(id, Some(size));
        Some(size)
    }
}
