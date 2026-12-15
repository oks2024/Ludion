---
description: UI focus: one controller cursor across UiLayout panels, with repeat, scroll and activation
---

# UI focus

**Scope:** a menu a pad or the arrows can drive: one cursor moving over the items of several laid-out panels (a card grid beside an order menu), with a held direction repeating and the panel scrolling to the focused item. The panels are `ludion docs ui-layout`; a single stand-alone list is `ludion docs ui-list`; the bindings layer is `ludion docs input`.

## The loop

1. Make each panel a `UiGroup` + `UiLayout` + `UiFocusGroup`, and put `UiFocusable` on each laid-out child the cursor may reach.
2. Spawn one cursor entity carrying `UiFocus`.
3. From a game system, call the step **once per tick** per cursor:

```rust
fn focus_system(world: &mut World, ctx: &SystemCtx) {
    // Copy the intent out so the input borrow ends before the step writes the world.
    let Some(nav) = world.resource::<InputState>().map(UiFocusNav::from_input) else {
        return;
    };
    let cursors: Vec<EntityId> = world.query_ids::<(&UiFocus,)>().map(|(id, _)| id).collect();
    for cursor in cursors {
        if let Some(hit) = ui_focus_step(world, cursor, nav, ctx.time.rate()).activation {
            // `hit.item` was activated; `hit.index` is the entry index when it is a `UiList`.
        }
    }
}
```

4. Read `UiFocusState.focused` on the cursor and restyle the highlight; `ludion check-scene` for `L1624`/`L1625` (`L1626` at runtime), `ludion render` to look.

Nothing runs unless the game calls the step: no engine system moves focus. `crates/ludion/examples/ui_focus.rs` is the copyable whole (`cargo run -p ludion --example ui_focus`).

## Format

| component | field | default | meaning |
| --- | --- | --- | --- |
| `UiFocusGroup` | `order` | `0` | panel sort key, negative allowed; ties by entity id |
| | `last` | none | engine-written: the item focused when focus last left this panel |
| `UiFocusable` | — | `{}` | marks a laid-out child of a `UiFocusGroup` as an item |
| `UiFocus` | `repeat_delay` | `0.4` | seconds a direction is held before it repeats; finite, `>= 0` (`L1624`) |
| | `repeat_interval` | `0.1` | seconds between repeats; finite, `> 0` (`L1624`) |
| | `deadzone` | `0.5` | stick magnitude ignored, in `[0, 1)` (`L1624`) |
| `UiFocusState` | `focused` | none | the focused item (or a focused `UiList`): engine-written, and yours to write, for example when you open a submenu. For your write the step neither scrolls to the item nor records `last`: if you need them, set `UiLayout.scroll` and `UiFocusGroup.last` yourself |
| | `held`, `held_ticks` | none, `0` | engine-written: the repeat latch |
| | `edited`, `edited_value` | none, none | engine-written: the `UiValue` being edited and its last reported value (`ludion docs ui-value`) |
| | `held_on` | none | engine-written: the `UiValue` the held direction was pressed on, the only one it steps |
| | `grabbed` | none | engine-written by `ui_pointer_step`: the slider the mouse holds, read once by the next step, which never steps it |
| | `scrolled` | `false` | engine-written: the pad moved content under the pointer; read and cleared by the next `ui_pointer_step` (or `ui_focus_step`), so a resting mouse keeps the pad's focus |

```yaml
  - name: grid
    components:
      UiGroup: { size: [904, 392], clip: rect }
      UiLayout: { direction: grid, columns: 6, gap: 8, padding: 12 }
      UiFocusGroup: { order: 0 }
  - name: card-0
    components:
      UiGroup: { size: [140, 180], group: { index: 0, generation: 0 } }
      UiFocusable: {}
  - name: cursor
    components:
      UiFocus: {}
```

`UiFocusNav` is one tick's intent. `from_input` binds:

| field | kind | default binding |
| --- | --- | --- |
| `up`/`down`/`left`/`right` | held level | arrows, d-pad |
| `stick` | level | left stick, `+y` up |
| `next_group` | edge | `Tab` (no `Shift`), `RightShoulder` |
| `prev_group` | edge | `Shift+Tab`, `LeftShoulder` |
| `activate` | edge | `Enter`, `Space`, `South` |
| `coarse` | held level | `Shift`, `LeftTrigger` — big steps of a `UiValue` |
| `back` | edge | `Escape`, `East` — ignored by the step, the game acts on it |

`UiFocusNav::from_actions(&actions, input)` reads the reserved actions `ui_prev` (up), `ui_next` (down), `ui_left`, `ui_right`, `ui_coarse` as held levels and `ui_next_group`, `ui_prev_group`, `ui_activate`, `ui_back` as presses; an action the map does not define keeps the `from_input` value, and `stick` always comes from the input. A struct literal works too: every field is public.

## Rules

- **One tick's order:** a group edge moves first, then a fired direction, then `activate` on the final focus. With nothing focused yet, the first call lands on the first panel's entry item.
- **Directions inside a panel** go by geometry: the item whose unscrolled slot centre lies strictly that way with the least `along + 2 × across` distance (canvas units); ties go to the earlier slot.
- **Across panels** go by panel order `(order, id)`, never by screen position: with no item that way, right/down move to the next panel and left/up to the previous, without wrapping; `next_group`/`prev_group` wrap. Entering a panel lands on its `last` while it is still an item, else its first item.
- **Live panels:** a panel counts while it and every ancestor group are `visible` and it has at least one item. A focus that died, stopped being an item or sits in a panel that stopped being live is repaired to the first live panel's entry item.
- **Repeat:** the levels win over the stick, opposite pairs cancel (up/down before left/right); the stick past `deadzone` picks its dominant axis, ties vertical. A new direction fires at once; held, it fires again after `repeat_delay` and every `repeat_interval` after, converted to ticks at the tick rate (round half up, minimum 1). At 60 Hz with the defaults that is ticks 0, 24, 30, 36, … The latch lives in `UiFocusState`, which is hashed, so a rerun and a snapshot restore repeat identically.
- **Scroll follows focus.** On every focus change it makes (not your write of `focused`) the step writes the panel's `UiLayout.scroll` to the smallest value that shows the focused slot whole (its start when it is longer than the view), clamped to the scrollable range, and only when it differs. The step is the one focus-driven writer; the mouse wheel writes the same field through `ui_pointer_step` (`ludion docs ui-scroll`). In the example grid (two of four 180-tall rows shown, gap 8, padding 12) row 3 scrolls to `188` and row 4 to `376`.
- **A `UiList` is one item.** Focused, it keeps its own cursor: up/down (repeat included) go to its `navigate` and never leave the list; left/right and the group edges leave it; `activate` returns the list's index as `UiActivation.index` (none on a disabled entry). Any other item activates with `index: None`.
- **A `UiValue` is one item.** Focused, the directions along its axis step it instead of moving focus; the cross axis and the group edges leave it. The step returns the change in `UiFocusResult.value` (`ludion docs ui-value`).
- **A step button** (`UiValueStep`) takes `activate` as one committed step of its target, with no activation and no repeat (`ludion docs ui-value-step`).
- **Highlight is the game's job.** Read `UiFocusState.focused` and write the styles only when it changes (keep the last-styled id in a game component on the cursor); writing every tick churns the world hash and any diff.
- Every write (`UiFocusState`, `UiFocusGroup.last`, `UiLayout.scroll`, a list's `selected`) happens only on change, so an idle menu leaves the hash untouched. Two cursors are two `UiFocus` entities, each stepped by its own call.
- **Sim or presentation.** A cursor only sees panels of its own kind: a sim cursor the sim panels, a presentation cursor the presentation panels, and a panel's child of the other kind is not an item. Build the whole menu (cursor, panels, items) from one kind. Step a sim cursor from a sim system and a presentation cursor from a `presentation_system`: from a sim system its panels are invisible, so the step reports `L1626` once and moves nothing.
- `L1624` is a bad `UiFocus` number at its JSON Pointer. `L1625` warns on a `UiFocusGroup` without both `UiGroup` and `UiLayout`, and on a `UiFocusable` that is not a laid-out child of a `UiFocusGroup` (a `fill`/`fill_group` backdrop is not laid out); both are skipped.

## Gotchas

- **Focus needs a layout.** A hand-placed element under a plain `UiGroup` is never an item; wrap it in a laid-out panel.
- **No cross-panel geometry.** Right from the grid's right edge goes to the next panel in `order`, wherever it is drawn: set `order` to match the screen.
- Panel geometry is the authored `UiGroup.size` (or the fitted size): a size `UiTween` on a group is ignored, so the result never depends on the clock or the render extent. Spans and grown slots resolve on the 1920×1080 reference canvas for the same reason, and so does scroll follow: in a spanned scrolling row or column off 16:9, the focused item may not be shown whole.
- Calling the step twice in one tick advances the latch twice: a held direction then repeats at double speed.
- **Unreachable items.** An item whose element is `UiWorldAnchor`'d, has an empty `UiText`, or is `visible: false` is never reached; the cursor skips it silently.
- **A `UiList` gets its own panel.** Beside other items, its up/down never leave it, so items above or below it in a column are unreachable by direction; put it alone in a panel and cross with left/right or the group edges.
- `ui_focus_step` reads no mouse: hover and click focus come from `ui_pointer_step` (`ludion docs ui-pointer`).

## Next

- `ludion docs ui-layout` — the panels: slots, fit, scroll and clip.
- `ludion docs ui-list` — `UiList`, the item a focused list hands its cursor to.
- `ludion docs ui-value` — a number the arrows and the pad change.
- `ludion docs ui-value-step` — minus, plus and "+10" buttons for that number.
- `ludion docs ui-tooltip` — text shown beside the focused item.
- `ludion docs ui-pointer` — the mouse over the same panels: hover, click, and a consumed flag.
- `ludion docs input` — action maps and rebinding.
- `ludion docs components-ui` — every UI component in one table.
