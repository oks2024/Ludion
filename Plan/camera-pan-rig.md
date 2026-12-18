# Camera pan rig — a free focus over a ground plane

## Status

**Mechanized; the requesting game's replay owed.** An external game asked for a camera that looks down at a free point on a ground plane and is panned, dragged, zoomed and glided by the player. Built:

- **Pan core** (Lore 2753): `RigMode::Pan`, `PanRig`, `add_pan`, `add_zoom`, `PanBounds`.
- **Drag, zoom to the cursor and glide** (Lore 2754): `drag_pan`, `set_pan_cursor`, `glide_pan`, `ViewRect`, `state.pan_grab`, `state.pan_glide`.
- **Place**: `place_pan`, `PanPlace`, `CameraRig::place` — a one-shot cut to a focus and distance that keeps trauma, shake and the rest of the state; the example's `H` key.
- **Cursor presence**: `MouseState::position_seen`, so a headless or not-yet-moved cursor is not at `[0, 0]`; the `.lrp` corpus was re-recorded with identical traces.
- **Helpers and example**: `edge_pan_stick`, `wheel_zoom_pan`, `cargo run -p ludion --example pan_camera` with its behaviour and thread-count test.
- **Docs**: `ludion docs camera-pan`.

## Decisions

- **Intents are game-written and consumed each tick; the rig never reads input.**
- **Pan speed is in distances per second; pan and zoom run on sim time**, so a held gameplay clock still moves the view.
- **`bounds` clamp the focus, not the visible area.** A grab is never re-anchored at a bound.
- **The ray goes through the un-blended aim** with a 1° horizon guard.
- **A glide is the nearest focus, critically damped on sim time.** The hand wins, the latest valid request wins, and a rect reaching the horizon is dropped.
- **`ViewRect` is named apart from `box_select::ScreenRect`** (fractions, not pixels).
- **The edge margin is in canvas units** (the UI's 1080-tall canvas): the same physical width on all four edges at any resolution, and it lines up with authored UI.
- **The helpers are functions the game calls, not rig tunables.** A tunable would make the engine read the cursor for the rig, a second input path beside `add_pan`; "off" is not calling.

## Behaviour changes and limits

- `first_person` and `pan` keep `state.anchor_y` at the target's live height, so a switch to `chase`, `follow` or `track`, and `camera_occluders`, start from the target's current height.
- The glide goal depends on the view's aspect, so the sim hash depends on `RenderExtent` even with no mouse input; a replay at another extent glides differently.
- With an orthographic `Camera`, zoom changes the distance only; the view scale is the `Camera`'s `height`.
- Yaw is authored: rotating the view is the game rewriting `yaw_deg`, blended over `blend_in`.

## Cut

Orthographic view-scale zoom, a rotate intent, and clamping the visible area.

## What would reopen it

A game that needs one of those.
