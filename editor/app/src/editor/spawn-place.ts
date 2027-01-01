// Where a piece added from the palette lands: in front of the view, at the centre of the picture, on
// whatever is there. Pure: the caller hands in the camera in force and the boxes `render.bounds`
// reported.

import type { EntityScreenBounds } from '../viewer/picking';
import { buildViewProj, screenToRay, type CameraParams, type Transform } from './gizmo/camera';
import { vAdd, vFinite, vScale, type Vec3 } from './gizmo/vecmath';

/** The camera the designer is looking through: their own view, or the scene's main camera. */
export interface ViewPose {
  readonly transform: Transform;
  readonly camera: CameraParams;
}

export type Box = EntityScreenBounds['worldAabb'];

/** How far along the view a surface or the ground is still taken as the place meant. */
const REACH = 100;
/** The distance used when the view looks at nothing. */
const OPEN_DISTANCE = 8;

/** How far each piece's origin sits above the surface it rests on. Unlisted pieces sit on it. */
const REST_HEIGHT: Readonly<Record<string, number>> = {
  sprite: 0.5,
  mesh: 0.5,
  text: 0.5,
  'reflection-probe': 2,
  'drop-shadow': 0.01,
};

/** Added height for pieces that would light or see nothing from the surface itself. */
const LIFT: Readonly<Record<string, number>> = { light: 1.5, spot: 3, sun: 1.5, camera: 1.5 };

/** Pieces placed on the screen, not in the world. */
const SCREEN_PIECES: ReadonlySet<string> = new Set(['hud-panel', 'ui-list']);

interface Hit {
  readonly t: number;
  /** The outward normal of the face entered. */
  readonly normal: Vec3;
}

/** Where a ray from outside `box` enters it; `null` when it misses or starts inside. */
function enterBox(origin: Vec3, dir: Vec3, box: Box): Hit | null {
  let enter = -Infinity;
  let exit = Infinity;
  let normal: Vec3 = [0, 0, 0];
  for (const axis of [0, 1, 2] as const) {
    if (Math.abs(dir[axis]) < 1e-9) {
      if (origin[axis] < box.min[axis] || origin[axis] > box.max[axis]) return null;
      continue;
    }
    const a = (box.min[axis] - origin[axis]) / dir[axis];
    const b = (box.max[axis] - origin[axis]) / dir[axis];
    if (Math.min(a, b) > enter) {
      enter = Math.min(a, b);
      const n: [number, number, number] = [0, 0, 0];
      n[axis] = dir[axis] > 0 ? -1 : 1;
      normal = n;
    }
    exit = Math.min(exit, Math.max(a, b));
  }
  return enter > 0 && enter <= exit ? { t: enter, normal } : null;
}

function round(v: number): number {
  const out = Math.round(v * 100) / 100;
  return out === 0 ? 0 : out;
}

/**
 * The position for a new object whose origin rests `halfHeight` above a surface: against the first
 * box at the centre of the picture within reach, else on the ground within reach, else at a fixed distance. A
 * flat view (orthographic, looking along −Z) is a 2D scene and keeps `z = 0`. `null` when the camera
 * gives no usable ray.
 */
export function spawnPosition(view: ViewPose, boxes: readonly Box[], halfHeight: number): Vec3 | null {
  if (!vFinite(view.transform.translation) || !vFinite(view.transform.rotation)) return null;
  // The ray through the centre does not depend on the picture's size.
  const size = { width: 2, height: 2 };
  const kit = buildViewProj(view.transform, view.camera, size);
  const ray = screenToRay({ x: 1, y: 1 }, size, kit.invViewProj);
  if (ray === null || !vFinite(ray.origin) || !vFinite(ray.dir)) return null;
  const { origin, dir } = ray;

  let at: Vec3;
  if (view.camera.projection.kind === 'orthographic' && dir[2] < -0.999999) {
    at = [origin[0], origin[1], 0];
  } else {
    let hit: Hit | null = null;
    for (const box of boxes) {
      const next = enterBox(origin, dir, box);
      if (next !== null && next.t <= REACH && (hit === null || next.t < hit.t)) hit = next;
    }
    const ground = dir[1] < 0 ? -origin[1] / dir[1] : -1;
    if (hit !== null) {
      at = vAdd(vAdd(origin, vScale(dir, hit.t)), vScale(hit.normal, halfHeight));
    } else if (ground > 0 && ground <= REACH) {
      at = [origin[0] + dir[0] * ground, halfHeight, origin[2] + dir[2] * ground];
    } else {
      // Measured from the camera itself, not from the near plane the ray starts on.
      at = vAdd(view.transform.translation, vScale(dir, OPEN_DISTANCE));
    }
  }
  return vFinite(at) ? [round(at[0]), round(at[1]), round(at[2])] : null;
}

/**
 * The components of palette piece `id` moved to where the view looks. Screen pieces, and any piece
 * with no usable view, keep their authored place.
 */
export function placeComponents(
  id: string,
  components: Record<string, unknown>,
  view: ViewPose | null,
  boxes: readonly Box[],
): Record<string, unknown> {
  if (view === null || SCREEN_PIECES.has(id)) return components;
  const at = spawnPosition(view, boxes, REST_HEIGHT[id] ?? 0);
  if (at === null) return components;
  const flat = view.camera.projection.kind === 'orthographic' && at[2] === 0;
  const translation = [at[0], round(at[1] + (flat ? 0 : (LIFT[id] ?? 0))), at[2]];
  return { ...components, Transform: { ...(components.Transform as object), translation } };
}
