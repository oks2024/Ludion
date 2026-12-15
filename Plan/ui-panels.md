# Plan: UI panels — layout on `UiGroup`, focus across panels, UI-consumed pointer

> Status: **Chunk 1a mechanized** (the `UiLayout` component, its validation and the pure layout function); **1b mechanized** (extract and `ui_hit` place children in their slots, `UiSlot` order, docs topic `ui-layout`, example `ui_layout`).
> **Chunk 2 mechanized** (focus: F1–F4, docs `ui-focus`, example `ui_focus`). **Chunk 3a mechanized**
> (`ui_pick` over one shared hit scene, `UiPointerState`, `ui_pointer_step`, `L1627`; P1–P6); **3b
> mechanized** (facade, docs topic `ui-pointer`, example `ui_pointer`).
> **Chunk 4a mechanized** (drag and drop core: D1–D3, `L1628`/`L1629`).
> **Chunk 4b mechanized** (docs topic `ui-pointer` drag and drop section, example `ui_drag_drop`).
> **Chunk 4c mechanized** (review fixes: same-tick release, ghost refusal, D4); `UiPointerState` no
> longer derives `Eq`.
> **Chunk 5a mechanized** (wheel scrolling: S1–S6, docs topic `ui-scroll`, example `ui_scroll`).
> **Chunk 5b mechanized** (`UiScrollBar`: S7–S13, `L1698`, `UiPointerState.thumb_grab`; the bar in `ui_scroll`).
> **Chunk 6a mechanized** (`UiValue`: V1–V6, `L1699`).
> **Chunk 6b mechanized** (`UiSlider`: V7–V12).
> **Chunk 6c mechanized** (keyboard and pad: V13–V18, docs topic `ui-value`).
> **Chunk 6d mechanized** (mouse drag: V19–V25).
> **Chunk 6e mechanized** (wheel on a value: V26–V30).
> **Chunk 6f mechanized** (step buttons: V31–V37, docs topic `ui-value-step`).
> **Chunk 6g mechanized** (example `ui_value`).
> **Chunks 7a–7e mechanized** (tooltips, text and panel: T1–T13, `L1637`, `L1638`, docs topic `ui-tooltip`, example `ui_tooltip`).
> **Chunks 8a–8b mechanized** (relative sizing: `UiSpan`, `UiSlot.grow`, R1–R6, `L2309`, example `ui_bar`); R1–R6 provisional with P11.
> **Decision P11 is provisional — the owner has not confirmed it.**
>
> Owed: a gallery scene for ui-panels and its Windows/macOS goldens (a 24-card grid and an order menu
> at 16:9 and 21:9, and a spanned bar at 16:9, 21:9 and 4:3). No gallery scene or golden ships before a pinned machine can bless it; layout is
> proven meanwhile by exact numeric rect tests and CPU asserts on extract and `ui_hit`.
> Owed: a gallery scene with Windows and macOS goldens for a scroll bar on a column and on a row, and a human look at the
> bar's default colours and size (no gallery scene ships before a pinned machine can bless it).
> Owed: a human check of trackpad scroll speed (`wheel_step` 40 canvas units per notch, fractional deltas proportional).
> Owed: a gallery scene with Windows and macOS goldens for a slider, and a human look at its default colours and sizes.
> Owed: a human feel check of a `UiValue`'s repeat and coarse (big step) speed on keyboard and pad.
> Owed: a human feel check of dragging a slider with the mouse.
> Owed: a human feel check of stepping a `UiValue` with a mouse wheel and a trackpad; try Shift+wheel on macOS for the big step.
> Owed: a human feel check of holding a step button.

Asked for by an external game: many panels (a grid of unit cards, order menus), fully playable with a
controller or with keyboard and mouse, and a click on UI that does not also reach the world.

## Why

`Plan/ui-widgets.md` deferred three things with written triggers, and all three have fired:

- **Layout engine** — trigger "an inventory grid". A panel of 24 unit cards is that grid; today every card
  is placed by hand with anchor and offset arithmetic, and nothing re-flows when the count changes.
- **Focus across several live lists** — trigger "one screen with two simultaneously navigable lists". The
  card grid and the order menu are both live on one screen.
- **Input routing** — `ludion docs screen-ui` says "there is no input routing to UI": a click on a card also
  selects the ground unless the game filters world clicks itself.

`UiGroup` (`Plan/ui-hud.md` decisions 18–26) already is a container: a box, nesting up to 8 deep, a clip,
opacity, visibility, tweens. What it lacks is a way to place its children for them.

## Decisions

**P11 (provisional, owner to confirm). No retained widget tree; layout is one component on `UiGroup`.**
A `UiLayout` component on an entity that carries a `UiGroup` arranges that group's direct children. The
children stay the existing components (`UiRect`, `UiText`, `UiList`, `UiRadial`, `UiShape`, nested
`UiGroup`); a card is a nested `UiGroup`. *Rejected:* (a) a retained widget tree with its own node types —
a second way to say what `UiGroup` + `group` refs already say (Pillar 6), hidden from the editor's
generic inspector; (b) flexbox — grow/shrink/basis/wrap/align-self is a large surface nothing here needs;
(c) layout fields on `UiGroup` itself — every existing group would carry them, and a serde-defaulted
field on a hashed component moves every scene's `WorldHash` (the `UiText.wrap_width` lesson).

**L1. `UiLayout` fields.** `direction: row | column | grid` (default `column`); `columns: u32` (grid only,
default 1, at least 1); `gap: f32` (canvas units between slots on both axes, default 0); `padding: f32`
(uniform inset of the group box, default 0); `fit: none | width | height | both` (default `none`);
`scroll: f32` (canvas units along the scroll axis, default 0). `columns`, `fit` and `scroll` are skipped
when default. *Rejected:* per-side padding and separate row/column gaps (no consumer); a `scroll:
vertical` mode switch (the axis follows from `direction`, so a mode is a second spelling).

**L2. Layout is a pure function of content and screen size.**
`ui_layout(&UiLayout, group_size, child_sizes) -> UiLayoutResult` in canvas units, relative to the group
box's top-left. No state, no system, no frame-to-frame memory; extract calls it every frame. Screen size
enters only through the group's own anchor resolve (a fixed canvas-unit box pinned to an anchor).

**L3. Slots.** The inner box is the group box inset by `padding`. `column`: slot `i` spans the inner width
and the child's height, stacked with `gap`. `row`: the transpose. `grid`: uniform cells of the largest
child width × largest child height, filled row-major `columns` wide. Content packs from the inner box's
top-left; centring a whole panel is done by `fit` plus the group's anchor. A child resolves inside its
slot exactly as it would inside a group box (`group_delta` against the slot), so the child's own anchor
aligns it within the slot. A card that needs a background filling its slot is a nested `UiGroup` with a
`fill_group` rect inside. *Rejected:* an `align`/`justify` field (the child's anchor already says it).

**L4. Fit.** On a fitted axis the group's effective size is content + 2 × padding and replaces `UiGroup.size`
for that axis, so an anchored panel stays pinned as its content grows. Nested layouts resolve deepest
first (chains are at most 8).

**L5. Scroll.** The scroll axis is x for `row`, y for `column` and `grid`. The applied scroll is `scroll`
clamped to `[0, max(0, content − inner)]` (a non-finite value counts as 0) — clamped when applied, never a
diagnostic, like `UiList.selected`. Overflow is cut by the group's existing `clip`; under a clipping group a
slot that does not overlap the group box is not drawn and not hit (focus skips it too). Without a clip,
every slot draws. *Rejected:* a
scroll state component (the offset is one number the game or the focus step writes).

**L6. Which children, in what order.** A direct child is an entity whose `UiRect`, `UiText`, `UiList` or
`UiGroup` names this group in `group`; an entity carrying several of them (a `UiRect` and a `UiText`) is one
slot, sized by the component-wise maximum of those elements. Sizes are authored, never tweened, so a
pop-in does not reflow its neighbours: a rect's `size`, a text's drawn block, a list's text block (its
background inflates past the slot by `padding`), a group's `size` or its fitted size. Order is
`(UiSlot.order, EntityId)` ascending, an absent `UiSlot` counting as `0`: entity ids follow scene file
order, but a runtime spawn reuses the last freed index, so id order alone puts a respawned card mid-list. A child that draws nothing —
`visible: false`, empty text, an empty list — takes no slot and no gap. Not laid out, and placed against
the group box as before: an entity with a `fill` or `fill_group` rect naming this group (a `fill_group`
rect is the panel's backdrop; its text naming another laid-out group still takes a slot there), one with a `UiWorldAnchor`, and `UiShape`/`UiRadial` elements (wrap them in a card group).
`UiSlot { order: i32 }` is its own component, appended after `UiLayout`, not a field on
`UiRect`/`UiText`/`UiList`/`UiGroup`: a defaulted field on a hashed component moves every scene's
`WorldHash` and the replay corpus, an appended component moves nothing. It has no effect, and no
diagnostic, outside a laid-out group. *Rejected:* the draw `order` field as the sort key (it means draw
order).

**L7. Validation.** `UiLayout` is registered validated, and `UiSlot` (L6) is appended after it, last in the registry: a non-finite or negative `gap` or
`padding`, a non-finite `scroll`, or `columns: 0` on a grid is one new error code, `L1623` (`UI_LAYOUT_INVALID`); `L1624`–`L1626` are focus and `L1627` is reserved for pointer.
A `UiLayout` on an entity without `UiGroup` has no effect: the existing warning `L1617`, its explanation
widened.

**L8. Determinism and hashes.** Pure `f32` arithmetic, sequential sums in child order, no transcendentals.
Appending a component moves no existing `WorldHash`, replay or golden; the component schema snapshot and
the pinned registry order are append-only. No protocol command, so the wire schema hash does not move.

**F1 (provisional, owner to confirm). Four appended components; focus needs a layout.**
`UiFocusable {}` marks a laid-out child as an item. `UiFocusGroup { order: i32, last: Option<EntityId> }`
on an entity carrying `UiGroup` + `UiLayout` makes that layout a panel; its focusable direct laid-out
children are its items, in slot order. `UiFocus { repeat_delay: 0.4, repeat_interval: 0.1, deadzone: 0.5 }`
(seconds, seconds, stick magnitude) holds a cursor's tunables; `UiFocusState { focused, held, held_ticks }`
is what the engine writes beside it — the `MeleeSwing`/`MeleeSwingState` split, so the authored part never
churns. An entity with `UiFocus` is one cursor; two cursors (split screen) are two entities. A `UiFocusable`
that is not a laid-out child of a `UiFocusGroup`, or a `UiFocusGroup` without `UiGroup` + `UiLayout`, is
the warning `L1625` (`UI_FOCUS_IGNORED`) and is skipped; bad `UiFocus` numbers are `L1624`
(`UI_FOCUS_INVALID`). `L1627` stays reserved for chunk 3. *Rejected:* focus on hand-placed elements (a
second geometry source; wrap them in a layout); a focus `order` field (the slot order already is one);
an engine-registered focus system (`Plan/ui-widgets.md` decision 4 — the game calls the step).

**F2 (provisional). One step the game calls; directions by geometry, then by panel order.**
`ui_focus_step(world, cursor, nav, rate) -> UiFocusResult` (V13) runs once per tick from a game system.
`UiFocusNav` carries held levels `up`/`down`/`left`/`right`, the raw `stick`, and edges `next_group`,
`prev_group`, `activate`, `back`; `from_input` binds arrows, d-pad, left stick, `Tab`/`Shift+Tab`,
shoulders, `Enter`/`Space`/`South`, `Escape`/`East`; `from_actions` reads `ui_prev`/`ui_next` (up/down,
the `UiList` names), `ui_left`, `ui_right`, `ui_next_group`, `ui_prev_group`, `ui_activate`, `ui_back`,
falling back per field. Inside a panel a direction picks the item whose unscrolled slot centre lies
strictly that way with the least `along + 2 × across` distance (canvas units; ties → earlier slot).
With none, right/down move to the next live panel by `(order, id)`, left/up to the previous, no wrap;
`next_group`/`prev_group` wrap. Entering a panel lands on its `last` if still an item, else its first.
A panel is live while it and every ancestor group are `visible` and it has an item. Panel geometry never
reaches across panels, so the result does not depend on the render extent (host state, never hashed).
A focus that died, stopped being an item or left a live panel is repaired to the first live panel's entry
item. A cursor only sees panels and items of its own kind (sim or presentation entities), so a hashed
`UiFocusState` never names a presentation id; a presentation cursor stepped from a sim system, where its
panels are invisible, is the warning `L1626` (`UI_FOCUS_PHASE`), once, and moves nothing. *Rejected:* cross-panel geometry (needs a viewport in sim, or a reference canvas that disagrees
with what is drawn at 21:9).

**F3 (provisional). The repeat latch is hashed sim state.** A direction resolves from the levels
(up, down, left, right priority; opposite pairs cancel) else the stick past `deadzone` (dominant axis,
ties vertical; stick `+y` is up). A new direction fires at once; held, it fires again at
`repeat_delay` ticks and every `repeat_interval` after (seconds → ticks round half up, minimum 1, as
input actions). `held`/`held_ticks` live in `UiFocusState`, so a rerun and a snapshot restore repeat
identically; nothing is written while nothing changes.

**F4 (provisional). Scroll follows focus; activation is a return value; `UiList` is one item.**
On every focus change the step writes the panel's `UiLayout.scroll` to the smallest value that shows the
focused slot whole (its start when larger than the view), clamped, only when it differs — the one writer
of focus-driven scroll; the wheel, routed by `ui_pointer_step` (S1–S6), writes the same field. `activate` returns `UiActivation { item,
index }`. A focused `UiList` keeps its own cursor: up/down (repeat included) go to `UiList::navigate`, so
they never leave the list; left/right and the group edges leave it; `activate` returns the list's
`navigate` result as `index` (none on a disabled item). `back` is the game's.

**P1 (provisional). `ui_pick(world, viewport, cursor, now) -> Option<EntityId>`** — the topmost drawn
screen-space element under `cursor`: among entities `ui_hit` is true for, the greatest `(order, id)`
(extract's draw key), an entity's `order` the max of its UI components that hit. Every visible element
counts; an overlay that must not block the pointer is hidden with `visible: false`. *Rejected:* an
opt-out component (trigger: a drawn overlay that must pass clicks). It reads both kinds; the step
routes over one.

**P2 (provisional). One hit scene per call.** `ui_hit` and `ui_pick` share one `HitScene` (camera,
fonts, locale, groups with their layout memo, poses) built once, so they cannot disagree and a pick
costs one pass over the entities, not one memo per element.

**P3 (provisional). `UiPointerState` (appended, hashed, engine-written)** on the cursor: `hovered`,
`item` (its focus item), `line` (the hovered `UiList` line), `press` (the element at press, while
held), `consumed`. Every id is of the cursor's kind. Driven by recorded input (mouse px and the render
extent), so reruns and restores agree.

**P4 (provisional). `ui_pointer_step(world, cursor, UiPointer, now) -> UiPointerResult`**, once per
tick before the game's world pick. A cursor routes only over UI of its own kind, as focus does; a
presentation cursor stepped from a sim system is `L1627` (once) and writes nothing; a sim cursor places
world-anchored elements with a sim camera only; without one they are skipped and `L1627` reports it
(once, when such elements exist). `UiPointer::from_input`
reads the left button. `consumed = hovered || press || (released && pressed-on)`: a drag that started on
UI stays UI's through its release tick. A non-finite position hits nothing.

**P5 (provisional). Focus.** An element's item is itself or the first group up its `group` chain that
is an item of a live panel. With `UiFocus` on the cursor, focus moves when the hovered item changes and
on a press (a resting mouse never re-steals it), never writing scroll; a hovered enabled line of the
focused `UiList` becomes its `selected` when the hovered line changes and on a press. A pad scroll or `UiList` window move under a still mouse sets `UiFocusState.scrolled`, and that tick's change of hovered item or line does not move focus or `selected` (a press always does).

**P6 (provisional). Activation on release over the pressed item** returns `UiActivation { item, index }`
(`index` the released-on `UiList` line; a disabled line activates nothing). Works without `UiFocus`.
*Rejected:* activation on press (no cancel by dragging off), a UI event queue.

**D1 (provisional). Drag sources and drop targets are two appended components.**
`UiDraggable { payload, threshold: 8.0, ghost }` on a focus item (needs `UiFocusable`, `L1629`),
`UiDropTarget { accepts }` on any UI element; empty payload/accepts or a bad threshold is `L1628`.
A drop target matches a payload by exact string; from the element under the cursor up its `group`
chain, the first target accepting the payload wins. *Rejected:* typed payloads (a string is what
canonical text and the game's own tables carry); a drop callback or event queue (P6).

**D2 (provisional). A drag is a press on a draggable past a canvas-unit threshold.**
`UiPointerState` gains `drag_source`, `drag_from`, `dragging`, `drop_hover` and `drag_ghost` (the
ghost being shown, so it can be hidden after its source is gone), written only for a press on a
draggable, so a session without one hashes as before. `ui_pointer_step` returns
`drag: UiDrag { source, payload, ghost_offset }` on every held tick past the threshold and, on the
release, `drop: UiDrop { source, payload, target, over_ui, position }`; a drag never also
activates. The source dying or losing `UiDraggable` cancels it silently.

**D3 (provisional). A drop on the world is the game's pick; `consumed` keeps P4's rule.**
Reconciles "Drag capture" (`ludion docs ui-pointer`): a press on a non-draggable keeps today's
capture, and a drag is still consumed through its release tick, so a release-reacting world pick
never treats a drop as a ground click. Only draggables produce drops: `target: None` with
`over_ui: false` is a drop on the world, which the game resolves from `position` (render pixels)
with `math::camera_ray` and `ray_tilemap_cell`/`ray_plane`. The optional `ghost` (a top-level
`UiGroup`) is centred on the cursor and shown while dragging, hidden after, and never picked.
*Rejected:* a world point in `UiDrop` (the game owns the plane or tilemap it drops on).

**D4 (provisional).** During a drag, focus stays on the source and a hovered `UiList` keeps its
`selected`; `drop_hover` is the hover signal. *Why:* dragging across a strip must leave no hashed
side effect.

**S1 (provisional). A scroller is a clipping `UiGroup` with a `UiLayout` that overflows.**
The wheel moves only a group whose `clip` is not `none`, whose `wheel_step` is above 0 and whose content
exceeds its view on the scroll axis (y for `column`/`grid`, x for `row`). `UiList` is not one: it has no
scroll offset.

**S2 (provisional). `UiLayout.wheel_step`, canvas units per notch, default 40.**
Canvas units, like `scroll` and `gap`, so a notch is the same distance at any render extent; `0`
opts a group out (a game that scrolls it itself), a bad value is `L1623`. Fractional deltas scale it, so
a trackpad scrolls proportionally. `UiPointer` gains `wheel` (notches).

**S3 (provisional). Hand-over is stateless.** Each tick the wheel goes to the innermost
scroller under the pointer that can still move that way, else the next one out; a vertical wheel moves a
row only when no column or grid scroller is under the pointer at all (a column at its end does not hand
over to a row). No capture or timer, so nothing is hashed beyond the scroll and a replay
repeats exactly. *Rejected:* locking the wheel to the scroller it started in (hidden state, a stuck
inner list).

**S4 (provisional). `UiPointerState.wheel_consumed` stays true at an end.** A scroller
that took the wheel but could not move still takes it, so a camera zoom does not fire through a list
that ran out. Separate from `consumed` (the click), which a hovered list does not imply for the wheel.

**S5 (provisional). Gaps scroll, covering panels block, one `ScrollRange`.** Over the gap
between rows the list behind still scrolls (the pick returns the backdrop, the walk starts from the
scroller holding the cursor); a panel drawn over a scroller blocks it. Layout, hit and the wheel share
one `ScrollRange`, so the limit is the one drawn.

**S6 (provisional). `ui_scroll_by(world, group, delta) -> f32`** is the same clamped
write for a game's own input (a stick, Page Up/Down on a page without focusable items); it returns the
distance applied and measures authored sizes, with no clock or viewport, as the focus step does.

**S7 (provisional). `UiScrollBar` is its own component** beside `UiGroup` + `UiLayout`, not fields on `UiLayout`. A
scroller without a bar stays byte-identical in scenes and hash, a game that wants none writes nothing, and the colours
and size belong to the look, not to the placement. Without either neighbour it is `L1617`; bad values are `L1698`.

**S8 (provisional). The gutter is always reserved.** `width + gap`, inside the padding, is taken from the slots with or
without overflow. *Why:* a list that grows into overflow would otherwise narrow every row when the bar appears. The cost:
adding a bar narrows the slots of a list that fits, and the public `ui_layout` knows no bar. Grid cells keep the largest child's size, so a fixed-size grid whose cells fill the box has its last column under the bar: leave `width + gap` free, or use `fit: width`. An authored row width is kept likewise.

**S9 (provisional). No `order` field.** The bar draws right after the topmost element its scroller holds. *Why:* rows may
carry any `order` and greater ids, so no fixed number promises "above the rows"; a panel above every row still covers it.

**S10 (provisional). A bar hit is the scroller entity.** `hovered` reports the scroller, with no `item` and no `line`, so
a press on the bar focuses, activates and drags nothing and the wheel over it scrolls its list.

**S11 (provisional). A track press centres the thumb and drags on.** One press starts one grab, the half-thumb distance
when it landed on the track, so the thumb sits under the pointer at once and a press-and-drag is one gesture. No
page-repeat: it would need a timer in hashed state.

**S12 (provisional). The bar captures the pointer until release,** and `UiPointerState.thumb_grab` (the distance along the
track from the thumb's start to the pointer) is the only state. The pointer may leave the bar; the wheel scrolls nothing
while grabbed, and the release activates nothing.

**S13 (provisional). `UiFocusState.scrolled`.** A pad scroll moves rows under a resting mouse, and the pointer step then
saw a new hover and took the focus back. `ui_focus_step` records that it moved content and the pointer step reads it, in
either call order; the pointer step clears it once read (and `ui_focus_step` on its next call), so a game that stops
calling the focus step does not lose hover focus. *Rejected:* keeping the last pointer position, written on every mouse move and changing the hash of
every session with a moving mouse. Content moved by `ui_scroll_by` or a game's own write is not seen.

**V1. `UiValue` owns its arithmetic**, as methods in `ludion-components`: it is meaningless without the fields, needs no
`World`, and the engine and facade already see the crate. *Rejected:* `ludion-core` (five loose f64s), `ludion-engine`.

**V2. Canonical f64: count in integers, divide once.** With the smallest `d` in `0..=12` for which `min` and `step` are
both `n / 10^d` with integer `n`, a legal value is `(m + k*s) as f64 / 10^d`: both operands exact, one correctly rounded
division, so the f64 the literal parses to, on every platform. With no such `d` (1/3, or an integer past 2^53):
`min + k as f64 * step`, never an accumulated sum. `max` is returned as the field itself (a zero end as `+0.0`). In a
range of more than 2^53 steps, one press may jump to an end.

**V3. `big_step` absent means 10 steps.** Authored, it is a whole multiple of `step` (`L1699`), so a big step stays on the
grid. A live write that is not one is rounded to a whole number of steps, at least 1.

**V4. Only numbers that can never mean anything are errors:** a non-finite field, `step <= 0`, a `big_step` that is not a
positive multiple of `step`. `min >= max` (a locked control) and a `value` off the grid or out of range are legal. No
method panics on any field values, since a game writes them live.

**V5. `UiValue` without `UiGroup` is `L1617`,** as `UiLayout` and `UiScrollBar` are: same cause, same fix.

**V6. A step lands on a legal value in its direction, with a tolerance of `1e-3 * step`.** A value that close to a legal
position counts as standing on it (an exactly equal position first, else the nearest), and a grid point that close
below `max` is `max`, not a stop of its own. *Why:* games keep settings as f32,
and `0.3f32 as f64` is 0.30000001192: compared exactly, the first press down would do nothing visible. Only the steps use
the tolerance; clamping and fractions are exact, and a step returns a value the caller decides to write.

**V7. `UiSlider` fields**, f32 canvas units, all with defaults: `direction` (`horizontal` | `vertical`), `track_width` 8
(across the axis; 0 draws a thumb alone), `thumb_size: [along, across]` `[16, 16]` (one pair covers a round knob, a thin
handle, and `[0, 0]` for a plain gauge), `corner_radius` 8 (all parts, at most half of each shorter side),
`track_color`, `fill_color`, `thumb_color`, `disabled_opacity` 0.4, `order` 0. No `visible`, `group` or box of its own:
the `UiGroup` beside it has them.

**V8. One geometry, inside the box.** The thumb travels `box length - thumb length`. The track covers exactly that travel,
inset by half a thumb at each end, so `fill length / track length` is `UiValue::fraction()`. Every extent across is capped
at the box, the thumb's length at the box length. Vertical: min at the bottom.

**V9. A plain `order`, not the bar's "after the topmost element".** A game needs both directions, a backdrop under the
slider and a label over it. It sorts by `(order, slider entity id)`: a child spawned after it draws over it at the same
`order`, and a backdrop in the same group needs a lower one (or belongs in the parent group).

**V10. The whole group box is hit**, through the group's scale, rotation, clip and visibility, with the slider's draw key:
a thin track would be hard to press, and V8 keeps everything drawn inside the box.

**V11. Disabled and locked look the same:** every part's alpha times `disabled_opacity`. Both mean "cannot be moved". Such
a slider is still hit and still blocks the world.

**V12. Diagnostics.** Without `UiGroup` or `UiValue`: `L1617`, draws and hits nothing. Bad numbers: `L1699`. A
`UiScrollBar` on the same entity needs its `UiLayout` and draws over the slider; no diagnostic.

**V13. `ui_focus_step -> UiFocusResult { activation, value }`** (breaking, `Default`). `value: Option<UiValueChange
{ item, value, committed }>`. The returns that were `None` are the default.

**V14. A direction along the axis belongs to the control.** Axis: `UiSlider.direction`, horizontal without a slider.
Right and up increase. At an end, locked or disabled it does nothing and focus stays. `coarse` uses `big_stepped`. The
cross axis, group edges and activation are as for any item.

**V15. The open edit is two hashed fields of `UiFocusState`**, skipped at default: `edited` and `edited_value`, the
control the hold changed and the value last reported. The step reports whenever the control's value differs from
`edited_value`, whoever wrote it. *Why the value too:* when `ui_pointer_step` runs first it does the clamp, and the focus
step must still report it. `UiFocusState` does not derive `Eq`. The edit ends, and commits once, when the direction is
released or replaced, or focus is no longer on the control. It is dropped with no report when the control is dead, hidden
(own group or an ancestor), disabled, or has lost `UiGroup` or `UiValue`. A control that became locked still commits: a
stock that fell to 0 is a real final value.

**V16. A hold changes only the control it was pressed on.** `UiFocusState.held_on` is set when a new direction starts
and the focused item, after group edges, is a `UiValue` control, whether or not it can step; it is never set for another
item, so other UI keeps its hashes. The hold steps only while `held_on` is the focused control. Once focus is seen on
another item, whoever moved it (that direction, Tab, the mouse, a repair, or the game writing `focused`, say to open a
submenu), it is cleared until the direction is released or changes. *Why:* otherwise holding right across a row of
buttons runs into a slider and changes a setting. Cross-axis moves are not affected.

**V17. A tick that commits also steps.** When a tick ends an edit and a new direction fires on a control (right replaced
by left; Tab and a new direction together), the result is the commit, with the value from before the step (after the
live-range clamp), and the step happens in that tick, so the control's `value` is already one step past the reported
commit. If the step changed the value, the edit reopens (`edited_value` the value before the step) and the next call
reports the preview, or the commit if the direction is already released. *Why:* the result carries one change, and
deferring the step lost a direction held for exactly one tick. *Rejected:* merging both into one report, which would
commit a value of the next edit.

**V18. Live range.** Both UI steps set each `UiValue` of the cursor's kind to `clamped(value)`, writing only a change,
never snapping, so a mouse-only game has it. Cost: one walk of the `UiValue` column; with none in the world it is an empty
query, with no allocation.

**V19. The scroll bar's capture, with its owner named.** A slider press uses `press` + `thumb_grab` as a bar press does
(distance along the axis, canvas units, from the thumb's minimum end to the pointer). `UiPointerState` gains, skipped at
default, `grabbed_slider` (the slider the capture holds) and `edited` + `edited_value` (the open edit and its last reported
value, as in `UiFocusState`). *Why the id:* `press` may be a label over the slider, which can die mid-drag, and one entity
can carry both a bar and a slider. *Why the edit is separate:* it can outlive its capture by one call. While held there is
no activation, line, `UiDraggable`, drop or wheel, as for the bar, and `UiPointerState.item` stays the held slider's item,
so a release over it is no new hover and takes no focus back.

**V20. What a press takes.** Up the group chain from the topmost element, the first entity that is a live panel's focus
item or a drawn slider of the cursor's kind wins; on one entity the slider wins. So a button inside the group clicks, a
draggable item inside it drags, and a label or icon passes the press to the slider, also when the slider entity carries
`UiDraggable`. A scroll bar on top keeps its press. The slider takes it only if the pointer is inside its own box: a
caption drawn outside the box is an ordinary click on the item, else it would send the value to an end.

**V21. Thumb or rest.** Inside the thumb's span along the axis, whatever the position across, the grab point is kept.
Elsewhere the thumb centres at the pointer at once. *Why along only:* the whole box is hit, so a press just above a thin
thumb must not move it.

**V22. The value moves only when the thumb must.** The wanted offset is `along - grab`, unclamped. Within `1e-3` canvas
units of the drawn offset nothing is written, at the ends too. Else the value is `at_fraction(fraction_at(..))`, written if
it differs. The result depends on the pointer, not on the current value, so a still pointer settles whatever the range, and
a still press keeps an off-grid value. No travel: never a write. A value the game writes during the drag is replaced, as a
held bar wins over a pad scroll.

**V23. Reports.** Every change since the last report is a `committed: false`, the clamp included once the edit is open.
When the capture ends an open edit commits once; a press and release in one tick gives that one report. Previews are always
followed by one commit or a drop, also if the thumb came back to where it started. A press that changed nothing reports
nothing. Not editable any more (dead, hidden, disabled, a component lost): the edit is dropped and nothing is written, but
the capture stays and the release is consumed. If it becomes editable again under the same press, the drag goes on as a
new edit, as a bar that returns does. Locked still commits.

**V24. One owner per control.** A press on a control with an open keyboard edit takes it over: the pointer's `edited` and
`edited_value` start from the focus state's, which are cleared, and `held_on` is cleared, so the hold is spent. One commit,
from the pointer. While a slider is held, each pointer step sets `UiFocusState.grabbed` to it, wherever the focus is;
`ui_focus_step` reads and clears it and never steps that control: a direction on it is spent. *Why read once:* a game that
stops calling the pointer step mid-drag blocks the keys for one call, not for ever. Focus moved away mid-drag, by Tab or
by the game writing `focused`, leaves the drag alone and the keys free on the other control; focus coming back finds the
slider still blocked.

**V25. A slider is never activated by the mouse from a press in its box,** enabled, disabled or locked; a press there
focuses its item in all three cases and consumes the pointer. A press on a caption outside the box activates the item. A disabled or locked one changes nothing. *Why:* otherwise disabling a control would make
it start returning activations. The keyboard's `activate` is unchanged.

**Nothing waits for the `value` slot** (the principle of V17). When a call commits an old edit and a new press also moves a
value, the write happens in that call: the result is the old commit, with the value from before the write, and the new edit
opens with `edited_value` = its control's value before the write. The next call reports the preview, or the commit if the
press has already ended. So an edit with no live capture, including an abandoned drag, is committed by the next call.

**V26. `UiValue.wheel_steps: u32`, steps per notch, default 0: off,** skipped at default. On `UiValue`, not `UiSlider`,
so a stepper with no drawn track can have it. *Why not `wheel_step`:* that name is a distance in canvas units on
`UiLayout`; this is a count. An integer needs no validator; a trackpad's fraction is in the wheel, not in the field. Off
by default: a wheel passing over a settings page must not change a setting.

**V27. Any scroller under the pointer wins,** whatever the axis and also at its end. Else the first control (`UiGroup` +
`UiValue`) up the group chain from the topmost element takes the wheel, if it opted in; the walk does not go past a
control that did not. Items and buttons inside the group do not block it. The wheel moves no focus. `wheel_consumed` is
true whenever an opted-in control is under the pointer and the wheel turned, also at an end, disabled or locked.

**V28. Up increases.** The vertical wheel counts; positive `wheel[1]` (turned away from the user) adds. With `coarse` and
no vertical part, the horizontal part counts.

**V29. Fractions accumulate** in `UiPointerState.wheel_rest`, in steps, below 1 in size, skipped at 0. Whole steps are
taken towards zero, after snapping a sum within `1e-4` of an integer, so ten tenths make one step. It is cleared when the
pointer is over another control or none, when the wheel reverses (before adding), when the value is at the end it is
pushed to, when the control is not editable or is locked, when a scroller takes the wheel, and while a slider or bar is
held. It is kept over ticks without wheel: a slow trackpad sends nothing on most ticks and would otherwise never make a
step. It is constant at rest, so the hash is still. If the game stops calling the step, less than one step is left, and
the next call clears it unless the pointer is on the same control. "The same control" is derived from `prev.hovered`, so
no second id is stored.

**V30. Each wheel change commits at once,** `committed: true` in the tick it changes: there is no end to wait for. With an
open keyboard edit on the control, a wheel change takes it over as a press does (V24); the commit closes the edit and the
hold is spent. A wheel tick that changes nothing leaves the edit alone. Nothing waits for the `value` slot: if the call
already commits an abandoned edit on another control, the wheel still steps now and opens the pointer's edit
(`edited_value` = the value before the step, or the keys' last reported value after a takeover), and the next call
commits it. An open pointer edit without a capture on the same control is closed by the wheel's own commit.
`UiPointer.coarse` (`from_input`: Shift or the left trigger, as `UiFocusNav`) makes the step `big_stepped`; wheel steps
and step buttons (V31) read it, scrolling and dragging ignore it, as a drag already places the value. A game with a rebound `ui_coarse` copies `nav.coarse` into it.

**V31. A step button is a component**, `UiValueStep { target, steps, big }`, on any UI element. `target` is required;
`steps` is a signed count, default 1; `big`, default false and skipped at default, counts in big steps. One function
decides a step, `UiValueStep::next(value, coarse)`: `big_stepped(steps)` when `big || coarse`, else `stepped(steps)`.
`coarse` makes any button big and adds nothing to one that is; it is read at every step of a hold. `steps: 0` can never
mean anything: `L1699` at `/steps`, and a live 0 does nothing. The button has no `enabled`: it is the target's.

**V32. What a press takes** is V20's walk with one more candidate: the first entity up the group chain from the topmost
element that is a drawn slider, a step button of the cursor's kind, or a focus item; on one entity slider, then button,
then item. So a label on a button presses the button, and a button inside a focusable control wins over the control. No
"inside its own box" test: a button has no track to jump along.

**V33. The hold.** The press steps at once, then after `repeat_delay` and every `repeat_interval` of the cursor's
`UiFocus` (the default one without), on the ticks the keys would use. The button holds the pointer until release as a
slider does: no activation, line, drag, drop, wheel or focus move; the press focuses the button's item. The release tick
does not step. Off the button nothing steps and the repeat clock stands still; back on it the clock goes on, with no
immediate step. "On it" means V32's walk from the topmost element finds this button. *Why:* leaving is how a player stops
a repeat without releasing; a clock that ran on would step on return at an unrelated moment.

**V34. One edit, one commit**, through `UiPointerState.edited`, with the target as `item`. Each step is a
`committed: false`, the end of the press commits once; press and release in one tick give the commit alone; a press that
changes nothing reports nothing. At an end the hold goes on and steps again if the range grows. A target that is dead,
hidden, disabled or no longer a control drops the edit, as V23. A button that is hidden, dead or without its component is
simply no longer under the pointer: nothing steps, the edit stays open and commits at the release. *Why not a drop:* the
control is alive and its steps were previewed; a game that hides "+" at the maximum must not lose the save. The press
stays captured and the release is consumed in every case. A `target` rewritten mid-hold commits the old control and steps
the new one as a new edit.

**V35. A button never activates**, by mouse or by `activate`, whatever the state of its target. *Why:* V25's reason, and
one input has one outcome; the result is in `value`. A slider's `activate` still activates: the key has nothing to do
with its value.

**V36. `activate` makes one step, committed at once, and does not repeat.** *Why no repeat:* `UiFocusNav.activate` is an
edge; a repeat needs a held twin of it in every input path, a second latch and a second way to end an edit, for something
the pad already has: make the control the focus item and hold left or right. When the call already reports another
control's commit, the step happens now and the next call commits it (V30's rule). The keys keep one open edit: with
another control's edit still open and unreported, `activate` is spent.

**V37. One owner per control.** A press takes over an open keyboard edit of the target (V24), and while the button is
held `UiFocusState.grabbed` is the target: neither a direction nor `activate` on any button steps it. `activate` that
moves a value takes over an open `UiPointerState.edited` on that target. One commit per value, whichever step reports it.
A sim cursor ignores a presentation button; a button whose target is of the other kind takes the press and does nothing,
so hashed state never depends on a presentation entity.

### Tooltips

Asked for by an external game: a short text beside a UI element the mouse rests on or the pad focuses.

**T1. Two components and a state.** `UiTooltip` (`text`, `key`, `args`) sits on any UI element; `UiTooltipView`, the
timing, placement and look, on the cursor; `UiTooltipState`, engine-written and hashed, beside it. *Why the timing is on
the cursor:* a menu should feel uniform, and two players may want different delays or sizes. No per-element delay. A
cursor without a view writes no tooltip state, so a world without one keeps its hash.

**T2. Its own step,** `ui_tooltip_step(world, cursor, time)`, after the focus and pointer steps and the systems that write
text. It counts the sim's real ticks, so it runs over a held `GameClock`. Times are absolute ticks and state is written
only on a change: an idle wait leaves the hash still.

**T3. The last input owns it.** The focused item after keys or pad, else the hovered element; the input steps say what the
player did (`by_focus`, `interrupt`) and the tooltip step never infers it. A focus moved by the mouse is not pad focus,
and a hover moved by a pad scroll is not the mouse's. A game's write of `focused` is no input.
*Why `interrupt` rather than reading the pointer state:* a press and release in one tick leave no trace there, and a
pointer step that stops mid-press would leave it set for ever.

**T4. Nearest up the group chain**, of the cursor's kind; an empty tooltip stops the walk, so it mutes a panel's for one
child. A second tooltip soon after one went away waits `next_delay`; a press or a scroll closes that window. A press hides
until the element changes, because the player is acting, not reading; `activate` and a pad value change keep it.

**T5. Text changes in place** with no new wait. Empty text shows nothing, and so does a key in no locale: the key is for
the author (`L5133`), not the player. Disabled and locked controls keep their tooltips.

**T6. A stopped step takes its tooltip off the screen.** The step records the tick in an unhashed resource, and drawing
reads it. A rebuild other than a load installs it empty, so a restored tooltip draws until the first tick. *Why not
"the source is still drawn":* a HUD element stays on screen in a mode where the game runs no UI step. *Why a resource:* a
skipped field would be copied with a checkpoint's columns and carry another world's tick.

**T7. Placement is in extract**, never hashed (the extent is not sim state). The box sits beside the visible part of the
element, read from the rows already emitted for it, on the preferred side, its opposite or the other two, then clamped;
nothing is remembered between frames. It draws above all UI and is never picked. A faded element (opacity exactly 0) has
none; an authored alpha of 0 is not a fade.

**T8. Two cursors show two tooltips.** *Why:* they are two players or two layers of UI, and picking one would let hashed
state depend on a presentation entity, or starve a player.

**T9. Not built,** each with its trigger:
- Tooltips on the lines of a `UiList` or the items of a `UiRadial` — a screen whose items cannot be elements of their own.
- Styled runs in the text — a tooltip that needs two styles in one run of text.
- A box that follows the pointer — a game or a sitting that judges the fixed box wrong.
- Touch — touch input in the engine.

**T10. A panel is shown by extract; nothing is written to the world.** `UiTooltip.panel` names a top-level `UiGroup`
authored `visible: false`: an item card, a description, a key picture. Extract resolves it as visible in its own
`UiGroups`, sets its rows aside and moves them by one translation to the place T7 gives its group box. Every other
reader still sees it hidden, so it is never picked, focused or scrolled and no hash moves. The game fills it when the
step reports `changed`. *Rejected:* a step write, as for the drag ghost (D3): the sim knows neither the render extent nor
the fitted size, so it cannot flip or clamp; every move would be hashed, a step that stops would leave the panel on
screen (T6 again), and pick, focus and wheel would each need an exclusion.

**T11. Panel or text, and refusals.** Both is `L1637`, and a live write of both shows the panel; neither is legal, for a
text filled live or a child that mutes. A panel that is dead, of the other kind, without a `UiGroup`, nested, the element
or above it, in the focus system, world-anchored or `visible: true` is `L1638` and shows nothing. *Why no fall back to
the text:* a scene would ship with a card nobody sees and no sign of it. The kind is checked first, from the id alone,
so a sim cursor never reads a presentation entity.

**T12. Two cursors, one panel: the last to come up owns it,** within a tick the one stepped last. A cursor whose
tooltip goes up on a panel, or that switches to it while up, takes it: `UiTooltipState.panel` names it, its `due`
becomes this tick and the other holders' `due` is cleared, so they go down at their next step and stay without it until
their own tooltip comes up again. *Why the panel does not go back:* it holds the other element's content, and the step
of the first reports no change, so the game would not refill it. So who owns a panel never depends on what is drawn: if
the owner's element is culled or faded, nobody draws it. Drawing takes the greatest `(due, cursor)`, for the authored
states no step has run on. Two players who read cards at the same time need a panel each.

**T13. A panel's box is its group box this frame:** fitted, scaled, the bounds of a rotated one; no clip or screen edge
cuts it, a child outside it draws but does not count, and only `side`, `gap` and the delays of the view apply. Its rows
are tooltip rows (T7), sorted among themselves by `(order, id)`.

### Relative sizing

Asked for by an external game: a bar of equal buttons that fills whatever width the window gives it, with the sim UI tree the
same at every window size.

**R1. `UiSpan { x, y }` is a pair of insets from the parent box, per axis.** Each `[start, end]` is in canvas units from
the parent group box (the canvas for a top-level group), any finite sign, so a negative one bleeds out. It replaces
`anchor`, `offset`, `size`, an offset or size tween and a `UiWorldAnchor`'s position on that axis; scale, rotation and
opacity (the anchor's too) still apply. A
non-finite inset is `L1614`. *Why an inset span and not a fraction:* insets pin to margins and to corner widgets.

**R2. A negative resolved length draws 0 long and reports `L2309`** (new), once something resolves the group. *Why:* the
length depends on the extent, so no scene check can see it.

**R3. A span on a laid-out child is ignored** (`L1617`); `UiSlot.grow` sizes it. *Why:* one way to size a laid-out child.

**R4. An axis set from outside is not fitted.** A span, or a grown slot, wins over the group's own `fit` on that axis;
span and `fit` on one axis is `L1617`. *Why:* otherwise the two fight.

**R5. `grow` shares the leftover of a `row` or `column` by weight.** The inner main length less the packed content goes
to each child on top of its size; with none left the layout packs as before (overflow, scroll), a grown axis has no
scroll, `grid` ignores it, nothing shrinks and a collapsed child takes no share. A grown `UiRect` (not
`fill`/`fill_group`) or nested `UiGroup` takes the slot's main length; text and lists keep their size and anchor in the
slot, as do a shape or radial on the same entity. `grow` is finite and `>= 0` (`L1623`). *Why weights:* they cover equal shares, fixed plus fill and 2:1 with one
field, with no `share` mode (Pillar 6), and `grow` is not written at 0, so no hash moves (P11(c)).

**R6. Sim reads resolve on the 1920×1080 reference canvas.** `ui_focus_step` and `ui_scroll_by` measure spans and grown
slots there; draw, `ui_hit`, the pointer, scroll bars and tooltips use the real extent. A wheel at the end of a spanned
scroll axis can clamp differently per extent. Scroll-follow measures there too, so in a spanned scrolling row or column
off 16:9 the focused item may not be shown whole. *Why:* the two write hashed state, which never depends on the extent.

## Amendment to `Plan/ui-widgets.md`

Its Deferred entries "Widget tree / layout engine", "Engine-side focus across several live lists",
"Analog-stick navigation" and "Input routing / a UI event queue" point here: the layout and focus
triggers fired, the widget tree stays refused (P11), input routing becomes one consumed flag (P4).

## Chunks

- **1a — component and pure layout.** `UiLayout`, its validator and code, the `L1617` widening, the
  scene check, `ui_layout` with numeric tests: 16:9 and 21:9, a 24-card grid, an order-menu column,
  scroll and clip, fit.
- **1b — draw and hit.** Extract places children in their slots (fit, nesting, clip), `ui_hit` agrees,
  docs topic `ui-layout`, an example.
- **2 — focus.** F1–F4, scripted pad and keyboard tests reaching every item.
- **3 — pointer.** P1–P6 and an example where a card click does not select the ground.
- **4 — drag and drop.** D1–D4.
- **5a — wheel scrolling.** S1–S6, docs topic `ui-scroll`, example `ui_scroll`.
- **5b — scroll bars.** S7–S13, `L1698`, `thumb_grab`; the bar and a thumb drag in the `ui_scroll` example. Done.
- **6a — value.** `UiValue` and its arithmetic, V1–V6, `L1699`.
- **6b — slider draw.** `UiSlider`: track, fill and thumb, its hit box and place among the scroll neighbours, V7–V12.
- **6c — keyboard and pad.** The focus step changes a `UiValue`, preview and commit, live range, docs topic `ui-value`,
  V13–V18.
- **6d — mouse drag.** A press on a slider holds the pointer and the value follows it, one commit, V19–V25.
- **6e — wheel.** The wheel steps a `UiValue` that opted in, one commit per change, V26–V30.
- **6f — step buttons.** `UiValueStep`: any element as a minus or plus, held to repeat, docs topic
  `ui-value-step`, V31–V37.
- **6g — example.** `ui_value`: a level slider, a quantity stepper with a live bound and a scrolling list of sliders,
  run by mouse and by pad; the `ui-*` topics link to `ui-value`.
- **7a — tooltip components.** `UiTooltip`, `UiTooltipView`, `L1637`, localisation and the scene checks, T1.
- **7b — tooltip step.** `ui_tooltip_step`, `UiTooltipState`, T2–T6 and T8, scripted and model tests.
- **7c — tooltip draw.** Placement and extract, numeric tests, a staged gallery scene, docs topic `ui-tooltip`, T7.
- **7d — tooltip panels.** `UiTooltip.panel`, `L1638`, the reveal in extract, T10–T13.
- **7e — example.** `ui_tooltip`: two settings with text tooltips and a grid of items sharing one card, run by mouse and
  by pad; the topic covers panels.
- **8a — span and grow.** `UiSpan`, `UiSlot.grow`, `L2309`, R1–R6.
- **8b — docs and example.** topics `ui-layout`/`ui-groups`, example `ui_bar`, a spanned drag ghost refused (`L1629`).

## Deferred / non-goals

- Flex shrink, wrapping rows of mixed sizes, per-child alignment fields, grid grow — trigger: a screen the
  three directions plus child anchors cannot express. *Provisional, owner to confirm:* grow weights (R5) fired that
  trigger for sharing only.
- Inertial scrolling — trigger: a sitting judging the wheel or trackpad unpleasant without it.
- Gallery scene and goldens — owed (Status).
