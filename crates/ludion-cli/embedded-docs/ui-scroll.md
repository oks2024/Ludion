---
description: UI scrolling: the mouse wheel (wheel_step, hand-over, wheel_consumed) and UiScrollBar
---

# UI wheel scrolling and scroll bars

**Scope:** a long list or grid the mouse wheel, a trackpad and a scroll bar scroll, with no code to move `UiLayout.scroll`, and a world camera zoom that skips a wheel UI took. The panel is `ludion docs ui-layout`, the pointer step `ludion docs ui-pointer`, scroll following a pad's focus `ludion docs ui-focus`.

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

`crates/ludion/examples/ui_scroll.rs` is the copyable whole: a clipped list of 200 rows with a bar, a scripted wheel to its end and past it, a zoom that moves only off the list, a page by key, a thumb drag and a track press (`cargo run -p ludion --example ui_scroll`).

## Format

| field | default | meaning |
| --- | --- | --- |
| `UiLayout.wheel_step` | `40` | canvas units scrolled per wheel notch; `0` opts the group out; not finite or negative is `L1623` |
| `UiPointer.wheel` | `[0, 0]` | the tick's wheel in notches; positive `y` moves the content down (towards the start), so a wheel towards the user scrolls to the end |
| `UiPointerState.wheel_consumed` | `false` | a scroller or a control took the wheel this tick (result and state field, hashed) |

## Rules

- **Innermost that can move.** Each axis goes to the innermost scroller under the pointer that can still move that way. At an end it hands over to the next scroller outward, in either direction; the hand-over is stateless, every tick starts again from the innermost, so a long wheel never gets stuck inside.
- **Axes.** A column or grid takes the vertical wheel only. A row takes the horizontal wheel, and a vertical wheel only when no vertical scroller (column or grid) is under the pointer at all, so a mouse wheel moves a row of cards. A column at its end does not hand the vertical wheel to a row. A horizontal wheel over a lone column moves nothing.
- **Gaps.** The wheel over the gap between rows scrolls the list behind it. A panel drawn over the list (a higher `order`) blocks it; hide a decorative overlay with `visible: false`.
- **Controls.** A `UiValue` with `wheel_steps` takes the wheel only with no scroller under the pointer. A scrolling list of sliders: `crates/ludion/examples/ui_value.rs`.
- **Clamped.** The scroll stays in `[0, content − view]`, measured from the layout as drawn. A scroll authored past the maximum steps back from the maximum, and nothing is written at an end.
- **`wheel_consumed` against `consumed`.** `consumed` is the click: UI took the press. `wheel_consumed` is true whenever a scroller was under the pointer and took the wheel, **even when it is already at an end**, so a camera zoom never fires through a list that merely ran out. A group that does not overflow, does not clip, or has `wheel_step: 0` is no scroller. An opted-in `UiValue` with no scroller under the pointer also sets it.
- **Trackpads.** Fractional deltas scroll proportionally: `0.25` of a notch is `10` canvas units at the default step.
- **Hover and focus follow on the next tick.** The scroll moves the rows under a still mouse; the hover, and with `UiFocus` the focus, update when the next step runs. The pad's focus step still scrolls to its item, wheel or not.
- **The left button.** Holding it (a drag included) does not stop the wheel, except while a scroll bar is held.
- **`ui_scroll_by(world, group, delta) -> f32`** scrolls a laid-out group by canvas units, clamped, and returns the distance applied (0 at an end, for a dead entity, a NaN delta or a refused write; an infinite delta reaches the end). For a pad stick or Page Up/Down on a page without focusable items. It measures the authored sizes, with spans and grown slots on the 1920×1080 reference canvas (the wheel and the bar follow the drawn extent), and ignores `clip` and `wheel_step`.
- **Determinism.** The scroll is hashed state driven by recorded input; a cursor scrolls only lists of its own kind, sim or presentation, as it routes the pointer.

## Scroll bar

`UiScrollBar` beside a `UiGroup` + `UiLayout` draws a track and a thumb on the scroller's trailing edge:

```yaml
components:
  UiGroup: { anchor: top_left, offset: [24, 24], size: [400, 300], clip: rect }
  UiLayout: { gap: 4, padding: 8 }
  UiScrollBar: { width: 8, min_thumb: 24 }
```

| field | default | meaning |
| --- | --- | --- |
| `width` | `8` | canvas units across the scroll axis; finite and above 0 |
| `min_thumb` | `24` | shortest thumb along the axis; finite and `>= 0`; a view shorter than it caps it |
| `corner_radius` | `4` | rounds track and thumb; finite and `>= 0`, at most half the shorter side |
| `track_color` | `[0, 0, 0, 0.4]` | linear straight RGBA |
| `thumb_color` | `[1, 1, 1, 0.6]` | linear straight RGBA |

A bad value is `L1698`; a bar without a `UiGroup` or a `UiLayout` has no effect (`L1617`).

- **Edge.** Right for `column` and `grid`, bottom for `row`. The track and thumb draw only while the content overflows.
- **The gutter is always reserved.** `width + gap`, inside the padding, is taken from the slots with or without overflow, so adding a bar narrows the slots even when nothing overflows, and a list that grows into overflow never shifts its rows. A `column` or `row` slot spans what is left, but an authored row width is kept, so size rows to the box minus the padding and the gutter. A `grid` keeps its cell size too: a fixed-size grid leaves the bar's `width + gap` free, or uses `fit: width`, or its last column sits under the bar.
- **Draw order.** It draws just above its scroller's topmost element; a panel above the rows covers it. There is no `order` field.
- **Thumb and track.** Press the thumb and drag: the list follows the pointer along the track, which may leave the bar. Press the track: the thumb centres there and the drag goes on. The bar holds the pointer until release: no focus, selection, activation, `UiDraggable` drag or drop, and the wheel scrolls nothing while it is held (a non-zero wheel still reports `wheel_consumed`).
- **Pad and keyboard.** The thumb follows the scroll whoever writes it (wheel, focus step, `ui_scroll_by`, a game's own write): there is nothing to call.
- **No pointer step.** A bar still draws and follows the scroll.
- **State.** `UiPointerState.hovered` is the scroller entity over the bar (no `item`, no `line`). `UiPointerState.thumb_grab` is the distance along the track, in canvas units, from the thumb's start to the pointer while a bar press is held.

## Gotchas

- A game that already writes `UiLayout.scroll` from the wheel now scrolls twice: delete that code, or set `wheel_step: 0` on the group.
- **`UiPointer` has the fields `wheel` and `coarse`.** A struct literal needs them, or `..Default::default()`.
- A `UiList` with `max_visible` windows around its selection and has no scroll offset, so the wheel does not move it: build a long mouse list from laid-out rows.
- **The public `ui_layout` knows no bar.** A game calling it directly gets slots without the gutter, so they do not match what draws.
- **A bar on a group without a `clip` still draws,** but the wheel does not scroll that group: only a clipped, overflowing layout is a scroller.
- Limits: no inertial scrolling; no page-repeat on a track press; no hover or pressed colours.

## Next

- `ludion docs ui-layout` — `UiLayout`: slots, fit, scroll and clip.
- `ludion docs ui-pointer` — the pointer step and its `consumed` flag.
- `ludion docs ui-focus` — scroll following a pad's focus.
- `ludion docs ui-value` — `UiValue` sliders, also in a scrolling list.
