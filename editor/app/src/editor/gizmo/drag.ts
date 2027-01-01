// Drag sessions, solvers, and snapping for the transform gizmos — a pure state machine with no
// timers and no DOM. A drag captures everything it needs at mousedown (`beginDrag`), maps each
// subsequent pointer position to a full preview `Transform` (`updateDrag`), and yields the single
// undo entry at release (`endDrag`). `component.set` takes WHOLE component values, so `updateDrag`
// returns the entire `Transform`, not a patch; per plan decision #7 one drag is ONE undo entry
// (value-at-mousedown → value-at-release) while every intermediate preview is still sent live.
//
// Two spaces again: the pointer arrives in SCREEN pixels and is unprojected to a WORLD picking ray
// (`screenToRay`); the solve happens in WORLD space against the handle's world axis/plane. The camera
// is captured in the session because edit mode pauses the sim (decision #6), so the view is stable
// for the drag's lifetime.
//
// Snapping quantizes AT THE GIZMO (decision #7 and the settled pillar): a snapped value is what gets
// sent, but the canonical scene writer stays lossless — quantization happens here, never in
// serialization. A step of `≤ 0` means "no snap".
//
// Nothing changes until the pointer has travelled `DRAG_THRESHOLD_PIXELS`, so a click never edits.
//
// Degeneracy is contained in one place: a solve that has no usable answer (ray parallel to the axis
// or plane, a hit behind the camera or far beyond it, a non-finite number) HOLDS the last good value
// instead. `updateDrag` never returns `NaN`.

import {
  applyWorldAxisRotation,
  axisVector,
  eulerXyzDegToQuat,
  quatToEulerXyzDeg,
  screenToRay,
  worldLengthForPixels,
  worldToScreen,
  type CameraKit,
  type Ray,
  type Transform,
  type Viewport,
} from './camera';
import { gizmoAxis, HANDLE_PIXELS, type Axis, type GizmoMode, type HandleId } from './model';
import type { Point } from '../../viewer/picking';
import { quatConjugate, quatMul, quatRotate, vAdd, vCross, vDot, vFinite, vLen, vNormalize, vScale, vSub, type Quat, type Vec3 } from './vecmath';

/** How far (engine pixels) the pointer travels before a press on a handle is a drag. */
export const DRAG_THRESHOLD_PIXELS = 4;

/** A hit further than this many times the drag's starting scale is held. */
const REACH = 20;

/** The smallest factor one scale drag applies. */
const MIN_SCALE_FACTOR = 0.01;

/** Snap steps applied at the gizmo. Each `≤ 0` disables snapping for that channel. */
export interface SnapSettings {
  /** World-unit grid for the resulting position (for a child of a turned parent, the distance moved). */
  readonly translateStep: number;
  /** Degree grid for rotation angle. */
  readonly rotateStepDeg: number;
  /** Multiplicative-result grid for scale components. */
  readonly scaleStep: number;
}

/** The one undo entry a drag produces: the value at mousedown and the value at release. */
export interface DragUndo {
  readonly before: Transform;
  readonly after: Transform;
}

/** A parent's world rotation and scale — the frame a child's `Parent`-local `Transform` lives in. */
export interface ParentFrame {
  readonly rotation: Quat;
  readonly scale: Vec3;
}

/** Where a parented entity stands at mousedown: its world pose and the parent's frame. */
export interface GizmoFrame {
  readonly world: Transform;
  readonly parent: ParentFrame;
}

/** Fields every session shares: the captured camera/viewport, the base value, and the held value. */
interface SessionBase {
  readonly kit: CameraKit;
  readonly size: Viewport;
  /** The `Transform` at mousedown (`Parent`-local) — the undo `before` and the degenerate-frame fallback. */
  readonly base: Transform;
  /** The world pose and parent frame at mousedown; `null` for a root, whose local IS its world pose. */
  readonly frame: GizmoFrame | null;
  readonly startPointer: Point;
  /** Whether the pointer has left the press by more than the threshold. */
  moved: boolean;
  /** The last finite value emitted; updated by `updateDrag`, held through degenerate frames. */
  lastValue: Transform;
}

type TranslateAxisSession = SessionBase & {
  readonly maxDistance: number;
  readonly kind: 'translate-axis';
  readonly axis: Axis;
  readonly axisDir: Vec3;
  readonly origin: Vec3;
  readonly startParam: number;
};

type TranslatePlaneSession = SessionBase & {
  readonly maxDistance: number;
  readonly kind: 'translate-plane';
  readonly normal: Vec3;
  readonly inPlane: readonly [Axis, Axis];
  readonly origin: Vec3;
  readonly startHit: Vec3;
};

type RotateSession = SessionBase & {
  readonly maxDistance: number;
  readonly kind: 'rotate';
  readonly axisDir: Vec3;
  readonly origin: Vec3;
  readonly startDir: Vec3;
};

type ScaleAxisSession = SessionBase & {
  readonly maxDistance: number;
  readonly armLength: number;
  readonly kind: 'scale-axis';
  readonly axis: Axis;
  readonly axisDir: Vec3;
  readonly origin: Vec3;
  readonly startParam: number;
  readonly baseComponent: number;
};

type ScaleUniformSession = SessionBase & {
  readonly kind: 'scale-uniform';
  readonly originScreen: Point;
  readonly startDist: number;
  readonly baseScale: Vec3;
};

/** An in-progress gizmo drag. Opaque to callers except through `updateDrag`/`endDrag`. */
export type DragSession =
  | TranslateAxisSession
  | TranslatePlaneSession
  | RotateSession
  | ScaleAxisSession
  | ScaleUniformSession;

/** Normalized-dot magnitude above which two directions count as parallel (ray/axis, per decision). */
const PARALLEL_DOT = 0.999;

/** The index of an axis in a `[x, y, z]` triple. */
function axisIndex(axis: Axis): 0 | 1 | 2 {
  return axis === 'x' ? 0 : axis === 'y' ? 1 : 2;
}

/** The two in-plane axes for a plane whose normal is `axis`. */
function planeAxes(axis: Axis): readonly [Axis, Axis] {
  return axis === 'z' ? ['x', 'y'] : axis === 'x' ? ['y', 'z'] : ['x', 'z'];
}

/**
 * Begins a drag on `handleId`, capturing the base value and the mousedown geometry. `mode` is needed
 * because an `axis` handle is ambiguous on its own — a translate gizmo and a scale gizmo both draw
 * axis arms with the same `HandleId` — so the current gizmo mode selects translate-axis vs scale-axis
 * (the caller always knows its mode). `plane`/`ring`/`center` are mode-unique and ignore `mode`.
 *
 * `baseTransform` is the entity's local value; for a parented entity `frame` carries its world pose and
 * the parent's frame — the solve happens in world space around the world origin, and each channel is
 * converted back to a local value (see `localDelta`), so undo `before`/`after` stay local.
 *
 * Returns `null` when the drag cannot start — the pointer does not form a ray, the handle is unknown,
 * or the initial pick is degenerate (an axis viewed exactly edge-on, or the pointer at the origin).
 */
export function beginDrag(
  handleId: HandleId,
  mode: GizmoMode,
  baseTransform: Transform,
  pointerEnginePoint: Point,
  cameraKit: CameraKit,
  viewport: Viewport,
  frame: GizmoFrame | null = null,
): DragSession | null {
  const origin = frame?.world.translation ?? baseTransform.translation;
  const shared = {
    kit: cameraKit,
    size: viewport,
    base: baseTransform,
    frame,
    startPointer: pointerEnginePoint,
    moved: false,
    lastValue: baseTransform,
  };

  if (handleId.kind === 'center') {
    const originScreen = worldToScreen(origin, cameraKit.viewProj, viewport);
    if (originScreen === null) {
      return null;
    }
    const startDist = Math.hypot(pointerEnginePoint.x - originScreen.x, pointerEnginePoint.y - originScreen.y);
    if (startDist < 1e-6) {
      return null;
    }
    return { ...shared, kind: 'scale-uniform', originScreen, startDist, baseScale: baseTransform.scale };
  }

  const ray = screenToRay(pointerEnginePoint, viewport, cameraKit.invViewProj);
  if (ray === null || handleId.axis === undefined) {
    return null;
  }
  const axis = handleId.axis;
  const axisDir = handleId.kind === 'axis' ? gizmoAxis(mode, axis, (frame?.world ?? baseTransform).rotation) : axisVector(axis);
  // The height of the view at the object: an orthographic camera may stand close and show far.
  const viewHeight = worldLengthForPixels(origin, viewport.height, cameraKit, viewport) ?? 0;
  const reach = (startDistance: number) => REACH * Math.max(startDistance, viewHeight);

  if (handleId.kind === 'axis') {
    const start = closestParamOnLine(ray, origin, axisDir);
    if (start === null) {
      return null;
    }
    const startParam = start.param;
    const maxDistance = reach(start.distance);
    if (mode === 'scale') {
      const armLength = worldLengthForPixels(origin, HANDLE_PIXELS, cameraKit, viewport);
      if (armLength === null) {
        return null;
      }
      const baseComponent = baseTransform.scale[axisIndex(axis)];
      return { ...shared, kind: 'scale-axis', axis, axisDir, origin, startParam, baseComponent, maxDistance, armLength };
    }
    return { ...shared, kind: 'translate-axis', axis, axisDir, origin, startParam, maxDistance };
  }

  if (handleId.kind === 'plane') {
    const start = rayPlaneIntersect(ray, origin, axisDir);
    if (start === null) {
      return null;
    }
    const maxDistance = reach(start.distance);
    return { ...shared, kind: 'translate-plane', normal: axisDir, inPlane: planeAxes(axis), origin, startHit: start.point, maxDistance };
  }

  // kind === 'ring' (rotate)
  const hit = rayPlaneIntersect(ray, origin, axisDir);
  if (hit === null) {
    return null;
  }
  const startDir = vSub(hit.point, origin);
  if (vLen(startDir) < 1e-6) {
    return null;
  }
  return { ...shared, kind: 'rotate', axisDir, origin, startDir: vNormalize(startDir), maxDistance: reach(hit.distance) };
}

/**
 * Maps the current pointer to the full preview `Transform`, snapped per `snap`. On any degenerate
 * frame the last good value is returned unchanged — never a non-finite value. The session's held
 * value is advanced as a side effect so a later degenerate frame holds the most recent good pose.
 */
export function updateDrag(session: DragSession, pointerEnginePoint: Point, snap: SnapSettings): Transform {
  if (!session.moved) {
    const dx = pointerEnginePoint.x - session.startPointer.x;
    const dy = pointerEnginePoint.y - session.startPointer.y;
    if (Math.hypot(dx, dy) <= DRAG_THRESHOLD_PIXELS) {
      return session.lastValue;
    }
    session.moved = true;
  }
  const candidate = solve(session, pointerEnginePoint, snap);
  if (candidate !== null && transformFinite(candidate)) {
    session.lastValue = candidate;
    return candidate;
  }
  return session.lastValue;
}

/** Solves one frame for `session`, or `null` to signal "hold" (degenerate / non-finite). */
function solve(session: DragSession, pointer: Point, snap: SnapSettings): Transform | null {
  if (session.kind === 'scale-uniform') {
    const distNow = Math.hypot(pointer.x - session.originScreen.x, pointer.y - session.originScreen.y);
    if (session.startDist < 1e-6) {
      return null;
    }
    const factor = scaleFactor(distNow, session.startDist, HANDLE_PIXELS);
    const scaled = (v: number) => snapScale(v * factor, snap.scaleStep, v);
    const scale: Vec3 = [scaled(session.baseScale[0]), scaled(session.baseScale[1]), scaled(session.baseScale[2])];
    return { ...session.base, scale };
  }

  const ray = screenToRay(pointer, session.size, session.kit.invViewProj);
  if (ray === null) {
    return null;
  }

  switch (session.kind) {
    case 'translate-axis': {
      const now = closestParamOnLine(ray, session.origin, session.axisDir);
      if (now === null || now.distance > session.maxDistance) {
        return null;
      }
      const delta = vScale(session.axisDir, now.param - session.startParam);
      return translated(session, delta, [session.axis], snap.translateStep);
    }
    case 'translate-plane': {
      const hit = rayPlaneIntersect(ray, session.origin, session.normal);
      if (hit === null || hit.distance > session.maxDistance) {
        return null;
      }
      return translated(session, vSub(hit.point, session.startHit), session.inPlane, snap.translateStep);
    }
    case 'rotate': {
      const hit = rayPlaneIntersect(ray, session.origin, session.axisDir);
      if (hit === null || hit.distance > session.maxDistance) {
        return null;
      }
      const dirNow = vSub(hit.point, session.origin);
      if (vLen(dirNow) < 1e-6) {
        return null;
      }
      const now = vNormalize(dirNow);
      const s = vDot(vCross(session.startDir, now), session.axisDir);
      const c = vDot(session.startDir, now);
      const angleDeg = snapValue((Math.atan2(s, c) * 180) / Math.PI, snap.rotateStepDeg);
      const axis = session.frame === null ? session.axisDir : quatRotate(quatConjugate(session.frame.parent.rotation), session.axisDir);
      return { ...session.base, rotation: applyWorldAxisRotation(session.base.rotation, axis, angleDeg) };
    }
    case 'scale-axis': {
      const now = closestParamOnLine(ray, session.origin, session.axisDir);
      if (now === null || now.distance > session.maxDistance) {
        return null;
      }
      const factor = scaleFactor(now.param, session.startParam, session.armLength);
      const i = axisIndex(session.axis);
      const scale: [number, number, number] = [session.base.scale[0], session.base.scale[1], session.base.scale[2]];
      scale[i] = snapScale(session.baseComponent * factor, snap.scaleStep, session.baseComponent);
      return { ...session.base, scale };
    }
  }
}

/** The scale multiplier for a pointer that went from `start` to `now` along a handle of length `arm`.
 *  A grab near the centre counts as a quarter of the arm out, so the first pixel does not jump. */
function scaleFactor(now: number, start: number, arm: number): number {
  return Math.max(MIN_SCALE_FACTOR, 1 + (now - start) / Math.max(start, arm / 4));
}

/** `v` on the scale grid; zero would flatten the object, so it becomes one step on `start`'s side. */
function snapScale(v: number, step: number, start: number): number {
  const snapped = snapValue(v, step);
  return snapped === 0 && step > 0 ? (start < 0 ? -step : step) : snapped;
}

/**
 * `session.base` moved by `worldDelta`, snapping on `axes` the world position that results. Under a
 * turned parent the distance moved is snapped instead. A parented entity pulls the delta back through
 * the parent's frame — the inverse of `ludion_core::math::mul_trs`'s
 * `p.t + rotate(p.r, p.s ⊙ local.t)` — so only the translation channel changes.
 */
function translated(session: DragSession, worldDelta: Vec3, axes: readonly Axis[], step: number): Transform {
  const { base, frame } = session;
  const turned = frame !== null && Math.abs(frame.parent.rotation[3]) < 1 - 1e-9;
  const start = frame?.world.translation ?? base.translation;
  const delta: [number, number, number] = [worldDelta[0], worldDelta[1], worldDelta[2]];
  const position: [number, number, number] = [...vAdd(start, worldDelta)];
  for (const a of axes) {
    const i = axisIndex(a);
    if (turned) {
      delta[i] = snapValue(delta[i], step);
    } else {
      position[i] = snapValue(position[i], step);
      delta[i] = position[i] - start[i];
    }
  }
  if (frame === null) {
    // The snapped position itself, not base + delta, which could be off by a bit in the file.
    return { ...base, translation: turned ? vAdd(base.translation, delta) : position };
  }
  const p = frame.parent;
  const d = quatRotate(quatConjugate(p.rotation), delta);
  const local: Vec3 = [d[0] / p.scale[0], d[1] / p.scale[1], d[2] / p.scale[2]];
  return { ...base, translation: vAdd(base.translation, local) };
}

/**
 * The pose the overlay should draw the gizmo at: `lastValue` for a root, otherwise the mousedown world
 * pose with its translation moved by the local delta pushed forward through the parent's frame and its
 * rotation recomposed as parent ∘ the drag's current local rotation.
 */
export function dragWorld(session: DragSession): Transform {
  if (session.frame === null) {
    return session.lastValue;
  }
  const { world, parent } = session.frame;
  const dLocal = vSub(session.lastValue.translation, session.base.translation);
  const scaled: Vec3 = [dLocal[0] * parent.scale[0], dLocal[1] * parent.scale[1], dLocal[2] * parent.scale[2]];
  const rotation = quatToEulerXyzDeg(quatMul(parent.rotation, eulerXyzDegToQuat(session.lastValue.rotation)));
  return { ...world, translation: vAdd(world.translation, quatRotate(parent.rotation, scaled)), rotation };
}

/**
 * Ends the drag, returning the one undo entry: the base value and the final (last good) value. The
 * caller passes the last `updateDrag` result as `lastValue`; the recorded intermediate sets are
 * independent of this (decision #7 — a replay shows every set, undo collapses to this pair).
 */
export function endDrag(session: DragSession, lastValue: Transform): DragUndo {
  return { before: session.base, after: lastValue };
}

/** Quantizes `v` to the nearest multiple of `step`; `step ≤ 0` (or non-finite) returns `v` unchanged.
 *  Snapping lives here so the canonical writer stays lossless (settled pillar). */
export function snapValue(v: number, step: number): number {
  if (!(step > 0)) {
    return v;
  }
  return Math.round(v / step) * step;
}

/**
 * A latest-wins throttle decision for the ~15 Hz preview cadence: `true` when at least `intervalMs`
 * has elapsed since the last send. Pure — the wiring layer owns the clock and `lastSentMs`, and is
 * responsible for always sending the final value at `endDrag` regardless of this (so the last pointer
 * position is never dropped). Kept here rather than in the wiring layer so the cadence rule is tested
 * alongside the drag it paces.
 */
export function shouldSendUpdate(lastSentMs: number, nowMs: number, intervalMs: number): boolean {
  return nowMs - lastSentMs >= intervalMs;
}

// --- Geometry primitives ----------------------------------------------------------------------- //

/** Whether all three of a Transform's vectors are finite (the single finiteness gate). */
function transformFinite(t: Transform): boolean {
  return vFinite(t.translation) && vFinite(t.rotation) && vFinite(t.scale);
}

/**
 * The parameter along the axis line `lineOrigin + s·lineDir` (world units, `lineDir` unit) of the
 * point closest to the pick `ray`, and the distance along the ray where they are closest. `null` when
 * the two are (near-)parallel — ill-conditioned, so the caller holds — or closest behind the ray.
 */
function closestParamOnLine(ray: Ray, lineOrigin: Vec3, lineDir: Vec3): { param: number; distance: number } | null {
  const d1 = ray.dir;
  const d2 = lineDir;
  const a = vDot(d1, d1);
  const e = vDot(d2, d2);
  const b = vDot(d1, d2);
  const denom = a * e - b * b;
  if (denom <= 0 || Math.abs(b) / Math.sqrt(a * e) > PARALLEL_DOT) {
    return null;
  }
  const r = vSub(ray.origin, lineOrigin);
  const f = vDot(d2, r);
  const c = vDot(d1, r);
  const s1 = (b * f - c * e) / denom;
  return s1 < 0 ? null : { param: (b * s1 + f) / e, distance: s1 };
}

/**
 * Where `ray` meets the plane through `planePoint` with unit `normal`, and how far along the ray, or
 * `null` when the ray is (near-)parallel to the plane or meets it behind its start.
 */
function rayPlaneIntersect(ray: Ray, planePoint: Vec3, normal: Vec3): { point: Vec3; distance: number } | null {
  const denom = vDot(ray.dir, normal);
  if (Math.abs(denom) < 1e-6) {
    return null;
  }
  const t = vDot(vSub(planePoint, ray.origin), normal) / denom;
  if (!Number.isFinite(t) || t < 0) {
    return null;
  }
  return { point: vAdd(ray.origin, vScale(ray.dir, t)), distance: t };
}
