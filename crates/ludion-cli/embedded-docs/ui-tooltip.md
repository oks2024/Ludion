---
description: Tooltips: a text or a shared panel on an element, on hover or focus, timed and placed for you
---

# UI tooltips

**Scope:** the text or panel beside a UI element under a resting mouse or the key or pad focus. The cursor and its input steps are `ludion docs ui-pointer` and `ludion docs ui-focus`; string tables are `ludion docs localization`.

## The loop

1. Put `UiTooltip` on an element and `UiTooltipView` on the cursor. Without the view a cursor shows none.

```yaml
  - name: map_button
    components:
      UiRect:
        anchor: top_right
        offset:
          - -24.0
          - 24.0
        size:
          - 40.0
          - 40.0
      UiTooltip:
        text: Open the map
  - name: cursor
    components:
      UiFocus: {}
      UiTooltipView: {}
```

2. Call `ui_tooltip_step` once per tick per cursor, after `ui_focus_step`, `ui_pointer_step` and the systems that write tooltip text:

```rust
fn menu_system(world: &mut World, ctx: &SystemCtx) {
    let Some(input) = world.resource::<InputState>() else {
        return;
    };
    let extent = world.resource::<RenderExtent>().map_or((1920, 1080), |e| e.size());
    let nav = UiFocusNav::from_input(input);
    let pointer = UiPointer::from_input(input, extent);
    let cursors: Vec<EntityId> = world.query_ids::<(&UiFocus,)>().map(|(id, _)| id).collect();
    for cursor in cursors {
        ui_focus_step(world, cursor, nav, ctx.time.rate());
        ui_pointer_step(world, cursor, pointer, ctx.time);
        ui_tooltip_step(world, cursor, ctx.time);
    }
}
```

The engine draws it. The result is `source` (the element whose tooltip is up) and `changed` (it differs from before). A mouse-only cursor needs no `UiFocus` and no focus step.

3. To see one in a still `ludion render`, author the state: `UiTooltipState` on the cursor, with `source` (an entity reference) and `shown: true`.

The copyable whole, by mouse and pad, is `crates/ludion/examples/ui_tooltip.rs` (`cargo run -p ludion --example ui_tooltip`): settings with texts, a grid sharing one card.

## Format

`UiTooltip`, on an element (`UiRect`, `UiText`, `UiList`, `UiShape`, `UiRadial` or `UiGroup`, else `L1617`):

| field | default | meaning |
| --- | --- | --- |
| `text` | `""` | the text; empty shows nothing |
| `key`, `args` | none | a string-table key and its `{name}` values |
| `panel` | none | a `UiGroup` shown instead of a text (below) |

`UiTooltipView`, on the cursor. Lengths are canvas units, delays seconds, colours linear RGBA; a bad number is `L1637`:

| field | default | meaning |
| --- | --- | --- |
| `delay` | `0.5` | the wait under the mouse |
| `focus_delay` | `0.5` | the wait under the keys or pad |
| `next_delay` | `0.1` | the wait just after another tooltip |
| `side` | `above` | preferred side: `above`, `below`, `left`, `right` |
| `gap` | `8` | between element and box |
| `wrap_width` | `420` | widest text row; `0` is no wrap |
| `font`, `size` | none, `20` | face (`ludion docs fonts`) and glyph cell height |
| `color` | white | text |
| `background` | `[0.02, 0.02, 0.03, 0.95]` | box; alpha `0` draws none |
| `padding`, `corner_radius` | `10`, `4` | the box around the text |
| `stroke` | none | `{ width, color }` outline, written as a block map |

`UiTooltipState`, engine-written and hashed, beside the view: `source`, `due`, `shown`, `panel`, `hid`, `by_focus`, `interrupt`. `source` is the element up or awaited, so it stays set while nothing is drawn (waiting, after a press, an empty text): trust the step's result, whose `source` is none unless the tooltip is up, or read `shown` too. Neither promises pixels: an element clipped away, faded out or off screen draws none. Write only `by_focus`.

## Panels

Use `text` for words in one style, a `panel` for anything laid out (an item card, a key picture): a top-level `UiGroup` of its own, authored `visible: false`, with its children in it.

```yaml
  - name: item_card
    components:
      UiGroup:
        size:
          - 200.0
          - 112.0
        visible: false
  - name: slot
    components:
      UiRect:
        size:
          - 64.0
          - 64.0
      UiTooltip:
        panel:
          index: 0 # the scene's first entity, `item_card`
          generation: 0
```

- **Never written.** It stays `visible: false` to everything but drawing, so it takes no pointer, focus or wheel. Hidden children stay hidden.
- **Filling.** The game writes its content when the step reports a new source, in the same tick: `if result.changed && let Some(source) = result.source`. Content that changes under a resting mouse reports nothing: write it again then. Switching a tooltip to a panel while it is up reports no change either: fill the card where you switch.
- **Sharing.** Many elements may name one panel. Between neighbours the card leaves for `next_delay` and returns with the new content; at `0` it changes in place.
- **Two cursors** sharing a panel: the tooltip that came up last owns it (within a tick, the cursor stepped last). The other's step reports none, and its tooltip stays away until it comes up again, as the card holds the owner's content. Players who read at the same time need a panel each.
- **Placement.** The box is the panel's `UiGroup` box this frame (fitted, scaled, the bounds of a rotated one), placed as a text is; its own `anchor` and `offset` do not count, nor does an `offset` tween. Children outside the box draw but do not count. Of the view, only `side`, `gap` and the delays apply.
- **Refused** (`L1638`, at the scene check and once per element in play), showing nothing: a panel that is dead, of the other kind (sim or presentation), without a `UiGroup`, with a `group`, the element or a `group` ancestor of it, carrying `UiFocusable`, `UiFocusGroup` or `UiWorldAnchor`, or `visible: true` (also when `visible` is absent).
- **Both** a `panel` and a `text` or `key` is `L1637`; a live write that sets both shows the panel.

## Rules

**Which element.** The focused one after key or pad input (`by_focus`), else the hovered one (for the mouse, none while the cursor is outside the window). Keys or pad take over on a direction, a shoulder or Tab panel change, or `activate` on a focused item; the mouse on a hovered-element change, its button or a taken wheel. A still mouse takes nothing back.

- A game's write of `UiFocusState.focused`, and the focus a menu opens with, are not input. A pad player gets the new item's tooltip after `focus_delay`; a mouse player keeps the hovered one; a fresh cursor shows none for the focused item until the first input. To have it follow the focus, write `by_focus: true` (insert the state if absent). The mouse still takes it back when the hovered element changes, as when the menu appears under it.
- Up the `group` chain from that element, the **nearest** `UiTooltip` of the cursor's kind (sim or presentation) wins, so a label in a button shows the button's. An **empty** one mutes those above it. The element must be visible, and every group above it. Disabled and locked controls have them too.

**Timing.** Waits count the sim's real ticks, so they run over a held `GameClock`. `0` shows on the same tick. Moving on while one is up, or within the full delay (`delay` or `focus_delay`) of one going away, waits `next_delay`; a press or a wheel the UI takes closes that window.

**What hides it.**

- Another element or none, a hidden or despawned one, or a removed `UiTooltip` or view.
- A press, hold or release of the mouse button, on UI or not, until the element changes: the player is acting, not reading. So a drag on a slider hides it, while a pad changing that value keeps it, with its text updating.
- A wheel the UI takes: the full wait starts again.
- `activate` keeps it. If it opens a panel under a resting mouse, the hovered element changes and the mouse takes the tooltip.

**Text.** A change shows in place, with no new wait; a refused panel hides like an empty text. Empty text hides it at once; text that returns after the wait shows at once. A key in no locale shows nothing (`L5133`). The step resolves the `key` of the tooltip it is on, so one spawned, replaced or re-keyed in play, sim or presentation, shows its string that tick. `set_text_args` replaces the whole map of every keyed text on the entity, so for a label with a tooltip pass the names of both.

**Placement.** Centred beside the visible part of the element, on the first side the box and `gap` fit: `side`, its opposite, then the other two. It is then clamped onto the screen. Nothing is remembered: growing text keeps its side until it no longer fits, shrinking text may return to `side`.

- With no side free (a very large element) the box lies over it, against the screen edge of `side`, or the opposite edge if the mouse that raised it would be inside.
- Text wider than the screen wraps to it, also with `wrap_width: 0`. A box still too large starts at the left or top edge.

**Drawing.** Above every element whatever its `order`; a `ScreenEffect` above all of them filters it too. A full-screen `UiRect` fade does not cover it while the step runs. Two cursors show two (but see one panel, above), each in its own style, later entity ids on top and presentation over sim. It is never picked.

- An element faded to opacity exactly `0` (its group chain or its own tween) loses its tooltip, which does not fade with it. An authored alpha of `0` keeps it, so an invisible hotspot works.
- With display interpolation, a world-anchored element's tooltip moves once per tick while clamped or while the screen cuts the element.

## Gotchas

- **Leaving a menu.** The hover and focus are believed as last written. A game that stops calling the pointer step (an aim mode) stops the tooltip step too, or hides the element. A cursor whose tooltip step stops draws none from the next tick, though its state stays; it is back if the step resumes. Under `sim.pause` no tick runs and it stays.
- A presentation cursor stepped from a sim system reports `L1627` once and does nothing.
- `ludion check-scene` checks a tooltip's characters against the face of the first `UiTooltipView` in the scene (`L1256`).
- Limits: none for the lines of a `UiList` or the items of a `UiRadial` (a tooltip on the list covers the whole list); no styled runs in the text; it does not follow the pointer; a panel is not interactive; the show is not animated; no touch.

## Next

- `ludion docs ui-pointer` — hover, press and the wheel.
- `ludion docs ui-focus` — the pad cursor and panels.
- `ludion docs components-ui` — every UI component.
