import { describe, expect, it } from 'vitest';
import type { CameraParams, Transform } from './gizmo/camera';
import { ARCHETYPES } from './palette';
import { placeComponents, spawnPosition, type Box, type ViewPose } from './spawn-place';

const PERSPECTIVE: CameraParams = { projection: { kind: 'perspective', fovYDeg: 60 }, near: 0.1, far: 1000 };
const ORTHO: CameraParams = { projection: { kind: 'orthographic', height: 10 }, near: 0.1, far: 1000 };

function pose(translation: [number, number, number], rotation: [number, number, number], camera = PERSPECTIVE): ViewPose {
  const transform: Transform = { translation, rotation, scale: [1, 1, 1] };
  return { transform, camera };
}

const box = (min: [number, number, number], max: [number, number, number]): Box => ({ min, max });
const DOWN = pose([2, 10, 3], [-90, 0, 0]);

describe.each([
  ['perspective', PERSPECTIVE],
  ['orthographic', ORTHO],
])('spawnPosition, %s', (_name, camera) => {
  const down = pose([2, 10, 3], [-90, 0, 0], camera);

  it('rests on top of the first surface at the centre', () => {
    const boxes = [box([-5, -1, -5], [5, 0, 5]), box([1, 0, 2], [3, 2, 4])];
    expect(spawnPosition(down, boxes, 0.5)).toEqual([2, 2.5, 3]);
  });

  it('uses the ground when nothing is there', () => {
    expect(spawnPosition(down, [], 0.5)).toEqual([2, 0.5, 3]);
  });

  it('stands off a side face instead of inside it', () => {
    const side = pose([0, 1, 10], [0, 0, 0], camera);
    // A flat view is the 2D case, tested apart.
    if (camera === ORTHO) return;
    expect(spawnPosition(side, [box([-1, 0, -1], [1, 2, 1])], 0.5)).toEqual([0, 1, 1.5]);
  });
});

describe('spawnPosition', () => {
  it('keeps a fixed distance when the view looks at the sky', () => {
    expect(spawnPosition(pose([0, 5, 0], [90, 0, 0]), [], 0.5)).toEqual([0, 13, 0]);
  });

  it('ignores ground beyond reach', () => {
    const at = spawnPosition(pose([0, 50, 0], [-1, 0, 0]), [], 0.5)!;
    expect(at[2]).toBeCloseTo(-8, 1);
    expect(at[1]).toBeGreaterThan(49);
  });

  it('takes a box beyond reach for nothing', () => {
    expect(spawnPosition(pose([0, 5, 0], [90, 0, 0]), [box([-1, 500, -1], [1, 501, 1])], 0)).toEqual([0, 13, 0]);
  });

  it('ignores a box around the camera', () => {
    expect(spawnPosition(DOWN, [box([-20, -20, -20], [20, 20, 20])], 0)).toEqual([2, 0, 3]);
  });

  it('hits a box with no thickness', () => {
    expect(spawnPosition(DOWN, [box([1, 4, 2], [3, 4, 4])], 0)).toEqual([2, 4, 3]);
  });

  it('keeps z = 0 in a flat scene', () => {
    expect(spawnPosition(pose([3.004, -2, 6], [0, 0, 0], ORTHO), [box([0, -5, -1], [6, 5, 1])], 0.5)).toEqual([3, -2, 0]);
  });

  it('gives null, never NaN, for a broken camera', () => {
    expect(spawnPosition(pose([Number.NaN, 0, 0], [0, 0, 0]), [], 0)).toBeNull();
  });
});

describe('placeComponents', () => {
  const piece = (id: string) => ARCHETYPES.find((a) => a.id === id)!;
  const place = (id: string, view: ViewPose | null) => placeComponents(id, piece(id).components, view, []);
  const translation = (id: string) => (place(id, DOWN).Transform as { translation: number[] }).translation;

  it('moves a world piece and lifts a light', () => {
    expect(translation('mesh')).toEqual([2, 0.5, 3]);
    expect(translation('light')).toEqual([2, 1.5, 3]);
  });

  it('leaves screen pieces and a missing view alone', () => {
    expect(place('hud-panel', DOWN)).toBe(piece('hud-panel').components);
    expect(place('mesh', null)).toBe(piece('mesh').components);
  });
});
