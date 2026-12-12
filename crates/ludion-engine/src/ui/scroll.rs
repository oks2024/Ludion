//! Wheel scrolling of `UiLayout` groups: which scrollers the pointer's wheel reaches
//! ([`wheel_targets`]), how a tick's wheel is shared among them ([`route_wheel`]) and
//! [`ui_scroll_by`], the same clamped write for a game.
//!
//! A **scroller** is a `UiGroup` that clips and a `UiLayout` with a positive `wheel_step` whose
//! content overflows along its scroll axis. Everything is stateless: each tick's wheel goes to the
//! innermost scroller that can still move that way, else the next one out.

use std::collections::{BTreeMap, BTreeSet};

use ludion_components::ui::{UiClipShape, UiGroup, UiLayout};
use ludion_core::ids::EntityId;
use ludion_core::time::TickRate;
use ludion_ecs::{World, is_presentation};

use super::group::{MAX_GROUP_DEPTH, clip_contains};
use super::hit::{HitScene, Top};
use super::layout::ScrollRange;
use super::layout_draw::{LayoutMemo, lay_out_group, layout_frame};
use super::pointer::element_group;
use super::slider::drawn_slider;
use crate::components::{UiList, UiRadial, UiRect, UiShape, UiText};
use crate::fonts::FontLibrary;

/// A scroller the wheel may move, with its range as laid out and its notch size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WheelTarget {
    pub id: EntityId,
    pub range: ScrollRange,
    pub step: f32,
}

/// `start`, then each group up its `UiGroup.group` chain, stopping at a cycle or
/// [`MAX_GROUP_DEPTH`].
pub(crate) fn groups_from(
    world: &World,
    start: Option<EntityId>,
) -> impl Iterator<Item = EntityId> + '_ {
    let mut seen = BTreeSet::new();
    std::iter::successors(start, move |&at| {
        world
            .get::<UiGroup>(at)
            .ok()
            .flatten()
            .and_then(|g| g.group)
    })
    .take_while(move |&at| seen.insert(at) && seen.len() <= MAX_GROUP_DEPTH + 1)
}

/// The groups `element` counts for by authored visibility: its own group, then each one up the
/// chain, stopping after the first whose `UiGroup.visible` is false (a hidden subtree counts for
/// nothing above it, and the hidden group itself is not yielded). Unlike the resolved
/// `GroupXf.visible`, a group the scroller culled still counts.
fn counted_groups(world: &World, element: EntityId) -> impl Iterator<Item = EntityId> + '_ {
    counted_groups_from(world, element_group(world, element))
}

/// [`counted_groups`] for a start group already known: `start`, then each group up the chain, up to
/// and not including the first whose `UiGroup.visible` is false.
pub(crate) fn counted_groups_from(
    world: &World,
    start: Option<EntityId>,
) -> impl Iterator<Item = EntityId> + '_ {
    groups_from(world, start).take_while(|&at| {
        world
            .get::<UiGroup>(at)
            .ok()
            .flatten()
            .is_none_or(|g| g.visible)
    })
}

/// The notch size of `id` when it is a scroller of the `presentation` kind, whatever its range.
fn wheel_step_of(world: &World, id: EntityId, presentation: bool) -> Option<f32> {
    if !world.is_alive(id) || is_presentation(id) != presentation {
        return None;
    }
    let group = world.get::<UiGroup>(id).ok().flatten()?;
    let layout = world.get::<UiLayout>(id).ok().flatten()?;
    (group.clip != UiClipShape::None && layout.wheel_step.is_finite() && layout.wheel_step > 0.0)
        .then_some(layout.wheel_step)
}

/// The lowest `(order, id)` of `entity`'s visible UI components.
fn lowest_key(world: &World, entity: EntityId) -> Option<(i32, EntityId)> {
    let mut order: Option<i32> = None;
    let mut take = |visible: bool, o: i32| {
        if visible {
            order = Some(order.map_or(o, |b| b.min(o)));
        }
    };
    if let Some(c) = world.get::<UiRect>(entity).ok().flatten() {
        take(c.visible, c.order);
    }
    if let Some(c) = world.get::<UiText>(entity).ok().flatten() {
        take(c.visible, c.order);
    }
    if let Some(c) = world.get::<UiList>(entity).ok().flatten() {
        take(c.visible, c.order);
    }
    if let Some(c) = world.get::<UiShape>(entity).ok().flatten() {
        take(c.visible, c.order);
    }
    if let Some(c) = world.get::<UiRadial>(entity).ok().flatten() {
        take(c.visible, c.order);
    }
    if let Some((slider, _)) = drawn_slider(world, entity) {
        let group = world.get::<UiGroup>(entity).ok().flatten();
        take(group.is_some_and(|g| g.visible), slider.order);
    }
    order.map(|o| (o, entity))
}

/// The scrollers the wheel at `cursor` reaches, innermost first.
///
/// With nothing hovered, or in a gap where the pick returns the backdrop behind a scroller, the
/// walk starts from the scroller whose clipped box holds the cursor and whose content is all drawn
/// above `hovered` (its *floor*: the lowest draw key of any element it holds). Otherwise it starts
/// at the hovered element's own group, so a panel drawn over a scroller blocks it.
pub(crate) fn wheel_targets(
    scene: &mut HitScene<'_>,
    world: &World,
    presentation: bool,
    cursor: [f32; 2],
    hovered: Option<Top>,
    ghost: Option<EntityId>,
) -> Vec<WheelTarget> {
    if !cursor.iter().all(|c| c.is_finite()) || world.component_count::<UiLayout>() == 0 {
        return Vec::new();
    }
    let scroller = |scene: &mut HitScene<'_>, id: EntityId| {
        let step = wheel_step_of(world, id, presentation)?;
        let range = scene.scroll_range(id).filter(ScrollRange::overflows)?;
        Some(WheelTarget { id, range, step })
    };

    let ids: Vec<EntityId> = if presentation {
        world.presentation_entities().collect()
    } else {
        world.entities().collect()
    };
    let mut floors: BTreeMap<EntityId, (i32, EntityId)> = BTreeMap::new();
    for &element in &ids {
        let Some(key) = lowest_key(world, element) else {
            continue;
        };
        for at in counted_groups(world, element) {
            let floor = floors.entry(at).or_insert(key);
            *floor = (*floor).min(key);
        }
    }

    let mut start: Option<((i32, EntityId), usize, EntityId)> = None;
    for &id in &ids {
        let Some(&floor) = floors.get(&id) else {
            continue;
        };
        if hovered.is_some_and(|h| floor <= (h.key.0, h.key.1)) || scroller(scene, id).is_none() {
            continue;
        }
        let Some(xf) = scene.group(id) else { continue };
        if !xf.visible
            || !clip_contains(&xf.clip, cursor)
            || (xf.anchor.is_some() && scene.skips_anchored())
            || ghost.is_some_and(|g| groups_from(world, Some(id)).any(|at| at == g))
        {
            continue;
        }
        let rank = (floor, xf.depth, id);
        if start.is_none_or(|s| (s.0, s.1, s.2) < rank) {
            start = Some(rank);
        }
    }
    let from = match start {
        Some((_, _, id)) => Some(id),
        None => hovered.and_then(|top| {
            if top.bar {
                Some(top.id)
            } else {
                element_group(world, top.id)
            }
        }),
    };
    groups_from(world, from)
        .filter_map(|id| scroller(scene, id))
        .collect()
}

/// Shares one tick's `wheel` among `targets` (innermost first) and returns whether a scroller took
/// it. Each axis, y then x, goes to the first target of that axis that can still move; a vertical
/// wheel with no column scroller falls to the row scrollers. A taker's `range.scroll` is updated.
/// When no target can move, nothing changes and the wheel still counts as taken.
pub(crate) fn route_wheel(targets: &mut [WheelTarget], wheel: [f32; 2]) -> bool {
    let mut taken = false;
    for axis in [1usize, 0] {
        if wheel[axis] == 0.0 || !wheel[axis].is_finite() {
            continue;
        }
        let mut eligible: Vec<usize> = (0..targets.len())
            .filter(|&i| targets[i].range.axis == axis)
            .collect();
        if eligible.is_empty() && axis == 1 {
            eligible = (0..targets.len())
                .filter(|&i| targets[i].range.axis == 0)
                .collect();
        }
        if eligible.is_empty() {
            continue;
        }
        taken = true;
        for i in eligible {
            let to = targets[i].range.moved(-wheel[axis] * targets[i].step);
            if to != targets[i].range.scroll {
                targets[i].range.scroll = to;
                break;
            }
        }
    }
    taken
}

/// Stores `scroll` on `id`'s `UiLayout` unless it equals the scroll applied before (a stale stored
/// value past the maximum is not "unchanged": it only moves when the applied scroll does).
/// Returns false when the write was refused (the phase boundary), true otherwise.
pub(crate) fn write_scroll(
    world: &mut World,
    id: EntityId,
    before: ScrollRange,
    scroll: f32,
) -> bool {
    if scroll == before.scroll {
        return true;
    }
    match world.get_mut::<UiLayout>(id) {
        Ok(Some(layout)) => {
            layout.scroll = scroll;
            true
        }
        Ok(None) => true,
        Err(_) => false,
    }
}

/// Scrolls the laid-out group `group` by `delta` canvas units along its scroll axis (positive
/// moves towards the end of the content), clamped to its range, and returns the distance applied:
/// 0 at an end, for a dead entity, for an entity without `UiGroup` and `UiLayout`, for a NaN
/// `delta` and when the write is refused (a presentation system on a sim list). An infinite
/// `delta` reaches the end it points to.
///
/// For a game's own scroll input, such as a key, a bar drag or a focus jump. It has no clock or
/// viewport: the range comes from the authored sizes, as in [`ui_focus_step`](super::ui_focus_step),
/// and it ignores `clip` and `wheel_step`. A stored `scroll` past the maximum steps back from the
/// maximum.
///
/// # Example
///
/// ```
/// use ludion_ecs::World;
/// use ludion_engine::components::{UiGroup, UiLayout, UiRect};
/// use ludion_engine::ui::ui_scroll_by;
///
/// let mut world = World::new();
/// let list = world.spawn();
/// world.insert(list, UiGroup { size: [200.0, 100.0], ..UiGroup::default() }).unwrap();
/// world.insert(list, UiLayout::default()).unwrap();
/// for _ in 0..4 {
///     let row = world.spawn();
///     world.insert(row, UiRect { size: [200.0, 50.0], group: Some(list), ..UiRect::default() }).unwrap();
/// }
///
/// assert_eq!(ui_scroll_by(&mut world, list, 60.0), 60.0);
/// assert_eq!(ui_scroll_by(&mut world, list, 500.0), 40.0); // 200 of content in a view of 100
/// assert_eq!(ui_scroll_by(&mut world, list, 1.0), 0.0); // at the end
/// assert_eq!(world.get::<UiLayout>(list).unwrap().unwrap().scroll, 100.0);
/// ```
pub fn ui_scroll_by(world: &mut World, group: EntityId, delta: f32) -> f32 {
    if !world.is_alive(group) {
        return 0.0;
    }
    let range = {
        let (Some(authored), Some(layout)) = (
            world.get::<UiGroup>(group).ok().flatten(),
            world.get::<UiLayout>(group).ok().flatten(),
        ) else {
            return 0.0;
        };
        let fonts = world.resource::<FontLibrary>();
        let locale = fonts
            .filter(|library| library.has_locale_overrides())
            .map(|_| crate::localization::active_locale(world));
        let frame = layout_frame(world, TickRate::DEFAULT, fonts, locale.as_deref());
        let sizes: Vec<[f32; 2]> = LayoutMemo::new(world)
            .child_sizes(&frame, group)
            .into_iter()
            .map(|(_, size)| size)
            .collect();
        ScrollRange::of(
            layout,
            &lay_out_group(world, group, layout, authored.size, &sizes),
        )
    };
    let to = range.moved(delta);
    if !write_scroll(world, group, range, to) {
        return 0.0;
    }
    to - range.scroll
}
