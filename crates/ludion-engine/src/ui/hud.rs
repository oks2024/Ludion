//! The HUD motion pass: [`UiTween`] and [`UiWorldAnchor`] resolved onto the screen-space elements
//! `extract` emits (`Plan/ui-hud.md`).
//!
//! Two entry points bracket an element's resolve. The `pre_*` functions return the element as it
//! should be resolved — a [`Cow`], borrowed when nothing animates it — with the tween's offset, size,
//! colour and opacity applied. `post` then edits the instances the element just emitted: scale
//! about the centre of their box, the world anchor's translation, `show`, `behind`, `fade`. Neither
//! writes the world, and an element with neither component is returned and left untouched.

use std::borrow::Cow;
use std::collections::BTreeMap;

use ludion_components::ui::{
    UiAnchorBehind, UiAnchorShow, UiGroup, UiTween, UiTweenField, UiWorldAnchor,
};
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::math::glam::{Mat4, Vec3};
use ludion_core::time::TickRate;
use ludion_ecs::World;
use ludion_renderer::{UiAnchorBlend, UiClip, UiInstance, UiRotation};

use super::shape::scale_geometry;

use super::group::{GroupXf, UiGroups, cos_sin};
use super::{
    anchor_distance_scale, canvas_anchor_px, group_delta, nine_slice, pixel_scale,
    place_world_anchor, place_world_anchor_in, sub_uv, ui_tween_sample,
};
use crate::components::{Anchor, UiList, UiRect, UiShape, UiShapeType, UiText};
use crate::entity_list::EntityList;
use crate::fonts::FontLibrary;
use crate::hierarchy::WorldAffines;
use ludion_font::FontFace;

/// One `(order, entity, instance)` row of `extract`'s UI list, before the final sort.
pub(crate) type UiEntry = (i32, EntityId, UiInstance);

/// What the pass reads about the frame being extracted.
pub(crate) struct HudFrame<'w> {
    pub world: &'w World,
    /// The world→view matrix of the camera as drawn.
    pub view: Mat4,
    /// The view→clip matrix of the camera as drawn.
    pub projection: Mat4,
    pub viewport: (u32, u32),
    /// The sim frame, for `clock: real` tracks.
    pub real_frame: u64,
    /// The gameplay frame, for `clock: game` tracks.
    pub game_frame: u64,
    pub rate: TickRate,
    /// The views a `UiWorldAnchor.camera` can name, empty unless some anchor names one.
    pub anchor_views: BTreeMap<EntityId, AnchorView>,
    /// Filled while resolving anchors when the extract collects blend data; `None` otherwise.
    pub anchor_record: Option<std::cell::RefCell<AnchorRecord>>,
    /// The library text draws with (`None`: the embedded face), so a layout measures text with the
    /// face it is drawn in.
    pub fonts: Option<&'w FontLibrary>,
    /// The locale `fonts` resolves faces under.
    pub locale: Option<&'w str>,
}

/// The side table [`BlendData::ui`](ludion_renderer::BlendData::ui) and `ui_anchors` come from: which
/// anchor moved each element's rows, and where each placed anchor drew.
#[derive(Default)]
pub(crate) struct AnchorRecord {
    pub by_element: BTreeMap<EntityId, EntityId>,
    pub anchors: BTreeMap<EntityId, UiAnchorBlend>,
}

impl HudFrame<'_> {
    pub(crate) fn record_element(&self, element: EntityId, anchor: EntityId) {
        if let Some(record) = &self.anchor_record {
            record.borrow_mut().by_element.insert(element, anchor);
        }
    }
}

/// A `RenderView` camera as an anchor sees it: its matrices and the pixel box of the rect that shows it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AnchorView {
    pub view: Mat4,
    pub projection: Mat4,
    /// `[x, y, w, h]` in render-target pixels.
    pub box_px: [f32; 4],
    /// The view's index in `RenderScene::views`.
    pub slot: u32,
}

/// The views the frame's `UiWorldAnchor.camera` fields can name: each rendered view's camera and the box
/// of the first visible `UiRect` (entity order) that shows it. Empty, and free, when no anchor names a
/// camera. The box follows the rect's position and size, not its tween, rotation or a group's scale.
pub(crate) fn anchor_views(
    frame: &HudFrame<'_>,
    views: &crate::secondary_view::ViewTable,
    ids: &EntityList,
    poses: &mut WorldAffines,
) -> BTreeMap<EntityId, AnchorView> {
    let world = frame.world;
    let mut out = BTreeMap::new();
    let wanted = world.component_count::<UiWorldAnchor>() > 0
        && ids.with::<UiWorldAnchor>(world).any(|(_, id)| {
            world
                .get::<UiWorldAnchor>(id)
                .ok()
                .flatten()
                .is_some_and(|a| a.camera.is_some())
        });
    if !wanted || views.views.is_empty() {
        return out;
    }
    let mut groups = UiGroups::default();
    let mut scratch = Vec::new();
    for (_, id) in ids.with::<UiRect>(world) {
        let Some(rect) = world.get::<UiRect>(id).ok().flatten() else {
            continue;
        };
        let Some(Some(slot)) = rect
            .view
            .as_deref()
            .and_then(|name| views.by_name.get(name))
        else {
            continue;
        };
        let slot = *slot as usize;
        if !rect.visible || out.contains_key(&views.entities[slot]) {
            continue;
        }
        let mut box_px = rect_box(frame, poses, &mut groups, id, rect, &mut scratch);
        if let Some(group) = rect.group
            && !rect.fill
            && !rect.fill_group
            && let Some(xf) = groups.resolve(frame, poses, group, &mut scratch)
        {
            let delta = group_delta(
                rect.anchor,
                groups.child_box(group, id, &xf),
                frame.viewport,
            );
            box_px[0] += delta[0];
            box_px[1] += delta[1];
        }
        let camera = &views.views[slot].camera;
        out.insert(
            views.entities[slot],
            AnchorView {
                view: camera.view,
                projection: camera.projection,
                box_px,
                slot: slot as u32,
            },
        );
    }
    out
}

/// Which element a tween or anchor sits on, which decides the fields it can take.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum HudElement {
    Rect {
        fill: bool,
    },
    Text,
    List,
    Radial,
    Group,
    /// `gradient`: the shape's colour is its gradient, which a `color` track cannot replace. `glow`: the
    /// shape has a glow, which the glow tracks animate.
    Shape {
        gradient: bool,
        glow: bool,
    },
}

impl HudElement {
    fn supports(self, field: UiTweenField) -> bool {
        if self == HudElement::Radial {
            return false;
        }
        match field {
            UiTweenField::Opacity | UiTweenField::Offset => true,
            UiTweenField::Scale => !matches!(self, HudElement::List),
            UiTweenField::Rotation => matches!(
                self,
                HudElement::Rect { .. }
                    | HudElement::Text
                    | HudElement::Group
                    | HudElement::Shape { .. }
            ),
            UiTweenField::Color => match self {
                HudElement::Rect { .. } | HudElement::Text => true,
                HudElement::Shape { gradient, .. } => !gradient,
                _ => false,
            },
            UiTweenField::Size => matches!(self, HudElement::Rect { .. } | HudElement::Group),
            UiTweenField::GlowColor | UiTweenField::GlowWidth => {
                matches!(self, HudElement::Shape { glow: true, .. })
            }
        }
    }
}

/// The tween's samples for one element, after the unsupported fields were reported and dropped.
#[derive(Default)]
struct Samples {
    opacity: Option<f32>,
    offset: Option<[f32; 2]>,
    size: Option<[f32; 2]>,
    color: Option<[f32; 4]>,
    scale: Option<f32>,
    rotation: Option<f32>,
    glow_color: Option<[f32; 4]>,
    glow_width: Option<f32>,
}

fn field_name(field: UiTweenField) -> &'static str {
    match field {
        UiTweenField::Rotation => "rotation",
        UiTweenField::Opacity => "opacity",
        UiTweenField::Offset => "offset",
        UiTweenField::Scale => "scale",
        UiTweenField::Size => "size",
        UiTweenField::Color => "color",
        UiTweenField::GlowColor => "glow_color",
        UiTweenField::GlowWidth => "glow_width",
    }
}

fn element_name(element: HudElement) -> &'static str {
    match element {
        HudElement::Rect { .. } => "UiRect",
        HudElement::Text => "UiText",
        HudElement::List => "UiList",
        HudElement::Radial => "UiRadial",
        HudElement::Group => "UiGroup",
        HudElement::Shape { .. } => "UiShape",
    }
}

fn sample(
    frame: &HudFrame<'_>,
    id: EntityId,
    element: HudElement,
    degraded: &mut Vec<(String, Diagnostic)>,
) -> Samples {
    let mut out = Samples::default();
    if matches!(
        element,
        HudElement::Rect { fill: true } | HudElement::Radial
    ) && frame.world.has::<UiWorldAnchor>(id)
    {
        let key = crate::diagnostics::offender_key(frame.world, id);
        let (what, help) = if element == HudElement::Radial {
            (
                "a `UiRadial`",
                "put the `UiWorldAnchor` on the wheel's `UiGroup`; `ludion explain L2300`",
            )
        } else {
            (
                "a `fill: true` rect",
                "drop `fill` and size the rect, or remove the `UiWorldAnchor`; `ludion explain L2300`",
            )
        };
        degraded.push((
            format!("{key}/ui-anchor-fill"),
            Diagnostic::new(
                code::UI_MOTION_UNSUPPORTED,
                format!("{id} carries a `UiWorldAnchor` on {what}, which ignores its anchor"),
            )
            .with_help(help),
        ));
    }
    if element == HudElement::List
        && frame
            .world
            .get::<UiWorldAnchor>(id)
            .ok()
            .flatten()
            .is_some_and(|anchor| anchor.rotate_toward)
    {
        let key = crate::diagnostics::offender_key(frame.world, id);
        degraded.push((
            format!("{key}/ui-anchor-rotate"),
            Diagnostic::new(
                code::UI_MOTION_UNSUPPORTED,
                format!("{id} carries a `UiWorldAnchor` with `rotate_toward` on a `UiList`, which takes no rotation"),
            )
            .with_help("put the list in a `UiGroup` carrying the anchor, or drop `rotate_toward`; `ludion explain L2300`"),
        ));
    }
    let Some(tween) = frame.world.get::<UiTween>(id).ok().flatten() else {
        return out;
    };
    let mut unsupported: Vec<&'static str> = Vec::new();
    for track in &tween.tracks {
        if !element.supports(track.field) && !unsupported.contains(&field_name(track.field)) {
            unsupported.push(field_name(track.field));
        }
    }
    if !unsupported.is_empty() {
        let key = crate::diagnostics::offender_key(frame.world, id);
        degraded.push((
            format!("{key}/ui-tween-field"),
            Diagnostic::new(
                code::UI_MOTION_UNSUPPORTED,
                format!(
                    "{id} carries a `UiTween` track on `{}`, which a `{}` cannot take; the track is skipped",
                    unsupported.join("`, `"),
                    element_name(element),
                ),
            )
            .with_help("`color` needs a `UiRect`, `UiText` or a `UiShape` without a `gradient`, `scale` and `rotation` a `UiRect`, `UiText` or `UiGroup`, `size` a `UiRect` or `UiGroup`, `glow_color` and `glow_width` a `UiShape` with a `glow`, and a `UiRadial` takes none (tween its group); `ludion explain L2300`"),
        ));
    }
    let at = |field: UiTweenField| {
        element
            .supports(field)
            .then(|| ui_tween_sample(tween, field, frame.real_frame, frame.game_frame, frame.rate))
            .flatten()
    };
    out.opacity = at(UiTweenField::Opacity).map(|v| v[0]);
    out.offset = at(UiTweenField::Offset).map(|v| [v[0], v[1]]);
    out.size = at(UiTweenField::Size).map(|v| [v[0], v[1]]);
    out.color = at(UiTweenField::Color);
    out.scale = at(UiTweenField::Scale).map(|v| v[0]);
    out.rotation = at(UiTweenField::Rotation).map(|v| v[0]);
    out.glow_color = at(UiTweenField::GlowColor);
    out.glow_width = at(UiTweenField::GlowWidth).map(|v| v[0]);
    out
}

fn fade(color: &mut [f32; 4], opacity: f32) {
    color[3] *= opacity;
}

/// The rect to resolve: `rect` with its tracks at this frame applied.
pub(crate) fn pre_rect<'a>(
    frame: &HudFrame<'_>,
    id: EntityId,
    rect: &'a UiRect,
    degraded: &mut Vec<(String, Diagnostic)>,
) -> Cow<'a, UiRect> {
    let s = sample(frame, id, HudElement::Rect { fill: rect.fill }, degraded);
    if s.opacity.is_none() && s.offset.is_none() && s.size.is_none() && s.color.is_none() {
        return Cow::Borrowed(rect);
    }
    let mut out = rect.clone();
    if let Some([x, y]) = s.offset {
        out.offset = [out.offset[0] + x, out.offset[1] + y];
    }
    if let Some(size) = s.size {
        out.size = size;
    }
    if let Some(color) = s.color {
        out.color = color;
    }
    if let Some(opacity) = s.opacity {
        fade(&mut out.color, opacity);
    }
    Cow::Owned(out)
}

/// The shape to resolve: `shape` with its tracks at this frame applied. `color` replaces the fill, or
/// the stroke colour of a shape with no fill (every `line` and `arc`); opacity scales both.
pub(crate) fn pre_shape<'a>(
    frame: &HudFrame<'_>,
    id: EntityId,
    shape: &'a UiShape,
    degraded: &mut Vec<(String, Diagnostic)>,
) -> Cow<'a, UiShape> {
    let element = HudElement::Shape {
        gradient: shape.gradient.is_some(),
        glow: shape.glow.is_some(),
    };
    let s = sample(frame, id, element, degraded);
    if s.opacity.is_none()
        && s.offset.is_none()
        && s.color.is_none()
        && s.glow_color.is_none()
        && s.glow_width.is_none()
    {
        return Cow::Borrowed(shape);
    }
    let mut out = shape.clone();
    if let Some([x, y]) = s.offset {
        out.offset = [out.offset[0] + x, out.offset[1] + y];
    }
    if let Some(color) = s.color {
        let stroke_only = matches!(
            out.shape,
            UiShapeType::Line { .. } | UiShapeType::Arc { .. } | UiShapeType::Polyline { .. }
        );
        match (&mut out.fill, &mut out.stroke) {
            (fill @ Some(_), _) if !stroke_only => *fill = Some(color),
            (_, Some(stroke)) => stroke.color = color,
            _ => {}
        }
    }
    if let Some(glow) = &mut out.glow {
        if let Some(color) = s.glow_color {
            glow.color = color;
        }
        if let Some(width) = s.glow_width {
            glow.width = width.max(0.0);
        }
    }
    if let Some(opacity) = s.opacity {
        if let Some(fill) = &mut out.fill {
            fade(fill, opacity);
        }
        if let Some(stroke) = &mut out.stroke {
            fade(&mut stroke.color, opacity);
        }
        if let Some(glow) = &mut out.glow {
            fade(&mut glow.color, opacity);
        }
        if let Some(gradient) = &mut out.gradient {
            fade(&mut gradient.inner, opacity);
            fade(&mut gradient.outer, opacity);
        }
    }
    Cow::Owned(out)
}

/// The text to resolve: `text` with its tracks at this frame applied.
pub(crate) fn pre_text<'a>(
    frame: &HudFrame<'_>,
    id: EntityId,
    text: &'a UiText,
    degraded: &mut Vec<(String, Diagnostic)>,
) -> Cow<'a, UiText> {
    let s = sample(frame, id, HudElement::Text, degraded);
    if s.opacity.is_none() && s.offset.is_none() && s.color.is_none() {
        return Cow::Borrowed(text);
    }
    let mut out = text.clone();
    if let Some([x, y]) = s.offset {
        out.offset = [out.offset[0] + x, out.offset[1] + y];
    }
    if let Some(color) = s.color {
        out.color = color;
    }
    if let Some(opacity) = s.opacity {
        fade(&mut out.color, opacity);
        for decoration in [&mut out.underline, &mut out.strike] {
            if let Some(color) = decoration.as_mut().and_then(|d| d.color.as_mut()) {
                fade(color, opacity);
            }
        }
    }
    Cow::Owned(out)
}

/// The list to resolve: `list` with its tracks at this frame applied. Opacity scales the alpha of
/// every colour the list draws, the panel included.
pub(crate) fn pre_list<'a>(
    frame: &HudFrame<'_>,
    id: EntityId,
    list: &'a UiList,
    degraded: &mut Vec<(String, Diagnostic)>,
) -> Cow<'a, UiList> {
    let s = sample(frame, id, HudElement::List, degraded);
    if s.opacity.is_none() && s.offset.is_none() {
        return Cow::Borrowed(list);
    }
    let mut out = list.clone();
    if let Some([x, y]) = s.offset {
        out.offset = [out.offset[0] + x, out.offset[1] + y];
    }
    if let Some(opacity) = s.opacity {
        for color in [
            &mut out.color,
            &mut out.selected_color,
            &mut out.disabled_color,
            &mut out.background,
        ] {
            fade(color, opacity);
        }
    }
    Cow::Owned(out)
}

/// Reports what a `UiTween` or `UiWorldAnchor` on a wheel asks for (`L2300`). A `UiRadial` takes none of
/// it; its group animates it.
pub(crate) fn pre_radial(
    frame: &HudFrame<'_>,
    id: EntityId,
    degraded: &mut Vec<(String, Diagnostic)>,
) {
    sample(frame, id, HudElement::Radial, degraded);
}

/// A group's own numbers at this frame, its tracks applied: the offset and size to resolve, and the
/// scale and opacity it composes onto its descendants.
pub(crate) struct GroupMotion {
    pub offset: [f32; 2],
    pub size: [f32; 2],
    pub scale: f32,
    /// Degrees: the authored rotation plus the tween.
    pub rotation: f32,
    pub opacity: f32,
}

/// The group's numbers with its tracks at this frame applied.
pub(crate) fn pre_group(
    frame: &HudFrame<'_>,
    id: EntityId,
    group: &UiGroup,
    degraded: &mut Vec<(String, Diagnostic)>,
) -> GroupMotion {
    let s = sample(frame, id, HudElement::Group, degraded);
    let [x, y] = s.offset.unwrap_or([0.0, 0.0]);
    GroupMotion {
        offset: [group.offset[0] + x, group.offset[1] + y],
        size: s.size.unwrap_or(group.size),
        scale: group.scale * s.scale.unwrap_or(1.0),
        rotation: group.rotation + s.rotation.unwrap_or(0.0),
        opacity: group.opacity * s.opacity.unwrap_or(1.0),
    }
}

/// The bounding box `[l, t, r, b]` of every rect and glyph quad in `instances`, or `None` when empty.
pub(crate) fn bounds(instances: &[UiEntry]) -> Option<[f32; 4]> {
    let mut out: Option<[f32; 4]> = None;
    let mut grow = |b: [f32; 4]| {
        out = Some(match out {
            None => b,
            Some(o) => [
                o[0].min(b[0]),
                o[1].min(b[1]),
                o[2].max(b[2]),
                o[3].max(b[3]),
            ],
        });
    };
    for (_, _, instance) in instances {
        match instance {
            UiInstance::Rect { rect_px: r, .. } => grow([r[0], r[1], r[0] + r[2], r[1] + r[3]]),
            // Bars are ink, not extent: a decorated text turns about the same centre.
            UiInstance::Text { quads, .. } => quads
                .iter()
                .filter(|q| q.rule.is_none())
                .for_each(|q| grow(q.pos)),
            UiInstance::Shape {
                origin_px: o,
                geometry,
                stroke,
                ..
            } => {
                let [l, t, r, b] = geometry.local_bounds(stroke.map_or(0.0, |s| s.width_px));
                grow([o[0] + l, o[1] + t, o[0] + r, o[1] + b]);
            }
            UiInstance::Polygon {
                origin_px: o,
                points,
                stroke,
                ..
            } => {
                let pad = stroke.map_or(0.0, |s| s.width_px * 0.5 + 1.0);
                for p in points {
                    grow([
                        o[0] + p[0] - pad,
                        o[1] + p[1] - pad,
                        o[0] + p[0] + pad,
                        o[1] + p[1] + pad,
                    ]);
                }
            }
        }
    }
    out
}

/// Scales every instance about `centre` by `scale`, then translates it by `delta`, in pixels. A
/// rotated instance's pivot moves like any other point.
pub(crate) fn transform_instances(
    instances: &mut [UiEntry],
    centre: [f32; 2],
    scale: f32,
    delta: [f32; 2],
) {
    let x = |v: f32| (v - centre[0]) * scale + centre[0] + delta[0];
    let y = |v: f32| (v - centre[1]) * scale + centre[1] + delta[1];
    let turn = |rotation: &mut UiRotation| {
        if rotation.radians != 0.0 {
            rotation.pivot_px = [x(rotation.pivot_px[0]), y(rotation.pivot_px[1])];
        }
    };
    for (_, _, instance) in instances {
        match instance {
            UiInstance::Rect {
                rect_px: r,
                rotation,
                ..
            } => {
                *r = [x(r[0]), y(r[1]), r[2] * scale, r[3] * scale];
                turn(rotation);
            }
            UiInstance::Text {
                quads,
                shadow,
                rotation,
                ..
            } => {
                for q in quads {
                    q.pos = [x(q.pos[0]), y(q.pos[1]), x(q.pos[2]), y(q.pos[3])];
                }
                if let Some(shadow) = shadow {
                    shadow.offset_px = shadow.offset_px.map(|c| c * scale);
                }
                turn(rotation);
            }
            UiInstance::Shape {
                origin_px,
                geometry,
                stroke,
                soft,
                rotation,
                ..
            } => {
                *origin_px = [x(origin_px[0]), y(origin_px[1])];
                scale_geometry(geometry, scale);
                if let Some(stroke) = stroke {
                    stroke.width_px *= scale;
                }
                scale_soft(soft, scale);
                turn(rotation);
            }
            UiInstance::Polygon {
                origin_px,
                points,
                stroke,
                soft,
                rotation,
                ..
            } => {
                *origin_px = [x(origin_px[0]), y(origin_px[1])];
                scale_points(points, scale);
                if let Some(stroke) = stroke {
                    stroke.width_px *= scale;
                    scale_dash(&mut stroke.dash, scale);
                }
                scale_soft(soft, scale);
                turn(rotation);
            }
        }
    }
}

/// Scales a stroke's dash lengths by `k` with its width (decision 87).
fn scale_dash(dash: &mut Option<[f32; 2]>, k: f32) {
    if let Some([on, off]) = dash {
        *on *= k;
        *off *= k;
    }
}

/// Scales polygon `points` (pixels relative to the polygon's origin) by `k`.
fn scale_points(points: &mut [[f32; 2]], k: f32) {
    for p in points {
        *p = [p[0] * k, p[1] * k];
    }
}

/// Multiplies the alpha of a shape's glow and both gradient stops by `opacity`.
fn fade_soft(soft: &mut ludion_renderer::UiShapeSoft, opacity: f32) {
    if let Some(glow) = &mut soft.glow {
        glow.color[3] *= opacity;
    }
    if let Some(gradient) = &mut soft.gradient {
        gradient.inner[3] *= opacity;
        gradient.outer[3] *= opacity;
    }
}

/// Scales every length of a shape's soft options by `k`.
fn scale_soft(soft: &mut ludion_renderer::UiShapeSoft, k: f32) {
    soft.feather_px *= k;
    if let Some(glow) = &mut soft.glow {
        glow.width_px *= k;
    }
    if let Some(gradient) = &mut soft.gradient {
        gradient.radius_px *= k;
    }
}

fn multiply_alpha(instances: &mut [UiEntry], opacity: f32) {
    for (_, _, instance) in instances {
        match instance {
            UiInstance::Rect { color, .. } => color[3] *= opacity,
            UiInstance::Text {
                color,
                quads,
                outline,
                shadow,
                ..
            } => {
                color[3] *= opacity;
                for rule in quads.iter_mut().filter_map(|q| q.rule.as_mut()) {
                    if let Some(color) = &mut rule.color {
                        color[3] *= opacity;
                    }
                }
                if let Some(outline) = outline {
                    outline.color[3] *= opacity;
                }
                if let Some(shadow) = shadow {
                    shadow.color[3] *= opacity;
                }
            }
            UiInstance::Shape {
                fill, stroke, soft, ..
            } => {
                if let Some(fill) = fill {
                    fill[3] *= opacity;
                }
                if let Some(stroke) = stroke {
                    stroke.color[3] *= opacity;
                }
                fade_soft(soft, opacity);
            }
            UiInstance::Polygon {
                fill, stroke, soft, ..
            } => {
                if let Some(fill) = fill {
                    fill[3] *= opacity;
                }
                if let Some(stroke) = stroke {
                    stroke.color[3] *= opacity;
                }
                fade_soft(soft, opacity);
            }
        }
    }
}

/// Transforms the instances `entries[start..]` that one element just emitted: its tween's `scale`,
/// then its world anchor, then its rotation. An element the anchor hides has its instances removed.
///
/// The scale pivots on the centre of the instances' bounding box, the anchor then moves the box by
/// `projected − canvas_anchor_point` so the element's `anchor` is its pivot on the projected point,
/// and the rotation (the authored `grouping.rotation_deg` plus the tween's) turns about the centre
/// of that moved box (`Plan/ui-hud.md` decision 46).
/// A target that is dead or has no `Transform` draws nothing.
///
/// An element inside a [`UiGroup`] first moves by [`group_delta`] into the group's box, takes the
/// same tween scale, then the group's affine and opacity; its own world anchor is skipped (`L2300`)
/// and an invisible group removes it. An element with no `group` takes exactly the path above.
///
/// The rows of an element of a revealed tooltip panel are then set aside in `grouping.groups`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn post(
    frame: &HudFrame<'_>,
    poses: &mut WorldAffines,
    id: EntityId,
    element: HudElement,
    anchor: Anchor,
    entries: &mut Vec<UiEntry>,
    start: usize,
    mut grouping: Grouping<'_>,
) {
    place(
        frame,
        poses,
        id,
        element,
        anchor,
        entries,
        start,
        &mut grouping,
    );
    // A `fill: true` rect ignores its `group`, so no panel holds it.
    if let Some(group) = grouping.group
        && !matches!(element, HudElement::Rect { fill: true })
    {
        grouping.groups.stow(group, entries, start);
    }
}

#[allow(clippy::too_many_arguments)]
fn place(
    frame: &HudFrame<'_>,
    poses: &mut WorldAffines,
    id: EntityId,
    element: HudElement,
    anchor: Anchor,
    entries: &mut Vec<UiEntry>,
    start: usize,
    grouping: &mut Grouping<'_>,
) {
    if start >= entries.len() {
        return;
    }
    let world = frame.world;
    let authored_rotation = grouping.rotation_deg;
    let group_xf = resolve_grouping(frame, poses, id, element, grouping);
    if let Some((xf, in_box)) = &group_xf {
        let group = grouping.group.expect("a resolved grouping names its group");
        if !xf.visible || grouping.groups.culled(group, id) {
            return entries.truncate(start);
        }
        if !in_box {
            let slot = grouping.groups.child_box(group, id, xf);
            let delta = group_delta(anchor, slot, frame.viewport);
            transform_instances(&mut entries[start..], [0.0, 0.0], 1.0, delta);
        }
    }
    let group_xf = group_xf.map(|(xf, _)| xf);
    if let Some(anchor) = group_xf.and_then(|xf| xf.anchor) {
        frame.record_element(id, anchor);
    }
    let tween_at = |field: UiTweenField| match world.get::<UiTween>(id).ok().flatten() {
        Some(tween) if element.supports(field) => {
            ui_tween_sample(tween, field, frame.real_frame, frame.game_frame, frame.rate)
                .map(|v| v[0])
        }
        _ => None,
    };
    let scale = tween_at(UiTweenField::Scale);
    let mut rotation_deg = authored_rotation + tween_at(UiTweenField::Rotation).unwrap_or(0.0);
    let world_anchor = match element {
        HudElement::Rect { fill: true } | HudElement::Radial => None,
        _ if group_xf.is_some() => None,
        _ => world.get::<UiWorldAnchor>(id).ok().flatten(),
    };
    if scale.is_none() && world_anchor.is_none() && rotation_deg == 0.0 {
        return apply_group(entries, start, group_xf);
    }
    let Some(b) = bounds(&entries[start..]) else {
        return;
    };
    // A shape scales and turns about its origin, not its bounds centre (decision 55).
    let centre = match (element, &entries[start].2) {
        (
            HudElement::Shape { .. },
            UiInstance::Shape { origin_px, .. } | UiInstance::Polygon { origin_px, .. },
        ) => *origin_px,
        _ => [(b[0] + b[2]) * 0.5, (b[1] + b[3]) * 0.5],
    };
    let mut delta = [0.0, 0.0];
    let mut opacity = 1.0;
    let mut distance_scale = 1.0;
    if let Some(a) = world_anchor {
        match world_anchor_delta(frame, poses, id, a, anchor, [true; 2], grouping.degraded) {
            None => return entries.truncate(start),
            Some(place) => {
                frame.record_element(id, id);
                delta = place.delta;
                opacity = place.alpha;
                distance_scale = place.scale;
                if element != HudElement::List {
                    rotation_deg += place.turn_deg;
                }
            }
        }
    }
    if scale.is_some() || world_anchor.is_some() {
        let tween_scale = scale.unwrap_or(1.0);
        if distance_scale != 1.0 {
            // Scale about the projected point: the tween about `centre`, the move, then the distance
            // scale about `canvas_anchor + delta`, folded into one transform.
            let pivot = canvas_anchor_px(anchor, frame.viewport);
            delta = [
                delta[0] + (1.0 - distance_scale) * (pivot[0] - centre[0]),
                delta[1] + (1.0 - distance_scale) * (pivot[1] - centre[1]),
            ];
            transform_instances(
                &mut entries[start..],
                centre,
                tween_scale * distance_scale,
                delta,
            );
        } else {
            transform_instances(&mut entries[start..], centre, tween_scale, delta);
        }
    }
    if opacity < 1.0 {
        multiply_alpha(&mut entries[start..], opacity);
    }
    if rotation_deg != 0.0 {
        let rotation = UiRotation {
            radians: rotation_deg.to_radians(),
            pivot_px: [centre[0] + delta[0], centre[1] + delta[1]],
        };
        for (_, _, instance) in &mut entries[start..] {
            match instance {
                UiInstance::Rect { rotation: r, .. }
                | UiInstance::Text { rotation: r, .. }
                | UiInstance::Shape { rotation: r, .. }
                | UiInstance::Polygon { rotation: r, .. } => {
                    *r = rotation;
                }
            }
        }
    }
    apply_group(entries, start, group_xf);
}

/// What a grouped element needs from [`post`]: its group, whether it covers the group's box
/// (`fill_group`, so no delta), the shared memo and the degraded list.
pub(crate) struct Grouping<'a> {
    pub group: Option<EntityId>,
    pub fill_group: bool,
    /// The element's authored `rotation` in degrees (0 for a list or radial); `post` adds the tween.
    pub rotation_deg: f32,
    pub groups: &'a mut UiGroups,
    pub degraded: &'a mut Vec<(String, Diagnostic)>,
}

/// The element's resolved group and whether the element already sits in the group's box. `None` for
/// an ungrouped element, a `fill: true` rect (which ignores `group`), or a group that cannot be
/// resolved (`L2302`, drawn ungrouped).
fn resolve_grouping(
    frame: &HudFrame<'_>,
    poses: &mut WorldAffines,
    id: EntityId,
    element: HudElement,
    grouping: &mut Grouping<'_>,
) -> Option<(GroupXf, bool)> {
    let group = grouping.group?;
    if matches!(element, HudElement::Rect { fill: true }) {
        return None;
    }
    let key = crate::diagnostics::offender_key(frame.world, id);
    let Some(xf) = grouping
        .groups
        .resolve(frame, poses, group, grouping.degraded)
    else {
        grouping.degraded.push((
            format!("{key}/ui-group"),
            Diagnostic::new(
                code::UI_GROUP_UNRESOLVED,
                format!("{id} names {group} as its `group`, which is not a live `UiGroup` within 8 levels with no cycle; the element is drawn ungrouped"),
            )
            .with_help("point `group` at a live entity with a `UiGroup`; `ludion explain L2302`"),
        ));
        return None;
    };
    if frame.world.has::<UiWorldAnchor>(id) {
        grouping.degraded.push((
            format!("{key}/ui-anchor-group"),
            Diagnostic::new(
                code::UI_MOTION_UNSUPPORTED,
                format!("{id} carries a `UiWorldAnchor` inside a group, so its anchor is skipped"),
            )
            .with_help("put the `UiWorldAnchor` on the outermost group; `ludion explain L2300`"),
        ));
    }
    Some((xf, grouping.fill_group))
}

/// Applies the group's scale, rotation, translation and opacity to the instances `entries[start..]`.
///
/// A rotated group (decision 50) maps each instance about its pivot `P` (its rotation pivot, else its
/// bounds centre) to `P' = A(P)`: the axis-aligned geometry scales about `P` onto `P'`, and the
/// rotation adds `Θ` about `P'`. An unrotated group takes the plain scale-and-translate path.
pub(crate) fn apply_group(entries: &mut [UiEntry], start: usize, group: Option<GroupXf>) {
    let Some(xf) = group else {
        return;
    };
    for (_, _, instance) in &mut entries[start..] {
        match instance {
            UiInstance::Rect { clip, .. }
            | UiInstance::Text { clip, .. }
            | UiInstance::Shape { clip, .. }
            | UiInstance::Polygon { clip, .. } => *clip = xf.clip,
        }
    }
    if xf.rotation != 0.0 {
        rotate_into_group(&mut entries[start..], &xf);
    } else if xf.scale.to_bits() != 1.0f32.to_bits() || xf.offset != [0.0, 0.0] {
        transform_instances(&mut entries[start..], [0.0, 0.0], xf.scale, xf.offset);
    }
    if xf.opacity < 1.0 {
        multiply_alpha(&mut entries[start..], xf.opacity);
    }
}

/// Applies a rotated group's similarity to every instance, one pivot each (decision 50).
fn rotate_into_group(instances: &mut [UiEntry], xf: &GroupXf) {
    let (c, s) = cos_sin(xf.rotation);
    let map = |p: [f32; 2]| {
        [
            xf.scale * (c * p[0] - s * p[1]) + xf.offset[0],
            xf.scale * (s * p[0] + c * p[1]) + xf.offset[1],
        ]
    };
    for entry in instances {
        let centre = bounds(std::slice::from_ref(entry))
            .map_or([0.0, 0.0], |b| [(b[0] + b[2]) * 0.5, (b[1] + b[3]) * 0.5]);
        let (_, _, instance) = entry;
        let (rotation, pivot) = match instance {
            UiInstance::Rect { rotation, .. } | UiInstance::Text { rotation, .. } => {
                let pivot = if rotation.radians != 0.0 {
                    rotation.pivot_px
                } else {
                    centre
                };
                (rotation, pivot)
            }
            UiInstance::Shape {
                origin_px,
                rotation,
                ..
            }
            | UiInstance::Polygon {
                origin_px,
                rotation,
                ..
            } => (rotation, *origin_px),
        };
        let moved = map(pivot);
        rotation.radians += xf.rotation;
        rotation.pivot_px = moved;
        let place = |p: [f32; 2]| {
            [
                moved[0] + xf.scale * (p[0] - pivot[0]),
                moved[1] + xf.scale * (p[1] - pivot[1]),
            ]
        };
        match instance {
            UiInstance::Rect { rect_px: r, .. } => {
                let [x, y] = place([r[0], r[1]]);
                *r = [x, y, r[2] * xf.scale, r[3] * xf.scale];
            }
            UiInstance::Text { quads, shadow, .. } => {
                for q in quads {
                    let [x0, y0] = place([q.pos[0], q.pos[1]]);
                    let [x1, y1] = place([q.pos[2], q.pos[3]]);
                    q.pos = [x0, y0, x1, y1];
                }
                if let Some(shadow) = shadow {
                    shadow.offset_px = shadow.offset_px.map(|c| c * xf.scale);
                }
            }
            UiInstance::Shape {
                origin_px,
                geometry,
                stroke,
                soft,
                ..
            } => {
                *origin_px = moved;
                scale_geometry(geometry, xf.scale);
                if let Some(stroke) = stroke {
                    stroke.width_px *= xf.scale;
                }
                scale_soft(soft, xf.scale);
            }
            UiInstance::Polygon {
                origin_px,
                points,
                stroke,
                soft,
                ..
            } => {
                *origin_px = moved;
                scale_points(points, xf.scale);
                if let Some(stroke) = stroke {
                    stroke.width_px *= xf.scale;
                    scale_dash(&mut stroke.dash, xf.scale);
                }
                scale_soft(soft, xf.scale);
            }
        }
    }
}

/// What a world anchor does to an element: the translation that puts the element's canvas anchor on the
/// projected point, the fade alpha it multiplies in, the distance scale about that point (1 when the
/// anchor has none) and the turn toward the target in degrees (0 unless `rotate_toward` applies).
#[derive(Clone, Copy, Debug)]
pub(crate) struct AnchorPlace {
    pub delta: [f32; 2],
    pub alpha: f32,
    pub scale: f32,
    pub turn_deg: f32,
}

/// The [`AnchorPlace`] of a world anchor on element `id` whose canvas anchor is `anchor`; `None` when
/// the anchor hides the element (a dead target, behind the camera, outside its `show` window, faded
/// out, or a `camera` that resolves to no view).
pub(crate) fn world_anchor_delta(
    frame: &HudFrame<'_>,
    poses: &mut WorldAffines,
    id: EntityId,
    a: &UiWorldAnchor,
    anchor: Anchor,
    follows: [bool; 2],
    degraded: &mut Vec<(String, Diagnostic)>,
) -> Option<AnchorPlace> {
    let (p, alpha, record) = placement(frame, poses, id, a, degraded)?;
    let hidden = (p.behind && a.behind == UiAnchorBehind::Hide)
        || (a.show == UiAnchorShow::OnScreen && !p.on_screen)
        || (a.show == UiAnchorShow::OffScreen && p.on_screen)
        || alpha <= 0.0;
    if hidden {
        return None;
    }
    if let Some(table) = &frame.anchor_record {
        table
            .borrow_mut()
            .anchors
            .insert(id, UiAnchorBlend { follows, ..record });
    }
    let pivot = canvas_anchor_px(anchor, frame.viewport);
    Some(AnchorPlace {
        delta: [p.pixel[0] - pivot[0], p.pixel[1] - pivot[1]],
        alpha,
        scale: a
            .distance_scale
            .map_or(1.0, |s| anchor_distance_scale(p.distance, s)),
        turn_deg: if a.rotate_toward && !p.on_screen {
            p.angle_deg
        } else {
            0.0
        },
    })
}

/// The anchor's placement and its fade alpha, or `None` when the target cannot be drawn against.
fn placement(
    frame: &HudFrame<'_>,
    poses: &mut WorldAffines,
    id: EntityId,
    a: &UiWorldAnchor,
    degraded: &mut Vec<(String, Diagnostic)>,
) -> Option<(super::WorldAnchorPlacement, f32, UiAnchorBlend)> {
    let world = frame.world;
    if !world.is_alive(a.target) || !world.has::<crate::components::Transform>(a.target) {
        return None;
    }
    let (model, _) = crate::extract::render_model(world, poses, a.target);
    let at = (model.w_axis.truncate() + Vec3::from_array(a.world_offset)).to_array();
    let inset_px = a.margin * pixel_scale(frame.viewport);
    let (placed, view, box_px) = match a.camera {
        None => (
            place_world_anchor(frame.view, frame.projection, at, frame.viewport, a.margin)?,
            None,
            [0.0, 0.0, frame.viewport.0 as f32, frame.viewport.1 as f32],
        ),
        Some(camera) => {
            let Some(view) = frame.anchor_views.get(&camera) else {
                let key = crate::diagnostics::offender_key(world, id);
                degraded.push((
                    format!("{key}/ui-anchor-camera"),
                    Diagnostic::new(
                        code::UI_ANCHOR_CAMERA_UNRESOLVED,
                        format!("{id} anchors through {camera}, which is not a rendered `RenderView` shown by a visible `UiRect`; the anchor draws nothing"),
                    )
                    .with_help("point `camera` at an enabled `Camera` + `RenderView` entity and show it in a `UiRect` whose `view` names it; `ludion explain L2308`"),
                ));
                return None;
            };
            let placed =
                place_world_anchor_in(view.view, view.projection, at, view.box_px, inset_px)?;
            (placed, Some(view.slot), view.box_px)
        }
    };
    let alpha = match a.fade {
        Some([near, far]) => ((far - placed.distance) / (far - near)).clamp(0.0, 1.0),
        None => 1.0,
    };
    let record = UiAnchorBlend {
        anchor: id,
        target: a.target,
        point: at,
        view,
        box_px,
        inset_px,
        follows: [true; 2],
    };
    Some((placed, alpha, record))
}

/// The face an element's `font` names: the world's `FontLibrary` under `locale`, else the embedded
/// face.
pub(crate) fn face_of<'a>(
    fonts: Option<&'a FontLibrary>,
    name: Option<&str>,
    locale: Option<&str>,
) -> &'a FontFace {
    match fonts {
        Some(library) => library.face(name, locale),
        None => FontFace::embedded(),
    }
}

/// The pixel box a rect resolves to, before `post`: its canvas rect, or the group's box for a
/// `fill_group` rect (a group that cannot resolve leaves the canvas rect, and `post` reports it). A
/// rect in a grown slot takes the slot's length on the main axis.
pub(crate) fn rect_box(
    frame: &HudFrame<'_>,
    poses: &mut WorldAffines,
    groups: &mut UiGroups,
    id: EntityId,
    rect: &UiRect,
    degraded: &mut Vec<(String, Diagnostic)>,
) -> [f32; 4] {
    let rect_px = super::resolve_ui_rect_of(rect, frame.viewport);
    match rect.group {
        Some(group) if rect.fill_group && !rect.fill => groups
            .resolve(frame, poses, group, degraded)
            .map_or(rect_px, |g| g.box_px),
        Some(group) if !rect.fill => {
            if groups.resolve(frame, poses, group, degraded).is_none() {
                return rect_px;
            }
            match groups.grown(group, id) {
                Some((axis, length)) => {
                    let mut grown = rect.clone();
                    grown.size[axis] = length;
                    super::resolve_ui_rect_of(&grown, frame.viewport)
                }
                None => rect_px,
            }
        }
        _ => rect_px,
    }
}

/// Pushes the draw rows of one resolved `UiRect`: a nine-slice of nine rects when it carries a
/// `slice` and a texture, else one rect whose uv is `uv_rect` narrowed into `uv` (the loose
/// texture or atlas-region uv). `region_texels` is the sampled region size in texels. A `uv_rect`
/// beside a `slice` is ignored, and so are both without a texture.
#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_rect(
    frame: &HudFrame<'_>,
    id: EntityId,
    rect: &UiRect,
    rect_px: [f32; 4],
    texture: Option<usize>,
    uv: [f32; 4],
    region_texels: Option<[f32; 2]>,
    view: Option<u32>,
    entries: &mut Vec<UiEntry>,
    degraded: &mut Vec<(String, Diagnostic)>,
) {
    let row = |rect_px: [f32; 4], uv: [f32; 4]| {
        (
            rect.order,
            id,
            UiInstance::Rect {
                rect_px,
                texture,
                color: rect.color,
                uv,
                clip: UiClip::NONE,
                view,
                rotation: UiRotation::NONE,
            },
        )
    };
    let (Some(_), Some(texels)) = (texture, region_texels) else {
        entries.push(row(rect_px, uv));
        return;
    };
    if let Some(slice) = &rect.slice {
        let nine = nine_slice(rect_px, uv, texels, slice, pixel_scale(frame.viewport));
        if nine.clamped {
            let key = crate::diagnostics::offender_key(frame.world, id);
            degraded.push((
                format!("{key}/ui-slice-clamped"),
                Diagnostic::new(
                    code::UI_SLICE_CLAMPED,
                    format!("{id} has a `UiRect` `slice` larger than its region or rect; it is drawn clamped"),
                )
                .with_help("shrink the `border` or `scale`, or enlarge the rect; `ludion explain L2301`"),
            ));
        }
        entries.extend(nine.pieces.into_iter().map(|(r, uv)| row(r, uv)));
    } else {
        let uv = rect.uv_rect.map_or(uv, |sub| sub_uv(uv, sub));
        entries.push(row(rect_px, uv));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ludion_font::GlyphQuad;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> UiEntry {
        (
            0,
            EntityId::new(0, 0),
            UiInstance::Rect {
                rect_px: [x, y, w, h],
                texture: None,
                color: [1.0; 4],
                uv: [0.0, 0.0, 1.0, 1.0],
                clip: UiClip::NONE,
                view: None,
                rotation: UiRotation::NONE,
            },
        )
    }

    fn text(pos: [f32; 4]) -> UiEntry {
        (
            0,
            EntityId::new(0, 0),
            UiInstance::Text {
                color: [1.0; 4],
                text: "A".into(),
                quads: vec![GlyphQuad {
                    ch: 'A',
                    pos,
                    uv: [0.0; 4],
                    face: 0,
                    rule: None,
                }],
                font: None,
                clip: UiClip::NONE,
                outline: None,
                shadow: None,
                rotation: UiRotation::NONE,
            },
        )
    }

    #[test]
    fn scale_pivots_on_the_box_centre() {
        let mut rows = vec![rect(100.0, 100.0, 40.0, 20.0)];
        transform_instances(&mut rows, [120.0, 110.0], 2.0, [0.0, 0.0]);
        let UiInstance::Rect { rect_px, .. } = &rows[0].2 else {
            unreachable!()
        };
        assert_eq!(*rect_px, [80.0, 90.0, 80.0, 40.0]);
    }

    #[test]
    fn translation_moves_rects_and_glyph_quads() {
        let mut rows = vec![rect(0.0, 0.0, 10.0, 10.0), text([2.0, 2.0, 6.0, 8.0])];
        transform_instances(&mut rows, [5.0, 5.0], 1.0, [10.0, -4.0]);
        let UiInstance::Rect { rect_px, .. } = &rows[0].2 else {
            unreachable!()
        };
        assert_eq!(*rect_px, [10.0, -4.0, 10.0, 10.0]);
        let UiInstance::Text { quads, .. } = &rows[1].2 else {
            unreachable!()
        };
        assert_eq!(quads[0].pos, [12.0, -2.0, 16.0, 4.0]);
    }

    #[test]
    fn bounds_cover_rects_and_quads() {
        let rows = vec![rect(10.0, 10.0, 10.0, 10.0), text([0.0, 15.0, 4.0, 40.0])];
        assert_eq!(bounds(&rows), Some([0.0, 10.0, 20.0, 40.0]));
        assert_eq!(bounds(&[]), None);
    }

    #[test]
    fn a_rule_quad_does_not_grow_the_bounds() {
        let mut rows = vec![text([0.0, 0.0, 4.0, 8.0])];
        let UiInstance::Text { quads, .. } = &mut rows[0].2 else {
            unreachable!()
        };
        let mut rule = quads[0];
        rule.pos = [-5.0, 9.0, 50.0, 10.0];
        rule.rule = Some(ludion_font::GlyphRule {
            color: None,
            outline_px: 0.0,
        });
        quads.push(rule);
        assert_eq!(bounds(&rows), Some([0.0, 0.0, 4.0, 8.0]));
    }

    #[test]
    fn alpha_multiplies_every_instance() {
        let mut rows = vec![rect(0.0, 0.0, 1.0, 1.0), text([0.0; 4])];
        multiply_alpha(&mut rows, 0.5);
        for (_, _, instance) in &rows {
            let (UiInstance::Rect { color, .. } | UiInstance::Text { color, .. }) = instance else {
                continue;
            };
            assert_eq!(color[3], 0.5);
        }
    }

    /// A group of scale 2 and opacity 0.5 doubles a shadow's offset and halves its alpha, on both
    /// the plain and the rotated-group path.
    #[test]
    fn a_group_scales_a_shadow_offset_and_fades_its_alpha() {
        let shadowed = || {
            let mut row = text([2.0, 3.0, 9.0, 11.0]);
            let UiInstance::Text { shadow, .. } = &mut row.2 else {
                unreachable!()
            };
            *shadow = Some(ludion_renderer::GlyphShadow {
                offset_px: [3.0, -5.0],
                color: [0.0, 0.0, 0.0, 0.8],
                softness: 0.5,
            });
            row
        };
        let shadow_of = |row: &UiEntry| {
            let UiInstance::Text { shadow, .. } = &row.2 else {
                unreachable!()
            };
            shadow.unwrap()
        };
        let mut rows = vec![shadowed()];
        transform_instances(&mut rows, [5.0, 5.0], 2.0, [0.0, 0.0]);
        multiply_alpha(&mut rows, 0.5);
        let s = shadow_of(&rows[0]);
        assert_eq!(s.offset_px, [6.0, -10.0]);
        assert_eq!(s.color[3], 0.4);
        assert_eq!(s.softness, 0.5);

        let mut rows = vec![shadowed()];
        let xf = GroupXf {
            scale: 2.0,
            rotation: 0.3,
            ..identity_xf()
        };
        apply_group(&mut rows, 0, Some(xf));
        assert_eq!(shadow_of(&rows[0]).offset_px, [6.0, -10.0]);
    }

    fn identity_xf() -> GroupXf {
        GroupXf {
            box_px: [0.0, 0.0, 200.0, 100.0],
            scale: 1.0,
            rotation: 0.0,
            offset: [0.0, 0.0],
            opacity: 1.0,
            visible: true,
            depth: 1,
            clip: UiClip::NONE,
            anchor: None,
            panel: None,
        }
    }

    fn rect_of(entry: &UiEntry) -> ([f32; 4], UiRotation) {
        let UiInstance::Rect {
            rect_px, rotation, ..
        } = &entry.2
        else {
            unreachable!()
        };
        (*rect_px, *rotation)
    }

    #[test]
    fn an_unrotated_group_leaves_geometry_and_rotation_untouched() {
        let mut rows = vec![rect(13.5, 7.25, 41.0, 23.0), text([2.0, 3.0, 9.0, 11.0])];
        let before: Vec<_> = rows.iter().map(|r| r.2.clone()).collect();
        apply_group(&mut rows, 0, Some(identity_xf()));
        assert_eq!(rows.iter().map(|r| r.2.clone()).collect::<Vec<_>>(), before);
    }

    #[test]
    fn a_rotated_group_moves_each_pivot_and_adds_its_turn() {
        let quarter = std::f32::consts::FRAC_PI_2;
        let xf = GroupXf {
            rotation: quarter,
            offset: [150.0, -50.0],
            ..identity_xf()
        };
        let mut rows = vec![rect(90.0, 40.0, 20.0, 20.0), rect(0.0, 0.0, 20.0, 20.0)];
        apply_group(&mut rows, 0, Some(xf));
        let near = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-3);
        // The centre-of-group rect maps onto itself and only gains the turn.
        let (r0, t0) = rect_of(&rows[0]);
        assert!(near(&r0, &[90.0, 40.0, 20.0, 20.0]) && near(&t0.pivot_px, &[100.0, 50.0]));
        assert_eq!(t0.radians, quarter);
        // (10, 10) → R(90°)(10, 10) + (150, −50) = (140, −40): the rect keeps its size around it.
        let (r1, t1) = rect_of(&rows[1]);
        assert!(near(&r1, &[130.0, -50.0, 20.0, 20.0]) && near(&t1.pivot_px, &[140.0, -40.0]));
    }

    #[test]
    fn a_rotated_group_adds_to_an_elements_own_rotation_about_its_pivot() {
        let quarter = std::f32::consts::FRAC_PI_2;
        let mut rows = vec![rect(0.0, 0.0, 20.0, 20.0)];
        let UiInstance::Rect { rotation, .. } = &mut rows[0].2 else {
            unreachable!()
        };
        *rotation = UiRotation {
            radians: quarter,
            pivot_px: [20.0, 0.0],
        };
        let xf = GroupXf {
            rotation: quarter,
            offset: [150.0, -50.0],
            ..identity_xf()
        };
        apply_group(&mut rows, 0, Some(xf));
        let (r, t) = rect_of(&rows[0]);
        // The own pivot (20, 0) → (0, 20) + (150, −50) = (150, −30); geometry shifts by the same.
        assert!((t.radians - 2.0 * quarter).abs() < 1e-6);
        assert!((t.pivot_px[0] - 150.0).abs() < 1e-3 && (t.pivot_px[1] + 30.0).abs() < 1e-3);
        assert!((r[0] - 130.0).abs() < 1e-3 && (r[1] + 30.0).abs() < 1e-3);
    }

    #[test]
    fn an_element_rotates_about_the_centre_of_its_bounds() {
        let world = World::new();
        let frame = HudFrame {
            world: &world,
            view: Mat4::IDENTITY,
            projection: Mat4::IDENTITY,
            viewport: (1920, 1080),
            real_frame: 0,
            game_frame: 0,
            rate: TickRate::DEFAULT,
            anchor_views: Default::default(),
            anchor_record: None,
            fonts: None,
            locale: None,
        };
        let mut rows = vec![rect(100.0, 100.0, 40.0, 20.0)];
        let (mut groups, mut degraded) = (UiGroups::default(), Vec::new());
        post(
            &frame,
            &mut WorldAffines::new(),
            EntityId::new(0, 0),
            HudElement::Rect { fill: false },
            Anchor::TopLeft,
            &mut rows,
            0,
            Grouping {
                group: None,
                fill_group: false,
                rotation_deg: 30.0,
                groups: &mut groups,
                degraded: &mut degraded,
            },
        );
        let (r, t) = rect_of(&rows[0]);
        assert_eq!(r, [100.0, 100.0, 40.0, 20.0], "geometry stays axis-aligned");
        assert_eq!(t.pivot_px, [120.0, 110.0]);
        assert_eq!(t.radians, 30.0f32.to_radians());
        // Zero rotation takes no stamp at all.
        let mut plain = vec![rect(100.0, 100.0, 40.0, 20.0)];
        post(
            &frame,
            &mut WorldAffines::new(),
            EntityId::new(0, 0),
            HudElement::Rect { fill: false },
            Anchor::TopLeft,
            &mut plain,
            0,
            Grouping {
                group: None,
                fill_group: false,
                rotation_deg: 0.0,
                groups: &mut groups,
                degraded: &mut degraded,
            },
        );
        assert_eq!(rect_of(&plain[0]).1, UiRotation::NONE);
    }

    fn shape_row(origin: [f32; 2]) -> UiEntry {
        (
            0,
            EntityId::new(0, 0),
            UiInstance::Shape {
                origin_px: origin,
                geometry: ludion_renderer::UiShapeGeometry::Sector {
                    radius_outer: 40.0,
                    radius_inner: 30.0,
                    start: 0.0,
                    sweep: 1.0,
                },
                fill: Some([1.0; 4]),
                stroke: Some(ludion_renderer::UiShapeStroke {
                    width_px: 4.0,
                    color: [0.0, 0.0, 0.0, 1.0],
                }),
                soft: ludion_renderer::UiShapeSoft::NONE,
                clip: UiClip::NONE,
                rotation: UiRotation::NONE,
            },
        )
    }

    fn shape_of(entry: &UiEntry) -> ([f32; 2], f32, f32, f32, UiRotation) {
        let UiInstance::Shape {
            origin_px,
            geometry:
                ludion_renderer::UiShapeGeometry::Sector {
                    radius_outer,
                    radius_inner,
                    ..
                },
            stroke,
            rotation,
            ..
        } = &entry.2
        else {
            unreachable!()
        };
        (
            *origin_px,
            *radius_outer,
            *radius_inner,
            stroke.map_or(0.0, |s| s.width_px),
            *rotation,
        )
    }

    #[test]
    fn a_shape_under_a_scaled_group_scales_its_lengths_and_maps_its_origin() {
        let xf = GroupXf {
            scale: 2.0,
            offset: [10.0, 20.0],
            ..identity_xf()
        };
        let mut rows = vec![shape_row([100.0, 50.0])];
        apply_group(&mut rows, 0, Some(xf));
        let (origin, outer, inner, stroke, rotation) = shape_of(&rows[0]);
        assert_eq!(origin, [210.0, 120.0]);
        assert_eq!((outer, inner, stroke), (80.0, 60.0, 8.0));
        assert_eq!(rotation, UiRotation::NONE);
    }

    fn soft_row() -> UiEntry {
        use ludion_renderer::{UiGlowCurve, UiShapeGlow, UiShapeGradient, UiShapeSoft};
        let mut row = shape_row([100.0, 50.0]);
        let UiInstance::Shape { soft, .. } = &mut row.2 else {
            unreachable!()
        };
        *soft = UiShapeSoft {
            feather_px: 3.0,
            glow: Some(UiShapeGlow {
                width_px: 10.0,
                color: [1.0, 0.0, 0.0, 0.8],
                curve: UiGlowCurve::Smooth,
            }),
            gradient: Some(UiShapeGradient {
                inner: [1.0, 1.0, 1.0, 1.0],
                outer: [0.0, 0.0, 0.0, 0.5],
                radius_px: 20.0,
            }),
        };
        row
    }

    fn soft_of(row: &UiEntry) -> ludion_renderer::UiShapeSoft {
        let UiInstance::Shape { soft, .. } = &row.2 else {
            unreachable!()
        };
        *soft
    }

    #[test]
    fn a_scaled_group_scales_a_shapes_feather_glow_and_gradient_on_both_paths() {
        let plain = GroupXf {
            scale: 2.0,
            ..identity_xf()
        };
        let rotated = GroupXf {
            rotation: 0.3,
            ..plain
        };
        for xf in [plain, rotated] {
            let mut rows = vec![soft_row()];
            apply_group(&mut rows, 0, Some(xf));
            let soft = soft_of(&rows[0]);
            assert_eq!(soft.feather_px, 6.0);
            assert_eq!(soft.glow.unwrap().width_px, 20.0);
            assert_eq!(soft.gradient.unwrap().radius_px, 40.0);
        }
    }

    #[test]
    fn a_groups_opacity_fades_a_shapes_glow_and_both_gradient_stops() {
        let mut rows = vec![soft_row()];
        multiply_alpha(&mut rows, 0.5);
        let soft = soft_of(&rows[0]);
        assert_eq!(soft.glow.unwrap().color[3], 0.4);
        let gradient = soft.gradient.unwrap();
        assert_eq!((gradient.inner[3], gradient.outer[3]), (0.5, 0.25));
    }

    #[test]
    fn a_scaled_group_doubles_a_path_strokes_dash_with_its_width() {
        let xf = GroupXf {
            scale: 2.0,
            ..identity_xf()
        };
        let mut rows: Vec<UiEntry> = vec![(
            0,
            EntityId::new(0, 0),
            UiInstance::Polygon {
                origin_px: [0.0, 0.0],
                points: vec![[0.0, 0.0], [10.0, 0.0]],
                closed: false,
                triangles: Vec::new(),
                fill: None,
                stroke: Some(ludion_renderer::UiPathStroke {
                    width_px: 3.0,
                    color: [1.0; 4],
                    join: ludion_renderer::UiPathJoin::Round,
                    round_cap: false,
                    dash: Some([6.0, 4.0]),
                }),
                soft: ludion_renderer::UiShapeSoft::NONE,
                clip: UiClip::NONE,
                rotation: UiRotation::NONE,
            },
        )];
        apply_group(&mut rows, 0, Some(xf));
        let UiInstance::Polygon {
            stroke: Some(stroke),
            ..
        } = &rows[0].2
        else {
            unreachable!()
        };
        assert_eq!((stroke.width_px, stroke.dash), (6.0, Some([12.0, 8.0])));
    }

    #[test]
    fn a_rotated_group_adds_its_turn_with_the_pivot_at_the_mapped_origin() {
        let quarter = std::f32::consts::FRAC_PI_2;
        let xf = GroupXf {
            rotation: quarter,
            offset: [150.0, -50.0],
            ..identity_xf()
        };
        let mut rows = vec![shape_row([10.0, 10.0])];
        apply_group(&mut rows, 0, Some(xf));
        let (origin, outer, _, _, rotation) = shape_of(&rows[0]);
        // (10, 10) -> R(90 degrees)(10, 10) + (150, -50) = (140, -40).
        assert!((origin[0] - 140.0).abs() < 1e-3 && (origin[1] + 40.0).abs() < 1e-3);
        assert_eq!(rotation.radians, quarter);
        assert_eq!(rotation.pivot_px, origin);
        assert_eq!(outer, 40.0);
    }

    #[test]
    fn a_shape_scales_and_turns_about_its_origin() {
        let world = World::new();
        let frame = HudFrame {
            world: &world,
            view: Mat4::IDENTITY,
            projection: Mat4::IDENTITY,
            viewport: (1920, 1080),
            real_frame: 0,
            game_frame: 0,
            rate: TickRate::DEFAULT,
            anchor_views: Default::default(),
            anchor_record: None,
            fonts: None,
            locale: None,
        };
        let mut rows = vec![shape_row([300.0, 200.0])];
        let (mut groups, mut degraded) = (UiGroups::default(), Vec::new());
        post(
            &frame,
            &mut WorldAffines::new(),
            EntityId::new(0, 0),
            HudElement::Shape {
                gradient: false,
                glow: false,
            },
            Anchor::TopLeft,
            &mut rows,
            0,
            Grouping {
                group: None,
                fill_group: false,
                rotation_deg: 30.0,
                groups: &mut groups,
                degraded: &mut degraded,
            },
        );
        let (origin, _, _, _, rotation) = shape_of(&rows[0]);
        assert_eq!(origin, [300.0, 200.0]);
        assert_eq!(rotation.pivot_px, [300.0, 200.0]);
        assert_eq!(rotation.radians, 30.0f32.to_radians());
    }

    #[test]
    fn element_support_matrix() {
        assert!(
            HudElement::Shape {
                gradient: false,
                glow: false
            }
            .supports(UiTweenField::Scale)
        );
        assert!(
            HudElement::Shape {
                gradient: false,
                glow: false
            }
            .supports(UiTweenField::Rotation)
        );
        assert!(
            HudElement::Shape {
                gradient: false,
                glow: false
            }
            .supports(UiTweenField::Color)
        );
        assert!(
            !HudElement::Shape {
                gradient: false,
                glow: false
            }
            .supports(UiTweenField::Size)
        );
        for field in [UiTweenField::GlowColor, UiTweenField::GlowWidth] {
            assert!(
                !HudElement::Shape {
                    gradient: false,
                    glow: false
                }
                .supports(field)
            );
            assert!(
                HudElement::Shape {
                    gradient: false,
                    glow: true
                }
                .supports(field)
            );
            assert!(
                HudElement::Shape {
                    gradient: true,
                    glow: true
                }
                .supports(field)
            );
            assert!(!HudElement::Rect { fill: false }.supports(field));
            assert!(!HudElement::Text.supports(field));
        }
        let rect = HudElement::Rect { fill: false };
        assert!(rect.supports(UiTweenField::Size));
        assert!(!HudElement::Text.supports(UiTweenField::Size));
        assert!(HudElement::Text.supports(UiTweenField::Scale));
        assert!(!HudElement::List.supports(UiTweenField::Color));
        assert!(HudElement::List.supports(UiTweenField::Opacity));
        assert!(HudElement::Group.supports(UiTweenField::Rotation));
        assert!(!HudElement::List.supports(UiTweenField::Rotation));
        assert!(!HudElement::Radial.supports(UiTweenField::Rotation));
    }

    fn emit(
        rect: &UiRect,
        texture: Option<usize>,
        texels: Option<[f32; 2]>,
    ) -> (Vec<UiEntry>, Vec<(String, Diagnostic)>) {
        let world = World::new();
        let frame = HudFrame {
            world: &world,
            view: Mat4::IDENTITY,
            projection: Mat4::IDENTITY,
            viewport: (1920, 1080),
            real_frame: 0,
            game_frame: 0,
            rate: TickRate::DEFAULT,
            anchor_views: Default::default(),
            anchor_record: None,
            fonts: None,
            locale: None,
        };
        let (mut entries, mut degraded) = (Vec::new(), Vec::new());
        emit_rect(
            &frame,
            EntityId::new(3, 0),
            rect,
            [0.0, 0.0, 120.0, 60.0],
            texture,
            [0.0, 0.0, 1.0, 1.0],
            texels,
            None,
            &mut entries,
            &mut degraded,
        );
        (entries, degraded)
    }

    fn slice(border: f32) -> ludion_components::ui::UiSlice {
        ludion_components::ui::UiSlice {
            border: [border; 4],
            scale: 1.0,
            center: ludion_components::ui::UiSliceCenter::Stretch,
        }
    }

    #[test]
    fn uv_rect_narrows_one_rect() {
        let rect = UiRect {
            uv_rect: Some([0.0, 0.0, 0.5, 1.0]),
            ..UiRect::default()
        };
        let (entries, degraded) = emit(&rect, Some(0), Some([12.0, 12.0]));
        assert_eq!(entries.len(), 1);
        let UiInstance::Rect { uv, rect_px, .. } = &entries[0].2 else {
            unreachable!()
        };
        assert_eq!(*uv, [0.0, 0.0, 0.5, 1.0]);
        assert_eq!(*rect_px, [0.0, 0.0, 120.0, 60.0]);
        assert!(degraded.is_empty());
    }

    #[test]
    fn slice_emits_nine_and_ignores_uv_rect() {
        let rect = UiRect {
            uv_rect: Some([0.0, 0.0, 0.5, 1.0]),
            slice: Some(slice(4.0)),
            ..UiRect::default()
        };
        let (entries, degraded) = emit(&rect, Some(0), Some([12.0, 12.0]));
        assert_eq!(entries.len(), 9);
        let UiInstance::Rect { uv, .. } = &entries[8].2 else {
            unreachable!()
        };
        assert_eq!(uv[2], 1.0);
        assert!(degraded.is_empty());
    }

    #[test]
    fn untextured_rect_is_unchanged() {
        let rect = UiRect {
            uv_rect: Some([0.0, 0.0, 0.5, 1.0]),
            slice: Some(slice(4.0)),
            ..UiRect::default()
        };
        let (entries, _) = emit(&rect, None, None);
        assert_eq!(entries.len(), 1);
        let UiInstance::Rect { uv, texture, .. } = &entries[0].2 else {
            unreachable!()
        };
        assert_eq!((*uv, *texture), ([0.0, 0.0, 1.0, 1.0], None));
    }

    #[test]
    fn clamped_slice_reports_l2301_once() {
        let rect = UiRect {
            slice: Some(slice(40.0)),
            ..UiRect::default()
        };
        let (entries, degraded) = emit(&rect, Some(0), Some([12.0, 12.0]));
        assert!(!entries.is_empty());
        assert_eq!(degraded.len(), 1);
        assert_eq!(degraded[0].1.code.as_str(), "L2301");
        assert!(degraded[0].0.ends_with("/ui-slice-clamped"));
    }
}
