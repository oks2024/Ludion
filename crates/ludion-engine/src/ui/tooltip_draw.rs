//! Drawing the tooltip [`ui_tooltip_drawn`] names, for each cursor: the visible box of its element,
//! taken from the rows extract emitted for it, the placement of the tooltip beside that box, and the
//! rows that draw it. A panel's rows are the ones extract set aside for it, moved there as one.

use std::collections::BTreeMap;

use ludion_components::ui::{UiGroup, UiTween, UiTweenField};
use ludion_components::{UiShape, UiTooltipSide, UiTooltipState, UiTooltipView};
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_ecs::World;
use ludion_font::{GlyphQuad, YAxis, layout};
use ludion_renderer::{SpriteInstance, UiClip, UiClipBox, UiInstance, UiRotation, UiShapeStroke};

use super::group::{GroupXf, UiGroups, cos_sin};
use super::hud::{HudFrame, UiEntry, apply_group, bounds};
use super::layout::clean;
use super::pointer::element_group;
use super::scroll_bar::rounded_box;
use super::tooltip::{Content, TooltipPointers, content, ui_tooltip_drawn};
use super::{FontFace, pixel_scale, ui_tween_sample};
use crate::components::{UiList, UiRect, UiText};
use crate::entity_list::EntityList;
use crate::hierarchy::WorldAffines;

/// Where a box goes beside its target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Placed {
    /// The box's top-left, pixels.
    pub at: [f32; 2],
    /// The box is not at its ideal place beside the target.
    pub clamped: bool,
}

/// Top-left of a box of `size` beside `target` (`[x, y, w, h]`) on a `screen` of that size, pixels.
///
/// The first side the box and `gap` fit on wins: `side`, its opposite, then the other two. With no
/// such side the box sits against the screen edge of `side`, or against the opposite one when
/// `avoid` (the pointer) would be in it. A box larger than the screen starts at 0 on that axis.
pub(crate) fn place_beside(
    target: [f32; 4],
    size: [f32; 2],
    side: UiTooltipSide,
    gap: f32,
    screen: [f32; 2],
    avoid: Option<[f32; 2]>,
) -> Placed {
    use UiTooltipSide::{Above, Below, Left, Right};
    let [x, y, w, h] = target;
    let order = match side {
        Above => [Above, Below, Right, Left],
        Below => [Below, Above, Right, Left],
        Left => [Left, Right, Below, Above],
        Right => [Right, Left, Below, Above],
    };
    let clamp = |at: [f32; 2]| {
        [
            at[0].min(screen[0] - size[0]).max(0.0),
            at[1].min(screen[1] - size[1]).max(0.0),
        ]
    };
    let fits = |side: UiTooltipSide| match side {
        Above => y - gap - size[1] >= 0.0,
        Below => y + h + gap + size[1] <= screen[1],
        Left => x - gap - size[0] >= 0.0,
        Right => x + w + gap + size[0] <= screen[0],
    };
    let centred = [x + w * 0.5 - size[0] * 0.5, y + h * 0.5 - size[1] * 0.5];
    if let Some(side) = order.into_iter().find(|&side| fits(side)) {
        let ideal = match side {
            Above => [centred[0], y - gap - size[1]],
            Below => [centred[0], y + h + gap],
            Left => [x - gap - size[0], centred[1]],
            Right => [x + w + gap, centred[1]],
        };
        let at = clamp(ideal);
        return Placed {
            at,
            clamped: at != ideal,
        };
    }
    let against = |side: UiTooltipSide| {
        clamp(match side {
            Above => [centred[0], 0.0],
            Below => [centred[0], screen[1] - size[1]],
            Left => [0.0, centred[1]],
            Right => [screen[0] - size[0], centred[1]],
        })
    };
    let holds = |at: [f32; 2]| {
        avoid.is_some_and(|p| (0..2).all(|i| p[i] >= at[i] - gap && p[i] <= at[i] + size[i] + gap))
    };
    let mut at = against(order[0]);
    if holds(at) {
        let other = against(order[1]);
        if !holds(other) {
            at = other;
        }
    }
    Placed { at, clamped: true }
}

/// What is left of `polygon` where `distance` is at most 0, and whether anything was cut.
fn clip_half(polygon: &[[f32; 2]], distance: impl Fn([f32; 2]) -> f32) -> (Vec<[f32; 2]>, bool) {
    let mut out = Vec::with_capacity(polygon.len() + 1);
    let mut cut = false;
    for (i, &a) in polygon.iter().enumerate() {
        let b = polygon[(i + 1) % polygon.len()];
        let (da, db) = (distance(a), distance(b));
        if da <= 0.0 {
            out.push(a);
        } else {
            cut = true;
        }
        if (da < 0.0 && db > 0.0) || (da > 0.0 && db < 0.0) {
            let t = da / (da - db);
            out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
        }
    }
    (out, cut)
}

/// `polygon` inside every half-plane of `planes`, and whether anything was cut.
fn clip_planes(mut polygon: Vec<[f32; 2]>, planes: [([f32; 2], f32); 4]) -> (Vec<[f32; 2]>, bool) {
    let mut any = false;
    for (normal, limit) in planes {
        let (next, cut) = clip_half(&polygon, |p| p[0] * normal[0] + p[1] * normal[1] - limit);
        polygon = next;
        any |= cut;
    }
    (polygon, any)
}

/// The four half-planes of a clip box, rounded corners ignored.
fn box_planes(clip: &UiClipBox) -> [([f32; 2], f32); 4] {
    let [x, y, w, h] = clip.rect_px;
    let centre = [x + w * 0.5, y + h * 0.5];
    let (c, s) = cos_sin(clip.radians);
    let along = |normal: [f32; 2], half: f32| {
        (normal, centre[0] * normal[0] + centre[1] * normal[1] + half)
    };
    [
        along([c, s], w * 0.5),
        along([-c, -s], w * 0.5),
        along([-s, c], h * 0.5),
        along([s, -c], h * 0.5),
    ]
}

fn area(polygon: &[[f32; 2]]) -> f32 {
    let mut twice = 0.0;
    for (i, a) in polygon.iter().enumerate() {
        let b = polygon[(i + 1) % polygon.len()];
        twice += a[0] * b[1] - b[0] * a[1];
    }
    twice.abs() * 0.5
}

/// The corners of `row`'s box, turned by its rotation; none for a row with no finite box.
fn corners(row: &UiEntry) -> Option<Vec<[f32; 2]>> {
    let [l, t, r, b] = bounds(std::slice::from_ref(row))?;
    let rotation = rotation_and_clip(&row.2).0;
    let mut polygon = vec![[l, t], [r, t], [r, b], [l, b]];
    if rotation.radians != 0.0 {
        let (c, s) = cos_sin(rotation.radians);
        let pivot = rotation.pivot_px;
        for p in &mut polygon {
            let [dx, dy] = [p[0] - pivot[0], p[1] - pivot[1]];
            *p = [pivot[0] + c * dx - s * dy, pivot[1] + s * dx + c * dy];
        }
    }
    polygon
        .iter()
        .flatten()
        .all(|v| v.is_finite())
        .then_some(polygon)
}

fn rotation_and_clip(row: &UiInstance) -> (&UiRotation, &UiClip) {
    match row {
        UiInstance::Rect { rotation, clip, .. }
        | UiInstance::Text { rotation, clip, .. }
        | UiInstance::Shape { rotation, clip, .. }
        | UiInstance::Polygon { rotation, clip, .. } => (rotation, clip),
    }
}

/// `[x, y, w, h]` around `points`; none when empty.
fn around(points: impl IntoIterator<Item = [f32; 2]>) -> Option<[f32; 4]> {
    points
        .into_iter()
        .fold(None, |out: Option<[f32; 4]>, [x, y]| {
            Some(match out {
                None => [x, y, x, y],
                Some(o) => [o[0].min(x), o[1].min(y), o[2].max(x), o[3].max(y)],
            })
        })
        .map(|[l, t, r, b]| [l, t, r - l, b - t])
}

/// The box `[x, y, w, h]` around what shows of `rows` on a `screen` of that size, each turned by its
/// rotation and cut by its clips and the screen, and whether the screen cut any of them. `None` when
/// nothing shows. A row with no area that nothing cuts counts as a point.
pub(crate) fn visible_box(rows: &[UiEntry], screen: [f32; 2]) -> Option<([f32; 4], bool)> {
    let mut shown = Vec::new();
    let mut off_screen = false;
    for row in rows {
        let Some(mut polygon) = corners(row) else {
            continue;
        };
        let mut cut = false;
        for clip in rotation_and_clip(&row.2).1.boxes.iter().flatten() {
            let (next, clipped) = clip_planes(polygon, box_planes(clip));
            polygon = next;
            cut |= clipped;
        }
        let (polygon, by_screen) = clip_planes(
            polygon,
            [
                ([-1.0, 0.0], 0.0),
                ([1.0, 0.0], screen[0]),
                ([0.0, -1.0], 0.0),
                ([0.0, 1.0], screen[1]),
            ],
        );
        off_screen |= by_screen;
        if polygon.is_empty() || ((cut || by_screen) && area(&polygon) <= 0.0) {
            continue;
        }
        shown.extend(polygon);
    }
    around(shown).map(|box_px| (box_px, off_screen))
}

/// A tooltip to draw: its cursor, its style and content, and the box of its element.
pub(crate) struct Source<'w> {
    pub cursor: EntityId,
    /// The cursor's place in the scene, for a diagnostic.
    pub index: usize,
    pub view: &'w UiTooltipView,
    pub content: Content<'w>,
    /// The visible box of the element, pixels.
    pub box_px: [f32; 4],
    /// The anchor that moves the element, if any.
    pub anchor: Option<EntityId>,
    /// The screen does not cut the element, so its box moves with it.
    rigid: bool,
    /// The pointer that raised the tooltip, pixels.
    avoid: Option<[f32; 2]>,
}

/// The panels some cursor's tooltip shows: what [`UiGroups::reveal`] takes, before any group
/// resolves.
pub(crate) fn panels(world: &World, ids: &EntityList) -> Vec<EntityId> {
    ids.with::<UiTooltipView>(world)
        .filter_map(|(_, cursor)| {
            let source = ui_tooltip_drawn(world, cursor).filter(|&id| world.is_alive(id))?;
            match content(world, source)? {
                Content::Panel(panel) => Some(panel),
                Content::Text(_) => None,
            }
        })
        .collect()
}

/// The cursor each panel is drawn for: of all whose tooltip is up, drawn or not, the one that came
/// up last. So the panel never moves to a cursor whose content it no longer holds.
pub(crate) fn winners(world: &World, ids: &EntityList) -> BTreeMap<EntityId, EntityId> {
    let mut best: BTreeMap<EntityId, (Option<u64>, EntityId)> = BTreeMap::new();
    for (_, cursor) in ids.with::<UiTooltipView>(world) {
        let Some(source) = ui_tooltip_drawn(world, cursor).filter(|&id| world.is_alive(id)) else {
            continue;
        };
        let Some(Content::Panel(panel)) = content(world, source) else {
            continue;
        };
        let state = get::<UiTooltipState>(world, cursor);
        let due = state.and_then(|state| state.due);
        // Taken from it on this tick, and it has not been stepped since.
        if due.is_none() && state.is_some_and(|state| state.panel.is_some()) {
            continue;
        }
        let held = best.entry(panel).or_insert((due, cursor));
        *held = (*held).max((due, cursor));
    }
    best.into_iter()
        .map(|(panel, (_, cursor))| (panel, cursor))
        .collect()
}

/// The tooltips to draw, ascending by cursor. `entries` holds the elements' rows, before the scroll
/// bars: a bar's rows carry the id of another element.
pub(crate) fn sources<'w>(
    frame: &HudFrame<'w>,
    poses: &mut WorldAffines,
    groups: &mut UiGroups,
    ids: &EntityList,
    entries: &[UiEntry],
    degraded: &mut Vec<(String, Diagnostic)>,
) -> Vec<Source<'w>> {
    let world = frame.world;
    let screen = [frame.viewport.0 as f32, frame.viewport.1 as f32];
    let mut out = Vec::new();
    for (index, cursor) in ids.with::<UiTooltipView>(world) {
        let Some(view) = get::<UiTooltipView>(world, cursor) else {
            continue;
        };
        let Some(source) = ui_tooltip_drawn(world, cursor).filter(|&id| world.is_alive(id)) else {
            continue;
        };
        let Some(content) = content(world, source) else {
            continue;
        };
        // A panel is drawn whole and elsewhere, so an element of one has no box to be beside.
        let chain = if world.has::<UiGroup>(source) {
            Some(source)
        } else {
            element_group(world, source)
        };
        if chain.is_some_and(|group| {
            groups.resolve(frame, poses, group, degraded);
            groups.panel_of(group).is_some()
        }) {
            continue;
        }
        if faded(frame, poses, groups, source, degraded) {
            continue;
        }
        let mut rows: Vec<UiEntry> = entries
            .iter()
            .filter(|(_, id, _)| *id == source)
            .cloned()
            .collect();
        let xf: Option<GroupXf> = world
            .has::<UiGroup>(source)
            .then(|| groups.resolve(frame, poses, source, degraded))
            .flatten();
        if let Some(xf) = xf.filter(|xf| xf.visible) {
            let start = rows.len();
            rows.push((0, source, group_box(xf.box_px)));
            apply_group(&mut rows, start, Some(xf));
        }
        let Some((box_px, off_screen)) = visible_box(&rows, screen) else {
            continue;
        };
        let anchor = frame
            .anchor_record
            .as_ref()
            .and_then(|record| record.borrow().by_element.get(&source).copied())
            .or_else(|| xf.and_then(|xf| xf.anchor));
        let state = get::<UiTooltipState>(world, cursor);
        let by_focus = state.is_some_and(|state| state.by_focus);
        let avoid = world
            .resource::<TooltipPointers>()
            .filter(|_| !by_focus)
            .and_then(|pointers| pointers.get(cursor))
            .map(|at| [at[0] * screen[0], at[1] * screen[1]]);
        out.push(Source {
            cursor,
            index,
            view,
            content,
            box_px,
            anchor,
            rigid: !off_screen,
            avoid,
        });
    }
    out
}

fn get<T: ludion_ecs::Component>(world: &World, id: EntityId) -> Option<&T> {
    world.get::<T>(id).ok().flatten()
}

/// A group's own box in layout pixels, the row a panel with nothing of its own stands for.
fn group_box(box_px: [f32; 4]) -> UiInstance {
    UiInstance::Rect {
        rect_px: box_px,
        texture: None,
        color: [0.0; 4],
        uv: SpriteInstance::FULL_UV,
        clip: UiClip::NONE,
        view: None,
        rotation: UiRotation::NONE,
    }
}

/// Whether `element` is faded out: an opacity of exactly 0 from its group chain or its own tween.
/// An authored alpha of 0 is not a fade.
fn faded(
    frame: &HudFrame<'_>,
    poses: &mut WorldAffines,
    groups: &mut UiGroups,
    element: EntityId,
    degraded: &mut Vec<(String, Diagnostic)>,
) -> bool {
    let world = frame.world;
    let chain = if world.has::<UiGroup>(element) {
        Some(element)
    } else {
        element_group(world, element)
    };
    if chain
        .and_then(|group| groups.resolve(frame, poses, group, degraded))
        .is_some_and(|xf| xf.opacity == 0.0)
    {
        return true;
    }
    // A `UiRadial` takes no tween.
    let tweens = world.has::<UiRect>(element)
        || world.has::<UiText>(element)
        || world.has::<UiList>(element)
        || world.has::<UiShape>(element);
    tweens
        && get::<UiTween>(world, element)
            .and_then(|tween| {
                ui_tween_sample(
                    tween,
                    UiTweenField::Opacity,
                    frame.real_frame,
                    frame.game_frame,
                    frame.rate,
                )
            })
            .is_some_and(|sample| sample[0] == 0.0)
}

/// One tooltip laid out: its box row, if it has one, and its glyphs.
pub(crate) struct Laid {
    pub panel: Option<UiInstance>,
    pub quads: Vec<GlyphQuad>,
    /// The anchor whose motion the tooltip takes under presentation blending.
    pub key: Option<EntityId>,
}

/// Moves the rows of a panel, resolved as `xf`, beside the element of `source`: in `(order, id)`
/// order, each with the anchor whose motion it takes under presentation blending.
pub(crate) fn lay_out_panel(
    source: &Source<'_>,
    xf: &GroupXf,
    mut rows: Vec<UiEntry>,
    viewport: (u32, u32),
) -> Vec<(Option<EntityId>, UiInstance)> {
    let mut whole = [(0, source.cursor, group_box(xf.box_px))];
    apply_group(&mut whole, 0, Some(*xf));
    let Some([x, y, w, h]) = corners(&whole[0]).and_then(around) else {
        return Vec::new();
    };
    let placed = place_beside(
        source.box_px,
        [w, h],
        source.view.side,
        clean(source.view.gap) * pixel_scale(viewport),
        [viewport.0 as f32, viewport.1 as f32],
        source.avoid,
    );
    let delta = [placed.at[0] - x, placed.at[1] - y];
    let key = source.anchor.filter(|_| source.rigid && !placed.clamped);
    rows.sort_by_key(|&(order, id, _)| (order, id));
    rows.into_iter()
        .map(|(_, _, mut row)| {
            row.translate(delta);
            (key, row)
        })
        .collect()
}

/// Lays the text tooltip of `source` out beside its element. `None` when there is nothing to draw.
pub(crate) fn lay_out(
    face: &FontFace,
    source: &Source<'_>,
    text: &str,
    viewport: (u32, u32),
) -> Option<Laid> {
    let view = source.view;
    let size = clean(view.size);
    if size == 0.0 {
        return None;
    }
    let ps = pixel_scale(viewport);
    let screen = [viewport.0 as f32, viewport.1 as f32];
    let padding = clean(view.padding);
    let stroke = view.stroke.as_ref().filter(|s| clean(s.width) > 0.0);
    let outline = stroke.map_or(0.0, |s| s.width);
    let mut laid = layout(face, text, size, clean(view.wrap_width));
    let widest = screen[0] / ps - 2.0 * padding - outline;
    if laid.extent()[0] > widest {
        laid = layout(face, text, size, widest.max(1.0));
    }
    if laid.line_count() == 0 {
        return None;
    }
    let extent = laid.extent();
    // The box reaches the outline's outer half; the outline is centred on the panel's edge.
    let panel = [extent[0] + 2.0 * padding, extent[1] + 2.0 * padding];
    let outer = [(panel[0] + outline) * ps, (panel[1] + outline) * ps];
    let placed = place_beside(
        source.box_px,
        outer,
        view.side,
        clean(view.gap) * ps,
        screen,
        source.avoid,
    );
    let inset = outline * 0.5 + padding;
    let origin = [placed.at[0] + inset * ps, placed.at[1] + inset * ps];
    let background = view.background.map(clean);
    let panel = (background[3] > 0.0 || stroke.is_some()).then(|| {
        let mut row = rounded_box(
            (0, source.cursor),
            [placed.at[0], placed.at[1], 0.0, 0.0],
            ps,
            [outline * 0.5, outline * 0.5, panel[0], panel[1]],
            view.corner_radius,
            background,
        )
        .2;
        if let UiInstance::Shape {
            fill, stroke: edge, ..
        } = &mut row
        {
            if background[3] == 0.0 {
                *fill = None;
            }
            *edge = stroke.map(|s| UiShapeStroke {
                width_px: s.width * ps,
                color: s.color.map(clean),
            });
        }
        row
    });
    Some(Laid {
        panel,
        quads: laid.quads(origin, size * ps, YAxis::Down),
        key: source.anchor.filter(|_| source.rigid && !placed.clamped),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use UiTooltipSide::{Above, Below, Left, Right};

    const SCREEN: [f32; 2] = [1000.0, 600.0];
    const SIZE: [f32; 2] = [100.0, 40.0];
    const GAP: f32 = 8.0;

    fn place(target: [f32; 4], side: UiTooltipSide) -> Placed {
        place_beside(target, SIZE, side, GAP, SCREEN, None)
    }

    fn at(x: f32, y: f32, clamped: bool) -> Placed {
        Placed {
            at: [x, y],
            clamped,
        }
    }

    #[test]
    fn each_side_is_centred_on_the_target() {
        let target = [400.0, 300.0, 60.0, 20.0];
        assert_eq!(place(target, Above), at(380.0, 252.0, false));
        assert_eq!(place(target, Below), at(380.0, 328.0, false));
        assert_eq!(place(target, Left), at(292.0, 290.0, false));
        assert_eq!(place(target, Right), at(468.0, 290.0, false));
    }

    #[test]
    fn edges_and_corners_flip_and_clamp() {
        // Top edge: no room above, so below.
        assert_eq!(
            place([400.0, 0.0, 60.0, 20.0], Above),
            at(380.0, 28.0, false)
        );
        // Bottom edge: above fits.
        assert_eq!(
            place([400.0, 580.0, 60.0, 20.0], Above),
            at(380.0, 532.0, false)
        );
        // Left edge: above, pushed right.
        assert_eq!(place([0.0, 300.0, 20.0, 20.0], Above), at(0.0, 252.0, true));
        // Right edge: above, pushed left.
        assert_eq!(
            place([980.0, 300.0, 20.0, 20.0], Above),
            at(900.0, 252.0, true)
        );
        // The four corners.
        assert_eq!(place([0.0, 0.0, 20.0, 20.0], Above), at(0.0, 28.0, true));
        assert_eq!(
            place([980.0, 0.0, 20.0, 20.0], Above),
            at(900.0, 28.0, true)
        );
        assert_eq!(place([0.0, 580.0, 20.0, 20.0], Above), at(0.0, 532.0, true));
        assert_eq!(
            place([980.0, 580.0, 20.0, 20.0], Above),
            at(900.0, 532.0, true)
        );
        // The side preferred at each edge is the one that does not fit.
        assert_eq!(
            place([0.0, 300.0, 20.0, 20.0], Left),
            at(28.0, 290.0, false)
        );
        assert_eq!(
            place([980.0, 300.0, 20.0, 20.0], Right),
            at(872.0, 290.0, false)
        );
        assert_eq!(
            place([400.0, 580.0, 60.0, 20.0], Below),
            at(380.0, 532.0, false)
        );
    }

    #[test]
    fn an_exact_fit_fits_and_one_pixel_less_does_not() {
        assert_eq!(
            place([400.0, 48.0, 60.0, 20.0], Above),
            at(380.0, 0.0, false)
        );
        assert_eq!(
            place([400.0, 47.0, 60.0, 20.0], Above),
            at(380.0, 75.0, false)
        );
    }

    #[test]
    fn the_fallbacks_come_in_a_fixed_order() {
        // A target as tall as the screen leaves only left and right.
        let tall = [400.0, 0.0, 60.0, 600.0];
        assert_eq!(place(tall, Above).at, [468.0, 280.0]);
        assert_eq!(place(tall, Below).at, [468.0, 280.0]);
        let right_edge = [940.0, 0.0, 60.0, 600.0];
        assert_eq!(place(right_edge, Above).at, [832.0, 280.0]);
        // A target as wide as the screen leaves only above and below.
        let wide = [0.0, 300.0, 1000.0, 20.0];
        assert_eq!(place(wide, Left).at, [450.0, 328.0]);
        assert_eq!(place(wide, Right).at, [450.0, 328.0]);
        let low = [0.0, 580.0, 1000.0, 20.0];
        assert_eq!(place(low, Left).at, [450.0, 532.0]);
    }

    #[test]
    fn with_no_side_the_box_takes_the_preferred_edge_and_leaves_the_pointer() {
        let all = [0.0, 0.0, 1000.0, 600.0];
        let with = |pointer| place_beside(all, SIZE, Above, GAP, SCREEN, pointer);
        assert_eq!(with(None), at(450.0, 0.0, true));
        assert_eq!(with(Some([500.0, 45.0])), at(450.0, 560.0, true));
        // A box so tall that the pointer is in it at either edge stays on the preferred one.
        let both = place_beside(
            all,
            [100.0, 400.0],
            Above,
            GAP,
            SCREEN,
            Some([500.0, 300.0]),
        );
        assert_eq!(both, at(450.0, 0.0, true));
        assert_eq!(
            place_beside(all, SIZE, Right, GAP, SCREEN, Some([950.0, 300.0])),
            at(0.0, 280.0, true)
        );
    }

    #[test]
    fn a_box_larger_than_the_screen_starts_at_zero() {
        let target = [400.0, 300.0, 60.0, 20.0];
        let wide = place_beside(target, [1200.0, 40.0], Above, GAP, SCREEN, None);
        assert_eq!(wide, at(0.0, 252.0, true));
        let tall = place_beside(target, [100.0, 700.0], Above, GAP, SCREEN, None);
        assert_eq!(tall, at(468.0, 0.0, true));
        let both = place_beside(target, [1200.0, 700.0], Above, GAP, SCREEN, None);
        assert_eq!(both, at(0.0, 0.0, true));
    }

    #[test]
    fn a_placed_box_stays_on_screen_and_off_its_target() {
        let mut rng = ludion_core::rng::DeterministicRng::new(7);
        let mut next = |limit: f32| (rng.next_u32() % limit as u32) as f32;
        for _ in 0..4000 {
            let target = {
                let [w, h] = [next(700.0), next(500.0)];
                [next(SCREEN[0] - w), next(SCREEN[1] - h), w, h]
            };
            let size = [1.0 + next(600.0), 1.0 + next(400.0)];
            let side = [Above, Below, Left, Right][next(4.0) as usize];
            let gap = next(20.0);
            let placed = place_beside(target, size, side, gap, SCREEN, None);
            let case = format!("{target:?} {size:?} {side:?} {gap}");
            for i in 0..2 {
                assert!(placed.at[i] >= 0.0, "{case}");
                assert!(placed.at[i] + size[i] <= SCREEN[i], "{case}");
            }
            let fits = target[0] - gap - size[0] >= 0.0
                || target[1] - gap - size[1] >= 0.0
                || target[0] + target[2] + gap + size[0] <= SCREEN[0]
                || target[1] + target[3] + gap + size[1] <= SCREEN[1];
            let apart = placed.at[0] + size[0] <= target[0]
                || placed.at[0] >= target[0] + target[2]
                || placed.at[1] + size[1] <= target[1]
                || placed.at[1] >= target[1] + target[3];
            assert!(!fits || apart, "{case}: {placed:?}");
        }
    }

    const PAGE: [f32; 2] = [800.0, 600.0];

    fn row(rect_px: [f32; 4], clips: [Option<UiClipBox>; 2], rotation: UiRotation) -> UiEntry {
        let mut row = group_box(rect_px);
        if let UiInstance::Rect {
            clip, rotation: r, ..
        } = &mut row
        {
            *clip = UiClip { boxes: clips };
            *r = rotation;
        }
        (0, EntityId::new(0, 1), row)
    }

    fn clip(rect_px: [f32; 4], radians: f32) -> Option<UiClipBox> {
        Some(UiClipBox {
            rect_px,
            radius_px: 4.0,
            radians,
        })
    }

    fn near(found: Option<([f32; 4], bool)>, wanted: [f32; 4], off: bool) {
        let (found, by_screen) = found.expect("something shows");
        for i in 0..4 {
            assert!(
                (found[i] - wanted[i]).abs() < 1e-2,
                "{found:?} != {wanted:?}"
            );
        }
        assert_eq!(by_screen, off);
    }

    #[test]
    fn the_visible_box_is_cut_by_clips_and_the_screen() {
        let plain = row([10.0, 20.0, 30.0, 40.0], [None, None], UiRotation::NONE);
        near(
            visible_box(std::slice::from_ref(&plain), PAGE),
            [10.0, 20.0, 30.0, 40.0],
            false,
        );
        let one = |r: UiEntry| visible_box(&[r], PAGE);
        let cut = row(
            [10.0, 20.0, 30.0, 40.0],
            [clip([0.0, 0.0, 25.0, 100.0], 0.0), None],
            UiRotation::NONE,
        );
        near(one(cut), [10.0, 20.0, 15.0, 40.0], false);
        let away = row(
            [10.0, 20.0, 30.0, 40.0],
            [clip([100.0, 100.0, 25.0, 25.0], 0.0), None],
            UiRotation::NONE,
        );
        assert_eq!(one(away), None);
        let touching = row(
            [10.0, 20.0, 30.0, 40.0],
            [clip([40.0, 0.0, 25.0, 100.0], 0.0), None],
            UiRotation::NONE,
        );
        assert_eq!(one(touching), None);
        let twice = row(
            [10.0, 20.0, 30.0, 40.0],
            [
                clip([15.0, 0.0, 100.0, 100.0], 0.0),
                clip([0.0, 0.0, 100.0, 50.0], 0.0),
            ],
            UiRotation::NONE,
        );
        near(one(twice), [15.0, 20.0, 25.0, 30.0], false);
        let off = row([-10.0, 590.0, 30.0, 40.0], [None, None], UiRotation::NONE);
        near(one(off), [0.0, 590.0, 20.0, 10.0], true);
        let gone = row([900.0, 0.0, 30.0, 40.0], [None, None], UiRotation::NONE);
        assert_eq!(one(gone), None);
        let point = row([10.0, 20.0, 0.0, 0.0], [None, None], UiRotation::NONE);
        near(one(point), [10.0, 20.0, 0.0, 0.0], false);
    }

    #[test]
    fn the_visible_box_follows_a_rotation() {
        let quarter = UiRotation {
            radians: std::f32::consts::FRAC_PI_2,
            pivot_px: [200.0, 100.0],
        };
        let turned = row([150.0, 90.0, 100.0, 20.0], [None, None], quarter);
        near(
            visible_box(&[turned], PAGE),
            [190.0, 50.0, 20.0, 100.0],
            false,
        );
        // The clip turns with the row about the same centre, so it cuts the row's own long axis.
        let clipped = row(
            [150.0, 90.0, 100.0, 20.0],
            [
                clip([160.0, 90.0, 80.0, 20.0], std::f32::consts::FRAC_PI_2),
                None,
            ],
            quarter,
        );
        near(
            visible_box(&[clipped], PAGE),
            [190.0, 60.0, 20.0, 80.0],
            false,
        );
    }
}
