---
description: UI pointer: mouse over panels — topmost hit, hover, clicks, drag and drop, consumed flag
---

# UI pointer

**Scope:** the mouse over a menu: which element is under the pointer (topmost by draw order), hover and click moving focus, a click returning an activation, drag and drop onto UI or the world, and a flag that tells the game's world pick to skip a pointer UI took. Panels and focus are `ludion docs ui-layout` and `ui-focus`; hit-testing one element is `ludion docs ui-groups`; the canvas and `order` are `ludion docs screen-ui`.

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
| `wheel_consumed` | `false` | a scroller or a control took the wheel this tick, at an end too: a camera zoom skips it |
| `wheel_rest` | `0` | the part of a `UiValue` step the wheel has turned and not taken (`ludion docs ui-value`) |
| `thumb_grab` | none | held `UiScrollBar` or `UiSlider`: canvas units from the thumb's start (a slider's minimum end) to the pointer (`ludion docs ui-scroll`) |
| `grabbed_slider` | none | the slider that press holds |
| `step_button`, `step_ticks` | none, `0` | the held `UiValueStep` button and its repeat clock (`ludion docs ui-value-step`) |
| `edited`, `edited_value` | none | the dragged or stepped `UiValue` and its last reported value |
| `drag_source` | none | the `UiDraggable` item pressed, while the button is held |
| `drag_from` | none | the render pixel it was pressed at, while held; none with a `drag_source` is a cancelled press |
| `dragging` | `false` | the press has moved past the threshold |
| `drop_hover` | none | the accepting `UiDropTarget` under the pointer while dragging |
| `drag_ghost` | none | the ghost being shown |

`UiPointer` is one tick's mouse: `position` (render-target pixels), `viewport` (the extent it is measured in), the left button's `pressed`/`held`/`released`, the `wheel` (notches) and `coarse` (`Shift` or `LeftTrigger`: wheel steps and step buttons are big ones; scrolling and dragging ignore it). `UiPointer::from_input(input, extent)` fills it; a struct literal works too. Outside the window (the recorded `cursor_inside`, `ludion docs input`) with the left button up, `from_input` writes a NaN position and no wheel, so nothing is hovered, consumed or scrolled and a tooltip goes down; a held press keeps tracking through its release. A hand-built pointer does the same with a non-finite position.

## Rules

- **Topmost wins.** The hovered element is the greatest `(order, entity id)` among the elements under the pointer, the key extract draws by, so the last drawn wins; an entity's `order` is the greatest of its UI components under the pointer. Group clips, layout scroll, culling and `visible` apply exactly as drawn.
- **Every visible element blocks.** A decorative overlay drawn over a card takes the pointer; hide it with `visible: false` to let clicks through.
- **The item** is the hovered element itself, or the first group up its `group` chain that is an item of a live focus panel — a card's `fill_group` face resolves to the card.
- **Hover focuses on change.** With `UiFocus` on the cursor, focus moves when the hovered item changes and on a press; a mouse resting on one card never takes focus back from the pad, even when the pad's own scroll or `UiList` window moves another item under it (`UiFocusState.scrolled`). Its focus move never writes `UiLayout.scroll` (`ludion docs ui-scroll`).
- **Lists.** Hovering an enabled line of the focused `UiList` makes it the list's `selected`; this needs the list focused, so it needs `UiFocus`. A disabled line is never selected.
- **Activation on release** (never from a press in a slider's box or on a step button) over the item the button went down on returns `UiActivation { item, index }`; dragging off before the release cancels. For a `UiList`, `index` is the line under the release: a release on another line of the same list activates that line, a release on a disabled line or the title activates nothing. Any other item has `index: None`.
- **Drag capture.** `consumed` is true while hovering UI, while a press that started on UI is held, and on its release tick: a press on a card dragged onto the ground and released there never reaches the world pick. A press that started on empty screen is not captured; dragged onto UI it is consumed by the hover only. A drag of a `UiDraggable` is also consumed through its release and reports that release as `drop`: the world sees it through `drop`, not the click pick.
- **Values.** Sliders and step buttons take the press; each call clamps every `UiValue` of the cursor's kind into its range (`ludion docs ui-value`; the buttons, `ludion docs ui-value-step`).
- **Writes only on change.** `UiPointerState`, focus and a list's `selected` are written only when they change, so a still mouse leaves the hash untouched. A non-finite position hits nothing.
- **Sim or presentation.** A cursor routes only over UI of its own kind: a sim cursor the sim elements, a presentation cursor the presentation ones, so hashed state never names a presentation entity. A presentation overlay drawn over a sim card does not block a sim cursor. Step a sim cursor from a sim system and a presentation cursor from a `presentation_system`: from a sim system a presentation cursor reports `L1627` once and writes nothing. A sim cursor places world-anchored UI with the sim camera only; without one those elements are skipped, `L1627`.
- **Determinism.** The state depends on the render extent, as mouse positions already do: a recording carries both, so a replay at its recorded extent repeats exactly.

## Drag and drop

```rust
let r = ui_pointer_step(world, cursor, pointer, ctx.time);
if let Some(drag) = &r.drag { /* held: preview `drag.payload` */ }
if let Some(drop) = r.drop {
    if let Some(cell) = drop.target { /* `drop.payload` goes into `cell` */ }
    else if !drop.over_ui { /* dropped on the world: pick from `drop.position` */ }
}
```

`target: None` with `over_ui: false` is a drop on the world, which the game picks from `drop.position` (render pixels): `math::camera_ray`, then `math::ray_ground_plane` for the ground or `math::ray_tilemap_cell` for a tile (`ludion docs tilemaps`, "Picking a cell"). `target: None` with `over_ui: true` is UI that refuses the payload.

`UiDraggable`, on a `UiFocusable` item:

| field | default | meaning |
| --- | --- | --- |
| `payload` | required | what is dragged; empty is `L1628` |
| `threshold` | `8.0` | pointer travel that starts the drag, canvas units; not finite or not above 0 is `L1628` |
| `ghost` | none | a `UiGroup` shown under the pointer; a refused one (below) is `L1629`, never shown |

Without `UiFocusable` the component is ignored (`L1629`).

`UiDropTarget`, on any UI element:

| field | default | meaning |
| --- | --- | --- |
| `accepts` | required | payloads taken; an empty list or an empty string in it is `L1628` |

- **Click or drag.** The press becomes a drag on a tick at least `threshold` canvas units (1080 tall) from where it went down, and stays one. A drag never activates; a release below the threshold is a click.
- **Same-tick release.** A move past the threshold and the release arriving in one tick is a drop, with no `r.drag` before it. A press and release in one tick is a click.
- **Results.** `r.drag` (`source`, `payload`, `ghost_offset`) is set every held tick of the drag; the release tick sets `r.drop` (`source`, `payload`, `target`, `over_ui`, `position`) instead. `ghost_offset` is cursor minus press position in render pixels, for a game that draws its own copy keeping the grab point; the engine's `ghost` is centred on the cursor instead.
- **Focus is frozen.** While dragging, release tick included, focus stays on the source and no `UiList.selected` follows the pointer, so a drag across a list changes nothing in it; `drop_hover` is the hover signal.
- **Target.** The first `UiDropTarget` accepting the payload (exact string), from the hovered element up its `group` chain, so a target on a panel takes drops on its children. `UiPointerState.drop_hover` names it during the drag: restyle from it.
- **Ghost.** A top-level `UiGroup`, authored `visible: false`: while dragging it is shown with its box centred on the pointer (the step writes its `anchor`, `offset` and `visible`), hidden after, and never hovered. Several draggables may share one. Refused (`L1629`, the drag still works): a group with a `group`, the source itself or an ancestor of it, one carrying `UiFocusable`, `UiFocusGroup` or `UiSpan` (a span replaces the offset that carries the ghost).
- **Cancel.** A source that dies or loses `UiDraggable` mid-press yields no drop and no activation.
- **Hash.** The drag fields are written only for a press on a draggable, so a session without one hashes as if drag and drop did not exist.

`crates/ludion/examples/ui_drag_drop.rs` is the copyable whole: verb tiles dragged onto a timeline strip or the ground (`cargo run -p ludion --example ui_drag_drop`).

## Gotchas

- A visible alpha-0 full-screen overlay (a fade, a damage flash) swallows every world click; hide it with `visible: false`.
- **Order the systems.** A world pick registered before the UI system reads last tick's `consumed`, and a click on a card selects the ground on its first tick.
- **Mouse and pad together:** call `ui_focus_step` and `ui_pointer_step` on the same cursor each tick; the mouse takes focus back from the pad only on another item or a press (content moved by `ui_scroll_by` or your own `scroll` write counts, the pad's scroll does not).
- Limits: the left button only; wheel scrolling is `ludion docs ui-scroll`; no touch; no opt-out component for a drawn element that should pass clicks; no pad or keyboard drag; no auto-scroll while dragging.

## Next

- `ludion docs ui-focus` — the cursor, panels and items the pointer focuses.
- `ludion docs ui-layout` — the panels: slots, fit, scroll and clip.
- `ludion docs ui-value` — a number the arrows, pad, mouse and step buttons change.
- `ludion docs ui-scroll` — the wheel over scrolling panels.
- `ludion docs ui-tooltip` — text shown beside the hovered element.
- `ludion docs screen-ui` — the canvas, anchors and `order`.
- `ludion docs tilemaps` — picking the cell a world drop lands on.
