// Tests for scripts/voxel/shapes.mjs and `Grid#fill` — `node --test scripts/voxel/*.test.mjs`.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { Grid } from './grid.mjs';
import {
  sphere, ellipsoid, box, slab, capsule, rod, torus, tube,
  union, blend, subtract, intersect, inflate, move, rotate,
} from './shapes.mjs';

const N = 16;
const C = 7.5; // (N - 1) / 2: the half-cell centre of an even grid

/** Every solid, symmetric about the x = y = z = C planes where it can be. */
const SOLIDS = {
  sphere: sphere([C, C, C], 4),
  ellipsoid: ellipsoid([C, C, C], [5, 3, 2.5]),
  box: box([C, C, C], [4, 3, 2]),
  roundBox: box([C, C, C], [4, 3, 2], { round: 1.5 }),
  slab: slab([5, 4, 3], [10, 11, 12], { round: 1 }),
  capsule: capsule([C, 3, C], [C, 12, C], 3, 1),
  rod: rod([C, 3, C], [C, 12, C], 4, 2),
  torus: torus([C, C, C], 'y', 4, 1.5),
  tube: tube([[C, 2, 6, 2], [C, 7, 9, 1.5], [C, 13, 7, 1]]),
};

function filled(shape, n = N) {
  const grid = new Grid(n, n, n);
  grid.fill(shape, 'A');
  return grid;
}

/** The cells a plain scan of the distance picks, as layers. */
function bruteForce(shape) {
  const grid = new Grid(N, N, N);
  for (let y = 0; y < N; y++) {
    for (let z = 0; z < N; z++) {
      for (let x = 0; x < N; x++) if (shape(x, y, z) <= 1e-9) grid.set(x, y, z, 'A');
    }
  }
  return grid.layers();
}

const count = (grid) => grid.cells.filter((g) => g !== '.').length;

test('every solid fills something and is mirror symmetric about a half-cell centre', () => {
  for (const [name, shape] of Object.entries(SOLIDS)) {
    const grid = filled(shape);
    assert.ok(count(grid) > 0, `${name} is empty`);
    const before = grid.layers();
    grid.mirrorX();
    assert.deepEqual(grid.layers(), before, `${name} is not x-symmetric`);
  }
});

test('fill matches a plain scan for every solid, combiner and placement', () => {
  const tilted = rotate(SOLIDS.box, { about: [C, C, C], axis: 'z', degrees: 33 });
  const shapes = {
    ...SOLIDS,
    union: union(SOLIDS.sphere, SOLIDS.torus),
    blend: blend(3, SOLIDS.capsule, sphere([11, 9, C], 2)),
    subtract: subtract(SOLIDS.box, SOLIDS.sphere),
    intersect: intersect(SOLIDS.box, SOLIDS.sphere),
    inflate: inflate(SOLIDS.torus, 0.5),
    move: move(SOLIDS.ellipsoid, [2.5, -1, 0]),
    rotate: tilted,
  };
  for (const [name, shape] of Object.entries(shapes)) {
    assert.deepEqual(filled(shape).layers(), bruteForce(shape), name);
  }
});

test('ellipsoid lands on the cells Grid#ellipsoid fills', () => {
  const grid = new Grid(N, N, N);
  grid.ellipsoid([C, 8, 6], [5, 3, 2.5], 'A');
  assert.deepEqual(filled(ellipsoid([C, 8, 6], [5, 3, 2.5])).layers(), grid.layers());
});

test('slab is the inclusive cell range, in either corner order', () => {
  const grid = new Grid(N, N, N);
  grid.box([2, 3, 4], [5, 3, 9], 'A');
  assert.deepEqual(filled(slab([2, 3, 4], [5, 3, 9])).layers(), grid.layers());
  assert.deepEqual(filled(slab([5, 3, 9], [2, 3, 4])).layers(), grid.layers());
});

test('rod has flat ends and capsule round ones', () => {
  const flat = filled(rod([8, 4, 8], [8, 10, 8], 3));
  const round = filled(capsule([8, 4, 8], [8, 10, 8], 3));
  assert.equal(flat.get(8, 3, 8), '.');
  assert.equal(flat.get(11, 4, 8), 'A');
  assert.equal(round.get(8, 1, 8), 'A');
  assert.equal(round.get(8, 13, 8), 'A');
});

test('a tapered capsule keeps both end spheres whole', () => {
  const grid = filled(capsule([8, 8, 8], [8, 10, 8], 5, 1));
  const ball = filled(sphere([8, 8, 8], 5));
  ball.cells.forEach((g, i) => { if (g === 'A') assert.equal(grid.cells[i], 'A'); });
});

test('degenerate inputs give the round shape or nothing', () => {
  const ball = filled(sphere([8, 8, 8], 3)).layers();
  assert.deepEqual(filled(capsule([8, 8, 8], [8, 8, 8], 3, 1)).layers(), ball);
  assert.deepEqual(filled(tube([[8, 8, 8, 3]])).layers(), ball);
  assert.deepEqual(filled(tube([[8, 8, 8, 3], [8, 8, 8, 3]])).layers(), ball);
  assert.equal(count(filled(rod([8, 8, 8], [8, 8, 8], 3))), 0);
  const bent = tube([[3, 8, 8, 2], [8, 8, 8, 2], [8, 8, 8, 2], [12, 8, 8, 0]]);
  for (let x = 0; x < N; x++) assert.ok(!Number.isNaN(bent(x, 8, 8)));
  assert.equal(filled(bent).get(8, 8, 8), 'A');
});

test('empty shapes combine without NaN', () => {
  const nothing = rod([8, 8, 8], [8, 8, 8], 3);
  assert.equal(blend(2, nothing, nothing)(0, 0, 0), Infinity);
  assert.equal(blend(2, nothing, SOLIDS.sphere)(C, C, C), -4);
  assert.equal(subtract(SOLIDS.sphere, nothing)(C, C, C), -4);
});

test('blend fills the join, and its argument order does not matter', () => {
  const parts = [sphere([4, 8, 8], 2.5), sphere([11, 8, 8], 2.5), sphere([C, 12, 8], 2.5)];
  const grid = filled(blend(4, ...parts));
  assert.ok(count(grid) > count(filled(union(...parts))));
  assert.deepEqual(filled(blend(4, ...[...parts].reverse())).layers(), grid.layers());
  assert.deepEqual(filled(blend(0, ...parts)).layers(), filled(union(...parts)).layers());
});

test('rotate turns by the right-hand rule, quarter turns exactly', () => {
  const about = [8, 8, 8];
  const probe = (start, axis) => filled(rotate(sphere(start, 0.1), { about, axis, degrees: 90 }));
  assert.equal(probe([8, 12, 8], 'x').get(8, 8, 12), 'A'); // +y to +z
  assert.equal(probe([8, 8, 12], 'y').get(12, 8, 8), 'A'); // +z to +x
  assert.equal(probe([12, 8, 8], 'z').get(8, 12, 8), 'A'); // +x to +y
  const turned = rotate(SOLIDS.box, { about: [C, C, C], axis: 'y', degrees: -270 });
  assert.deepEqual(filled(turned).layers(), filled(box([C, C, C], [2, 3, 4])).layers());
});

test('fill modes, on, glyph functions and carving', () => {
  const grid = new Grid(5, 1, 1);
  grid.set(1, 0, 0, 'A');
  grid.set(2, 0, 0, 'B');
  const all = () => -1;
  assert.equal(grid.fill(all, 'C', { mode: 'paint', on: 'B' }), 1);
  assert.deepEqual(grid.layers(), [['.AC..']]);
  assert.equal(grid.fill(all, 'D', { mode: 'empty' }), 3);
  assert.deepEqual(grid.layers(), [['DACDD']]);
  assert.equal(grid.fill(all, (x) => (x < 2 ? 'E' : null), { on: ['D', 'A'] }), 2);
  assert.deepEqual(grid.layers(), [['EECDD']]);
  assert.equal(grid.fill(all, '.'), 5);
  assert.equal(grid.fill(all, 'F', { mode: 'paint' }), 0);
});

test('a fill written into the half mirrorX discards is warned about', (t) => {
  const warn = t.mock.method(console, 'warn', () => {});
  const grid = new Grid(N, N, N);
  grid.fill(sphere([12, 8, 8], 2), 'A');
  assert.ok(grid.mirrorX().overwritten > 0);
  assert.equal(warn.mock.callCount(), 1);
});

test('bad arguments throw, naming the function, the argument and the fix', () => {
  const s = SOLIDS.sphere;
  const cases = [
    [() => sphere([0, 0], 1), /sphere `center` .*write \[x, y, z\]/],
    [() => sphere([0, 0, 0], -1), /sphere `r` .*size in cells/],
    [() => ellipsoid([0, 0, 0], [1, 0, 1]), /ellipsoid `radii` .*above 0/],
    [() => box([0, 0, 0], [-1, 1, 1]), /box `half` .*half sizes/],
    [() => box([0, 0, 0], [1, 1, 1], { round: 2 }), /box `round` .*lower `round`/],
    [() => slab([0, 0, 0], null), /slab `to`/],
    [() => slab([0, 0, 0], [3, 0, 3], { round: 1 }), /slab `round` .*thicken/],
    [() => capsule([0, 0, 0], [1, 1, NaN], 1), /capsule `b`/],
    [() => rod([0, 0, 0], [1, 1, 1], 1, Infinity), /rod `rb`/],
    [() => torus([0, 0, 0], [0, 0, 0], 2, 1), /torus `axis` .*name an axis/],
    [() => tube([]), /tube `points` .*\[x, y, z, radius\]/],
    [() => tube([[0, 0, 0]]), /tube `points\[0\]`/],
    [() => tube([[0, 0, 0, 1]], { samples: 0 }), /tube `samples` .*leave it out/],
    [() => union(), /union needs shapes, got none/],
    [() => blend(-1, s), /blend `k`/],
    [() => blend(1, s, 3), /blend needs shapes/],
    [() => subtract(null, s), /subtract needs shapes/],
    [() => intersect(), /intersect needs shapes/],
    [() => inflate(s, 'x'), /inflate `r`/],
    [() => move(s, [1]), /move `offset`/],
    [() => rotate(s, { about: [0, 0, 0], axis: 'w', degrees: 1 }), /rotate `axis`/],
    [() => rotate(s, { about: [0, 0, 0], axis: 'x' }), /rotate `degrees`/],
    [() => rotate(s, { axis: 'x', degrees: 1 }), /rotate `about`/],
    [() => new Grid(1, 1, 1).fill(null, 'A'), /fill `shape`/],
    [() => new Grid(1, 1, 1).fill(s, 'AB'), /fill `glyph` .*one character/],
    [() => new Grid(1, 1, 1).fill(() => 0, () => undefined), /fill `glyph`/],
    [() => new Grid(1, 1, 1).fill(s, 'A', { mode: 'over' }), /fill `mode`/],
    [() => new Grid(1, 1, 1).fill(s, 'A', { on: 5 }), /fill `on`/],
  ];
  for (const [body, message] of cases) assert.throws(body, message);
});
