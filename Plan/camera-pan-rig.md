# Camera pan rig — a free focus over a ground or XY plane

## Status

**Mechanized; the requesting game's replay owed.** An external game asked for a camera that looks down at a free point on a ground plane and is panned, dragged, zoomed and glided by the player. A 2D map view asks the same of a camera facing an XY plane, zoomed by its visible height. Built:

- **Pan core** (Lore 2753): `RigMode::Pan`, `PanRig`, `add_pan`, `add_zoom`, `PanBounds`.
- **Drag, zoom to the cursor and glide** (Lore 2754): `drag_pan`, `set_pan_cursor`, `glide_pan`, `ViewRect`, `state.pan_grab`, `state.pan_glide`.
- **Place**: `place_pan`, `PanPlace`, `CameraRig::place` — a one-shot cut to a focus and distance that keeps trauma, shake and the rest of the state; the example's `H` key.
- **Cursor presence**: `MouseState::position_seen`, so a headless or not-yet-moved cursor is not at `[0, 0]`; the `.lrp` corpus was re-recorded with identical traces.
- **Helpers and example**: `edge_pan_stick`, `wheel_zoom_pan`, `cargo run -p ludion --example pan_camera` with its behaviour and thread-count test.
- **XY plane and height zoom** (Lore 2779): the `pan_xy` mode (`PanXyRig`), `view_height` in `pan`, `state.pan_height`, `L1556`, a linearly interpolated orthographic height.
- **Visible limits** (Lore 2780): `limits` with margins (`PanLimits`, `PanMargin`), `L1557`.
- **Show a rectangle** (Lore 2781): `show_pan`, `PanTravel`, `L1558`.
- **Zoom steps** (Lore 2782): chosen heights and whole pixel scales (`PanSteps`), `state.pan_scale`, `state.pan_notches`, `L1559`.
- **2D example**: `cargo run -p ludion --example pan_2d` with its behaviour and thread-count test.
- **Docs**: `ludion docs camera-pan`, `ludion docs camera-pan-xy`.

## Decisions

- **Intents are game-written and consumed each tick; the rig never reads input.**
- **Pan speed is in distances per second; pan and zoom run on sim time**, so a held gameplay clock still moves the view.
- **`bounds` clamp the focus; `limits` clamp the visible area.** A grab is never re-anchored at either.
- **`pan_xy` is a sibling mode, not a plane field on `pan`:** pitch, yaw, ground height and distance limits mean nothing on XY, so there is nothing to refuse.
- **The rig owns the visible height** and writes `Camera.projection.height`: zoom, limits and glide need one clamped, snapshotted owner.
- **Limits clamp last:** at an edge they beat the cursor anchor, so no other motion can show the outside.
- **A show takes one fit,** on its tick: refitting on a resize would keep the request in the state for a rare case, and limits still hold.
- **Pixel scales always rest on a whole scale,** or the drawn height differs from the simulated one and the point under the cursor slips.
- **A zoom step jumps:** the cursor anchor stays exact in one tick.
- **The ray goes through the un-blended aim** with a 1° horizon guard.
- **A glide is the nearest focus, critically damped on sim time.** The hand wins, the latest valid request wins, and a rect reaching the horizon is dropped.
- **`ViewRect` is named apart from `box_select::ScreenRect`** (fractions, not pixels).
- **The edge margin is in canvas units** (the UI's 1080-tall canvas): the same physical width on all four edges at any resolution, and it lines up with authored UI.
- **The helpers are functions the game calls, not rig tunables.** A tunable would make the engine read the cursor for the rig, a second input path beside `add_pan`; "off" is not calling.

## Behaviour changes and limits

- `first_person` and `pan` keep `state.anchor_y` at the target's live height, so a switch to `chase`, `follow` or `track`, and `camera_occluders`, start from the target's current height.
- The glide goal depends on the view's aspect, so the sim hash depends on `RenderExtent` even with no mouse input; a replay at another extent glides differently.
- With an orthographic `Camera` and no `view_height`, zoom changes the distance only; the view scale is the `Camera`'s `height`.
- Yaw is authored: rotating the view is the game rewriting `yaw_deg`, blended over `blend_in`.

## Cut

A rotate intent, perspective on XY, show on a distance zoom, and touch and pinch.

## What would reopen it

A game that needs one of those.
