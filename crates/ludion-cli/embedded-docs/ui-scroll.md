---
description: UI wheel scrolling: which layout group a mouse wheel moves, wheel_step, hand-over, wheel_consumed
---

# UI wheel scrolling

**Scope:** a long list or grid the mouse wheel and a trackpad scroll, with no code to move `UiLayout.scroll`, and a world camera zoom that skips a wheel UI took. The panel is `ludion docs ui-layout`, the pointer step `ludion docs ui-pointer`, scroll following a pad's focus `ludion docs ui-focus`.

## The loop

1. A **scroller** is a `UiGroup` with a `clip` (not `none`) and a `UiLayout` whose content overflows on its scroll axis (y for `column` and `grid`, x for `row`). `wheel_step` is `40` by default, so a clipped, overflowing layout scrolls with no further field.
2. Call `ui_pointer_step` once per tick per cursor, as for the mouse (`ludion docs ui-pointer`), with `UiPointer::from_input(input, extent)`. It fills `UiPointer.wheel` and writes the scroll: there is nothing else to write.
3. Skip a world wheel (a camera zoom) when UI took it:

```rust
let r = ui_pointer_step(world, cursor, pointer, ctx.time);
if !r.wheel_consumed {
    zoom += pointer.wheel[1]; // the wheel was over no scroller
}
```

`crates/ludion/examples/ui_scroll.rs` is the copyable whole: a clipped list of 200 rows, a scripted wheel to its end and past it, a zoom that moves only off the list, a page by key (`cargo run -p ludion --example ui_scroll`).

## Format

| field | default | meaning |
| --- | --- | --- |
| `UiLayout.wheel_step` | `40` | canvas units scrolled per wheel notch; `0` opts the group out; not finite or negative is `L1623` |
| `UiPointer.wheel` | `[0, 0]` | the tick's wheel in notches; positive `y` moves the content down (towards the start), so a wheel towards the user scrolls to the end |
| `UiPointerState.wheel_consumed` | `false` | a scroller took the wheel this tick (result and state field, hashed) |

## Rules

- **Innermost that can move.** Each axis goes to the innermost scroller under the pointer that can still move that way. At an end it hands over to the next scroller outward, in either direction; the hand-over is stateless, every tick starts again from the innermost, so a long wheel never gets stuck inside.
- **Axes.** A column or grid takes the vertical wheel only. A row takes the horizontal wheel, and a vertical wheel only when no vertical scroller (column or grid) is under the pointer at all, so a mouse wheel moves a row of cards. A column at its end does not hand the vertical wheel to a row. A horizontal wheel over a lone column moves nothing.
- **Gaps.** The wheel over the gap between rows scrolls the list behind it. A panel drawn over the list (a higher `order`) blocks it; hide a decorative overlay with `visible: false`.
- **Clamped.** The scroll stays in `[0, content − view]`, measured from the layout as drawn. A scroll authored past the maximum steps back from the maximum, and nothing is written at an end.
- **`wheel_consumed` against `consumed`.** `consumed` is the click: UI took the press. `wheel_consumed` is true whenever a scroller was under the pointer and took the wheel, **even when it is already at an end**, so a camera zoom never fires through a list that merely ran out. It is false for a scroller that does not overflow, does not clip, or has `wheel_step: 0`.
- **Trackpads.** Fractional deltas scroll proportionally: `0.25` of a notch is `10` canvas units at the default step.
- **Hover and focus follow on the next tick.** The scroll moves the rows under a still mouse; the hover, and with `UiFocus` the focus, update when the next step runs. The pad's focus step still scrolls to its item, wheel or not.
- **The left button.** Holding it (a drag included) does not stop the wheel.
- **`ui_scroll_by(world, group, delta) -> f32`** scrolls a laid-out group by canvas units, clamped, and returns the distance applied (0 at an end, for a dead entity, a NaN delta or a refused write; an infinite delta reaches the end). For a pad stick or Page Up/Down on a page without focusable items. It measures the authored sizes, not the viewport, and ignores `clip` and `wheel_step`.
- **Determinism.** The scroll is hashed state driven by recorded input; a cursor scrolls only lists of its own kind, sim or presentation, as it routes the pointer.

## Gotchas

- A game that already writes `UiLayout.scroll` from the wheel now scrolls twice: delete that code, or set `wheel_step: 0` on the group.
- **`UiPointer` has a field `wheel`.** A struct literal needs it, or `..Default::default()`.
- A `UiList` with `max_visible` windows around its selection and has no scroll offset, so the wheel does not move it: build a long mouse list from laid-out rows.
- Limits: no inertial scrolling; no scroll bar.

## Next

- `ludion docs ui-layout` — `UiLayout`: slots, fit, scroll and clip.
- `ludion docs ui-pointer` — the pointer step and its `consumed` flag.
- `ludion docs ui-focus` — scroll following a pad's focus.
