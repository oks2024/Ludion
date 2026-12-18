//! [`ui_hit`]: whether a pixel is over a screen-space UI element as `extract` draws it
//! (`Plan/ui-hud.md` decision 30), and [`ui_pick`]: the topmost one (`Plan/ui-panels.md` P1).
//!
//! It runs the same per-element path as `extract` — `pre_*`, the emitted rows, [`hud::post`] — on a
//! one-element list, then tests the cursor against the bounding box of what `post` left and the
//! clip it stamped, so tweens, world anchors, group affines, visibility and clips cannot diverge
//! from what is drawn.

use std::borrow::Cow;
use std::collections::BTreeMap;

use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::math::glam::{Mat4, Vec3};
use ludion_core::time::{GameClock, GameTime, SimTime, TickRate};
use ludion_ecs::World;
use ludion_renderer::{SpriteInstance, UiClip, UiInstance, UiRotation};

use super::group::{GroupXf, UiGroups, clip_contains, cos_sin};
use super::hud::{self, Grouping, HudElement, HudFrame, UiEntry};
use super::layout::ScrollRange;
use super::pointer::element_group;
use super::scroll_bar::{BarBoxes, BarPart, DrawKey, bar_rows, canvas_point, draw_key, keys_of};
use super::shape::path_contains;
use super::shape::{shape_contains, shape_instances};
use super::slider::{SliderRun, drawn_slider, slider_hit_row};
use super::{pixel_scale, radial_hit, radial_layout, ui_list_draw, ui_text_draw};
use crate::components::{
    Anchor, UiList, UiRadial, UiRect, UiScrollBar, UiShape, UiSliderDirection, UiText,
    UiWorldAnchor,
};
use crate::entity_list::EntityList;
use crate::fonts::FontLibrary;
use crate::hierarchy::WorldAffines;
use crate::tween::TweenClocks;
use ludion_font::FontFace;

/// Whether `cursor` (render-target pixels, top-left origin, `+Y` down) is over the UI element on
/// `entity` as [`extract`](crate::extract) draws it at `now`: the group delta, tweens, world anchor,
/// group affine, visibility and clip all applied.
///
/// A `UiRect` is its one resolved rect, a `UiText` the bounding box of its glyph quads, a `UiList`
/// its background panel (use [`list_hit`](crate::ui::list_hit) for the item index of an ungrouped
/// list), a `UiRadial` its sectors and annulus ([`radial_hit`]; the group-placed box when grouped).
/// A `UiSlider` beside a `UiGroup` and a `UiValue` is the group's whole box, through the group's
/// scale, rotation, clip and visibility, whatever the drawn parts cover.
/// An entity holding several UI components is hit when any of them is. The box is half-open
/// and the clip test is `d < 0`, so a cursor exactly on a clip edge is outside.
///
/// A scroller's drawn `UiScrollBar` track and thumb count as the scroller entity: the same rows
/// extract draws.
///
/// `false` for an invisible element or group, a world anchor that hides the element, a dead
/// entity, a non-finite cursor or a world whose camera does not resolve. The camera is the
/// scene's, without `pixel_snap`; fonts come from the world's [`FontLibrary`] resource, else the
/// embedded face.
///
/// # Example
///
/// ```
/// use ludion_core::time::{SimTime, TickRate};
/// use ludion_ecs::World;
/// use ludion_engine::components::{UiRect, UiGroup, UiClipShape};
/// use ludion_engine::ui::ui_hit;
///
/// let mut world = World::new();
/// let group = world.spawn();
/// world.insert(group, UiGroup { clip: UiClipShape::Circle, ..UiGroup::default() }).unwrap();
/// let rect = world.spawn();
/// world.insert(rect, UiRect { group: Some(group), ..UiRect::default() }).unwrap();
///
/// let now = SimTime::from_ticks(0, TickRate::DEFAULT);
/// let viewport = (1920, 1080);
/// assert!(ui_hit(&world, rect, viewport, [50.0, 50.0], now)); // the centre
/// assert!(!ui_hit(&world, rect, viewport, [2.0, 2.0], now)); // the box corner, outside the circle
/// ```
pub fn ui_hit(
    world: &World,
    entity: EntityId,
    viewport: (u32, u32),
    cursor: [f32; 2],
    now: SimTime,
) -> bool {
    if !world.is_alive(entity) || !cursor.iter().all(|c| c.is_finite()) {
        return false;
    }
    HitScene::new(world, viewport, now, None)
        .is_some_and(|mut scene| scene.hit(entity, cursor).is_some())
}

/// The topmost screen-space UI element under `cursor` (render-target pixels) as
/// [`extract`](crate::extract) draws it at `now`: among the entities [`ui_hit`] is true for, the one
/// drawn last — the greatest `(order, EntityId)`, where an entity's `order` is the greatest `order`
/// of its UI components under the cursor. Every visible element counts, sim and presentation alike
/// (only sim elements are visible from a sim system);
/// an overlay that must not block the pointer is hidden with `visible: false`.
///
/// A drawn `UiScrollBar` (track or thumb) is a hit on its scroller entity, and a `UiSlider` is
/// picked anywhere in its group's box, with its own `order`. `None` over empty screen,
/// for a non-finite cursor or when the camera does not resolve. One call
/// resolves the camera, fonts and group layouts once, so it costs one pass over the entities.
///
/// # Example
///
/// ```
/// use ludion_core::time::{SimTime, TickRate};
/// use ludion_ecs::World;
/// use ludion_engine::components::UiRect;
/// use ludion_engine::ui::ui_pick;
///
/// let mut world = World::new();
/// let below = world.spawn();
/// world.insert(below, UiRect::default()).unwrap();
/// let above = world.spawn();
/// world.insert(above, UiRect { order: 1, ..UiRect::default() }).unwrap();
///
/// let now = SimTime::from_ticks(0, TickRate::DEFAULT);
/// assert_eq!(ui_pick(&world, (1920, 1080), [50.0, 50.0], now), Some(above));
/// assert_eq!(ui_pick(&world, (1920, 1080), [900.0, 900.0], now), None);
/// ```
pub fn ui_pick(
    world: &World,
    viewport: (u32, u32),
    cursor: [f32; 2],
    now: SimTime,
) -> Option<EntityId> {
    HitScene::new(world, viewport, now, None)?.pick(None, cursor)
}

/// `pivot + R(−radians)(p − pivot)`; `p` itself for an unrotated instance.
fn unrotate(p: [f32; 2], rotation: &UiRotation) -> [f32; 2] {
    if rotation.radians == 0.0 {
        return p;
    }
    let (c, s) = cos_sin(rotation.radians);
    let [px, py] = rotation.pivot_px;
    let (dx, dy) = (p[0] - px, p[1] - py);
    [px + c * dx + s * dy, py - s * dx + c * dy]
}

/// The topmost drawn thing a hit test found on one entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Hit {
    pub key: DrawKey,
    /// Whether it is the entity's scroll bar rather than one of its elements.
    pub bar: bool,
}

/// The topmost drawn thing under a cursor: the greatest [`DrawKey`], on the entity `id`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Top {
    pub key: DrawKey,
    pub bar: bool,
    pub id: EntityId,
}

/// A scroll bar as drawn: its group's resolved transform, its boxes in canvas units and the scroll
/// range they stand for.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BarGeometry {
    pub xf: GroupXf,
    pub boxes: BarBoxes,
    pub range: ScrollRange,
}

/// What every hit test in one query shares: the camera, fonts and locale, the resolved group
/// transforms with their layout memo, and the world poses, world tweens applied as extract draws
/// them. Built once per query and never kept across a world write.
pub(crate) struct HitScene<'w> {
    base: FrameBase<'w>,
    poses: WorldAffines,
    groups: UiGroups,
    // Extract reports every degraded warning; a hit test only needs the geometry.
    degraded: Vec<(String, Diagnostic)>,
    /// A sim cursor without a sim camera: world-anchored elements are never hit.
    skip_anchored: bool,
    /// The cursor kind this scene picks for, which decides whose elements key a bar.
    kind: Option<bool>,
    /// Each scroll bar's `(order, id)` of the element it draws after, built on first use.
    bar_keys: Option<BTreeMap<EntityId, (i32, EntityId)>>,
}

/// The owned inputs of the [`HudFrame`] every test runs under; the locale is owned, so the frame is
/// lent out per test.
struct FrameBase<'w> {
    world: &'w World,
    view: Mat4,
    projection: Mat4,
    viewport: (u32, u32),
    real_frame: u64,
    game_frame: u64,
    rate: TickRate,
    fonts: Option<&'w FontLibrary>,
    locale: Option<String>,
}

impl FrameBase<'_> {
    fn frame(&self) -> HudFrame<'_> {
        HudFrame {
            world: self.world,
            view: self.view,
            projection: self.projection,
            viewport: self.viewport,
            real_frame: self.real_frame,
            game_frame: self.game_frame,
            rate: self.rate,
            anchor_views: Default::default(),
            anchor_record: None,
            fonts: self.fonts,
            locale: self.locale.as_deref(),
        }
    }

    fn face(&self, name: Option<&str>) -> &FontFace {
        hud::face_of(self.fonts, name, self.locale.as_deref())
    }
}

impl<'w> HitScene<'w> {
    /// `None` when the world's camera does not resolve. `kind` is [`pick`](Self::pick)'s: a sim
    /// cursor (`Some(false)`) resolves only sim cameras, so hashed state never reads a presentation
    /// row, and without one it skips world-anchored elements.
    pub(crate) fn new(
        world: &'w World,
        viewport: (u32, u32),
        now: SimTime,
        kind: Option<bool>,
    ) -> Option<Self> {
        let ids = match kind {
            Some(false) => EntityList::sim(world),
            None | Some(true) => EntityList::of(world),
        };
        let camera =
            crate::extract::resolve_camera(world, &ids, viewport, None, Vec3::ZERO).ok()?;
        let skip_anchored = kind == Some(false)
            && crate::extract::single_camera(world, &ids)
                .ok()
                .flatten()
                .is_none();
        let game_now = world
            .resource::<GameClock>()
            .map_or_else(|| GameTime::from(now), |clock| clock.game_instant(now));
        let fonts = world.resource::<FontLibrary>();
        let locale = fonts
            .filter(|library| library.has_locale_overrides())
            .map(|_| crate::localization::active_locale(world));
        let clocks = TweenClocks {
            real: now.ticks() as f64,
            game: game_now.as_q16() as f64 / 65536.0,
            rate: now.rate(),
        };
        let mut poses = WorldAffines::new();
        crate::tween::pose(world, &ids, clocks, kind == Some(false), &mut poses);
        Some(HitScene {
            base: FrameBase {
                world,
                view: camera.view,
                projection: camera.projection,
                viewport,
                real_frame: now.ticks(),
                game_frame: game_now.ticks_floor(),
                rate: now.rate(),
                fonts,
                locale,
            },
            poses,
            groups: UiGroups::default(),
            degraded: Vec::new(),
            skip_anchored,
            kind,
            bar_keys: None,
        })
    }

    /// World-anchored elements are skipped: a sim cursor with no sim `Camera`.
    pub(crate) fn skips_anchored(&self) -> bool {
        self.skip_anchored
    }

    /// The entity carries a `UiWorldAnchor`, or its group chain is placed by one.
    fn world_anchored(&mut self, entity: EntityId) -> bool {
        let world = self.base.world;
        if world.has::<UiWorldAnchor>(entity) {
            return true;
        }
        let Some(group) = element_group(world, entity) else {
            return false;
        };
        let frame = self.base.frame();
        self.groups
            .resolve(&frame, &mut self.poses, group, &mut self.degraded)
            .is_some_and(|xf| xf.anchor.is_some())
    }

    /// The topmost of `entity`'s UI components and scroll bar under `cursor`, or `None` when none is.
    /// The caller has checked that `entity` is alive and `cursor` finite.
    pub(crate) fn hit(&mut self, entity: EntityId, cursor: [f32; 2]) -> Option<Hit> {
        let element = self.element_hit(entity, cursor).map(|order| Hit {
            key: (order, entity, 0),
            bar: false,
        });
        let bar = self
            .bar_hit(entity, cursor)
            .map(|key| Hit { key, bar: true });
        element.into_iter().chain(bar).max_by_key(|hit| hit.key)
    }

    /// The greatest `order` among `entity`'s UI components under `cursor`.
    fn element_hit(&mut self, entity: EntityId, cursor: [f32; 2]) -> Option<i32> {
        if self.skip_anchored && self.world_anchored(entity) {
            return None;
        }
        let world = self.base.world;
        let viewport = self.base.viewport;
        let mut best: Option<i32> = None;
        let mut take = |order: i32| best = Some(best.map_or(order, |b| b.max(order)));

        if let Some(rect) = world.get::<UiRect>(entity).ok().flatten()
            && rect.visible
        {
            let frame = self.base.frame();
            let rect = hud::pre_rect(&frame, entity, rect, &mut self.degraded);
            let rect_px = hud::rect_box(
                &frame,
                &mut self.poses,
                &mut self.groups,
                entity,
                &rect,
                &mut self.degraded,
            );
            let row = UiInstance::Rect {
                rect_px,
                texture: None,
                color: rect.color,
                uv: SpriteInstance::FULL_UV,
                clip: UiClip::NONE,
                view: None,
                rotation: UiRotation::NONE,
            };
            let element = HudElement::Rect { fill: rect.fill };
            let entries = self.place(
                entity,
                element,
                (rect.anchor, rect.group, rect.fill_group, rect.rotation),
                row,
            );
            if contains(&entries, cursor) {
                take(rect.order);
            }
        }
        if let Some(text) = world.get::<UiText>(entity).ok().flatten()
            && text.visible
        {
            let text = hud::pre_text(&self.base.frame(), entity, text, &mut self.degraded);
            let row = UiInstance::Text {
                color: text.color,
                text: String::new(),
                quads: ui_text_draw(self.base.face(text.font.as_deref()), &text, viewport),
                font: None,
                clip: UiClip::NONE,
                outline: None,
                shadow: None,
                rotation: UiRotation::NONE,
            };
            let entries = self.place(
                entity,
                HudElement::Text,
                (text.anchor, text.group, false, text.rotation),
                row,
            );
            if contains(&entries, cursor) {
                take(text.order);
            }
        }
        if let Some(list) = world.get::<UiList>(entity).ok().flatten()
            && list.visible
            && !list.items.is_empty()
        {
            let (list, entries, _) = self.place_list(entity, list);
            if contains(&entries, cursor) {
                take(list.order);
            }
        }
        if let Some(shape) = world.get::<UiShape>(entity).ok().flatten()
            && shape.visible
        {
            let shape = hud::pre_shape(&self.base.frame(), entity, shape, &mut self.degraded);
            if let Ok(rows) = shape_instances(&shape, viewport) {
                for row in rows.rows {
                    let entries = self.place(
                        entity,
                        HudElement::Shape {
                            gradient: shape.gradient.is_some(),
                            glow: shape.glow.is_some(),
                        },
                        (shape.anchor, shape.group, false, shape.rotation),
                        row,
                    );
                    if contains(&entries, cursor) {
                        take(shape.order);
                        break;
                    }
                }
            }
        }
        if let Some(radial) = world.get::<UiRadial>(entity).ok().flatten()
            && radial.visible
            && !radial.items.is_empty()
        {
            hud::pre_radial(&self.base.frame(), entity, &mut self.degraded);
            // Ungrouped, the wheel is its sectors; grouped, the box the group places and clips.
            if radial.group.is_none() {
                if radial_hit(radial, viewport, cursor).is_some() {
                    take(radial.order);
                }
            } else {
                let layout = radial_layout(radial, viewport);
                let [cx, cy] = layout.center_px;
                let r = layout.radius_outer_px;
                let row = UiInstance::Rect {
                    rect_px: [cx - r, cy - r, 2.0 * r, 2.0 * r],
                    texture: None,
                    color: radial.color,
                    uv: SpriteInstance::FULL_UV,
                    clip: UiClip::NONE,
                    view: None,
                    rotation: UiRotation::NONE,
                };
                let entries = self.place(
                    entity,
                    HudElement::Radial,
                    (radial.anchor, radial.group, false, 0.0),
                    row,
                );
                if contains(&entries, cursor) {
                    take(radial.order);
                }
            }
        }
        if let Some((slider, _)) = drawn_slider(world, entity) {
            let frame = self.base.frame();
            let rows = slider_hit_row(
                &frame,
                &mut self.poses,
                &mut self.groups,
                entity,
                slider,
                &mut self.degraded,
            );
            if contains(&rows, cursor) {
                take(slider.order);
            }
        }
        best
    }

    /// The bar keys of this scene's elements, built once: a sim cursor counts sim entities only, so
    /// hashed state never depends on a presentation row.
    fn bar_key_map(&mut self) -> &BTreeMap<EntityId, (i32, EntityId)> {
        let world = self.base.world;
        let kind = self.kind;
        self.bar_keys.get_or_insert_with(|| {
            let ids = match kind {
                Some(false) => EntityList::sim(world),
                None | Some(true) => EntityList::of(world),
            };
            keys_of(world, &ids)
        })
    }

    /// The draw key and rows of scroller `entity`'s bar, empty without one to draw.
    fn bar_draw(&mut self, entity: EntityId) -> Option<(DrawKey, Vec<UiEntry>)> {
        let world = self.base.world;
        let bar: &UiScrollBar = world.get::<UiScrollBar>(entity).ok().flatten()?;
        let xf = self.group(entity)?;
        if self.skip_anchored && xf.anchor.is_some() {
            return None;
        }
        let key = draw_key(self.bar_key_map(), entity, &xf);
        let frame = self.base.frame();
        let rows = bar_rows(
            &frame,
            &mut self.poses,
            &mut self.groups,
            entity,
            bar,
            (key.0, key.1),
            &mut self.degraded,
        );
        Some((key, rows))
    }

    /// The key of `entity`'s scroll bar when `cursor` is over its track or thumb.
    fn bar_hit(&mut self, entity: EntityId, cursor: [f32; 2]) -> Option<DrawKey> {
        let (key, rows) = self.bar_draw(entity)?;
        (0..rows.len())
            .any(|i| contains(&rows[i..=i], cursor))
            .then_some(key)
    }

    /// Which part of `entity`'s scroll bar `cursor` is over, the thumb first.
    pub(crate) fn bar_part(&mut self, entity: EntityId, cursor: [f32; 2]) -> Option<BarPart> {
        let (_, rows) = self.bar_draw(entity)?;
        [(1, BarPart::Thumb), (0, BarPart::Track)]
            .into_iter()
            .find(|&(i, _)| rows.get(i..=i).is_some_and(|row| contains(row, cursor)))
            .map(|(_, part)| part)
    }

    /// The line of `entity`'s `UiList` under `cursor`, grouped or not, as [`list_hit`](super::list_hit)
    /// answers it for the list as drawn: the cursor maps from the placed panel back onto the
    /// unplaced one. `None` off the list, outside its clip, or over the title or a gap.
    pub(crate) fn list_line(&mut self, entity: EntityId, cursor: [f32; 2]) -> Option<u32> {
        if !cursor.iter().all(|c| c.is_finite()) {
            return None;
        }
        let list = self.base.world.get::<UiList>(entity).ok().flatten()?;
        if !list.visible || list.items.is_empty() {
            return None;
        }
        let (list, entries, bg) = self.place_list(entity, list);
        if !contains(&entries, cursor) {
            return None;
        }
        let b = hud::bounds(&entries)?;
        let width = b[2] - b[0];
        if width <= 0.0 {
            return None;
        }
        let rotation = match &entries[0].2 {
            UiInstance::Rect { rotation, .. }
            | UiInstance::Text { rotation, .. }
            | UiInstance::Shape { rotation, .. }
            | UiInstance::Polygon { rotation, .. } => *rotation,
        };
        let [x, y] = unrotate(cursor, &rotation);
        let s = bg[2] / width;
        let p = [bg[0] + (x - b[0]) * s, bg[1] + (y - b[1]) * s];
        super::list_hit(
            self.base.face(list.font.as_deref()),
            &list,
            self.base.viewport,
            p,
        )
    }

    /// The topmost element under `cursor`, as [`ui_pick`]: over both kinds for `None`, over the
    /// presentation entities for `Some(true)`, over the sim entities for `Some(false)`.
    pub(crate) fn pick(&mut self, kind: Option<bool>, cursor: [f32; 2]) -> Option<EntityId> {
        self.pick_where(kind, cursor, |_| true)
    }

    /// [`Self::pick`] over the elements `keep` accepts.
    pub(crate) fn pick_where(
        &mut self,
        kind: Option<bool>,
        cursor: [f32; 2],
        keep: impl Fn(EntityId) -> bool,
    ) -> Option<EntityId> {
        self.top_where(kind, cursor, keep).map(|top| top.id)
    }

    /// The topmost element or scroll bar [`Self::pick_where`] returns.
    pub(crate) fn top_where(
        &mut self,
        kind: Option<bool>,
        cursor: [f32; 2],
        keep: impl Fn(EntityId) -> bool,
    ) -> Option<Top> {
        if !cursor.iter().all(|c| c.is_finite()) {
            return None;
        }
        let world = self.base.world;
        let ids: Vec<EntityId> = match kind {
            None => world
                .entities()
                .chain(world.presentation_entities())
                .collect(),
            Some(true) => world.presentation_entities().collect(),
            Some(false) => world.entities().collect(),
        };
        let mut best: Option<Top> = None;
        for id in ids {
            if !has_ui(world, id) || !keep(id) {
                continue;
            }
            if let Some(hit) = self.hit(id, cursor)
                && best.is_none_or(|b| hit.key > b.key)
            {
                best = Some(Top {
                    key: hit.key,
                    bar: hit.bar,
                    id,
                });
            }
        }
        best
    }

    /// Group `id` as resolved for this query.
    pub(crate) fn group(&mut self, id: EntityId) -> Option<GroupXf> {
        let frame = self.base.frame();
        self.groups
            .resolve(&frame, &mut self.poses, id, &mut self.degraded)
    }

    /// The placement, boxes and range of scroller `id`'s bar as drawn this query, `None` while it
    /// draws nothing: hidden, no overflow, no bar, or skipped for want of an anchor camera.
    pub(crate) fn bar_geometry(&mut self, id: EntityId) -> Option<BarGeometry> {
        self.base.world.get::<UiScrollBar>(id).ok().flatten()?;
        let xf = self.group(id).filter(|xf| xf.visible)?;
        if self.skip_anchored && xf.anchor.is_some() {
            return None;
        }
        Some(BarGeometry {
            xf,
            boxes: self.groups.bar(id)?,
            range: self.groups.scroll_range(id)?,
        })
    }

    /// The thumb run of the slider on `id` as drawn this query, how far along it `position` is from
    /// the minimum end, canvas units, and whether `position` is inside the slider's box. `None`
    /// where [`Self::bar_geometry`] is, and for a non-finite `position`.
    pub(crate) fn slider_at(
        &mut self,
        id: EntityId,
        position: [f32; 2],
    ) -> Option<(SliderRun, f32, bool)> {
        let (slider, value) = drawn_slider(self.base.world, id)?;
        let xf = self.group(id).filter(|xf| xf.visible)?;
        if self.skip_anchored && xf.anchor.is_some() {
            return None;
        }
        let ps = pixel_scale(self.base.viewport);
        let size = [xf.box_px[2] / ps, xf.box_px[3] / ps];
        let canvas = canvas_point(position, &xf, ps);
        let along = match slider.direction {
            UiSliderDirection::Horizontal => canvas[0],
            UiSliderDirection::Vertical => size[1] - canvas[1],
        };
        if !along.is_finite() {
            return None;
        }
        let run = SliderRun::of(slider, size, value.fraction() as f32);
        let frame = self.base.frame();
        let rows = slider_hit_row(
            &frame,
            &mut self.poses,
            &mut self.groups,
            id,
            slider,
            &mut self.degraded,
        );
        Some((run, along, contains(&rows, position)))
    }

    /// The scroll range of laid-out group `id`, from the layout this query's hit tests used.
    pub(crate) fn scroll_range(&mut self, id: EntityId) -> Option<ScrollRange> {
        self.group(id)?;
        self.groups.scroll_range(id)
    }

    /// The tweened list, its background row after [`hud::post`], and the unplaced background box.
    fn place_list<'l>(
        &mut self,
        entity: EntityId,
        list: &'l UiList,
    ) -> (Cow<'l, UiList>, Vec<UiEntry>, [f32; 4]) {
        let list = hud::pre_list(&self.base.frame(), entity, list, &mut self.degraded);
        let (layout, _) = ui_list_draw(
            self.base.face(list.font.as_deref()),
            &list,
            self.base.viewport,
        );
        let row = UiInstance::Rect {
            rect_px: layout.background_px,
            texture: None,
            color: list.background,
            uv: SpriteInstance::FULL_UV,
            clip: UiClip::NONE,
            view: None,
            rotation: UiRotation::NONE,
        };
        let entries = self.place(
            entity,
            HudElement::List,
            (list.anchor, list.group, false, 0.0),
            row,
        );
        (list, entries, layout.background_px)
    }

    /// Runs `row` through [`hud::post`] as the entity's only emitted instance; `placing` is the
    /// element's `(anchor, group, fill_group, rotation_deg)`.
    fn place(
        &mut self,
        entity: EntityId,
        element: HudElement,
        placing: (Anchor, Option<EntityId>, bool, f32),
        row: UiInstance,
    ) -> Vec<UiEntry> {
        let (anchor, group, fill_group, rotation_deg) = placing;
        let mut entries: Vec<UiEntry> = vec![(0, entity, row)];
        hud::post(
            &self.base.frame(),
            &mut self.poses,
            entity,
            element,
            anchor,
            &mut entries,
            0,
            Grouping {
                group,
                fill_group,
                rotation_deg,
                groups: &mut self.groups,
                degraded: &mut self.degraded,
            },
        );
        entries
    }
}

/// Whether `id` holds a UI component a hit test reads.
fn has_ui(world: &World, id: EntityId) -> bool {
    world.get::<UiRect>(id).ok().flatten().is_some()
        || world.get::<UiText>(id).ok().flatten().is_some()
        || world.get::<UiList>(id).ok().flatten().is_some()
        || world.get::<UiShape>(id).ok().flatten().is_some()
        || world.get::<UiRadial>(id).ok().flatten().is_some()
        || world.get::<UiScrollBar>(id).ok().flatten().is_some()
        || drawn_slider(world, id).is_some()
}

/// Tests the cursor against what [`hud::post`] left of one row: its bounding box (half-open) and its
/// clip.
fn contains(entries: &[UiEntry], cursor: [f32; 2]) -> bool {
    let Some(b) = hud::bounds(entries) else {
        return false;
    };
    if let UiInstance::Shape {
        origin_px,
        geometry,
        fill,
        stroke,
        soft,
        clip,
        rotation,
        ..
    } = &entries[0].2
    {
        // The origin is the pivot, so the cursor turns back about it and the SDF takes it relative.
        let [x, y] = unrotate(cursor, rotation);
        return shape_contains(
            geometry,
            fill.is_some() || soft.gradient.is_some(),
            stroke.map(|s| s.width_px),
            [x - origin_px[0], y - origin_px[1]],
        ) && clip_contains(clip, cursor);
    }
    if let UiInstance::Polygon {
        origin_px,
        points,
        closed,
        fill,
        stroke,
        soft,
        clip,
        rotation,
        ..
    } = &entries[0].2
    {
        let [x, y] = unrotate(cursor, rotation);
        return path_contains(
            points,
            *closed,
            fill.is_some() || soft.gradient.is_some(),
            stroke.as_ref(),
            [x - origin_px[0], y - origin_px[1]],
        ) && clip_contains(clip, cursor);
    }
    let (UiInstance::Rect { clip, rotation, .. }
    | UiInstance::Text { clip, rotation, .. }
    | UiInstance::Shape { clip, rotation, .. }
    | UiInstance::Polygon { clip, rotation, .. }) = &entries[0].2;
    // The geometry is axis-aligned and the draw turns it about the pivot, so the cursor turns
    // back the other way before the bounds test (decision 52).
    let [x, y] = unrotate(cursor, rotation);
    x >= b[0] && x < b[2] && y >= b[1] && y < b[3] && clip_contains(clip, cursor)
}
