---
description: UI values: the arrows and pad change a UiValue, with live preview and one commit
---

# UI values

**Scope:** a number a menu changes (a volume, a count, a ratio) driven by the arrows and the pad. The cursor, panels and repeat are `ludion docs ui-focus`; the fields of `UiValue` and `UiSlider` are `ludion docs components-ui`.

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

2. Call `ui_focus_step` once per tick per cursor and read `value` from its result:

```rust
fn options_system(world: &mut World, ctx: &SystemCtx) {
    let Some(nav) = world.resource::<InputState>().map(UiFocusNav::from_input) else {
        return;
    };
    let cursors: Vec<EntityId> = world.query_ids::<(&UiFocus,)>().map(|(id, _)| id).collect();
    for cursor in cursors {
        let result = ui_focus_step(world, cursor, nav, ctx.time.rate());
        if let Some(change) = result.value {
            // Apply `change.value` now; when `change.committed`, save it.
        }
    }
}
```

3. Show the number in a `UiText` of your own, written from `UiValue.value` when it differs. The engine draws the slider and no text.

## Format

`UiFocusResult.value` is an `Option<UiValueChange>`, at most one per call:

| field | meaning |
| --- | --- |
| `item` | the control |
| `value` | its value now |
| `committed` | `false`: a live preview, the edit goes on. `true`: the edit ended, the moment to save |

The big step is held with `UiFocusNav.coarse`: `Shift` or `LeftTrigger` under `from_input`; `from_actions` reads the action `ui_coarse` when the map defines it.

## Rules

- **Directions.** The control takes the directions along its axis (`UiSlider.direction`); right and up increase. It steps on the press and on every repeat (`repeat_delay`, then `repeat_interval`), and focus stays, also at an end or on a locked (`min >= max`) or disabled control. The cross axis, `next_group`/`prev_group` and `activate` work as on any item.
- **Legal values** are `min`, `min + k * step` and `max`; a grid point within 1e-3 of a step of `max` is `max`. A step from an off-grid value goes to the next legal one in its direction: `12.5` with `step: 10` goes right to `20` and left to `10`.
- **One edit, one commit.** A change reports `committed: false`; a tap or a whole hold then reports `committed: true` once. The edit ends when the direction is released or replaced, or focus leaves the control (Tab, shoulders, the cross axis, the mouse, an item losing `UiFocusable`). A hold that changes nothing reports nothing.
- **Dropped, never committed:** a control that is despawned, hidden (its group or an ancestor), disabled, or has lost `UiValue` or `UiGroup`. A control that became locked still commits.
- **A hold changes only the control it was pressed on.** Once focus is on another item (moved by that direction, Tab, the mouse, a repair or your own write of `UiFocusState.focused`, for example to open a submenu), the hold steps nothing, also if focus comes back: release and press again.
- **A reversal commits and steps in one tick.** The result is the commit, with the value from before the new step, so on that tick the control's `value` is already one step past it. The new edit is reported from the next call; a step that changes nothing opens none. Tab with a new direction does the same on the next control.
- **Live range.** `ui_focus_step` and `ui_pointer_step` both clamp every `UiValue` of the cursor's kind into `min..max`, without snapping, so a game may move the bounds at any time. The clamp is reported only for the control being edited, as `committed: false`.
- **Skipping the step** freezes the edit: the next call commits a direction released meanwhile, or carries on with one still held.
- The edit lives in `UiFocusState` (`edited`, `edited_value`, `held_on`), which is hashed, so a rerun and a snapshot restore repeat identically.

## Gotchas

- **Two sliders side by side:** left and right stay in the focused one. Put them in a column, or leave with Tab, the shoulders or the cross axis.
- **Size `big_step` to the range.** There is no acceleration: crossing in `n = range / step` repeats takes `repeat_delay + (n - 2) * repeat_interval` seconds, with the step or the big step. With the defaults, `0..100` by `1` is 10.2 s and by `10` is 1.2 s; `0..100000` with the default big step of `10` is over 16 minutes, with `big_step: 5000` it is 2.2 s.
- **Write the range before the value.** Set `min` and `max` before, or together with, `value`, and before the next UI step: a range that shrinks even briefly loses the value for good (loading a save is the usual case).
- **f32 settings.** A value stored as f32 counts as on its grid point within 1e-3 of a step; one whose rounding error exceeds that keeps one press that only lands on the grid.
- **The text does not follow by itself.** A value clamped by a lowered bound is reported only mid-edit, so update the number from `UiValue.value`, not only from the result.
- Limit: the mouse does not move the value; it hovers, focuses and clicks the control like any item.

## Next

- `ludion docs ui-focus` — the cursor, panels, repeat and bindings.
- `ludion docs ui-pointer` — the mouse over the same panels.
- `ludion docs components-ui` — every field of `UiValue` and `UiSlider`.
