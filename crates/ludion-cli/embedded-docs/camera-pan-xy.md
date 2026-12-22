---
description: CameraRig pan_xy and view_height: a 2D focus on an XY plane, zoom by visible height
---

# Camera pan on the XY plane

**Scope:** the `pan_xy` mode of `CameraRig` and `view_height` in `pan`: a camera that zooms by the orthographic height. Stick, drag, limits, glide, edge pan and the helpers are shared with `pan`: `ludion docs camera-pan`.

## Format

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
    # limits: { min: [-50.0, -50.0], max: [50.0, 50.0] }  # [x, y] rectangle the view stays inside
```

## Rules

- **Differs from `pan`:** every pair is `[x, y]`, a stick `[right, up]` moves the focus along it directly, there is no horizon, and the zoom (`state.pan_height`, the third argument of `place_pan`) is the visible height. A switch between `pan` and `pan_xy` does not carry the focus.
- **The rig writes the `Camera`'s `height`** each tick it poses, so the authored height is overwritten and `state.pan_height` is its owner. `pan` with `view_height` does the same over the ground, the eye staying at `distance`.
- **The `Camera` must be orthographic:** a perspective one is `L1556`, from `check-scene` (a `CameraZone` that switches to such a rig included) and once at runtime, and the camera holds.
- **A switch from another mode** takes the point where the old aim meets the plane, unless it is farther sideways from the eye than `view_height.max`; the height blends from the camera's.
- **`pixel_snap`** rounds the drawn height to a whole texel scale, so the cursor anchor is exact only at whole texel scales.

## Show a rectangle

Show a world rectangle inside a part of the screen, at the smallest visible height that fits it. It works where the rig zooms by height: `pan_xy`, and `pan` with `view_height`.

```rust
show_pan(rig, [x0, y0], [x1, y1], ViewRect { min: [0.25, 0.0], max: [1.0, 1.0] }, PanTravel::Glide);
```

```yaml
show: { min: [0.0, 0.0], max: [40.0, 20.0], rect: { min: [0.25, 0.0], max: [1.0, 1.0] }, travel: glide }  # one-shot, on CameraRig
```

- **Fit:** the rectangle is axis-aligned on the focus plane (`[x, z]` or `[x, y]`). The screen box of its four corners fits `rect` (fractions of the view, origin top-left), and the height is then clamped to `view_height`. In a tilted or turned `pan` the rectangle is seen as a parallelogram and its box is what fits.
- **Place:** the rectangle's centre lands on the centre of `rect`. `bounds`, then `limits`, clamp last and win: near a map edge it ends off that centre, at the same height.
- **Too big** for `view_height.max`: the greatest height, centred, cropped evenly.
- **Degenerate:** a side of zero length asks for nothing on its axis, so a point is shown at `view_height.min`. A `rect` side of zero length cannot hold a longer side and gives the greatest height. `min` above `max` is `L1304`.
- **Priority:** `place` > a show with `travel: cut` > the hand (stick, notches, drag) > a gliding show > a `glide` request on the same tick > a running glide. A cut drops glide, grab and blend like `place`.
- **Glide:** height and focus spring together on `glide_half_life`, on sim time, and arrive on the same tick. A new show keeps both velocities. The hand cancels both where they are. A `glide_pan` that replaces a running show keeps the focus velocity and stops the height.
- **The fit is taken once,** on the request's tick: a resize does not refit, so ask again.
- **Distance zoom is refused** (`L1558`, once): the request is ignored and a running glide goes on. Other modes drop `show` unread.
- With no viewport, or a `pitch_deg` under 1°, the request is dropped.
- **HUDs:** give `rect` and `limits.margin` the same free area; in `pan_xy` a rectangle inside the limits that fits then stays in it, even at a map edge.

## Next

- `ludion docs camera-pan` — intents, drag, cursor zoom, visible limits, glide, edge pan.
- `ludion docs camera` — the other rig modes, blends, zones, diagnostics.
