import { describe, expect, it } from 'vitest';
import {
  cyclePick,
  rankHits,
  clientToEnginePoint,
  engineRectToCssRect,
  parseEntityBounds,
  pointInRect,
  rectArea,
  selectedScreenRect,
  type EntityScreenBounds,
} from './picking';
import type { Ray } from '../editor/gizmo/camera';

/** A bounds entry with sensible defaults; override only the fields a case cares about. */
function bounds(over: Partial<EntityScreenBounds> & { entity: EntityScreenBounds['entity'] }): EntityScreenBounds {
  return {
    onScreen: true,
    screenRect: { x: 0, y: 0, w: 10, h: 10 },
    worldCenter: [0, 0, 0],
    worldAabb: { min: [-1, -1, -1], max: [1, 1, 1] },
    ...over,
  };
}

describe('clientToEnginePoint', () => {
  it('maps a click through independent x and y scales', () => {
    // Canvas shown at 400x150 CSS px but is 800x300 engine px: 2x on x, 2x on y here but computed
    // separately, and offset by the canvas origin at (40, 20).
    const p = clientToEnginePoint(
      { x: 240, y: 95 },
      { left: 40, top: 20, width: 400, height: 150, engineWidth: 800, engineHeight: 300 },
    );
    expect(p).toEqual({ x: 400, y: 150 });
  });

  it('uses different x and y scales when the aspect is stretched', () => {
    const p = clientToEnginePoint(
      { x: 100, y: 50 },
      { left: 0, top: 0, width: 200, height: 100, engineWidth: 800, engineHeight: 200 },
    );
    // x scale 4, y scale 2.
    expect(p).toEqual({ x: 400, y: 100 });
  });

  it('returns null for a zero-size on-screen rect', () => {
    expect(
      clientToEnginePoint({ x: 5, y: 5 }, { left: 0, top: 0, width: 0, height: 100, engineWidth: 800, engineHeight: 600 }),
    ).toBeNull();
  });

  it('returns null before a frame has arrived (zero intrinsic size)', () => {
    expect(
      clientToEnginePoint({ x: 5, y: 5 }, { left: 0, top: 0, width: 400, height: 300, engineWidth: 0, engineHeight: 0 }),
    ).toBeNull();
  });

  it('produces negative engine coordinates for a click above/left of the canvas', () => {
    const p = clientToEnginePoint(
      { x: 10, y: 10 },
      { left: 40, top: 20, width: 400, height: 300, engineWidth: 800, engineHeight: 600 },
    );
    expect(p).toEqual({ x: -60, y: -20 });
  });
});

describe('pointInRect', () => {
  const r = { x: 10, y: 20, w: 30, h: 40 }; // covers x in [10,40], y in [20,60]

  it('is true strictly inside', () => {
    expect(pointInRect({ x: 25, y: 40 }, r)).toBe(true);
  });

  it('is inclusive on every edge and corner', () => {
    expect(pointInRect({ x: 10, y: 20 }, r)).toBe(true); // top-left corner
    expect(pointInRect({ x: 40, y: 60 }, r)).toBe(true); // bottom-right corner
    expect(pointInRect({ x: 10, y: 45 }, r)).toBe(true); // left edge
    expect(pointInRect({ x: 40, y: 45 }, r)).toBe(true); // right edge
  });

  it('is false just outside any edge', () => {
    expect(pointInRect({ x: 9.99, y: 40 }, r)).toBe(false);
    expect(pointInRect({ x: 40.01, y: 40 }, r)).toBe(false);
    expect(pointInRect({ x: 25, y: 19.99 }, r)).toBe(false);
    expect(pointInRect({ x: 25, y: 60.01 }, r)).toBe(false);
  });
});

describe('rectArea', () => {
  it('multiplies width by height', () => {
    expect(rectArea({ x: 0, y: 0, w: 4, h: 5 })).toBe(20);
  });
});

describe('selectedScreenRect', () => {
  const cs = [
    bounds({ entity: { index: 1, generation: 0 }, screenRect: { x: 1, y: 2, w: 3, h: 4 } }),
    bounds({ entity: { index: 2, generation: 5 }, screenRect: null }),
  ];

  it('returns the matching entity rect', () => {
    expect(selectedScreenRect(cs, { index: 1, generation: 0 })).toEqual({ x: 1, y: 2, w: 3, h: 4 });
  });

  it('returns null when the selected entity is absent', () => {
    expect(selectedScreenRect(cs, { index: 9, generation: 9 })).toBeNull();
  });

  it('returns null when generation differs (a stale handle)', () => {
    expect(selectedScreenRect(cs, { index: 1, generation: 1 })).toBeNull();
  });

  it('returns null when the selected entity is behind the camera (null rect)', () => {
    expect(selectedScreenRect(cs, { index: 2, generation: 5 })).toBeNull();
  });
});

describe('engineRectToCssRect', () => {
  it('scales and offsets an engine rect into the stage frame', () => {
    // 800x600 engine drawn at 400x300 CSS (0.5x each), canvas offset (20, 10) inside the stage.
    const css = engineRectToCssRect(
      { x: 100, y: 200, w: 40, h: 60 },
      { offsetX: 20, offsetY: 10, cssWidth: 400, cssHeight: 300, engineWidth: 800, engineHeight: 600 },
    );
    expect(css).toEqual({ x: 20 + 50, y: 10 + 100, w: 20, h: 30 });
  });

  it('applies independent x and y scales', () => {
    const css = engineRectToCssRect(
      { x: 100, y: 100, w: 10, h: 10 },
      { offsetX: 0, offsetY: 0, cssWidth: 200, cssHeight: 300, engineWidth: 800, engineHeight: 600 },
    );
    // x scale 0.25, y scale 0.5.
    expect(css).toEqual({ x: 25, y: 50, w: 2.5, h: 5 });
  });

  it('preserves off-viewport (negative) engine coordinates', () => {
    const css = engineRectToCssRect(
      { x: -40, y: -20, w: 80, h: 40 },
      { offsetX: 10, offsetY: 10, cssWidth: 400, cssHeight: 300, engineWidth: 400, engineHeight: 300 },
    );
    expect(css).toEqual({ x: 10 - 40, y: 10 - 20, w: 80, h: 40 });
  });

  it('returns null on a degenerate (zero) intrinsic size', () => {
    expect(
      engineRectToCssRect(
        { x: 0, y: 0, w: 10, h: 10 },
        { offsetX: 0, offsetY: 0, cssWidth: 400, cssHeight: 300, engineWidth: 0, engineHeight: 0 },
      ),
    ).toBeNull();
  });
});

describe('parseEntityBounds', () => {
  it('normalizes a render_bounds body and computes AABB centers', () => {
    const body = {
      kind: 'render_bounds',
      render_size: [800, 600],
      entities: [
        {
          entity: { index: 3, generation: 1 },
          on_screen: true,
          screen_rect: { x: 130, y: 15, w: 40, h: 20 },
          world_aabb: { min: [3, 1.5, 0], max: [7, 3.5, 2] },
        },
      ],
    };
    expect(parseEntityBounds(body)).toEqual([
      {
        entity: { index: 3, generation: 1 },
        onScreen: true,
        screenRect: { x: 130, y: 15, w: 40, h: 20 },
        worldCenter: [5, 2.5, 1],
        worldAabb: { min: [3, 1.5, 0], max: [7, 3.5, 2] },
      },
    ]);
  });

  it('carries a null screen_rect through as null with onScreen false', () => {
    const body = {
      kind: 'render_bounds',
      entities: [
        {
          entity: { index: 1, generation: 0 },
          on_screen: false,
          screen_rect: null,
          world_aabb: { min: [0, 0, 0], max: [2, 2, 2] },
        },
      ],
    };
    const parsed = parseEntityBounds(body);
    expect(parsed).toEqual([
      {
        entity: { index: 1, generation: 0 },
        onScreen: false,
        screenRect: null,
        worldCenter: [1, 1, 1],
        worldAabb: { min: [0, 0, 0], max: [2, 2, 2] },
      },
    ]);
  });

  it('returns null for a body of the wrong kind', () => {
    expect(parseEntityBounds({ kind: 'query_result', entities: [] })).toBeNull();
  });

  it('returns null for non-object input', () => {
    expect(parseEntityBounds(null)).toBeNull();
    expect(parseEntityBounds('nope')).toBeNull();
  });

  it('skips malformed entries rather than failing the whole parse', () => {
    const body = {
      kind: 'render_bounds',
      entities: [
        { entity: { index: 1, generation: 0 } }, // no world_aabb -> skipped
        {
          entity: { index: 2, generation: 0 },
          on_screen: true,
          screen_rect: { x: 0, y: 0, w: 5, h: 5 },
          world_aabb: { min: [0, 0, 0], max: [2, 2, 2] },
        },
      ],
    };
    const parsed = parseEntityBounds(body);
    expect(parsed).toHaveLength(1);
    expect(parsed?.[0]?.entity).toEqual({ index: 2, generation: 0 });
  });
});

const LOOK_DOWN: Ray = { origin: [0, 10, 0], dir: [0, -Math.SQRT1_2, -Math.SQRT1_2] };
const WIDE = { x: 0, y: 0, w: 800, h: 600 };
const SMALL = { x: 380, y: 280, w: 40, h: 40 };
const AT = { x: 400, y: 300 };
const id = (index: number) => ({ index, generation: 0 });

describe('rankHits', () => {
  const floor = bounds({ entity: id(1), screenRect: WIDE, worldAabb: { min: [-20, 0, -20], max: [20, 0, 20] }, worldCenter: [0, 0, 0] });
  const box = bounds({ entity: id(2), screenRect: SMALL, worldAabb: { min: [-0.5, 0, -8.5], max: [0.5, 2, -7.5] }, worldCenter: [0, 1, -8] });

  it('picks a small box standing on a large floor, though the floor centre is nearer', () => {
    expect(rankHits(AT, [floor, box], LOOK_DOWN)).toEqual([id(2), id(1)]);
  });

  it('hits a box that is flat on one axis', () => {
    const missed = bounds({ entity: id(3), screenRect: SMALL, worldAabb: { min: [5, 0, 0], max: [6, 1, 1] } });
    expect(rankHits(AT, [missed, floor], LOOK_DOWN)).toEqual([id(1), id(3)]);
  });

  it('ranks boxes that hold the start of the ray after boxes entered from outside, smallest first', () => {
    const room = bounds({ entity: id(4), screenRect: WIDE, worldAabb: { min: [-50, -1, -50], max: [50, 50, 50] } });
    const bubble = bounds({ entity: id(5), screenRect: WIDE, worldAabb: { min: [-1, 9, -1], max: [1, 11, 1] } });
    expect(rankHits(AT, [room, bubble, floor], LOOK_DOWN)).toEqual([id(1), id(5), id(4)]);
  });

  it('orders missed candidates by the smaller rectangle', () => {
    const away = { min: [50, 50, 50], max: [51, 51, 51] } as const;
    const large = bounds({ entity: id(6), screenRect: WIDE, worldAabb: away });
    const small = bounds({ entity: id(7), screenRect: SMALL, worldAabb: away });
    expect(rankHits(AT, [large, small], LOOK_DOWN)).toEqual([id(7), id(6)]);
  });

  it('falls back to the smallest rectangle without a camera', () => {
    expect(rankHits(AT, [floor, box], null)).toEqual([id(2), id(1)]);
  });

  it('keeps the screen rectangle as the first filter', () => {
    expect(rankHits({ x: 5, y: 5 }, [floor, box], LOOK_DOWN)).toEqual([id(1)]);
  });
});

describe('cyclePick', () => {
  const ranked = [id(1), id(2), id(3)];

  it('takes the next candidate on a second click nearby, and wraps', () => {
    const first = cyclePick(null, AT, ranked, null);
    expect(first.hit).toEqual(id(1));
    const second = cyclePick(first.state, { x: 402, y: 301 }, ranked, first.hit);
    expect(second.hit).toEqual(id(2));
    const third = cyclePick(second.state, AT, ranked, second.hit);
    expect(cyclePick(third.state, AT, ranked, third.hit).hit).toEqual(id(1));
  });

  it('starts again further away, on a changed list, or after a selection made elsewhere', () => {
    const first = cyclePick(null, AT, ranked, null);
    expect(cyclePick(first.state, { x: 440, y: 300 }, ranked, first.hit).hit).toEqual(id(1));
    expect(cyclePick(first.state, AT, [id(3), id(2)], first.hit).hit).toEqual(id(3));
    expect(cyclePick(first.state, AT, ranked, null).hit).toEqual(id(1));
  });

  it('keeps the pick on the second click of a double-click', () => {
    const first = cyclePick(null, AT, ranked, null);
    const second = cyclePick(first.state, AT, ranked, first.hit);
    // Before the first click's selection has arrived, and after it.
    for (const selected of [first.hit, second.hit]) {
      const double = cyclePick(second.state, AT, ranked, selected, 2);
      expect(double.hit).toEqual(id(2));
      expect(double.state).toEqual(second.state);
    }
    expect(cyclePick(null, AT, ranked, null, 2).hit).toEqual(id(1));
  });

  it('picks nothing from an empty list', () => {
    expect(cyclePick(null, AT, [], null)).toEqual({ hit: null, state: null });
  });
});
