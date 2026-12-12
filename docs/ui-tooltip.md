---
description: Text tooltips: UiTooltip on an element, shown on hover or focus, timed and placed for you
---

# UI tooltips

**Scope:** the text beside a UI element that the mouse rests on, or that the keys or pad focus. The cursor and its input steps are `ludion docs ui-pointer` and `ludion docs ui-focus`; string tables are `ludion docs localization`.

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

The engine draws it. The result is `source` (the element whose tooltip is up) and `changed`. A mouse-only cursor needs no `UiFocus` and no focus step.

3. To see one in a still `ludion render`, author the state: `UiTooltipState` on the cursor, with `source` (an entity reference) and `shown: true`.

## Format

`UiTooltip`, on an element (`UiRect`, `UiText`, `UiList`, `UiShape`, `UiRadial` or `UiGroup`, else `L1617`):

| field | default | meaning |
| --- | --- | --- |
| `text` | `""` | the text; empty shows nothing |
| `key`, `args` | none | a string-table key and its `{name}` values |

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

`UiTooltipState`, engine-written and hashed, beside the view: `source`, `due`, `shown`, `hid`, `by_focus`, `interrupt`. `source` is the element up or awaited, so it stays set while nothing is drawn (waiting, after a press, an empty text): trust the step's result, whose `source` is none unless the tooltip is up, or read `shown` too. Write only `by_focus`.

## Rules

**Which element.** The focused one if the last input was the keys or pad (`by_focus`), else the hovered one. The keys or pad take over when a direction fires, a shoulder or Tab changes panel or `activate` is pressed with a focused item; the mouse takes over when the hovered element changes, the button is used or the wheel is taken. A still mouse takes nothing back.

- A game's write of `UiFocusState.focused`, and the focus a menu opens with, are not input. A pad player gets the new item's tooltip after `focus_delay`; a mouse player keeps the hovered one; a fresh cursor shows none for the focused item until the first input. To have it follow the focus, write `by_focus: true` (insert the state if the cursor has none). The mouse still takes it back when the hovered element changes, as when the menu appears under it.
- Up the `group` chain from that element, the **nearest** `UiTooltip` of the cursor's kind (sim or presentation) wins, so a label in a button shows the button's. An **empty** one mutes those above it. The element must be visible, and every group above it. Disabled and locked controls have tooltips like any other.

**Timing.** Waits count the sim's real ticks, so they run over a held `GameClock`. `0` shows on the same tick. Moving on while one is up, or within the full delay (`delay` or `focus_delay`) of one going away, waits `next_delay`; a press or a wheel the UI takes closes that window.

**What hides it.**

- Another element or none, a hidden or despawned one, or a removed `UiTooltip` or view.
- A press, hold or release of the mouse button, on UI or not, until the element changes: the player is acting, not reading. So a drag on a slider hides it, while a pad changing that value keeps it, with its text updating.
- A wheel the UI takes: the full wait starts again.
- `activate` keeps it. If it opens a panel under a resting mouse, the hovered element changes and the mouse takes the tooltip.

**Text.** A change shows in place, with no new wait. Empty text hides it at once; text that returns after the wait shows at once. A key in no locale shows nothing (`L5133`). The step resolves the `key` of the tooltip it is on, so one spawned, replaced or re-keyed in play, sim or presentation, shows its string that tick. `set_text_args` replaces the whole map of every keyed text on the entity, so for a label with a tooltip pass the names of both.

**Placement.** Centred beside the visible part of the element, on the first side the box and `gap` fit: `side`, its opposite, then the other two. It is then clamped onto the screen. Nothing is remembered: growing text keeps its side until it no longer fits, shrinking text may return to `side`.

- With no side free (a very large element) the box lies over it, against the screen edge of `side`, or the opposite edge if the mouse that raised it would be inside.
- Text wider than the screen wraps to it, also with `wrap_width: 0`. A box still too large starts at the left or top edge.

**Drawing.** Above every element whatever its `order`; a `ScreenEffect` above all of them filters it too. A full-screen `UiRect` fade does not cover it while the step runs. Two cursors show two, each in its own style, later entity ids on top and presentation over sim. It is never picked.

- An element faded to opacity exactly `0` (its group chain or its own tween) loses its tooltip, which does not fade with it. An authored alpha of `0` keeps it, so an invisible hotspot works.
- With display interpolation, the tooltip of a world-anchored element moves once per tick while it is clamped or the screen edge cuts its element.

## Gotchas

- **Leaving a menu.** The hover and focus are believed as last written. A game that stops calling the pointer step (an aim mode) stops the tooltip step too, or hides the element. A cursor whose tooltip step stops draws none from the next tick, though its state stays; it is back if the step resumes. Under `sim.pause` no tick runs and it stays.
- A presentation cursor stepped from a sim system reports `L1627` once and does nothing.
- `ludion check-scene` checks a tooltip's characters against the face of the first `UiTooltipView` in the scene (`L1256`).
- Limits: none for the lines of a `UiList` or the items of a `UiRadial` (a tooltip on the list covers the whole list); no styled runs in the text; it does not follow the pointer; no touch.

## Next

- `ludion docs ui-pointer` — hover, press and the wheel.
- `ludion docs ui-focus` — the pad cursor and panels.
- `ludion docs components-ui` — every UI component.
