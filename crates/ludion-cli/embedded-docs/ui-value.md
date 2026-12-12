---
description: UI values: the arrows, pad and mouse change a UiValue, with live preview and one commit
---

# UI values

**Scope:** a number a menu changes (a volume, a count, a ratio) driven by the arrows, the pad, a dragged slider, the wheel and step buttons.

## The loop

1. Make the control one focus item: a `UiGroup` with `UiFocusable` and `UiValue`, laid out in a `UiFocusGroup` panel. Add `UiSlider` to draw it and to choose its axis; without one the axis is horizontal.

```yaml
  - name: options
    components:
      UiGroup:
        size:
          - 480.0
          - 200.0
      UiLayout:
        gap: 8.0
      UiFocusGroup: {}
  - name: volume
    components:
      UiGroup:
        size:
          - 320.0
          - 32.0
        group:
          index: 0
          generation: 0
      UiFocusable: {}
      UiValue:
        max: 1.0
        step: 0.1
        value: 0.7
      UiSlider: {}
  - name: cursor
    components:
      UiFocus: {}
```

2. Call `ui_focus_step` and `ui_pointer_step` once per tick per cursor and read `value` from both results; one step reports each change:

```rust
fn options_system(world: &mut World, ctx: &SystemCtx) {
    let Some(input) = world.resource::<InputState>() else {
        return;
    };
    let extent = world.resource::<RenderExtent>().map_or((1920, 1080), |e| e.size());
    let nav = UiFocusNav::from_input(input);
    let pointer = UiPointer::from_input(input, extent);
    let cursors: Vec<EntityId> = world.query_ids::<(&UiFocus,)>().map(|(id, _)| id).collect();
    for cursor in cursors {
        let keys = ui_focus_step(world, cursor, nav, ctx.time.rate()).value;
        let mouse = ui_pointer_step(world, cursor, pointer, ctx.time).value;
        for change in keys.into_iter().chain(mouse) {
            // Apply `change.value` now; when `change.committed`, save it.
        }
    }
}
```

3. Show the number in a `UiText` of your own, written from `UiValue.value` (not only from the result) when it differs. The engine draws the slider and no text.

`crates/ludion/examples/ui_value.rs` is the copyable whole: a level slider, a quantity stepper with a live maximum and a scrolling list of sliders, run by mouse and by pad (`cargo run -p ludion --example ui_value`).

## Format

`UiFocusResult.value` and `UiPointerResult.value` are each an `Option<UiValueChange>`, at most one per call:

| field | meaning |
| --- | --- |
| `item` | the control |
| `value` | its value now |
| `committed` | `false`: a live preview, the edit goes on. `true`: the edit ended, the moment to save (`ludion docs settings`) |

The big step is held with `coarse`: `Shift` or `LeftTrigger` under either `from_input`; `UiFocusNav::from_actions` reads `ui_coarse` when the map defines it, and `pointer.coarse = nav.coarse;` passes a rebound one to the mouse (wheel steps and step buttons; scrolling and dragging ignore it).

## The mouse

`ui_pointer_step` drags a `UiSlider`; a `UiValue` without one is clicked like any item.

- **Press** inside the slider's box takes the pointer until release, however far it goes. On the thumb (by its span along the axis) the grab point is kept; elsewhere the thumb centres under the pointer at once. The value then follows the pointer, past the ends too, and a value you write during the drag is replaced. A still pointer writes nothing, so an off-grid value survives a click on the thumb. While it is held, `item` stays the slider's, and the pointer moves no focus or list line, drags no `UiDraggable`, and its wheel does nothing.
- **What takes the press.** The first up the `group` chain from the topmost element: a drawn slider, a step button or a focus item; on one entity in that order (a slider wins over its own `UiDraggable`). A label or icon passes the press up; a focusable or draggable child keeps it; a button inside a control wins over the control; a scroll bar on top keeps it. A caption drawn outside the box is an ordinary click on the item.
- **One edit, one commit.** A change reports `committed: false`, then the end of the press reports `committed: true` once, also if the value came back; a press and release in one tick report the commit alone. A press that changes nothing reports nothing. Stopping the step mid-drag leaves the edit: the next call with no button held commits it. A pointer step that stops mid-drag and resumes with the button held carries on the old drag, even if a release went unseen; a scroll bar does the same.
- **Dropped, never committed:** as for the keys (Rules), and a control that has lost `UiSlider`. The press stays captured and the release is consumed; if it becomes editable again, the drag goes on as a new edit. A control that became locked still commits.
- **Never activated from the box.** A press in a slider's box focuses the item and consumes the pointer, also on a disabled or locked one; `activate` still works.
- **Keys and mouse.** A press on a control with an open keyboard edit takes it over (one commit, from the pointer). While the slider is held, directions on it are spent: they do not step it even after the release, until released and pressed again. Focus moved elsewhere mid-drag leaves the drag alone and the keys free there.
- **A new press while an old edit is open** commits it and moves at once, as a reversal does (Rules).

## The wheel

`UiValue.wheel_steps` is how many steps one notch moves the control under the pointer. `0`, the default, leaves the wheel alone, so a wheel passing over a settings page changes nothing. No `UiSlider` is needed.

- **Who wins.** A scroller under the pointer takes the wheel, whatever its axis and also at its end (`ludion docs ui-scroll`). Otherwise the first `UiGroup` with `UiValue` up the `group` chain from the topmost element takes it, if it opted in: the wheel over a label or a button of the control is over the control, and a control that did not opt in stops the walk. The wheel moves no focus.
- **Direction.** The wheel turned away from the user (`wheel[1] > 0`) increases. With `UiPointer.coarse` the step is a big one, and a wheel with no vertical part counts its horizontal one.
- **Commits at once.** A change reports `committed: true` in the same call. If that call already reports another control's commit, the value steps now and its commit comes from the next call. A change takes over an open keyboard edit of the control as a press does; a wheel that changes nothing leaves the edit alone.
- **Parts of a notch** (a trackpad) add up in `UiPointerState.wheel_rest`, over ticks without wheel too. It is dropped when the pointer leaves the control, the wheel reverses, the value is at the end the wheel pushes to, the control is disabled or locked, a scroller takes the wheel, or a thumb is held.
- **`wheel_consumed`** is true whenever an opted-in control is under the pointer and the wheel turned, also at an end, disabled or locked.
- **While a thumb is held** (a slider or a scroll bar) the wheel steps nothing.

## Step buttons

A step button (`UiValueStep`) is a minus, plus or "+10" element the mouse presses to step a control's `UiValue`. For a pad make the **control**, not the button, the focus item: `ludion docs ui-value-step`.

## Rules

- **Directions.** The control takes the directions along its axis (`UiSlider.direction`); right and up increase. It steps on the press and on every repeat (`repeat_delay`, then `repeat_interval`), and focus stays, also at an end or on a locked (`min >= max`) or disabled control. The cross axis, `next_group`/`prev_group` and `activate` work as on any item.
- **Legal values** are `min`, `min + k * step` and `max`; a grid point within 1e-3 of a step of `max` is `max`. A step from an off-grid value goes to the next legal one in its direction: `12.5` with `step: 10` goes right to `20` and left to `10`.
- **One edit, one commit.** A change reports `committed: false`; a tap or a whole hold then reports `committed: true` once. The edit ends when the direction is released or replaced, or focus leaves the control (Tab, shoulders, the cross axis, the mouse, an item losing `UiFocusable`). A hold that changes nothing reports nothing.
- **Dropped, never committed:** a control that is despawned, hidden (its group or an ancestor), disabled, or has lost `UiValue` or `UiGroup`. A control that became locked still commits.
- **A hold changes only the control it was pressed on.** Once focus is on another item (moved by that direction, Tab, the mouse, a repair or your own write of `UiFocusState.focused`, for example to open a submenu), the hold steps nothing, also if focus comes back: release and press again.
- **A reversal commits and steps in one tick.** The result is the commit, with the value from before the new step, so on that tick the control's `value` is already one step past it. The new edit is reported from the next call; a step that changes nothing opens none. Tab with a new direction does the same on the next control.
- **Live range.** `ui_focus_step` and `ui_pointer_step` both clamp every `UiValue` of the cursor's kind into `min..max`, without snapping, so a game may move the bounds at any time. The clamp is reported only for the control being edited, as `committed: false`. During a drag the value follows the pointer on the new range: the committed value is inside it, but is not the old value clamped.
- **Skipping the step** freezes the edit: the next call commits a direction released meanwhile, or carries on with one still held. A game that skips a step while an edit is open can see one commit repeated.
- The edit is hashed (`UiFocusState.edited`, `edited_value`, `held_on`).
- **Cancel.** `value` changes live, during the edit. A dialog with Cancel keeps its own copy to restore, reads `UiValue.value` when the player confirms, and ignores the commits before that.
- **Sim or presentation.** The cursor, panels, controls and buttons are all sim entities or all presentation ones (`ludion docs ui-focus`). For a menu over a paused game, hold the gameplay clock rather than sending `sim.pause`, which stops the sim ticking, menu input included (`ludion docs game-clock`).

## Gotchas

- **Two sliders side by side:** left and right stay in the focused one. Put them in a column, or leave with Tab, the shoulders or the cross axis.
- **Size `big_step` to the range.** There is no acceleration: crossing in `n` repeats takes `repeat_delay + (n - 2) * repeat_interval` seconds (`0..100` by `1`: 10.2 s).
- **Write the range before the value.** Set `min` and `max` before, or together with, `value`, and before the next UI step: a range that shrinks even briefly loses the value for good (loading a save is the usual case).
- **f32 settings.** A value stored as f32 counts as on its grid point within 1e-3 of a step; one whose rounding error exceeds that keeps one press that only lands on the grid.
- Limits: no acceleration; no repeat on `activate`; no wrap-around; no touch; the left button only; the number's text is the game's.
- Without a `UiSlider` the axis is horizontal, so up and down do not step a spinner with its buttons above and below. A `UiSlider` with `direction: vertical`, `track_width: 0` and `thumb_size: [0, 0]` draws nothing and gives it up and down; its box still drags, so a press on the control outside its buttons sets the value from the pointer's height.

## Next

- `ludion docs ui-value-step` — minus, plus and "+10" buttons.
- `ludion docs ui-focus` — the cursor, panels, repeat and bindings.
- `ludion docs ui-pointer` — the mouse over the same panels and the drag's state.
- `ludion docs components-ui` — every field of `UiValue` and `UiSlider`.
- `ludion docs ui-tooltip` — text shown beside a control.
