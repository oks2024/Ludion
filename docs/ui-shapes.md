---
description: UiShape: line, circle, ring, arc, wedge, rounded_rect, polygon, polyline; feather, glow, gradient
---

# Screen shapes: `UiShape`

**Scope:** `UiShape`, one SDF-drawn primitive in screen space. It shares `UiRect`'s canvas, anchors, `order`,
`group`, `UiTween` and `UiWorldAnchor` (`ludion docs screen-ui`, `ludion docs ui-groups`,
`ludion docs ui-tweens`). Soft edges: `feather`, `glow` and a radial `gradient` on every kind.

## The loop

```yaml
  - name: countdown
    components:
      UiShape:
        anchor: center
        shape: { type: ring, radius: 80, thickness: 14, start_deg: 0, sweep_deg: 270 }
        fill: [1.0, 0.8, 0.2, 1.0]
        stroke: { width: 3, color: [0, 0, 0, 1] }
```

`ludion check-scene` validates the shape (`L1621`, `L1620` for `rotation`). Write `sweep_deg` each frame
for a gauge: a system sets the field, extract draws it. Runnable: `cargo run -p ludion --example ui_shapes`.

## Format

`shape` is required in a scene (a `UiShape` default is a circle of radius 16); `type:` selects the kind.
Lengths are canvas units; angles are clock degrees (0 is 12 o'clock, clockwise).

| `type` | fields | notes |
|---|---|---|
| `line` | `from`, `to`, `cap: butt\|round` (`butt`) | stroke only |
| `circle` | `radius` | |
| `ring` | `radius`, `thickness`, `start_deg` (`0`), `sweep_deg` (`360`) | the band `[radius - thickness, radius]` |
| `arc` | `radius`, `start_deg`, `sweep_deg` | stroke only: the band `radius ± width/2` |
| `wedge` | `radius`, `inner_radius` (`0`), `start_deg`, `sweep_deg` | |
| `rounded_rect` | `size`, `corner_radius` (`0`) | centred on the origin; the radius clamps to half the short side |
| `polygon` | `points: [[x, y], ..]`, `join: miter|round|bevel` (`miter`) | a simple polygon, filled and/or stroked; see Polygons |
| `polyline` | `points`, `closed` (`false`), `join` (`miter`), `cap: butt|round` (`butt`) | stroke only; see Polylines |

Other fields: `anchor` (`top_left`), `offset` (`[0,0]`, +Y down), `group`, `fill: [r,g,b,a]`, `stroke: {width, color}`,
`feather`, `glow`, `gradient` (see Soft edges),
`dash: {on, off}` (none; see Dashes), `rotation` (degrees clockwise, `0`), `order` (`0`), `visible` (`true`). A shape with neither fill nor stroke
draws nothing; so does `sweep_deg: 0` and a zero-length butt line.

## Rules

- **Origin.** The shape's `(0, 0)` is the anchor point plus `offset`, moved into the group box when grouped.
  A group's or tween's scale and the `rotation` pivot on the origin, not a bounds centre (unlike `UiRect`).
- **Stroke** is centred on the edge and drawn over the fill. `line` and `arc` draw only their stroke: a
  `fill` on them, or no `stroke`, is `L1621`.
- `L1621` also covers non-finite numbers, `radius <= 0`, a ring `thickness` outside `(0, radius]`, an
  `inner_radius` outside `[0, radius)`, `sweep_deg` outside `[0, 360]`, a negative `size` or `corner_radius`,
  a stroke `width <= 0`, and a bad `dash` (non-finite, `on <= 0`, `off < 0`, or a `dash` with no `stroke`).
- **Tweens:** `opacity`, `offset`, `scale`, `rotation` and `color` (it replaces `fill`, or the stroke colour
  when there is no fill, and always on `line`/`arc`), plus `glow_color` and `glow_width` on a shape with a
  `glow`; `size` is `L2300`. There is no `sweep_deg` track.
- **Hit:** `ludion::math::ui_shape_hit(&shape, viewport, cursor)` tests the fill (`d < 0`) or the stroke band
  for the ungrouped, untweened shape with its own `rotation` turned back. `ui_hit` adds group, tween, anchor
  and clip. Both agree with the draw to the 1 px anti-aliasing band. They ignore `glow` and `feather`, and
  so do element bounds and layout: a cursor in the halo misses.

## Soft edges, glow and gradients

```yaml
  - name: orb
    components:
      UiShape:
        anchor: center
        shape: { type: circle, radius: 60 }
        gradient: { inner: [1.0, 0.9, 0.5, 1.0], outer: [0.9, 0.3, 0.1, 0.0] }
        feather: 6
        glow: { color: [1.0, 0.6, 0.2, 0.6], width: 40, falloff: exp }
```

- `feather` (`0`, canvas units): fades coverage inward from the edge over `1 + feather` px. A band thinner than
  the feather never reaches full opacity: its peak coverage is `(0.5 + half_width) / (1 + feather)`, with
  `half_width` in px.
- `glow: {color, width, falloff}`: a halo reaching `width` past the drawn edge, fading from `color` to nothing;
  `falloff` is `linear`, `smooth` (default) or `exp`. It follows the fill and the stroke, including a
  stroke-only `line` or `arc`, and is drawn behind the shape, so it shows through a translucent fill. `smooth`
  is `1 - smoothstep` (an ease in-out). The glow fills everything outside the drawn edge within `width`,
  including a ring's hole and a wedge's missing sweep, and shows under a transparent gradient stop. A shape
  with only `glow` (no fill, gradient or stroke) draws nothing, without a warning.
- `gradient: {inner, outer, radius}`: a radial ramp from the origin, `inner` there and `outer` at `radius`
  and beyond, replacing `fill` (with both, the gradient wins). `radius` defaults to the shape's `radius` for a
  circle, ring or wedge, to the half-diagonal for a `rounded_rect` and to the farthest point for a `polygon`.
  A gradient-only polygon still fills and hits. `polyline`, `line` and `arc` take no `gradient` (`L1621`).
- `polygon` takes all three; `polyline` takes `feather` and `glow`. A `dash` takes them too. A negative
  `feather` or glow `width`, or a gradient `radius <= 0`, is `L1621`. Absent fields draw exactly as before.
- **Paths.** A dashed stroke glows along its solid path, not per dash (a gap would glow twice); a filled and
  dashed shape glows from the fill's edge. A path's glow turns corners with the stroke's own join (sharp at a
  miter) and a butt end has a square glow cap. A feathered polygon thinner than `2 * (0.5 + feather)` px never
  reaches full coverage, as an SDF shape doesn't.
- **Limit.** A glow is drawn twice (denser) where non-adjacent parts of the outline come within twice its
  reach (half the stroke width + `width`). Inside a turn the band's edge slides `(half + width) * tan(turn / 2)`
  along each segment and is cut where that passes half the shorter one, so a sharp inner corner with short
  arms, or a glow wider than the radius inside a curve, ends short there.
- **Tweens:** `opacity` multiplies the glow and both gradient stops; `scale` scales `feather`, the glow
  `width` and `gradient.radius`; a `color` track on a gradient shape is skipped (`L2300`). `glow_color` and
  `glow_width` (canvas units; below 0 reads as 0, so no glow) replace the glow's own fields first, then
  `opacity` fades them; on a shape with no `glow` they are `L2300`.

## Polygons

`polygon` fills a simple polygon (concave is fine, either winding) of 3 to 256 `points` in canvas units about
the origin, +Y down. It takes `rotation`, `group`, tweens and `UiWorldAnchor` like every shape. A `stroke`
outlines it over the fill (a stroke alone draws only the outline), turning corners by `join`; more than 256
points or a non-finite one is `L1621`.

- A polygon with fewer than 3 distinct points, zero area, or edges that cross or touch draws nothing and warns
  once per entity (`L2305`). Fewer than 3 points is not a scene error, so a game can write `points` live.
- Write `points` only on change: extract triangulates (ear clipping) every frame it draws.
- The edge is anti-aliased by a one-pixel fringe built at the final size, so a group's scale never widens it.
- Hit: an even-odd point-in-polygon test for the fill, so a concave notch is not a hit, plus the stroke band.

## Polylines

`polyline` draws a path of 2 to 256 `points` as its stroke only: a `fill`, or no `stroke`, is `L1621`. It may
cross itself. `closed: true` joins the last point back to the first, with no caps.

- **Joins** (polygon and polyline): `miter` keeps a sharp corner until it would be longer than 4 half-widths
  (SVG's limit; no field), then bevels; `round` is an arc about the corner; `bevel` is a flat cut.
- **Caps** (an open polyline): `butt` ends flush at the end point, `round` is a half-disc of the stroke's radius.
- Fewer than 2 distinct points draws nothing and warns once per entity (`L2305`), as a degenerate polygon does.
- A stroke under 1 unit wide draws 1 px wide with its alpha scaled by the width, so it fades rather than aliases.
- A translucent polyline darkens where it crosses itself: each part is drawn over the last.
- Tweens: `scale` multiplies the points and the stroke width, `opacity` the fill and stroke alpha, and
  `color` replaces the fill (the stroke on a polyline); `glow_color` and `glow_width` as on any shape. Hit: the stroke band, joins and round caps.

## Dashes

`dash: {on, off}` (canvas units, along the stroke's centre line) cuts the stroke of any kind into dashes: `on`
drawn, `off` skipped. `off: 0` is valid and draws the stroke solid. The fill is untouched. `UiRadial` strokes take no dash.

- **Pattern.** Dashes start "on" at the path's first point and the start of a closed path is not joined to
  the end of the last dash. Start points: `line` at `from`; `polygon`/`polyline` at `points[0]`; `circle` at 12
  o'clock, clockwise; `arc` at `start_deg`; a ring or wedge outline at the outer arc's `start_deg`, clockwise
  along the outer arc, back along the inner arc (or through the centre), and out along the start edge; a full-sweep
  ring is two loops, outer then inner. `rounded_rect` starts at the top edge's left end, clockwise.
- **Caps and joins.** A dash end takes the stroke's cap: only `line` and an open `polyline` can be `round`;
  everything else ends butt. Corners inside one dash keep their join; flattened analytic outlines use round joins.
- **Flattening.** The analytic kinds flatten their outline to a polyline (a 0.1 px sagitta), so a group or tween
  scale of 2x shows 0.4 px facets.
- **Cap.** A stroke that would make more than 1024 dashes draws solid and warns once per entity (`L2306`):
  lengthen `on`/`off`.
- **Hit.** A dashed stroke hits on its dashes only; the gaps miss, the fill still hits (`ui_shape_hit`, `ui_hit`).
- Group and tween scale multiply `on`/`off` with the stroke width. An absent `dash` extracts and draws as before.

## Next

`ludion docs ui-groups` (clip, scale), `ludion docs ui-tweens`, `ludion docs components-ui`.
