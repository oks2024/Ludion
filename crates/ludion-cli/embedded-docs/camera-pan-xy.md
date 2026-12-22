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
    focus:                     # [x, y]
      - 0.0
      - 0.0
    view_height:               # world units; each > 0, max >= min
      start: 12.0
      min: 4.0
      max: 40.0
      # steps:                 # one a notch: heights or pixels_per_unit (Zoom steps, below)
    plane_z: 0.0
    eye_distance: 10.0         # eye at plane_z + this; > 0
    pan_speed: 0.75            # visible heights per second
    zoom_step: 0.1
    glide_half_life: 0.25
    # bounds:                  # [x, y] clamp of the focus
    #   min:
    #     - -50.0
    #     - -50.0
    #   max:
    #     - 50.0
    #     - 50.0
    # limits:                  # [x, y] rectangle the view stays inside
    #   min:
    #     - -50.0
    #     - -50.0
    #   max:
    #     - 50.0
    #     - 50.0
```

## Rules

- **Differs from `pan`:** every pair is `[x, y]`, a stick `[right, up]` moves the focus along it directly, there is no horizon, and the zoom (`state.pan_height`, the third argument of `place_pan`) is the visible height; with pixel-scale steps the rig always rests on a whole scale, so `place_pan` gives the nearest one, while chosen heights keep the exact height. A switch between `pan` and `pan_xy` does not carry the focus.
- **The rig writes the `Camera`'s `height`** each tick it poses, so the authored height is overwritten and `state.pan_height` is its owner. `pan` with `view_height` does the same over the ground, the eye staying at `distance`, which must be above `(view_height.max / 2) / tan(pitch_deg) + near` (`L1800`) or the bottom of the zoomed-out view is behind the camera.
- **Leaving a height zoom:** another rig mode on the same orthographic camera keeps the last zoomed `height`; the authored one does not come back. Write `Camera.projection.height` yourself at the switch.
- **The `Camera` must be orthographic:** a perspective one is `L1556`, from `check-scene` (a `CameraZone` that switches to such a rig included) and once at runtime, and the camera holds.
- **A switch from another mode** takes the point where the old aim meets the plane, unless it is farther sideways from the eye than `view_height.max`; the height blends from the camera's.
- **`pixel_snap`** rounds the drawn height to a whole texel scale, so the cursor anchor is exact only at whole texel scales: for pixel art, zoom in pixel-scale steps with `pixels_per_unit` equal to the atlas's.

## Zoom steps

A rig that zooms by height (`pan_xy`, or `pan` with `view_height`) can zoom in steps: chosen heights, or the whole pixel scales of a `pixels_per_unit`. In a scene file, in block style:

```yaml
view_height:
  start: 12.0
  min: 4.0
  max: 40.0
  steps:
    pixels_per_unit: 16.0      # the atlas's own value
    # heights:                 # or chosen heights: ascending, inside min..max
    #   - 4.0
    #   - 8.0
    #   - 16.0
```

At scale `k` one texel covers `k` screen pixels and the visible height is `render height / (k * pixels_per_unit)`.

- **A notch moves one step,** at once; `zoom_step` is not used. The cursor anchor, limits and priorities stay as they are.
- **Partial notches** add up in `state.pan_notches` until a whole one; a change of direction drops the remainder first, and one event of several notches crosses several steps. A partial notch is still the hand: it cancels a glide. A place, a new show and a config write drop the remainder.
- **At the last step** a notch moves nothing.
- **A show** takes the first step whose height contains the rectangle, or the greatest step, centred. A glide passes through the heights between and ends on the step.
- **Chosen heights:** the height may rest between steps (`start`, `place_pan`, a cancelled show, steps added while running). The next notch goes to the nearest step in its direction; with none that way it stays.
- **Pixel scales:** the rig is always on a whole scale (`state.pan_scale`) except during a gliding show. `start`, `place_pan`, a cancelled show and a config write take the scale `pixel_snap` would draw at that height, so the drawn frame does not change. The steps are every whole `k` whose height is in `min..max` at the current render height.
- **A resize keeps `k`.** If it falls outside the range the nearest scale inside is used, and `k` is remembered until the next notch, place, show or config write, so resizing back restores the view. A resize during a show ends it on the first scale that contains the goal height; with no viewport the height stays put.
- **No whole scale fits** (a narrow range, a small window): the rig takes the greatest scale that still shows `min`, at least 1, outside the range, and reports `L1559` once.

## Show a rectangle

Show a world rectangle inside a part of the screen, at the smallest visible height that fits it. It works where the rig zooms by height: `pan_xy`, and `pan` with `view_height`.

```rust
show_pan(rig, [x0, y0], [x1, y1], ViewRect { min: [0.25, 0.0], max: [1.0, 1.0] }, PanTravel::Glide);
```

```yaml
show:                  # one-shot, on CameraRig
  min:
    - 0.0
    - 0.0
  max:
    - 40.0
    - 20.0
  rect:
    min:
      - 0.25
      - 0.0
    max:
      - 1.0
      - 1.0
  travel: glide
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

## Runnable example

- **Example:** `cargo run -p ludion --example pan_2d` — a pixel-art tilemap panned, dragged, zoomed in whole scales, kept on the map under a HUD margin, with `show_pan` and `glide_pan`, headless.

## Next

- `ludion docs camera-pan` — intents, drag, cursor zoom, visible limits, glide, edge pan.
- `ludion docs camera` — the other rig modes, blends, zones, diagnostics.
