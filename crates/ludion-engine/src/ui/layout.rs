//! `UiLayout` (`Plan/ui-panels.md` L2–L5): a pure function from a layout, the group's size and its
//! children's sizes to one slot per child, in canvas units relative to the group box's top-left.
//! Column, row and grid slots pack from the box inset by `padding`, `gap` apart; `fit` replaces the
//! group's size by content + 2 × padding on its axes; `scroll` is clamped to the overflow along the
//! scroll axis, and each slot reports whether it overlaps the box. In a row or column the main-axis
//! room left after packing is shared among the children by their `UiSlot.grow` weight (a fitted or
//! overflowing axis has none, a grid ignores it, nothing shrinks). Bad numbers count as 0, so the
//! function never fails; the validator reports them (`L1623`). The scene check reports a `UiLayout`
//! without a `UiGroup` (`L1617`).

use ludion_components::ui::{UiLayout, UiLayoutDirection};
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_scene::{Scene, SceneEntity};

/// What [`ui_layout`] returns, in canvas units.
#[derive(Clone, Debug, PartialEq)]
pub struct UiLayoutResult {
    /// The group's effective size `[w, h]`: content + 2 × padding on a fitted axis, the given size
    /// otherwise.
    pub size: [f32; 2],
    /// The slots' extent, padding excluded: the whole inner length on a grown main axis.
    pub content: [f32; 2],
    /// The scroll applied, clamped to `[0, max_scroll]`.
    pub scroll: f32,
    /// How far the content overflows the inner box along the scroll axis (0 when it fits).
    pub max_scroll: f32,
    /// One `[x, y, w, h]` per child, in input order, relative to the group box's top-left, scroll
    /// applied.
    pub slots: Vec<[f32; 4]>,
    /// Per slot, whether it overlaps the group box `[0, 0, size]` with positive area — what
    /// `clip: rect` keeps. A slot touching an edge from outside is out.
    pub in_view: Vec<bool>,
}

/// Lays out `children` (each `[w, h]`, in order) inside a group of `group_size` by `layout`.
/// `grow[i]` is the weight of `children[i]`, its `UiSlot.grow`; a missing, non-finite or negative
/// weight is 0, so `&[]` grows nothing. Extract
/// and [`ui_hit`](crate::ui::ui_hit) call it for every group carrying a `UiLayout` and place the
/// group's children in the slots it returns. It reserves no scroll bar gutter: a group that also
/// carries a `UiScrollBar` is laid out with the gutter by the engine, so call it only for a group
/// without one.
///
/// # Example
///
/// ```
/// use ludion_engine::components::{UiLayout, UiLayoutFit};
/// use ludion_engine::ui::ui_layout;
///
/// let menu = UiLayout { gap: 4.0, padding: 12.0, fit: UiLayoutFit::Both, ..UiLayout::default() };
/// let result = ui_layout(&menu, [0.0, 0.0], &[[200.0, 40.0], [280.0, 40.0], [120.0, 40.0]], &[]);
/// assert_eq!(result.size, [304.0, 152.0]);
/// assert_eq!(result.slots[1], [12.0, 56.0, 280.0, 40.0]);
/// assert!(result.in_view.iter().all(|&shown| shown));
/// ```
pub fn ui_layout(
    layout: &UiLayout,
    group_size: [f32; 2],
    children: &[[f32; 2]],
    grow: &[f32],
) -> UiLayoutResult {
    lay_out(layout, 0.0, group_size, children, grow)
}

/// [`ui_layout`] with `gutter` canvas units reserved on the trailing edge of the cross axis: a fitted
/// cross axis grows by it and the slots' cross extent shrinks by it. `content`, the scroll axis and
/// the slot origins do not change. A grid's cells keep the largest child's size, so on a fixed-size
/// grid whose cells fill the box the last column sits under the bar: leave the bar's `width + gap`
/// free, or use `fit: width`.
pub(crate) fn lay_out(
    layout: &UiLayout,
    gutter: f32,
    group_size: [f32; 2],
    children: &[[f32; 2]],
    grow: &[f32],
) -> UiLayoutResult {
    let p = clean(layout.padding);
    let g = clean(layout.gap);
    let columns = layout.columns.max(1) as usize;
    let sizes: Vec<[f32; 2]> = children
        .iter()
        .map(|size| [clean(size[0]), clean(size[1])])
        .collect();
    let n = sizes.len();
    let gaps = n.saturating_sub(1) as f32 * g;
    let max_of = |axis: usize| sizes.iter().fold(0.0f32, |most, size| most.max(size[axis]));
    let sum_of = |axis: usize| sizes.iter().fold(0.0f32, |sum, size| sum + size[axis]);
    let cell = [max_of(0), max_of(1)];
    let content = match (layout.direction, n) {
        (_, 0) => [0.0, 0.0],
        (UiLayoutDirection::Column, _) => [cell[0], sum_of(1) + gaps],
        (UiLayoutDirection::Row, _) => [sum_of(0) + gaps, cell[1]],
        (UiLayoutDirection::Grid, _) => {
            let cols = columns.min(n);
            let rows = n.div_ceil(columns);
            [
                cols as f32 * cell[0] + (cols - 1) as f32 * g,
                rows as f32 * cell[1] + (rows - 1) as f32 * g,
            ]
        }
    };
    let axis = usize::from(layout.direction != UiLayoutDirection::Row);
    let cross = 1 - axis;
    let reserved = |along: usize| if along == cross { gutter } else { 0.0 };
    let size = [
        if layout.fit.fits_x() {
            content[0] + 2.0 * p + reserved(0)
        } else {
            clean(group_size[0])
        },
        if layout.fit.fits_y() {
            content[1] + 2.0 * p + reserved(1)
        } else {
            clean(group_size[1])
        },
    ];
    let inner = [
        (size[0] - 2.0 * p - reserved(0)).max(0.0),
        (size[1] - 2.0 * p - reserved(1)).max(0.0),
    ];
    let weights: Vec<f32> = (0..n)
        .map(|i| grow.get(i).map_or(0.0, |&w| clean(w)))
        .collect();
    let total: f32 = weights.iter().sum();
    // A fitted main axis has no room to share, whatever its rounding says.
    let fitted = if axis == 0 {
        layout.fit.fits_x()
    } else {
        layout.fit.fits_y()
    };
    let leftover = if layout.direction == UiLayoutDirection::Grid || fitted || total <= 0.0 {
        0.0
    } else {
        (inner[axis] - content[axis]).max(0.0)
    };
    let mut content = content;
    if leftover > 0.0 {
        content[axis] = inner[axis];
    }
    let max_scroll = (content[axis] - inner[axis]).max(0.0);
    let requested = if layout.scroll.is_finite() {
        layout.scroll
    } else {
        0.0
    };
    let scroll = requested.max(0.0).min(max_scroll);

    let mut slots = Vec::with_capacity(n);
    let mut run = 0.0f32;
    for (i, child) in sizes.iter().enumerate() {
        let length = if leftover > 0.0 {
            child[axis] + leftover * (weights[i] / total)
        } else {
            child[axis]
        };
        let slot = match layout.direction {
            UiLayoutDirection::Column => [p, p + run - scroll, inner[0], length],
            UiLayoutDirection::Row => [p + run - scroll, p, length, inner[1]],
            UiLayoutDirection::Grid => {
                let (c, r) = ((i % columns) as f32, (i / columns) as f32);
                [
                    p + c * (cell[0] + g),
                    p + r * (cell[1] + g) - scroll,
                    cell[0],
                    cell[1],
                ]
            }
        };
        run = run + length + g;
        slots.push(slot);
    }
    let in_view = slots
        .iter()
        .map(|&[x, y, w, h]| x < size[0] && x + w > 0.0 && y < size[1] && y + h > 0.0)
        .collect();
    UiLayoutResult {
        size,
        content,
        scroll,
        max_scroll,
        slots,
        in_view,
    }
}

/// How far a laid-out group scrolls, canvas units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ScrollRange {
    /// The scroll axis: 0 for a row, 1 for a column or grid.
    pub axis: usize,
    /// The visible length along `axis`, padding excluded.
    pub view: f32,
    /// The scroll applied.
    pub scroll: f32,
    /// The largest scroll, 0 when the content fits.
    pub max: f32,
}

impl ScrollRange {
    pub(crate) fn of(layout: &UiLayout, result: &UiLayoutResult) -> Self {
        let axis = usize::from(layout.direction != UiLayoutDirection::Row);
        ScrollRange {
            axis,
            view: (result.size[axis] - 2.0 * clean(layout.padding)).max(0.0),
            scroll: result.scroll,
            max: result.max_scroll,
        }
    }

    /// Whether there is anything to scroll. `fit` can leave a rounding residue in `max`, so a
    /// fitted group must not count as overflowing.
    pub(crate) fn overflows(&self) -> bool {
        self.max > 0.01
    }

    /// `scroll + delta` clamped to the range, so an infinite `delta` reaches an end; a NaN `delta`
    /// leaves the scroll as is.
    pub(crate) fn moved(&self, delta: f32) -> f32 {
        if delta.is_nan() {
            self.scroll
        } else {
            (self.scroll + delta).clamp(0.0, self.max)
        }
    }
}

/// A finite positive number, else 0.
pub(crate) fn clean(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

/// `L1617` for every `UiLayout`, `UiScrollBar`, `UiValue`, `UiSlider`, `UiValueStep`, `UiTooltip`
/// or `UiSpan` on an entity without what it needs, at `/entities/{i}/components/{Component}`, for a
/// `UiValueStep` whose target has no `UiValue`, at its `/target`, for a `UiSpan` on a laid-out child,
/// and for a `UiLayout.fit` on an axis the same entity's `UiSpan` sizes, at its `/fit`.
pub(crate) fn scene_ui_layout_diagnostics(scene: &Scene) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for (i, entity) in scene.entities.iter().enumerate() {
        let has = |component: &str| entity.components.iter().any(|(n, _)| n == component);
        let is_element = || {
            [
                "UiRect", "UiText", "UiList", "UiShape", "UiRadial", "UiGroup",
            ]
            .iter()
            .any(|component| has(component))
        };
        if has("UiTooltip") && !is_element() {
            out.push(
                Diagnostic::new(
                    code::UI_GROUP_IGNORED,
                    "this `UiTooltip` has no effect: its entity is no UI element".to_string(),
                )
                .with_path(format!("/entities/{i}/components/UiTooltip"))
                .with_help(
                    "add a `UiRect`, `UiText` or `UiGroup` beside it, or remove the `UiTooltip`; \
                     `ludion explain L1617`",
                ),
            );
        }
        span_diagnostics(scene, i, entity, &mut out);
        if has("UiLayout") && !has("UiGroup") {
            out.push(
                Diagnostic::new(
                    code::UI_GROUP_IGNORED,
                    "this `UiLayout` has no effect: its entity has no `UiGroup` to lay out"
                        .to_string(),
                )
                .with_path(format!("/entities/{i}/components/UiLayout"))
                .with_help("add a `UiGroup` or remove the `UiLayout`; `ludion explain L1617`"),
            );
        }
        if has("UiScrollBar") && !(has("UiGroup") && has("UiLayout")) {
            out.push(
                Diagnostic::new(
                    code::UI_GROUP_IGNORED,
                    "this `UiScrollBar` has no effect: its entity needs a `UiGroup` and a `UiLayout`"
                        .to_string(),
                )
                .with_path(format!("/entities/{i}/components/UiScrollBar"))
                .with_help(
                    "add the missing `UiGroup` or `UiLayout`, or remove the `UiScrollBar`; `ludion explain L1617`",
                ),
            );
        }
        if has("UiValue") && !has("UiGroup") {
            out.push(
                Diagnostic::new(
                    code::UI_GROUP_IGNORED,
                    "this `UiValue` has no effect: its entity has no `UiGroup`".to_string(),
                )
                .with_path(format!("/entities/{i}/components/UiValue"))
                .with_help("add a `UiGroup` or remove the `UiValue`; `ludion explain L1617`"),
            );
        }
        if has("UiSlider") && !(has("UiGroup") && has("UiValue")) {
            let missing = match (has("UiGroup"), has("UiValue")) {
                (false, false) => "no `UiGroup` and no `UiValue`",
                (false, true) => "no `UiGroup`",
                _ => "no `UiValue`",
            };
            out.push(
                Diagnostic::new(
                    code::UI_GROUP_IGNORED,
                    format!("this `UiSlider` has no effect: its entity has {missing}"),
                )
                .with_path(format!("/entities/{i}/components/UiSlider"))
                .with_help("add what is missing or remove the `UiSlider`; `ludion explain L1617`"),
            );
        }
        if let Some((_, button)) = entity.components.iter().find(|(n, _)| n == "UiValueStep") {
            // An index outside the scene is the reference check's to report.
            let target = button
                .get("target")
                .and_then(|t| t.get("index"))
                .and_then(serde_json::Value::as_u64)
                .and_then(|index| usize::try_from(index).ok())
                .and_then(|index| Some((index, scene.entities.get(index)?)));
            if let Some((index, target)) = target
                && !target.components.iter().any(|(n, _)| n == "UiValue")
            {
                let named = target
                    .name
                    .as_ref()
                    .map_or_else(String::new, |name| format!(" (`{name}`)"));
                out.push(
                    Diagnostic::new(
                        code::UI_GROUP_IGNORED,
                        format!(
                            "this `UiValueStep` steps nothing: its target, entity {index}{named}, \
                             has no `UiValue`"
                        ),
                    )
                    .with_path(format!("/entities/{i}/components/UiValueStep/target"))
                    .with_help(
                        "point `target` at the entity carrying the `UiValue`; `ludion explain L1617`",
                    ),
                );
            }
            if !is_element() {
                out.push(
                    Diagnostic::new(
                        code::UI_GROUP_IGNORED,
                        "this `UiValueStep` cannot be pressed: its entity is no UI element"
                            .to_string(),
                    )
                    .with_path(format!("/entities/{i}/components/UiValueStep"))
                    .with_help(
                        "add a `UiRect`, `UiText` or `UiGroup` beside it, or remove the \
                         `UiValueStep`; `ludion explain L1617`",
                    ),
                );
            }
        }
    }
    out
}

/// The `L1617`s of the `UiSpan` on `entity`, scene index `i`.
fn span_diagnostics(scene: &Scene, i: usize, entity: &SceneEntity, out: &mut Vec<Diagnostic>) {
    let value = |name: &str| {
        entity
            .components
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, value)| value)
    };
    let Some(span) = value("UiSpan") else {
        return;
    };
    let ignored = |message: &str, help: &str| {
        Diagnostic::new(code::UI_GROUP_IGNORED, message.to_string())
            .with_path(format!("/entities/{i}/components/UiSpan"))
            .with_help(format!("{help}; `ludion explain L1617`"))
    };
    let Some(group) = value("UiGroup") else {
        out.push(ignored(
            "this `UiSpan` has no effect: its entity has no `UiGroup` to stretch",
            "add a `UiGroup` or remove the `UiSpan`",
        ));
        return;
    };
    let laid = super::group::reference(group)
        .and_then(|at| scene.entities.get(at))
        .is_some_and(|outer| outer.components.iter().any(|(n, _)| n == "UiLayout"));
    if laid {
        out.push(ignored(
            "this `UiSpan` is ignored: the `UiLayout` of its group places it in a slot",
            "remove the `UiSpan` and size the child with `UiSlot.grow`",
        ));
        return;
    }
    let fit = value("UiLayout")
        .and_then(|layout| layout.get("fit"))
        .and_then(serde_json::Value::as_str);
    for (axis, fits) in [("x", "width"), ("y", "height")] {
        let spanned = span.get(axis).is_some_and(|insets| !insets.is_null());
        if spanned && fit.is_some_and(|fit| fit == fits || fit == "both") {
            out.push(
                Diagnostic::new(
                    code::UI_GROUP_IGNORED,
                    format!("this `UiLayout.fit` is ignored on {axis}: the `UiSpan` sizes it"),
                )
                .with_path(format!("/entities/{i}/components/UiLayout/fit"))
                .with_help("drop the `fit` or the span on that axis; `ludion explain L1617`"),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::Anchor;
    use crate::ui::resolve_ui_rect;
    use ludion_components::ui::UiLayoutFit;

    fn layout(
        direction: UiLayoutDirection,
        columns: u32,
        gap: f32,
        padding: f32,
        fit: UiLayoutFit,
    ) -> UiLayout {
        UiLayout {
            direction,
            columns,
            gap,
            padding,
            fit,
            scroll: 0.0,
            ..UiLayout::default()
        }
    }

    fn scrolled(mut layout: UiLayout, scroll: f32) -> UiLayout {
        layout.scroll = scroll;
        layout
    }

    fn overlaps(a: [f32; 4], b: [f32; 4]) -> bool {
        a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
    }

    fn inside(rect: [f32; 4], viewport: (u32, u32)) -> bool {
        rect[0] >= 0.0
            && rect[1] >= 0.0
            && rect[0] + rect[2] <= viewport.0 as f32
            && rect[1] + rect[3] <= viewport.1 as f32
    }

    #[test]
    fn card_grid_and_order_menu_hold_their_corners_across_aspects() {
        let grid = ui_layout(
            &layout(UiLayoutDirection::Grid, 6, 8.0, 12.0, UiLayoutFit::Both),
            [0.0, 0.0],
            &[[140.0, 180.0]; 24],
            &[],
        );
        assert_eq!(grid.size, [904.0, 768.0]);
        assert_eq!(grid.content, [880.0, 744.0]);
        assert_eq!(grid.slots[0], [12.0, 12.0, 140.0, 180.0]);
        assert_eq!(grid.slots[23], [752.0, 576.0, 140.0, 180.0]);
        assert!(grid.in_view.iter().all(|&shown| shown));

        let menu = ui_layout(
            &layout(UiLayoutDirection::Column, 1, 4.0, 12.0, UiLayoutFit::Both),
            [0.0, 0.0],
            &[[280.0, 48.0]; 5],
            &[],
        );
        assert_eq!(menu.size, [304.0, 280.0]);
        assert_eq!(menu.slots[4], [12.0, 220.0, 280.0, 48.0]);

        for (viewport, menu_x) in [((1920, 1080), 1592.0), ((2520, 1080), 2192.0)] {
            let grid_px = resolve_ui_rect(Anchor::TopLeft, [24.0, 24.0], grid.size, viewport);
            let menu_px = resolve_ui_rect(Anchor::BottomRight, [-24.0, -24.0], menu.size, viewport);
            assert_eq!(grid_px, [24.0, 24.0, 904.0, 768.0], "{viewport:?}");
            assert_eq!(menu_px, [menu_x, 776.0, 304.0, 280.0], "{viewport:?}");
            let card = grid.slots[23];
            assert_eq!(
                [grid_px[0] + card[0], grid_px[1] + card[1], card[2], card[3]],
                [776.0, 600.0, 140.0, 180.0]
            );
            assert!(inside(grid_px, viewport) && inside(menu_px, viewport));
            assert!(!overlaps(grid_px, menu_px));
        }

        let viewport = (3840, 2160);
        let grid_px = resolve_ui_rect(Anchor::TopLeft, [24.0, 24.0], grid.size, viewport);
        let menu_px = resolve_ui_rect(Anchor::BottomRight, [-24.0, -24.0], menu.size, viewport);
        assert_eq!(grid_px, [48.0, 48.0, 1808.0, 1536.0]);
        assert_eq!(menu_px, [3184.0, 1552.0, 608.0, 560.0]);
        assert!(inside(grid_px, viewport) && inside(menu_px, viewport));
        assert!(!overlaps(grid_px, menu_px));
    }

    #[test]
    fn a_fixed_width_column_stretches_slots_across_the_inner_width() {
        let result = ui_layout(
            &layout(UiLayoutDirection::Column, 1, 4.0, 12.0, UiLayoutFit::Height),
            [400.0, 100.0],
            &[[120.0, 48.0], [280.0, 48.0]],
            &[],
        );
        assert_eq!(result.size, [400.0, 124.0]);
        assert_eq!(
            result.slots,
            [[12.0, 12.0, 376.0, 48.0], [12.0, 64.0, 376.0, 48.0]]
        );
    }

    #[test]
    fn scroll_is_clamped_and_slots_outside_the_box_are_out_of_view() {
        let base = layout(UiLayoutDirection::Column, 1, 10.0, 10.0, UiLayoutFit::None);
        let children = [[280.0, 40.0]; 10];
        let result = ui_layout(
            &scrolled(base.clone(), 100.0),
            [300.0, 200.0],
            &children,
            &[],
        );
        assert_eq!(result.content, [280.0, 490.0]);
        assert_eq!(result.max_scroll, 310.0);
        assert_eq!(result.scroll, 100.0);
        for (slot, y, shown) in [
            (0, -90.0, false),
            (1, -40.0, false),
            (2, 10.0, true),
            (4, 110.0, true),
            (5, 160.0, true),
            (6, 210.0, false),
        ] {
            assert_eq!(result.slots[slot][1], y, "slot {slot}");
            assert_eq!(result.in_view[slot], shown, "slot {slot}");
        }

        let far = ui_layout(
            &scrolled(base.clone(), 1000.0),
            [300.0, 200.0],
            &children,
            &[],
        );
        assert_eq!(far.scroll, 310.0);
        assert_eq!(far.slots[9], [10.0, 150.0, 280.0, 40.0]);
        for bad in [-5.0, f32::NAN] {
            let result = ui_layout(&scrolled(base.clone(), bad), [300.0, 200.0], &children, &[]);
            assert_eq!(result.scroll, 0.0, "{bad}");
        }

        let fitted = UiLayout {
            fit: UiLayoutFit::Height,
            ..scrolled(base, 100.0)
        };
        let result = ui_layout(&fitted, [300.0, 200.0], &children, &[]);
        assert_eq!(result.max_scroll, 0.0);
        assert_eq!(result.scroll, 0.0);
    }

    #[test]
    fn fit_sizes_a_row_to_its_content_and_a_row_scrolls_along_x() {
        let children = [[50.0, 20.0], [70.0, 30.0], [30.0, 10.0]];
        let row = |fit| layout(UiLayoutDirection::Row, 1, 5.0, 4.0, fit);

        let wide = ui_layout(&row(UiLayoutFit::Width), [100.0, 100.0], &children, &[]);
        assert_eq!(wide.size, [168.0, 100.0]);
        assert_eq!(
            wide.slots,
            [
                [4.0, 4.0, 50.0, 92.0],
                [59.0, 4.0, 70.0, 92.0],
                [134.0, 4.0, 30.0, 92.0]
            ]
        );

        let both = ui_layout(&row(UiLayoutFit::Both), [100.0, 100.0], &children, &[]);
        assert_eq!(both.size, [168.0, 38.0]);
        assert!(both.slots.iter().all(|slot| slot[3] == 30.0));

        let tall = ui_layout(
            &scrolled(row(UiLayoutFit::Height), 20.0),
            [100.0, 50.0],
            &children,
            &[],
        );
        assert_eq!(tall.max_scroll, 68.0);
        assert_eq!(tall.scroll, 20.0);
        assert_eq!(tall.slots[0][0], -16.0);
    }

    #[test]
    fn a_grid_keeps_its_cell_width_and_clears_the_gutter_only_when_the_box_leaves_it_free() {
        let grid = layout(UiLayoutDirection::Grid, 4, 8.0, 0.0, UiLayoutFit::Width);
        let cells = [[100.0, 40.0]; 8];
        let gutter = 8.0;
        let bar_of = |size: [f32; 2]| [size[0] - gutter, 0.0, gutter, size[1]];
        let clear = |result: &UiLayoutResult| {
            let bar = bar_of(result.size);
            result.slots.iter().all(|&slot| !overlaps(slot, bar))
        };
        let fitted = lay_out(&grid, gutter, [0.0, 100.0], &cells, &[]);
        assert_eq!(fitted.size[0], 4.0 * 100.0 + 3.0 * 8.0 + gutter);
        assert!(clear(&fitted));
        assert!(fitted.slots.iter().all(|slot| slot[2] == 100.0));

        let fixed = UiLayout {
            fit: UiLayoutFit::None,
            ..grid.clone()
        };
        let free = lay_out(
            &fixed,
            gutter,
            [4.0 * 100.0 + 3.0 * 8.0 + gutter, 100.0],
            &cells,
            &[],
        );
        assert!(clear(&free));
        assert!(free.slots.iter().all(|slot| slot[2] == 100.0));

        let full = lay_out(
            &fixed,
            gutter,
            [4.0 * 100.0 + 3.0 * 8.0, 100.0],
            &cells,
            &[],
        );
        assert!(full.slots.iter().all(|slot| slot[2] == 100.0));
        assert!(!clear(&full), "cells that fill the box sit under the bar");
    }

    #[test]
    fn edges_no_children_partial_rows_mixed_cells_and_bad_numbers() {
        let empty = ui_layout(
            &layout(UiLayoutDirection::Column, 1, 4.0, 6.0, UiLayoutFit::Both),
            [100.0, 100.0],
            &[],
            &[],
        );
        assert_eq!(empty.size, [12.0, 12.0]);
        assert_eq!(empty.content, [0.0, 0.0]);
        assert!(empty.slots.is_empty() && empty.in_view.is_empty());

        let seven = ui_layout(
            &layout(UiLayoutDirection::Grid, 3, 0.0, 0.0, UiLayoutFit::Both),
            [0.0, 0.0],
            &[[10.0, 10.0]; 7],
            &[],
        );
        assert_eq!(seven.content, [30.0, 30.0]);
        assert_eq!(seven.slots[6], [0.0, 20.0, 10.0, 10.0]);

        let mixed = ui_layout(
            &layout(UiLayoutDirection::Grid, 2, 2.0, 0.0, UiLayoutFit::Both),
            [0.0, 0.0],
            &[[10.0, 40.0], [30.0, 5.0], [20.0, 20.0]],
            &[],
        );
        assert_eq!(mixed.content, [62.0, 82.0]);
        assert_eq!(
            mixed.slots,
            [
                [0.0, 0.0, 30.0, 40.0],
                [32.0, 0.0, 30.0, 40.0],
                [0.0, 42.0, 30.0, 40.0]
            ]
        );

        let children = [[10.0, 10.0], [20.0, 20.0]];
        let zero = ui_layout(
            &layout(UiLayoutDirection::Grid, 0, 0.0, 0.0, UiLayoutFit::Both),
            [0.0, 0.0],
            &children,
            &[],
        );
        let one = ui_layout(
            &layout(UiLayoutDirection::Grid, 1, 0.0, 0.0, UiLayoutFit::Both),
            [0.0, 0.0],
            &children,
            &[],
        );
        assert_eq!(zero, one);

        let clean = ui_layout(
            &layout(UiLayoutDirection::Column, 1, 0.0, 0.0, UiLayoutFit::Both),
            [0.0, 0.0],
            &[[0.0, 0.0], [10.0, 20.0], [0.0, 0.0]],
            &[],
        );
        for bad in [-3.0, f32::NAN, f32::INFINITY] {
            let dirty = ui_layout(
                &layout(UiLayoutDirection::Column, 1, bad, bad, UiLayoutFit::Both),
                [bad, bad],
                &[[bad, -1.0], [10.0, 20.0], [f32::NAN, bad]],
                &[],
            );
            assert_eq!(dirty, clean, "{bad}");
        }

        let ordered = ui_layout(
            &layout(UiLayoutDirection::Column, 1, 0.0, 0.0, UiLayoutFit::Both),
            [0.0, 0.0],
            &[[5.0, 30.0], [5.0, 10.0], [5.0, 20.0]],
            &[],
        );
        let ys: Vec<f32> = ordered.slots.iter().map(|slot| slot[1]).collect();
        assert_eq!(ys, [0.0, 30.0, 40.0]);
        assert_eq!(ordered.slots[0][3], 30.0);
    }

    #[test]
    fn a_fitted_layout_can_leave_a_float_residue_that_is_not_overflow() {
        let fitted = UiLayout {
            gap: 0.1,
            padding: 7.7,
            fit: UiLayoutFit::Both,
            ..UiLayout::default()
        };
        let result = ui_layout(&fitted, [10.0, 10.0], &[[190.7, 17.17]; 3], &[]);
        assert!(result.max_scroll > 0.0, "{}", result.max_scroll);
        assert!(!ScrollRange::of(&fitted, &result).overflows());
    }

    #[test]
    fn a_gutter_grows_a_fitted_cross_axis_and_narrows_the_rows() {
        let children = [[100.0, 40.0]; 3];
        let fitted = layout(UiLayoutDirection::Column, 1, 4.0, 6.0, UiLayoutFit::Both);
        let plain = lay_out(&fitted, 0.0, [0.0, 0.0], &children, &[]);
        let barred = lay_out(&fitted, 12.0, [0.0, 0.0], &children, &[]);
        // The cross axis (x for a column) grows by the gutter; the scroll axis does not.
        assert_eq!(barred.size, [plain.size[0] + 12.0, plain.size[1]]);
        assert_eq!(barred.content, plain.content);
        assert_eq!(barred.slots, plain.slots);

        let open = layout(UiLayoutDirection::Column, 1, 4.0, 6.0, UiLayoutFit::None);
        let plain = lay_out(&open, 0.0, [200.0, 100.0], &children, &[]);
        let barred = lay_out(&open, 12.0, [200.0, 100.0], &children, &[]);
        assert_eq!(barred.size, plain.size);
        for (a, b) in plain.slots.iter().zip(&barred.slots) {
            assert_eq!([b[0], b[1], b[3]], [a[0], a[1], a[3]]);
            assert_eq!(b[2], a[2] - 12.0);
        }

        let row = layout(UiLayoutDirection::Row, 1, 0.0, 0.0, UiLayoutFit::None);
        let plain = lay_out(&row, 0.0, [200.0, 100.0], &children, &[]);
        let barred = lay_out(&row, 12.0, [200.0, 100.0], &children, &[]);
        assert_eq!(barred.slots[0][3], plain.slots[0][3] - 12.0);
        assert_eq!(barred.slots[0][2], plain.slots[0][2]);
    }

    #[test]
    fn no_gutter_is_ui_layout() {
        for direction in [
            UiLayoutDirection::Column,
            UiLayoutDirection::Row,
            UiLayoutDirection::Grid,
        ] {
            for fit in [UiLayoutFit::None, UiLayoutFit::Both] {
                let l = scrolled(layout(direction, 3, 3.7, 5.1, fit), 17.3);
                let children = [[41.3, 17.7], [9.1, 30.0], [12.0, 12.5], [7.7, 8.8]];
                assert_eq!(
                    lay_out(&l, 0.0, [120.0, 60.0], &children, &[]),
                    ui_layout(&l, [120.0, 60.0], &children, &[])
                );
            }
        }
    }

    /// A row's slots as `[x, width]`.
    fn spans(result: &UiLayoutResult) -> Vec<[f32; 2]> {
        result.slots.iter().map(|s| [s[0], s[2]]).collect()
    }

    #[test]
    fn grow_shares_the_leftover_after_gap_and_padding_equally() {
        let row = layout(UiLayoutDirection::Row, 1, 8.0, 12.0, UiLayoutFit::None);
        let result = ui_layout(&row, [400.0, 88.0], &[[1.0, 64.0]; 3], &[1.0; 3]);
        assert_eq!(
            result.slots,
            [
                [12.0, 12.0, 120.0, 64.0],
                [140.0, 12.0, 120.0, 64.0],
                [268.0, 12.0, 120.0, 64.0]
            ]
        );
        assert_eq!(result.content[0], 376.0);
        assert_eq!((result.max_scroll, result.scroll), (0.0, 0.0));
    }

    #[test]
    fn grow_weights_fixed_and_fill_children() {
        let row = layout(UiLayoutDirection::Row, 1, 0.0, 0.0, UiLayoutFit::None);
        let children = [[10.0, 10.0]; 2];
        let weighted = ui_layout(&row, [110.0, 10.0], &children, &[2.0, 1.0]);
        assert_eq!(spans(&weighted), [[0.0, 70.0], [70.0, 40.0]]);
        let fill = ui_layout(&row, [100.0, 10.0], &[[30.0, 10.0]; 2], &[0.0, 1.0]);
        assert_eq!(spans(&fill), [[0.0, 30.0], [30.0, 70.0]]);
        // Missing and unusable weights are 0.
        for bad in [f32::NAN, f32::INFINITY, -1.0] {
            let result = ui_layout(&row, [100.0, 10.0], &[[30.0, 10.0]; 3], &[bad, 1.0]);
            assert_eq!(
                spans(&result),
                [[0.0, 30.0], [30.0, 40.0], [70.0, 30.0]],
                "{bad}"
            );
        }
    }

    #[test]
    fn grow_shares_a_column_along_y() {
        let column = layout(UiLayoutDirection::Column, 1, 10.0, 0.0, UiLayoutFit::None);
        let result = ui_layout(&column, [50.0, 210.0], &[[20.0, 40.0]; 2], &[1.0; 2]);
        assert_eq!(
            result.slots,
            [[0.0, 0.0, 50.0, 100.0], [0.0, 110.0, 50.0, 100.0]]
        );
    }

    #[test]
    fn grow_does_nothing_on_a_fitted_or_overflowing_axis_or_a_grid() {
        let children = [[60.0, 20.0]; 3];
        for (l, size) in [
            (
                layout(UiLayoutDirection::Row, 1, 4.0, 6.0, UiLayoutFit::Width),
                [500.0, 40.0],
            ),
            (
                scrolled(
                    layout(UiLayoutDirection::Row, 1, 4.0, 6.0, UiLayoutFit::None),
                    30.0,
                ),
                [100.0, 40.0],
            ),
            (
                layout(UiLayoutDirection::Grid, 2, 4.0, 6.0, UiLayoutFit::None),
                [500.0, 400.0],
            ),
        ] {
            assert_eq!(
                ui_layout(&l, size, &children, &[1.0; 3]),
                ui_layout(&l, size, &children, &[]),
                "{l:?}"
            );
        }
    }

    #[test]
    fn a_gutter_does_not_change_the_main_axis_leftover() {
        let column = layout(UiLayoutDirection::Column, 1, 4.0, 6.0, UiLayoutFit::None);
        let children = [[100.0, 40.0]; 2];
        let plain = lay_out(&column, 0.0, [200.0, 200.0], &children, &[1.0; 2]);
        let barred = lay_out(&column, 12.0, [200.0, 200.0], &children, &[1.0; 2]);
        assert_eq!(barred.content[1], plain.content[1]);
        for (a, b) in plain.slots.iter().zip(&barred.slots) {
            assert_eq!([b[1], b[3]], [a[1], a[3]]);
        }
    }
}
