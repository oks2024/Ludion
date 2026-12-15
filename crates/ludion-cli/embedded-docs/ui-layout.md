---
description: UiLayout: a UiGroup that places its children in a column, row or grid, with fit and scroll
---

# UI layout

**Scope:** a menu, an inventory grid, a scrolling list: a `UiGroup` that places its direct children in slots instead of each child carrying its own offset. The group itself is `ludion docs ui-groups`; anchors and the canvas are `ludion docs screen-ui`.

## The loop

Put a `UiLayout` beside a `UiGroup`, give each child `group: <that entity>` as usual, then `ludion check-scene` and `ludion render`. Extract and `ludion::math::ui_hit` place the children from one call to `ludion::math::ui_layout` every frame (`ui_layout(layout, group_size, children, grow)`, one `UiSlot.grow` per child in `grow`; `&[]` grows nothing), so what draws and what hits share one slot; nothing is stored between frames. A `UiLayout` on an entity without a `UiGroup` does nothing (`L1617`).

## Format

| field | default | meaning |
| --- | --- | --- |
| `direction` | `column` | `column` (top to bottom), `row` (left to right) or `grid` (row-major) |
| `columns` | `1` | cells per row of a `grid`, at least 1; `0` is `L1623` on a `grid`, ignored by `row` and `column` |
| `gap` | `0` | canvas units between neighbouring slots, both axes; finite and `>= 0` (`L1623`) |
| `padding` | `0` | uniform inset of the group box before the first slot; finite and `>= 0` (`L1623`) |
| `fit` | `none` | `width`, `height` or `both`: on that axis the group's size becomes content + 2 × padding, replacing `UiGroup.size` |
| `scroll` | `0` | canvas units the slots move back along the scroll axis; finite (`L1623`) |
| `wheel_step` | `40` | canvas units per mouse-wheel notch on a clipped, overflowing group; `0` opts out; finite and `>= 0` (`L1623`). See `ludion docs ui-scroll` |

A card grid with an order menu, both pinned to corners at any aspect:

```yaml
entities:
  - name: grid
    components:
      UiGroup: { anchor: top_left, offset: [24, 24] }
      UiLayout: { direction: grid, columns: 6, gap: 8, padding: 12, fit: both }
  - name: card-0
    components:
      UiGroup: { size: [140, 180], group: { index: 0, generation: 0 } }   # 24 cards
  - name: card-0-backdrop
    components:
      UiRect: { fill_group: true, group: { index: 1, generation: 0 }, color: [0.1, 0.1, 0.15, 0.9] }
```

A child's place among its siblings and its share of spare room come from an optional `UiSlot` on the child (no `UiSlot` counts as `order: 0`, `grow: 0`):

```yaml
      UiSlot: { order: 3, grow: 1 }   # lower order is an earlier slot (negative allowed); grow: weight
```

A bar of equal buttons at any width is a row stretched between two insets (`UiSpan`, `ludion docs ui-groups`) whose buttons share it by `grow`:

```yaml
      UiGroup: { anchor: bottom_left, offset: [0, -24], size: [1, 64] }   # the bar, entity 0
      UiSpan: { x: [24, 320] }
      UiLayout: { direction: row, gap: 8 }
      # each of nine buttons:
      UiGroup: { size: [1, 64], group: { index: 0, generation: 0 } }
      UiSlot: { grow: 1 }
```

At 1920×1080 the bar is 1576 wide and each button (1576 − 8 × 8 − 9 × 1) / 9 + 1 = 168.

The grid is 904 × 768 (6 × 140 + 5 × 8 + 24 wide); at 1920×1080 card 23 draws at `[776, 600, 140, 180]`, and the same at 2520×1080 because the grid is pinned top-left.

## Rules

- **Slots.** Content packs from the top-left of the group box inset by `padding`. `column`: each slot spans the inner width and the child's height. `row`: the transpose. `grid`: uniform cells of the widest child × the tallest child. To centre a panel, `fit` it and anchor the group.
- **Grow** (`row` and `column` only; `grid` ignores it). The leftover is the inner main length minus the packed content (padding and gaps excluded; a scroll-bar gutter is on the cross axis), shared by `grow` weight on top of each child's own size: give equal buttons the same main-axis `size` (e.g. `1`) and `grow: 1`. With no leftover, children pack as before (overflow, scroll); nothing shrinks, collapsed children take no share, and a grown axis has no scroll. A grown `UiRect` (not `fill`/`fill_group`) or nested `UiGroup` takes the slot's main length, and that group is not fitted on that axis; text and lists keep their size and anchor in the slot, as do a `UiShape` or `UiRadial` on the same entity. `grow` is finite and `>= 0` (`L1623`).
- **Span on a child.** A `UiSpan` on a laid-out child is ignored (`L1617`), because the slot places it: use `grow`.
- **A child resolves inside its slot** exactly as it would inside a group box, so its own `anchor` and `offset` align it there: a `[60, 20]` rect with `anchor: top_right` sits flush right in a 100-wide slot.
- **Which children.** An entity whose `UiRect`, `UiText`, `UiList` or `UiGroup` names the group in `group`; several of those on one entity are one slot, sized by their component-wise maximum. Order is `UiSlot.order` ascending (absent → `0`), ties by ascending entity id. Entity ids follow scene file order for authored entities, but at runtime a spawn reuses the last freed index, so a card spawned after a despawn lands in the freed card's place, not at the end: give runtime-spawned children a `UiSlot` when order matters. A `UiSlot` on an entity no laid-out group places does nothing, silently.
- **Sizes are authored, never tweened,** so a pop-in does not reflow its neighbours: a rect's `size`, a text's drawn block (after `wrap_width`), a list's text block (its background still inflates past the slot by its `padding`), a nested group's `size` or its fitted size. Nested fitted layouts size deepest first.
- **Collapse.** A child that draws nothing — `visible: false`, empty text, an empty list, a zero size, a despawned entity — takes no slot and no gap.
- **Not laid out**, placed against the group box as before: a `fill`/`fill_group` rect naming the group (the panel's backdrop; the same entity's text or list naming another laid-out group still takes a slot there), an entity with a `UiWorldAnchor`, and every `UiShape` and `UiRadial` (wrap one in a card group to lay it out).
- **Scroll.** The axis is x for `row`, y for `column` and `grid`. The applied value is clamped to `[0, max(0, content − inner)]` when drawn, never reported. A fitted scroll axis has nothing to scroll.
- **Scroll bar.** A `UiScrollBar` reserves `width + gap` inside the padding on the scroll axis's far side, overflow or not; the public `ui_layout` does not know it. See `ludion docs ui-scroll`.
- **Clip culling.** Under a group with a `clip`, a slot that does not overlap the group box (touching an edge from outside counts as out) is neither drawn nor hit; partly visible slots draw cut by the clip. Without a clip every slot draws, scrolled or not.
- The group's `scale`, `rotation`, `opacity` and `visible` apply to laid-out children like any grouped element.

## Gotchas

- A grid cell is the largest child on each axis, so one oversized card widens every column. Under a `UiScrollBar` a fixed-size grid whose cells fill the box puts its last column under the bar: leave the bar's `width + gap` free, or use `fit: width` (`ludion docs ui-scroll`).
- A size `UiTween` on a laid-out card grows it past its slot over its neighbours: slots use authored sizes and the layout does not reflow.
- `fit` replaces only the fitted axis; on the other axis `UiGroup.size` (and its size tween) still holds, and a `column` stretches its slots across it.
- Slots grow by weight in `row` and `column`; there is no shrink, wrap, per-child alignment or `grid` grow. Controller focus and stick navigation across laid-out panels are `ludion docs ui-focus`.

## Next

- `ludion docs ui-groups` — the group box, `UiSpan`, clip and hit-testing.
- `ludion docs screen-ui` — anchors, the canvas, `order`.
- `ludion docs ui-focus` — a controller cursor across laid-out panels, with scroll following focus.
- `ludion docs ui-pointer` — the mouse over laid-out panels: topmost hit, clicks, a consumed flag.
- `ludion docs ui-scroll` — the mouse wheel scrolling them.
- `ludion docs ui-value` — a slider or a stepper in a laid-out panel.
- `crates/ludion/examples/ui_layout.rs` — the card grid and order menu, printed at 16:9 and 21:9.
- `crates/ludion/examples/ui_bar.rs` — the bar of equal buttons beside a corner panel, at 16:9, 21:9 and 4:3.
