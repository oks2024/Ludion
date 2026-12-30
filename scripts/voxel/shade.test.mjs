// Tests for scripts/voxel/shade.mjs and the `tone` layer of `Grid` — `node --test scripts/voxel/*.test.mjs`.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { Grid } from './grid.mjs';
import { slab, sphere } from './shapes.mjs';
import { Materials, ramp, shade } from './shade.mjs';

const SATURATED = ['#d35400', '#ff0000', '#00ff00', '#0000ff', '#ffff00', '#00ffff', '#ff00ff', '#8c3b32', '#1f6f50'];

/** A hex in OKLab, restated here so the test does not trust the code under test. */
function oklab(hex) {
  const [r, g, b] = [1, 3, 5].map((i) => {
    const v = parseInt(hex.slice(i, i + 2), 16) / 255;
    return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
  });
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  return [
    0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
    1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
    0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
  ];
}

const hue = ([, a, b]) => (Math.atan2(b, a) * 180) / Math.PI;

const grey = (extra = {}) => new Materials({ a: { hex: '#808080', ...extra } });

/** Every filled cell, as `[x, y, z, glyph]`. */
function cells(grid) {
  const found = [];
  for (let y = 0; y < grid.h; y++) {
    for (let z = 0; z < grid.d; z++) {
      for (let x = 0; x < grid.w; x++) if (grid.get(x, y, z) !== '.') found.push([x, y, z, grid.get(x, y, z)]);
    }
  }
  return found;
}

test('the middle step is the input and the steps rise in lightness', () => {
  for (const hex of SATURATED) {
    for (const steps of [3, 5, 7]) {
      const out = ramp(hex, { steps });
      assert.equal(out.length, steps);
      assert.equal(out[(steps - 1) / 2], hex);
      for (let i = 1; i < steps; i++) {
        assert.ok(oklab(out[i])[0] > oklab(out[i - 1])[0], `${hex} ${steps}: step ${i} is not lighter (${out})`);
      }
    }
  }
  assert.equal(ramp('#D35400')[1], '#d35400');
});

test('a step outside sRGB keeps its hue instead of clipping a channel', () => {
  for (const hex of SATURATED) {
    const out = ramp(hex, { steps: 7, cool: 0, warm: 0 });
    for (const step of out) {
      const gap = Math.abs(((hue(oklab(step)) - hue(oklab(hex)) + 540) % 360) - 180);
      assert.ok(gap < 4, `${hex}: ${step} drifted ${gap.toFixed(1)} degrees`);
    }
  }
});

test('on a hard box the light cells are exactly its exposed edges and the faces are plain', () => {
  const m = grey();
  const grid = new Grid(20, 20, 20);
  grid.box([4, 6, 4], [13, 13, 13], m.glyph.a);
  const stats = shade(grid, m);
  for (const [x, y, z, g] of cells(grid)) {
    const extremes = [x === 4 || x === 13, y === 6 || y === 13, z === 4 || z === 13].filter(Boolean).length;
    assert.equal(g, m.step('a', extremes >= 2 ? 2 : 1), `cell ${x},${y},${z}`);
  }
  assert.deepEqual(stats, { a: [0, 320, 96] });
});

test('a soft sphere of radius 12 takes little light', () => {
  const m = grey({ preset: 'soft' });
  const grid = new Grid(27, 33, 27);
  grid.fill(sphere([13, 18, 13], 12), m.glyph.a);
  const [dark, mid, light] = shade(grid, m).a;
  assert.ok(light < 0.1 * (dark + mid + light), `${light} light of ${dark + mid + light}`);
});

test('an inner corner and the ground darken', () => {
  const m = grey();
  const grid = new Grid(20, 20, 20);
  grid.box([0, 0, 0], [19, 2, 19], m.glyph.a);
  grid.box([10, 3, 0], [19, 12, 19], m.glyph.a);
  shade(grid, m);
  assert.equal(grid.get(9, 2, 10), m.step('a', 0), 'the floor against the wall');
  assert.equal(grid.get(4, 2, 10), m.step('a', 1), 'the open floor');

  const post = new Grid(20, 20, 20);
  post.box([5, 0, 8], [14, 12, 11], m.glyph.a);
  shade(post, m);
  assert.equal(post.get(9, 0, 8), m.step('a', 0), 'a face where it meets the ground');
});

test('a step the author placed survives, and interior cells keep the middle', () => {
  const m = grey({ steps: 5 });
  const grid = new Grid(12, 12, 12);
  grid.box([2, 4, 2], [9, 9, 9], m.glyph.a);
  grid.set(2, 9, 2, m.step('a', 1));
  grid.set(5, 9, 5, m.step('a', 4));
  shade(grid, m);
  assert.equal(grid.get(2, 9, 2), m.step('a', 1));
  assert.equal(grid.get(5, 9, 5), m.step('a', 4));
  assert.equal(grid.get(5, 6, 5), m.glyph.a);
});

test('tone shifts the step, clamps to the ramp, and every write replaces it', () => {
  const m = grey({ steps: 5 });
  const grid = new Grid(12, 12, 12);
  grid.box([2, 4, 2], [9, 9, 9], m.glyph.a, { tone: (x) => (x === 4 ? -1 : 0) });
  grid.set(5, 9, 5, m.glyph.a, { tone: 9 });
  grid.set(6, 9, 5, m.glyph.a, { tone: -1 });
  grid.set(6, 9, 5, m.glyph.a);
  grid.fill(slab([7, 9, 5], [7, 9, 5]), m.glyph.a, { tone: 1 });
  shade(grid, m);
  assert.equal(grid.get(4, 9, 5), m.step('a', 1));
  assert.equal(grid.get(5, 9, 5), m.step('a', 4));
  assert.equal(grid.get(6, 9, 5), m.step('a', 2));
  assert.equal(grid.get(7, 9, 5), m.step('a', 3));
  assert.throws(() => grid.set(1, 1, 1, m.glyph.a, { tone: NaN }), /`tone` must be a finite number/);
});

test('every shape call stores tone', () => {
  const grid = new Grid(16, 16, 16);
  const tone = { tone: 2 };
  const at = (x, y, z) => grid.tone(x, y, z);
  grid.box([0, 0, 0], [0, 0, 0], 'A', tone);
  grid.ellipsoid([2, 0, 0], [0.5, 0.5, 0.5], 'A', tone);
  grid.cylinder([4, 0, 0], 'y', 0.5, 1, 'A', tone);
  grid.line([6, 0, 0], [6, 1, 0], 'A', tone);
  grid.ellipse({ y: 0, cx: 8, cz: 0, rx: 0.5, rz: 0.5 }, 'A', tone);
  grid.lathe([{ y: 0, cx: 10, cz: 0, rx: 0.5, rz: 0.5 }, { y: 1, cx: 10, cz: 0, rx: 0.5, rz: 0.5 }], 'A', tone);
  grid.wedge({ from: [12, 0, 0], to: [12, 0, 0] }, 'A', tone);
  for (const x of [0, 2, 4, 6, 8, 10, 12]) assert.equal(at(x, 0, 0), 2, `x = ${x}`);
});

test('mirrorX carries tone', () => {
  const grid = new Grid(8, 1, 1);
  grid.set(1, 0, 0, 'A', { tone: -2 });
  grid.set(6, 0, 0, 'A', { tone: 1 });
  grid.set(5, 0, 0, 'A', { tone: 1 });
  grid.mirrorX();
  assert.equal(grid.tone(6, 0, 0), -2);
  assert.equal(grid.tone(5, 0, 0), 0);
});

test('materials hand out glyphs, a palette and ramps', () => {
  const m = new Materials({
    skin: { hex: '#c98d6a', steps: 5, glyph: 'S', roughness: 0.8 },
    ember: { hex: '#ff8000', steps: 1, emissive: 3 },
    cloth: { hex: ['#101010', '#404040', '#909090'], preset: 'soft' },
  });
  assert.equal(m.glyph.skin, 'S');
  assert.equal(m.step('skin', 2), 'S');
  assert.equal(m.ramps.length, 2);
  assert.equal(m.ramps[0].length, 5);
  assert.equal(Object.keys(m.palette).length, 9);
  assert.deepEqual(m.palette.S, { color: '#c98d6a', roughness: 0.8 });
  assert.equal(m.palette[m.glyph.ember].emissive, 3);
  assert.equal(m.palette[m.step('cloth', 2)].color, '#909090');
});

test('bad materials say what to fix', () => {
  const full = Object.fromEntries(Array.from({ length: 31 }, (_, i) => [`m${i}`, { hex: '#808080' }]));
  assert.equal(Object.keys(new Materials(full).palette).length, 93);
  assert.throws(
    () => new Materials({ ...full, extra: { hex: '#808080', steps: 7 } }),
    /93 glyphs and these materials need 100 \(m0 3, .*extra 7\): lower `steps`/,
  );
  assert.throws(() => new Materials({ a: { hex: 'red' } }), /material `a` `hex` must be "#rrggbb"/);
  assert.throws(() => new Materials({ a: { hex: '#808080', steps: 4 } }), /1, 3, 5, or 7/);
  assert.throws(() => new Materials({ a: { hex: '#808080', rough: 1 } }), /unknown `rough`/);
  assert.throws(() => new Materials({ a: { hex: '#808080', glyph: 'A' }, b: { hex: '#808080', glyph: 'A' } }), /both fix glyph 'A'/);
  assert.throws(() => new Materials({ a: { hex: ['#808080', '#909090'] } }), /lists 2 hexes/);
});
