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

## Next

- `ludion docs camera-pan` — intents, drag, cursor zoom, visible limits, glide, edge pan.
- `ludion docs camera` — the other rig modes, blends, zones, diagnostics.
