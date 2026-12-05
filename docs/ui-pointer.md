---
description: UI pointer: the mouse over UI panels — topmost hit, hover focus, clicks, and a consumed flag
---

# UI pointer

**Scope:** the mouse over a menu: which element is under the pointer (topmost by draw order), hover and click moving focus, a click returning an activation, and a flag that tells the game's world pick to skip a pointer UI took. The panels and their focus are `ludion docs ui-focus` and `ludion docs ui-layout`; hit-testing one element is `ludion docs ui-groups`; the canvas and `order` are `ludion docs screen-ui`.

## The loop

1. Build the panels and the cursor as for focus (`UiFocusGroup`, `UiFocusable`, one `UiFocus` cursor). Pointer routing works without `UiFocus` too (activations and `consumed` only).
2. Register the UI system **before** the world-pick system, and call the step **once per tick** per cursor:

```rust
fn ui_system(world: &mut World, ctx: &SystemCtx) {
    let Some(input) = world.resource::<InputState>() else { return };
    let extent = world.resource::<RenderExtent>().map_or((1920, 1080), |e| e.size());
    // Copy the intent out so the borrows end before the steps write the world.
    let nav = UiFocusNav::from_input(input);
    let pointer = UiPointer::from_input(input, extent);
    let cursors: Vec<EntityId> = world.query_ids::<(&UiFocus,)>().map(|(id, _)| id).collect();
    for cursor in cursors {
        ui_focus_step(world, cursor, nav, ctx.time.rate());
        let r = ui_pointer_step(world, cursor, pointer, ctx.time);
        if let Some(hit) = r.activation { /* `hit.item` clicked; `hit.index` for a list line */ }
    }
}
```

3. In the world-pick system, skip a press when the cursor's `UiPointerState.consumed` is true (or carry `r.consumed` over in a game component).
4. `ludion check-scene` for the focus codes, `L1627` at runtime.

`crates/ludion/examples/ui_pointer.rs` is the copyable whole: a pad and a mouse over 24 cards and an order menu, and a click on a card that never selects the ground (`cargo run -p ludion --example ui_pointer`).

For a read-only question, `math::ui_pick(world, viewport, cursor, now)` returns the topmost element under a cursor over sim and presentation elements alike (only sim elements are visible from a sim system), and writes nothing.

## Format

`UiPointerState`, engine-written on the cursor, hashed, every field skipped at its default:

| field | default | meaning |
| --- | --- | --- |
| `hovered` | none | the topmost element of the cursor's kind under the pointer |
| `item` | none | the focus item `hovered` belongs to |
| `line` | none | the hovered `UiList` line |
| `press` | none | the topmost element when the button went down, while it is held |
| `consumed` | `false` | UI took the pointer this tick: the world pick skips it |

`UiPointer` is one tick's mouse: `position` (render-target pixels), `viewport` (the extent it is measured in), and the left button's `pressed`/`held`/`released`. `UiPointer::from_input(input, extent)` fills it; a struct literal works too.

## Rules

- **Topmost wins.** The hovered element is the greatest `(order, entity id)` among the elements under the pointer, the key extract draws by, so the last drawn wins; an entity's `order` is the greatest of its UI components under the pointer. Group clips, layout scroll, culling and `visible` apply exactly as drawn.
- **Every visible element blocks.** A decorative overlay drawn over a card takes the pointer; hide it with `visible: false` to let clicks through.
- **The item** is the hovered element itself, or the first group up its `group` chain that is an item of a live focus panel — a card's `fill_group` face resolves to the card.
- **Hover focuses on change.** With `UiFocus` on the cursor, focus moves when the hovered item changes and on a press; a mouse resting on one card never takes focus back from the pad. The pointer never writes `UiLayout.scroll` (the item is already on screen).
- **Lists.** Hovering an enabled line of the focused `UiList` makes it the list's `selected`; this needs the list focused, so it needs `UiFocus`. A disabled line is never selected.
- **Activation on release** over the item the button went down on returns `UiActivation { item, index }`; dragging off before the release cancels. For a `UiList`, `index` is the line under the release: a release on another line of the same list activates that line, a release on a disabled line or the title activates nothing. Any other item has `index: None`.
- **Drag capture.** `consumed` is true while hovering UI, while a press that started on UI is held, and on its release tick: a press on a card dragged onto the ground and released there never reaches the world pick. A press that started on empty screen is not captured; dragged onto UI it is consumed by the hover only.
- **Writes only on change.** `UiPointerState`, focus and a list's `selected` are written only when they change, so a still mouse leaves the hash untouched. A non-finite position hits nothing.
- **Sim or presentation.** A cursor routes only over UI of its own kind: a sim cursor the sim elements, a presentation cursor the presentation ones, so hashed state never names a presentation entity. A presentation overlay drawn over a sim card does not block a sim cursor. Step a sim cursor from a sim system and a presentation cursor from a `presentation_system`: from a sim system a presentation cursor reports `L1627` once and writes nothing. A sim cursor places world-anchored UI with the sim camera only; without one those elements are skipped, `L1627`.
- **Determinism.** The state is hashed sim state driven by recorded input. It depends on the render extent, as mouse positions already do: a recording carries both, so a replay at its recorded extent repeats exactly.

## Gotchas

- A visible alpha-0 full-screen overlay (a fade, a damage flash) swallows every world click; hide it with `visible: false`.
- **Order the systems.** A world pick registered before the UI system reads last tick's `consumed`, and a click on a card selects the ground on its first tick.
- **Mouse and pad together:** call `ui_focus_step` and `ui_pointer_step` on the same cursor each tick; the pad moves focus, and the mouse moves it again only when the pointer reaches another item or presses.
- Limits: the left button only; no wheel routing (write `UiLayout.scroll` from the wheel yourself); no touch; no opt-out component for a drawn element that should pass clicks.

## Next

- `ludion docs ui-focus` — the cursor, panels and items the pointer focuses.
- `ludion docs ui-layout` — the panels: slots, fit, scroll and clip.
- `ludion docs screen-ui` — the canvas, anchors and `order`.
