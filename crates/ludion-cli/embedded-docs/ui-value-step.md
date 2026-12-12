---
description: UI step buttons: a minus, plus or "+10" element that steps a UiValue
---

# UI step buttons

**Scope:** the minus, plus and "+10" buttons of a menu's number. The value itself, its keys, slider, wheel and commits are `ludion docs ui-value`.

## The loop

A stepper in its panel, driven by the same `ui_focus_step` and `ui_pointer_step` calls as `ludion docs ui-value`:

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
      UiLayout:
        direction: row
      UiFocusable: {}
      UiValue: {}
  - name: minus
    components:
      UiText:
        text: "-"
        group:
          index: 1
          generation: 0
      UiValueStep:
        target:
          index: 1
          generation: 0
        steps: -1
```

The number and plus (`steps` left out) are its other children.

## Format

`UiValueStep { target, steps (1), big (false) }` on an element is a minus, plus or "+10" for `target`'s `UiValue`.

## Rules

- **Hold.** The press steps at once, then repeats at the cursor's `repeat_delay` and `repeat_interval`: previews, then one commit. `coarse` makes a step big. The button keeps the pointer as a slider does; the keys do not step its target.
- **Leaving** the button stops the steps and their clock; back on it the clock goes on.
- **Looks** are yours: pressed is `UiPointerState.step_button`, disabled is `!value.enabled || button.next(value, false) == value.value`.
- **`activate`** makes one committed step and never repeats (a press, not a level), so for a pad make the **control** the focus item: left and right repeat. A button never returns an activation.
- **Lost.** A target no longer editable drops its edit; a button gone mid-hold stops stepping, and the release commits.
- **Other kind.** A sim cursor ignores a presentation button; a button whose target is of the other kind takes the press and does nothing.

## Next

- `ludion docs ui-value` — the value a button steps: commits, ranges and what is editable.
- `ludion docs ui-focus` — the cursor, its repeat clock and `activate`.
- `ludion docs ui-pointer` — the mouse that presses the button.
