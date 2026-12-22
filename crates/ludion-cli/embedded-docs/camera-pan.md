---
description: CameraRig pan modes: a free focus over a ground or XY plane, drag, cursor zoom, glide, edge pan
---

# Camera pan

**Scope:** the `pan` and `pan_xy` modes of `CameraRig`: a free focus point over a horizontal ground plane or an XY plane, no target. Stick, zoom, drag, glide, edge pan and wheel zoom. The other modes, blends, shake, zones and `L1304` are `ludion docs camera`; the cursor and wheel come from `ludion docs input`.

## Format

A camera that looks down at a free **focus** point on a horizontal ground plane, at an authored yaw and pitch and a game-controlled distance. There is no target: the game writes a stick, zoom notches and optionally a cursor, the rig owns the math and keeps focus and distance in `state.pan_focus` / `state.pan_distance` (hashed, snapshotted, present only in this mode).

```yaml
CameraRig:
  rig:
    mode:
      pan:
        pitch_deg: 55.0          # looking down, in (0, 90)
        yaw_deg: 0.0             # 0 puts the eye on the focus's +Z side
        focus: [0.0, 0.0]        # [x, z] a fresh state starts on
        distance: 20.0           # start distance, > 0, clamped to the limits
        distance_min: 5.0        # > 0
        distance_max: 60.0       # >= distance_min
        pan_speed: 0.75          # distances per second, >= 0
        zoom_step: 0.1           # one notch in multiplies the distance by 1 - zoom_step; in [0, 1)
        glide_half_life: 0.25    # seconds a glide takes to halve its distance, sim time; 0 arrives at once
        ground_y: 0.0            # height of the ground plane
        # view_height: { start: 12.0, min: 4.0, max: 40.0 }  # zoom the orthographic height instead
        bounds: { min: [-50.0, -50.0], max: [50.0, 50.0] }  # [x, z] clamp of the focus; omit for none
  pan: [0.0, 0.0]                # [right, forward] stick, game-written, consumed each tick
  zoom_notches: 0.0              # positive is in (closer), game-written, consumed each tick
  cursor: [640.0, 360.0]         # render-target pixels, game-written, consumed each tick; omitted when none
  drag: false                    # the grab is held this tick, game-written, consumed each tick
  glide: { point: [12.0, -3.0], rect: { min: [0.2, 0.1], max: [0.8, 0.7] } }  # one-shot request, consumed each tick
  place: { focus: [0.0, 0.0], distance: 30.0 }  # one-shot cut to a view, consumed each tick; distance optional
```

- **Turning the view** is rewriting `yaw_deg`: a config write, so it blends over `blend_in` (`seconds: 0` turns at once).
- **Where it starts:** a rig already panning (a config edit, `snap_rig`) keeps its focus and distance, so editing `focus` or `distance` moves nothing. A fresh load takes the authored `focus` and `distance`. A switch from another mode takes the ground point under the old aim (the authored `focus` if the aim never meets the ground, or only farther than `distance_max / sin(pitch_deg)` from the eye) at the authored `distance`, then blends.
  - **To put the view somewhere now** (game start, a staged shot, back from another screen or a config swap) call `place_pan`: it cuts with no blend and keeps trauma, shake and the rest of the state. Replacing `state` with `RigState::default()` also restarts on the authored values but discards every runtime field, so keep it for a rig that must forget everything.
- `bounds` clamps the **focus**, not the visible area.

## The XY plane

`pan_xy` is `pan` for a 2D scene: an orthographic camera looking along -Z at a focus on the plane `z = plane_z`, zoomed by its visible height.

```yaml
mode:
  pan_xy:
    focus: [0.0, 0.0]          # [x, y]
    view_height: { start: 12.0, min: 4.0, max: 40.0 }   # world units; each > 0, max >= min
    plane_z: 0.0
    eye_distance: 10.0         # eye at plane_z + this; > 0
    pan_speed: 0.75            # visible heights per second
    zoom_step: 0.1
    glide_half_life: 0.25
    # bounds: { min: [-50.0, -50.0], max: [50.0, 50.0] }  # [x, y] clamp of the focus
```

- **Differs from `pan`:** every pair is `[x, y]`, a stick `[right, up]` moves the focus along it directly, there is no horizon, and the zoom (`state.pan_height`, the third argument of `place_pan`) is the visible height. A switch between `pan` and `pan_xy` does not carry the focus.
- **The rig writes the `Camera`'s `height`** each tick it poses, so the authored height is overwritten and `state.pan_height` is its owner. `pan` with `view_height` does the same over the ground, the eye staying at `distance`.
- **The `Camera` must be orthographic:** a perspective one is `L1556`, from `check-scene` and once at runtime, and the camera holds.
- **A switch from another mode** takes the point where the old aim meets the plane, unless it is farther sideways from the eye than `view_height.max`; the height blends from the camera's.
- **`pixel_snap`** rounds the drawn height to a whole texel scale, so the cursor anchor is exact only at whole texel scales.

## Intents and helpers

- `add_pan(rig, x, y)` and `add_zoom(rig, notches)` accumulate and drop non-finite values. Write the **raw** stick each tick: a full stick (magnitude 1, not clamped) moves the focus `pan_speed × current zoom` (the distance, or the visible height) metres per second of **sim** time, mapped through the posed yaw, so `[0, 1]` is up the screen. Positive notches zoom **in**.
- `place_pan(rig, [x, z], zoom)` cuts to a view on the next pan tick: focus clamped to `bounds`, zoom (the visible height where the rig zooms by height, else the distance) to its limits, `None` keeps the current one. Glide, drag grab and any running blend (a same-tick config write's too) are dropped, and pose and presenter cut with no smear.
  It beats that tick's stick, notches, drag and glide request, and leaves trauma, shake, kicks and all other state alone. The last valid call in a tick wins; a non-finite number is ignored, and one written to `place` directly is `L1304` at `/place/focus/0`, `/place/focus/1` or `/place/distance`.
- Every mode zeroes `pan`, `zoom_notches`, `cursor`, `drag`, `glide` and `place` every tick, a held pose included, and only the pan modes read them, so input written elsewhere never pops on the switch.
- Pan and zoom apply on every tick, **held gameplay clock included**. Trauma, kicks and the shake clock stay on gameplay time. `springs`, `look_ahead`, `vertical_anchor`, `focus_offset` and `look_deg` are ignored; `fov_y_deg`, `blend_in`, shake, kick and roll apply.

## Drag and cursor zoom

- **Cursor:** call `drag_pan(rig, pixel)` on **every tick** the button is held, else `set_pan_cursor(rig, pixel)` (zoom only). The pixel is in render-target pixels, origin top-left, +Y down: `MouseState::position`. A pixel with a non-finite component is ignored; one written to the rig directly is `L1304` at `/cursor/0` or `/cursor/1`.
- **Drag:** the first tick with `drag` and a cursor on the ground grabs the ground point (at `ground_y`) under the cursor into `state.pan_grab` (hashed, snapshotted); while held the focus follows so that point stays under the cursor, and the stick is ignored. A tick without `drag` releases it, and so does a tick the rig holds. A cursor above the horizon grabs nothing yet; a held grab keeps the focus there.
- **Zoom toward the cursor:** notches written with a cursor keep the ground point under it fixed while the distance changes; with no cursor, or none on the ground, zoom stays centred. A zoom clamped by `distance_min` or `distance_max` moves nothing. With an orthographic `Camera` and no `view_height`, zoom changes the distance only and the view scale is the `Camera`'s `height`; with `view_height` or `pan_xy` zoom scales that height.
- **Clamp:** `bounds` clamp the focus after the solve and the grab is never re-anchored. Past an edge the cursor slides off the grabbed point, and the map moves again only once the cursor is back where that point would be.
- **Exactness:** the ray is cast through the posed, un-blended aim (authored yaw and pitch) with the engine's `RenderExtent` and the `Camera` lens (`rig.fov_y_deg` first, orthographic `height` if the camera is orthographic, or the zoom where the rig drives the height). The grabbed point holds within 0.05 px of the cursor when no blend runs; kick, roll, the FOV channels, shake and `pixel_snap` are not part of the cast. A ray descending less than 1° meets no ground, so a cursor at the horizon never flings the focus.
- Drag and zoom apply on every tick, held gameplay clock included (positional, no `dt`).

## Glide

- **Glide:** `glide_pan(rig, [x, z], ViewRect { min, max })` asks for the ground point `[x, z]` (at `ground_y`; give a point above the ground its xz) to be inside `rect`, fractions of the view with origin top-left, +Y down. One-shot, the last write in a tick wins. The rig finds the **nearest** focus, at the current distance and yaw, that does it, clamps it to `bounds`, and springs the focus there (critically damped, `glide_half_life`) on **sim** time: a game holding its gameplay clock still sees the view finish moving. Arrival is exact; `state.pan_glide` (`goal`, `velocity`; hashed, snapshotted) then clears.
  - **The latest valid request wins:** a new request replaces the running one and keeps its velocity; a point already inside the rect moves nothing and ends a running glide (the latest target is met).
  - **The hand wins:** a stick, zoom notches or a drag cancels a glide, and a request written on the same tick is ignored; a `place_pan` on the same tick wins over both.
  - **A rect reaching the horizon is dropped** (no motion, no state): a corner of `rect` whose view ray descends less than 1°, typical with a shallow pitch and a rect touching the top of the view, meets no ground. Lower the rect's top or raise `pitch_deg`. A missing `RenderExtent` or lens drops it too. A dropped request is ignored: a running glide continues.
  - The glide's goal depends on the view's aspect (`RenderExtent`), so a replay at another extent glides differently.
  - A non-finite number is ignored by `glide_pan`; a rect outside `[0, 1]` or with `min` above `max`, or a negative `glide_half_life`, is `L1304`.

## Edge pan and wheel

- **Edge pan:** `edge_pan_stick(input, extent, margin)` returns the `[right, forward]` stick for `add_pan` when the cursor is within `margin` canvas units (the UI's 1080-tall canvas) of an edge, ramping 0 to 1 at the edge; a corner is capped at length 1, so scale it for a speed. It is zero until a cursor position has been recorded (`position_seen`, so a headless run is still), outside the window, unfocused, and for a `margin` not above 0. It does not see UI: skip it while the pointer is over a panel (`ui_pointer_step`'s result, `ludion docs ui-scroll`).
- **Wheel:** `wheel_zoom_pan(rig, input, wheel_consumed)` writes the wheel as zoom toward the cursor; pass `ui_pointer_step`'s `wheel_consumed` (`ludion docs ui-scroll`), `false` without UI. The zoom is centre-anchored until a cursor position has been recorded.

## Limits

- **No target:** `target` only places the rig in zones (`ludion docs camera`); without a live one zones are skipped and nothing is reported. There is no collision and no late latch.

## Runnable example

- **Example:** `cargo run -p ludion --example pan_camera` — keys, edge pan, drag, wheel toward the cursor, glide and place, headless.

## Next

- `ludion docs camera` — the other rig modes, blends, zones, diagnostics.
- `ludion docs input` — `MouseState`, the cursor position.
- `ludion docs ui-scroll` — `wheel_consumed`.
