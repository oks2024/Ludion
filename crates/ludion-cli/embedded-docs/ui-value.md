---
description: UI values: the arrows, pad and mouse change a UiValue, with live preview and one commit
---

# UI values

**Scope:** a number a menu changes (a volume, a count, a ratio) driven by the arrows, the pad, a dragged slider and the wheel. The cursor, panels and repeat are `ludion docs ui-focus`; the pointer is `ludion docs ui-pointer`; the fields of `UiValue` and `UiSlider` are `ludion docs components-ui`.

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
    // Copy the intent out so the borrows end before the steps write the world.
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

3. Show the number in a `UiText` of your own, written from `UiValue.value` when it differs. The engine draws the slider and no text.

## Format

`UiFocusResult.value` and `UiPointerResult.value` are each an `Option<UiValueChange>`, at most one per call:

| field | meaning |
| --- | --- |
| `item` | the control |
| `value` | its value now |
| `committed` | `false`: a live preview, the edit goes on. `true`: the edit ended, the moment to save |

The big step is held with `UiFocusNav.coarse`: `Shift` or `LeftTrigger` under `from_input`; `from_actions` reads the action `ui_coarse` when the map defines it.

## The mouse

`ui_pointer_step` drags a `UiSlider`; a `UiValue` without one is clicked like any item.

- **Press** inside the slider's box takes the pointer until release, however far it goes. On the thumb (by its span along the axis) the grab point is kept; elsewhere the thumb centres under the pointer at once. The value then follows the pointer, past the ends too, and a value you write during the drag is replaced. A still pointer writes nothing, so an off-grid value survives a click on the thumb. While it is held, `item` stays the slider's, and the pointer moves no focus or list line, drags no `UiDraggable`, and its wheel does nothing.
- **What takes the press.** The first of these up the `group` chain from the topmost element: a focus item (the slider entity counts as itself, so it wins over its own `UiDraggable`) or a drawn slider. A label or icon passes the press to the slider; a focusable or draggable child keeps it; a scroll bar on top keeps it. A caption drawn outside the box is an ordinary click on the item.
- **One edit, one commit.** A change reports `committed: false`, then the end of the press reports `committed: true` once, also if the value came back; a press and release in one tick report the commit alone. A press that changes nothing reports nothing. Stopping the step mid-drag leaves the edit: the next call with no button held commits it. A pointer step that stops mid-drag and resumes with the button held carries on the old drag, even if a release went unseen; a scroll bar does the same.
- **Dropped, never committed:** a control that is despawned, hidden, disabled or has lost `UiValue`, `UiGroup` or `UiSlider`. The press stays captured and the release is consumed; if it becomes editable again, the drag goes on as a new edit. A control that became locked still commits.
- **Never activated from the box.** The mouse never activates the item from a press in a slider's box; a press on a caption outside the box activates the item. A press in the box focuses the item and consumes the pointer, also on a disabled or locked one; `activate` still works.
- **Keys and mouse.** A press on a control with an open keyboard edit takes it over (one commit, from the pointer). While the slider is held, directions on it are spent: they do not step it even after the release, until released and pressed again. Focus moved elsewhere mid-drag leaves the drag alone and the keys free there.
- **A new press while an old edit is open** reports the old commit and moves at once; the new edit is reported from the next call.

## The wheel

`UiValue.wheel_steps` is how many steps one notch moves the control under the pointer. `0`, the default, leaves the wheel alone, so a wheel passing over a settings page changes nothing. No `UiSlider` is needed.

- **Who wins.** A scroller under the pointer takes the wheel, whatever its axis and also at its end (`ludion docs ui-scroll`). Otherwise the first `UiGroup` with `UiValue` up the `group` chain from the topmost element takes it, if it opted in: the wheel over a label or a button of the control is over the control, and a control that did not opt in stops the walk. The wheel moves no focus.
- **Direction.** The wheel turned away from the user (`wheel[1] > 0`) increases. With `UiPointer.coarse` the step is a big one, and a wheel with no vertical part counts its horizontal one. `from_input` sets `coarse` from `Shift` or `LeftTrigger`; a game with a rebound `ui_coarse` passes it on with `pointer.coarse = nav.coarse;`.
- **Commits at once.** A change reports `committed: true` in the same call. If that call already reports another control's commit, the value steps now and its commit comes from the next call. A change takes over an open keyboard edit of the control as a press does; a wheel that changes nothing leaves the edit alone.
- **Parts of a notch** (a trackpad) add up in `UiPointerState.wheel_rest`, over ticks without wheel too. It is dropped when the pointer leaves the control, the wheel reverses, the value is at the end the wheel pushes to, the control is disabled or locked, a scroller takes the wheel, or a thumb is held.
- **`wheel_consumed`** is true whenever an opted-in control is under the pointer and the wheel turned, also at an end, disabled or locked.
- **While a thumb is held** (a slider or a scroll bar) the wheel steps nothing.

## Rules

- **Directions.** The control takes the directions along its axis (`UiSlider.direction`); right and up increase. It steps on the press and on every repeat (`repeat_delay`, then `repeat_interval`), and focus stays, also at an end or on a locked (`min >= max`) or disabled control. The cross axis, `next_group`/`prev_group` and `activate` work as on any item.
- **Legal values** are `min`, `min + k * step` and `max`; a grid point within 1e-3 of a step of `max` is `max`. A step from an off-grid value goes to the next legal one in its direction: `12.5` with `step: 10` goes right to `20` and left to `10`.
- **One edit, one commit.** A change reports `committed: false`; a tap or a whole hold then reports `committed: true` once. The edit ends when the direction is released or replaced, or focus leaves the control (Tab, shoulders, the cross axis, the mouse, an item losing `UiFocusable`). A hold that changes nothing reports nothing.
- **Dropped, never committed:** a control that is despawned, hidden (its group or an ancestor), disabled, or has lost `UiValue` or `UiGroup`. A control that became locked still commits.
- **A hold changes only the control it was pressed on.** Once focus is on another item (moved by that direction, Tab, the mouse, a repair or your own write of `UiFocusState.focused`, for example to open a submenu), the hold steps nothing, also if focus comes back: release and press again.
- **A reversal commits and steps in one tick.** The result is the commit, with the value from before the new step, so on that tick the control's `value` is already one step past it. The new edit is reported from the next call; a step that changes nothing opens none. Tab with a new direction does the same on the next control.
- **Live range.** `ui_focus_step` and `ui_pointer_step` both clamp every `UiValue` of the cursor's kind into `min..max`, without snapping, so a game may move the bounds at any time. The clamp is reported only for the control being edited, as `committed: false`. During a drag the value follows the pointer on the new range: the committed value is inside it, but is not the old value clamped.
- **Skipping the step** freezes the edit: the next call commits a direction released meanwhile, or carries on with one still held. A game that skips a step while an edit is open can see one commit repeated.
- The edit lives in `UiFocusState` (`edited`, `edited_value`, `held_on`), which is hashed, so a rerun and a snapshot restore repeat identically.

## Gotchas

- **Two sliders side by side:** left and right stay in the focused one. Put them in a column, or leave with Tab, the shoulders or the cross axis.
- **Size `big_step` to the range.** There is no acceleration: crossing in `n = range / step` repeats takes `repeat_delay + (n - 2) * repeat_interval` seconds, with the step or the big step. With the defaults, `0..100` by `1` is 10.2 s and by `10` is 1.2 s; `0..100000` with the default big step of `10` is over 16 minutes, with `big_step: 5000` it is 2.2 s.
- **Write the range before the value.** Set `min` and `max` before, or together with, `value`, and before the next UI step: a range that shrinks even briefly loses the value for good (loading a save is the usual case).
- **f32 settings.** A value stored as f32 counts as on its grid point within 1e-3 of a step; one whose rounding error exceeds that keeps one press that only lands on the grid.
- **The text does not follow by itself.** A value clamped by a lowered bound is reported only mid-edit, so update the number from `UiValue.value`, not only from the result.

## Next

- `ludion docs ui-focus` — the cursor, panels, repeat and bindings.
- `ludion docs ui-pointer` — the mouse over the same panels and the drag's state.
- `ludion docs components-ui` — every field of `UiValue` and `UiSlider`.
