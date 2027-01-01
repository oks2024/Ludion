// Where the tag stands beside its object, in the picture's stage.

import { worldToScreen, type CameraKit } from '../../editor/gizmo/camera.ts'
import { engineRectToCssRect, type OverlayLayout, type Rect } from '../../viewer/picking.ts'

type Vec = readonly [number, number, number]

/** The object's box, relative to its world position. */
export interface RelativeBox {
  readonly min: Vec
  readonly max: Vec
}

export interface Size {
  readonly width: number
  readonly height: number
}

export interface TagPlace {
  readonly x: number
  readonly y: number
  /** The object's box on screen; null for an object without one. */
  readonly box: Rect | null
}

const GAP = 10

export interface Sample {
  readonly frame: number
  readonly position: Vec
}

/** Where the object stood at `frame`, or null until a sample at or after it has come. */
export function positionAt(samples: readonly Sample[], frame: number): Vec | null {
  const next = samples.findIndex((sample) => sample.frame >= frame)
  if (next < 0) return null
  const after = samples[next]!
  const before = samples[next - 1]
  if (before === undefined || after.frame === frame) return after.position
  const t = (frame - before.frame) / (after.frame - before.frame)
  const mix = (axis: 0 | 1 | 2) => before.position[axis] + (after.position[axis] - before.position[axis]) * t
  return [mix(0), mix(1), mix(2)]
}

/** Null behind the camera or out of the picture. */
export function tagPlace(
  position: Vec,
  box: RelativeBox | null,
  kit: CameraKit,
  layout: OverlayLayout,
  tag: Size,
): TagPlace | null {
  const engine = { width: layout.engineWidth, height: layout.engineHeight }
  const corners = box === null ? [position] : cornersOf(position, box)
  const points = corners.flatMap((corner) => worldToScreen([...corner], kit.viewProj, engine) ?? [])
  if (points.length === 0) return null
  const left = Math.min(...points.map((p) => p.x))
  const top = Math.min(...points.map((p) => p.y))
  const rect = engineRectToCssRect(
    { x: left, y: top, w: Math.max(...points.map((p) => p.x)) - left, h: Math.max(...points.map((p) => p.y)) - top },
    layout,
  )
  if (rect === null) return null
  const right = layout.offsetX + layout.cssWidth
  const bottom = layout.offsetY + layout.cssHeight
  if (rect.x > right || rect.y > bottom || rect.x + rect.w < layout.offsetX || rect.y + rect.h < layout.offsetY) {
    return null
  }
  const beside = rect.x + rect.w + GAP
  const x = beside + tag.width <= right ? beside : rect.x - GAP - tag.width
  const within = (value: number, low: number, high: number) => Math.max(low, Math.min(value, high))
  return {
    x: within(x, layout.offsetX, right - tag.width),
    y: within(rect.y, layout.offsetY, bottom - tag.height),
    box: box === null ? null : rect,
  }
}

function cornersOf(at: Vec, { min, max }: RelativeBox): Vec[] {
  return [0, 1, 2, 3, 4, 5, 6, 7].map((i) => [
    at[0] + (i & 1 ? max : min)[0],
    at[1] + (i & 2 ? max : min)[1],
    at[2] + (i & 4 ? max : min)[2],
  ])
}
