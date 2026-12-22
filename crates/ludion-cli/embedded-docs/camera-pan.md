---
description: CameraRig pan modes: a free focus over a ground or XY plane, drag, cursor zoom, glide, edge pan
---

# Camera pan

**Scope:** the `pan` mode of `CameraRig`, and what `pan_xy` shares with it: a free focus point, no target. Stick, zoom, drag, visible limits, glide, edge pan and wheel zoom. The XY plane and zoom by visible height are `ludion docs camera-pan-xy`. Other modes, blends, shake, zones and `L1304`: `ludion docs camera`; cursor and wheel: `ludion docs input`.

## Format

A camera looking down at a free **focus** point on a horizontal ground plane, at an authored yaw and pitch and a game-controlled distance. No target: the game writes a stick, zoom notches and optionally a cursor, the rig owns the math and keeps focus and distance in `state.pan_focus` / `state.pan_distance` (hashed, snapshotted, present only in this mode).

```yaml
CameraRig:
  rig:
    mode:
      pan:
        pitch_deg: 55.0          # down, in (0, 90)
        yaw_deg: 0.0             # 0: eye on the focus's +Z side
        focus:                   # [x, z] of a fresh state
          - 0.0
          - 0.0
        distance: 20.0           # start, > 0, clamped to the limits
        distance_min: 5.0        # > 0
        distance_max: 60.0       # >= distance_min
        pan_speed: 0.75          # distances per second, >= 0
        zoom_step: 0.1           # a notch in: distance * (1 - this); [0, 1)
        glide_half_life: 0.25    # sim s to halve a glide; 0 is at once
        ground_y: 0.0            # ground plane height
        # view_height:           # zoom ortho height instead
        #   start: 12.0
        #   min: 4.0
        #   max: 40.0
        # bounds:                # [x, z] clamp of the focus
        #   min:
        #     - -50.0
        #     - -50.0
        #   max:
        #     - 50.0
        #     - 50.0
        # limits:                # [x, z] rectangle the view stays inside
        #   min:
        #     - -60.0
        #     - -60.0
        #   max:
        #     - 60.0
        #     - 60.0
  # game-written, consumed each tick:
  pan:                           # [right, forward] stick
    - 0.0
    - 0.0
  zoom_notches: 0.0              # positive is in
  cursor:                        # render-target pixels; omit when none
    - 640.0
    - 360.0
  drag: false                    # the grab is held
  glide:                         # one-shot request
    point:
      - 12.0
      - -3.0
    rect:
      min:
        - 0.2
        - 0.1
      max:
        - 0.8
        - 0.7
  place:                         # one-shot cut
    focus:
      - 0.0
      - 0.0
    distance: 30.0               # optional
```

- **Turning the view** is rewriting `yaw_deg`, a config write that blends over `blend_in` (`seconds: 0` turns at once).
- **Where it starts:** a rig already panning (a config edit, `snap_rig`) keeps its focus and distance, so editing `focus` or `distance` moves nothing. A fresh load takes the authored `focus` and `distance`. A switch from another mode takes the ground point under the old aim (the authored `focus` if the aim never meets the ground, or only farther than `distance_max / sin(pitch_deg)` from the eye) at the authored `distance`, then blends.
  - **To put the view somewhere now** (game start, a staged shot, back from another screen or a config swap) call `place_pan` (below). Replacing `state` with `RigState::default()` also restarts on the authored values but discards every runtime field, so keep it for a rig that must forget all.
- `bounds` clamps the **focus**; to keep what the camera shows inside a map use `limits`. `limits` apply last, so where the two disagree they can move the focus outside `bounds`.

`pan_xy` does the same on an XY plane for a 2D scene, and `view_height` zooms the orthographic height: `ludion docs camera-pan-xy`.

## Intents and helpers

- `add_pan(rig, x, y)` and `add_zoom(rig, notches)` accumulate, dropping non-finite values. Write the **raw** stick each tick: a full stick (magnitude 1, not clamped) moves the focus `pan_speed × current zoom` (the distance, or the visible height) metres per second of **sim** time, mapped through the posed yaw, so `[0, 1]` is up the screen. Positive notches zoom **in**.
- `place_pan(rig, [x, z], zoom)` cuts to a view on the next pan tick: focus clamped to `bounds`, zoom (the visible height where the rig zooms by height, else the distance) to its limits, `None` keeps the current one. Glide, drag grab and any blend (a same-tick config write's too) are dropped; pose and presenter cut with no smear.
  It beats that tick's stick, notches, drag and glide request, and leaves trauma, shake, kicks and all other state alone. The last valid call in a tick wins; a non-finite number is ignored, and one written to `place` directly is `L1304` at `/place/focus/0`, `/place/focus/1` or `/place/distance`.
- Every mode zeroes `pan`, `zoom_notches`, `cursor`, `drag`, `glide`, `place` and `show` every tick, a held pose included, and only pan modes read them, so input written elsewhere never pops on a switch.
- Pan and zoom apply on every tick, **held gameplay clock included**. Trauma, kicks and the shake clock stay on gameplay time. `springs`, `look_ahead`, `vertical_anchor`, `focus_offset` and `look_deg` are ignored; `fov_y_deg`, `blend_in`, shake, kick and roll apply.

## Drag and cursor zoom

- **Cursor:** call `drag_pan(rig, pixel)` on **every tick** the button is held, else `set_pan_cursor(rig, pixel)` (zoom only). The pixel is in render-target pixels, origin top-left, +Y down: `MouseState::position`. A pixel with a non-finite component is ignored; one written to the rig directly is `L1304` at `/cursor/0` or `/cursor/1`.
- **Drag:** the first tick with `drag` and a cursor on the ground grabs the ground point (at `ground_y`) under the cursor into `state.pan_grab` (hashed, snapshotted); while held the focus follows so that point stays under the cursor, and the stick is ignored. A tick without `drag` releases it, and so does a tick the rig holds. A cursor above the horizon grabs nothing yet; a held grab keeps the focus there.
- **Zoom toward the cursor:** notches written with a cursor keep the ground point under it fixed while the distance changes; with no cursor, or none on the ground, zoom stays centred. A zoom clamped by `distance_min` or `distance_max` moves nothing. With an orthographic `Camera` and no `view_height`, zoom changes the distance only and the view scale is the `Camera`'s `height`; with `view_height` or `pan_xy` zoom scales that height.
- **Clamp:** `bounds` clamp the focus after the solve and the grab is never re-anchored. Past an edge the cursor slides off the grabbed point, and the map moves again only once the cursor is back where that point would be.
- **Exactness:** the ray goes through the posed, un-blended aim (authored yaw and pitch) with the engine's `RenderExtent` and the `Camera` lens (`rig.fov_y_deg` first, orthographic `height` if the camera is orthographic, or the zoom where the rig drives the height). The grabbed point holds within 0.05 px of the cursor when no blend runs; kick, roll, the FOV channels, shake and `pixel_snap` are not part of the cast. A ray descending less than 1° meets no ground, so a horizon cursor never flings the focus.
- Drag and zoom apply on every tick, held gameplay clock included (positional, no `dt`).

## Visible limits

`limits`, in `pan` and `pan_xy`, keeps what the camera **shows** inside a world rectangle. Omit it for none.

```yaml
limits:
  min:                         # [x, z] in pan, [x, y] in pan_xy
    - 0.0
    - 0.0
  max:                         # at least min
    - 200.0
    - 120.0
  margin:                      # view fractions; default 0
    left: 0.25
    bottom: 0.1
```

- **Margins** mark what a HUD covers. The view less its margins is the *clear part*: it stays inside `limits`, and the area under a margin may show the outside. Each side is in `[0, 1)` and two opposite sides add up to less than 1 (`L1304`).
- **Too big to fit:** on each axis where the clear part spans more than the limits, the limits are centred in it. Normal: `view_height.max` (or `distance_max`) may exceed what the limits allow, and zooming out ends on a centred map.
- **Every zoom:** the clamp uses the tick's new zoom, so zooming out at an edge moves the focus inward on that tick.
- **Priority:** the clamp runs last, after `bounds`, and beats the cursor anchor, a drag, a glide and `place_pan`. It never moves the grab: past an edge the cursor slides off the grabbed point.
- **Resize:** the current `RenderExtent` is read every tick, so a resize at an edge is corrected on the next tick with no input, and a replay does the same. Under present interpolation an aspect change cuts.
- **Horizon (`pan`):** a corner of the clear part that meets no ground cannot be limited. The limits are skipped that tick, `bounds` still apply, and `L1557` is reported once: raise `margin.top` or `pitch_deg`. With no viewport the limits are skipped silently.
- **Not covered:** a running `blend_in`, kick, roll, the FOV channels, shake, `CameraOffset`, and the rounding of `pixel_snap` between whole texel scales.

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

## Targets and collision

- **No target:** `target` only places the rig in zones (`ludion docs camera`); without a live one zones are skipped and nothing is reported. There is no collision and no late latch.

## Runnable example

- **Example:** `cargo run -p ludion --example pan_camera` — keys, edge pan, drag, wheel toward the cursor, glide and place, headless.

## Next

- `ludion docs camera-pan-xy` — the XY plane and zoom by visible height.
- `ludion docs camera` — the other rig modes, blends, zones, diagnostics.
- `ludion docs input` — `MouseState`, the cursor position.
- `ludion docs ui-scroll` — `wheel_consumed`.
