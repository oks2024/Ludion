// A dwarf blacksmith at his anvil: the worked example of a detailed generated voxel model.
//
//   node examples/voxel-gen/smith.voxel.gen.mjs examples/voxel-gen/smith.voxel.json
//   ludion voxel from-json --in examples/voxel-gen/smith.voxel.json \
//     --out examples/voxel-gen/smith.voxel.yaml
//
// How it is built, and the order to read it in:
//   1. Materials first: one ramp per substance. Shapes are written in the middle step; `shade`
//      picks edge and crease steps at the end. A cell given any other step keeps its colour.
//   2. Then one function per part, ground up, each later part overwriting what it covers.
//   3. Last: shade, firelight from the hot bar, cleanup, emit.
//
// Front = row z=0. Seen from the front, +x is on the viewer's LEFT. The hammer arm is at +x, the
// tongs and anvil at -x.

import { Grid, assertConnected, emit, mulberry32, profileAt, pruneStrays } from '../../scripts/voxel/grid.mjs';
import { capsule, rod, tube } from '../../scripts/voxel/shapes.mjs';
import { Materials, shade } from '../../scripts/voxel/shade.mjs';

const metal = { metallic: 0.6, roughness: 0.38 };
const matte = { roughness: 0.9 };
const cloth = { ...matte, preset: 'soft' };
const glow = (hex, emissive) => ({ hex, steps: 1, emissive, roughness: 0.6 });
const flat = (hex, extra = matte) => ({ hex, steps: 1, ...extra });

const m = new Materials({
  stone: { hex: ['#424244', '#555557', '#6a6968'], ...matte },
  sand: { hex: ['#494239', '#60574d', '#756b60'], ...matte },
  mortar: flat('#1f1e1d'),
  moss: { hex: ['#263a0e', '#3a5018', '#4a6224'], ...cloth },
  bark: { hex: ['#1f130a', '#372617', '#4d3723'], ...matte },
  heartwood: { hex: ['#5a4028', '#6f5132', '#876845'], ...matte },
  oak: { hex: ['#3f2512', '#5c3b21', '#755233'], ...matte },
  iron: { hex: ['#191b20', '#282b31', '#3a3d44', '#595d65', '#73767c'], ...metal },
  steel: { hex: ['#4b4e56', '#71757c', '#a2a6ac'], ...metal },
  gold: { hex: ['#734b16', '#b58027', '#e1ad4b'], ...metal },
  coal: { hex: ['#09090a', '#141417', '#26262b'], roughness: 0.4 },
  water: { hex: ['#173742', '#2a505a', '#3f666f'], roughness: 0.08 },
  skin: { hex: ['#77442e', '#9d6445', '#af7757'], ...cloth },
  flush: { hex: ['#77442e', '#9e4e34', '#b26248'], ...cloth },
  shirt: { hex: ['#0e282f', '#1a4048', '#2b575e'], ...cloth },
  trousers: { hex: ['#1d1c20', '#302e34', '#454249'], ...cloth },
  linen: { hex: ['#6f614e', '#87806d', '#a09880'], ...cloth },
  leather: { hex: ['#150e0a', '#2e1a0d', '#482c19', '#5d3d25', '#6d4b30'], ...cloth },
  hide: { hex: ['#0a0807', '#1f110a', '#341f14'], ...cloth },
  // The five beard tones are spaced by hand: groove, shadow, body, crest, moustache light.
  hair: { hex: ['#3b0f03', '#632506', '#8b3d0b', '#a35413', '#bf7122'], ...cloth },
  stitch: flat('#99825c'),
  white: flat('#c5c2b9'),
  pupil: flat('#070507'),
  iris: flat('#276a96'),
  ink: flat('#223f5c'),
  mouth: flat('#270707'),
  ruby: flat('#9e0b13', { roughness: 0.15 }),
  // The heat of the bar, hottest first. The cool end has a dark albedo, or daylight turns it pink.
  white_hot: glow('#ffe9a0', 1.6),
  yellow_hot: glow('#f09800', 0.7),
  orange_hot: glow('#b05000', 0.3),
  red_hot: glow('#701800', 0.2),
  dull_red: glow('#260502', 0.15),
  spark: glow('#f37c19', 0.7),
  ember: glow('#95451d', 0.35),
});
const g = m.glyph;
const s = (name, i) => m.step(name, i);
// Hair steps by name, as the beard code reads better with them.
const [hGroove, hShadow, hBody, hCrest, hLight] = [0, 1, 2, 3, 4].map((i) => s('hair', i));

const grid = new Grid(80, 80, 60);
const { sin, cos, abs, floor, round, sqrt, ceil, max, PI } = Math;
const len = (...v) => sqrt(v.reduce((sum, a) => sum + a * a, 0)); // Math.hypot differs across machines
const frac = (v) => v - floor(v);
const noise = (a, b = 0, c = 0) => mulberry32((a * 73856093) ^ (b * 19349663) ^ (c * 83492791))();
/** Piecewise-linear lookup in [[key, value], ...], keys rising. */
const table = (rows, k) => {
  const i = rows.findIndex(([key]) => k <= key);
  if (i <= 0) return rows[i === 0 ? 0 : rows.length - 1][1];
  const [[k0, v0], [k1, v1]] = [rows[i - 1], rows[i]];
  return v0 + ((v1 - v0) * (k - k0)) / (k1 - k0);
};
/** A glyph pattern seen from the front, its centre at (x, y), painted on whatever is frontmost. */
const decal = (rows, x, y, key, depth = 0) => grid.stamp(rows, key, { at: [x, y, 0], depth });
const dot = (x, y, z, glyph) => grid.set(x, y, z, glyph);
// `grid.fill` takes any shape: negative inside. `where` makes one from a yes/no test, for forms
// that shapes.mjs has no name for; the fill's callback then only has to choose the glyph.
const where = (test) => (x, y, z) => (test(x, y, z) ? -1 : 1);
/** Distance and angle of (x, z) around a vertical axis through (cx, cz). */
const polar = (x, z, cx, cz) => [len(x - cx, z - cz), Math.atan2(z - cz, x - cx)];

// Flagstones from a jittered Voronoi pattern over a ring of kerb blocks: regular enough to read as
// laid stone, irregular enough not to read as a checkerboard.
function base() {
  const rng = mulberry32(0x5717);
  const seeds = [];
  for (let gz = -1; gz < 8; gz++) {
    for (let gx = -1; gx < 9; gx++) {
      seeds.push({ x: gx * 10 + 5 + (gz % 2) * 4 + (rng() - 0.5) * 5, z: gz * 8.4 + 4 + (rng() - 0.5) * 4.4, tone: rng() });
    }
  }
  const inside = (x, z, inset) => (abs(x - 40) / (38 - inset)) ** 3.4 + (abs(z - 29.5) / (28.2 - inset)) ** 3.4 <= 1;
  const slabs = [s('stone', 0), g.stone, g.sand, s('stone', 2)];
  // The kerb: two layers of blocks around the rim, each jutting out by its own amount.
  const kerb = (x, z) => {
    const turn = (polar(x, z * 1.35, 40, 29.5 * 1.35)[1] / (2 * PI) + 0.5) * 26;
    return { block: floor(turn), joint: frac(turn) < 0.13 };
  };
  grid.fill(where((x, y, z) => {
    const { block, joint } = kerb(x, z);
    return y <= 1 && inside(x, z, noise(block, 7) * 1.1 + (joint ? 1.1 : 0));
  }), (x, y, z) => {
    const { block, joint } = kerb(x, z);
    return joint ? g.mortar : slabs[floor(noise(block, 3) * 3)];
  });
  for (let z = 0; z < grid.d; z++) {
    for (let x = 0; x < grid.w; x++) {
      const near = seeds.map((q) => ({ d: len(x - q.x, (z - q.z) * 1.1), tone: q.tone })).sort((a, b) => a.d - b.d);
      const gap = near[1].d - near[0].d < 1.25;
      const mossy = sin(x * 0.21 + 1.3) + sin(z * 0.27 + x * 0.09) + noise(x, 5, z) * 0.7;
      const moss = s('moss', noise(x, 9, z) < 0.45 ? 2 : 1);
      const lip = 2.3 + near[0].tone * 1.5;
      if (inside(x, z, lip + (gap ? 1 : 0))) {
        const slab = slabs[floor(near[0].tone * 4)];
        dot(x, 2, z, gap ? g.mortar : slab);
        if (!gap) dot(x, 3, z, slab);
        else if (mossy > 1.35) dot(x, 3, z, moss);
      } else if (mossy > 1.55 && inside(x, z, 1.2) && grid.get(x, 1, z) !== '.') {
        dot(x, 2, z, moss);
      }
    }
  }
}

// A ridged bark cylinder with flaring roots; the ridges are angle-based so they run up the trunk.
function stump() {
  const [cx, cz] = [25, 15];
  const band = (y) => y === 11 || y === 12;
  const ridge = (a, y) => sin(13 * a + 0.5 * sin(y * 0.6));
  grid.fill(where((x, y, z) => {
    if (y < 4 || y > 15) return false;
    const [r, a] = polar(x, z, cx, cz);
    const root = 3.2 * Math.exp(-(y - 4) / 1.7) * max(0, cos(4 * a + PI));
    return r <= (band(y) ? 10.5 : 9.7 + root + (y < 7 ? 0.2 : 0.5) * ridge(a, y));
  }), (x, y, z) => {
    const [r, a] = polar(x, z, cx, cz);
    if (y === 15 && r < 8.7) return (r + 0.5 * sin(3 * a)) % 2.4 < 1.1 ? s('heartwood', 2) : g.heartwood; // growth rings
    if (band(y)) return g.iron;
    return ridge(a, y) < -0.5 ? s('bark', 0) : g.bark;
  });
  for (let i = 0; i < 12; i++) {
    const a = (i / 12) * 2 * PI + 0.2;
    dot(cx + 10.9 * cos(a), 12, cz + 10.9 * sin(a), s('steel', 2));
  }
  // A horseshoe nailed to the front.
  decal(['##...##', '#.....#', '#.....#', '##...##', '.##.##.', '..###..'], 25, 6.5, { '#': g.steel }, 1);
}

// Stacked blocks give the waisted silhouette; a tapered round horn and pale face finish it. Runes
// are raised-look brass inlay, in the light gold step so shading leaves them alone.
function anvil() {
  for (const [y0, y1, x0, x1, z0, z1] of [
    [16, 17, 16, 34, 9, 21], [18, 18, 17, 33, 10, 20], [19, 19, 19, 31, 11, 19],
    [20, 21, 20, 30, 12, 18], [22, 22, 18, 32, 11, 19], [23, 28, 16, 34, 10, 20],
    [27, 28, 35, 38, 10, 20], [26, 26, 35, 36, 11, 19], [24, 27, 13, 15, 11, 19],
  ]) grid.box([x0, y0, z0], [x1, y1, z1], g.iron);
  grid.box([22, 16, 9], [28, 16, 10], '.'); // arched foot
  grid.box([22, 16, 20], [28, 16, 21], '.');
  grid.box([16, 29, 10], [38, 29, 20], s('iron', 3)); // hardened face plate
  grid.box([36, 29, 14], [37, 29, 16], s('iron', 0)); // hardy hole
  dot(35, 29, 18, s('iron', 0)); // pritchel hole
  // The horn: a round taper along x, its axis dropping as it thickens so the top runs nearly level.
  const horn = (x) => {
    const t = (13 - x) / 10;
    const r = 4 * (1 - t) ** 0.85 + 0.7;
    return { r, yc: 27.6 - r + round(t * 1.4) };
  };
  grid.fill(where((x, y, z) => x >= 3 && x <= 13 && len(y - horn(x).yc, z - 15) <= horn(x).r),
    (x, y) => (y >= horn(x).yc + horn(x).r - 1 ? s('iron', 3) : g.iron));
  const runes = [['##.', '#.#', '##.', '#.#'], ['.#.', '###', '.#.', '.#.'], ['#.#', '.#.', '#.#', '.#.'], ['#.#', '###', '#.#', '#.#']];
  runes.forEach((rune, i) => decal(rune, 31 - i * 4, 25.5, { '#': s('gold', 2) }));
}

// Work in the fire: white-hot at the forging end, cooling through orange to dull red, and bare iron
// where the tongs hold it.
function bar() {
  const heat = [[29, g.white_hot], [25, g.yellow_hot], [21, g.orange_hot], [18, g.red_hot], [14, g.dull_red], [7, s('steel', 0)]];
  for (let x = 7; x <= 33; x++) {
    const glyph = heat.find(([from]) => x >= from)[1];
    const half = x === 33 ? 1 : x >= 26 ? 2 : 1; // the end being drawn out is flattened wider
    grid.box([x, 30, 15 - half], [x, 31, 15 + half], glyph);
  }
  for (const [x, z] of [[35, 13], [31, 19], [27, 11], [21, 18]]) dot(x, 30, z, g.spark);
}

// A staved bucket (grooves between staves, two iron hoops) with a sword cooling in it.
function quenchBucket() {
  const [cx, cz] = [65, 16];
  const hoop = (y) => y === 6 || y === 7 || y === 12 || y === 13;
  const radius = (y) => 6.1 + (y - 4) * 0.1;
  const stave = (a) => (a / (2 * PI) + 0.5) * 14;
  grid.fill(where((x, y, z) => {
    if (y < 4 || y > 16) return false;
    const [r, a] = polar(x, z, cx, cz);
    if (y > 14 && r < radius(y) - 1.5) return false; // open above the water
    return r <= radius(y) + (hoop(y) ? 0.55 : frac(stave(a)) < 0.17 ? -0.35 : 0);
  }), (x, y, z) => {
    const [r, a] = polar(x, z, cx, cz);
    if (y === 14 && r < radius(y) - 1.5) return s('water', noise(x, 1, z) < 0.16 ? 2 : 0);
    if (hoop(y)) return g.iron;
    if (frac(stave(a)) < 0.17) return s('oak', 0);
    return s('oak', floor(noise(floor(stave(a)), 2) * 3));
  });
  const lean = (y) => cx + round((y - 14) / 4);
  for (let y = 12; y <= 19; y++) {
    grid.box([lean(y) - 1, y, cz], [lean(y) + 1, y, cz], g.steel);
    dot(lean(y), y, cz - 1, s('steel', 2));
  }
  for (let i = -4; i <= 4; i++) grid.box([lean(20) + i, 20 - round(i / 4), cz - 1], [lean(20) + i, 21 - round(i / 4), cz + 1], g.gold);
  for (let y = 21; y <= 27; y++) grid.box([lean(y) - 1, y, cz - 1], [lean(y) + 1, y, cz + 1], y % 2 ? g.hide : s('hide', 2));
  grid.ellipsoid([lean(29), 29, cz], [2.3, 2.1, 2.3], g.gold);
  dot(lean(29), 29, cz - 2, g.ruby);
}

// Small props fill the empty floor and give scale: a tankard, ingots, a coal heap.
function props() {
  const [mx, mz] = [47, 10];
  const band = (y) => y === 5 || y === 9;
  grid.fill(where((x, y, z) => {
    if (y < 4 || y > 11) return false;
    const r = len(x - mx, z - mz);
    return r <= (band(y) ? 3.7 : 3.3) && (y < 11 || r < 2.9);
  }), (x, y, z) => {
    if (y === 11) return g.white;
    if (band(y)) return g.gold;
    return frac((polar(x, z, mx, mz)[1] / (2 * PI) + 0.5) * 8) < 0.2 ? s('oak', 0) : g.oak;
  });
  grid.box([mx + 1, 11, mz - 4], [mx + 2, 11, mz - 2], g.white); // foam running over
  grid.box([mx + 1, 9, mz - 4], [mx + 1, 10, mz - 4], g.white);
  for (const [from, to] of [[[mx - 6, 5, mz], [mx - 4, 5, mz]], [[mx - 6, 9, mz], [mx - 4, 9, mz]], [[mx - 6, 5, mz], [mx - 6, 9, mz]]]) {
    grid.box(from, to, g.gold); // handle
  }
  for (const [x, y, z, glyph] of [[8, 4, 36, g.steel], [9, 4, 43, g.steel], [9, 7, 39, g.gold]]) {
    grid.box([x, y, z], [x + 11, y + 1, z + 5], glyph);
    grid.box([x + 1, y + 2, z + 1], [x + 10, y + 2, z + 4], glyph);
  }
  const rng = mulberry32(0xc0a1);
  grid.ellipsoid([66, 4, 46], [6.6, 5, 5.2], g.coal);
  for (let i = 0; i < 46; i++) {
    const a = rng() * 2 * PI;
    const q = sqrt(rng()) * 7.2;
    const size = 1.3 + rng() * 1.3;
    const lump = rng() < 0.3 ? s('coal', 2) : g.coal;
    grid.ellipsoid([66 + q * cos(a), 4 + (1 - q / 8) * 6 * rng() + 0.6, 46 + q * 0.8 * sin(a)], [size, size * 0.85, size], lump);
  }
}

// Boots turned outward toward the toe: a steel cap, two buckled straps and a ragged fur cuff.
function boot(cx, toe, heel, out) {
  const mid = (toe + heel) / 2;
  const half = (heel - toe) / 2;
  // One squarish outline per layer, [half width, how much shorter at the toe]; it rounds off upward.
  const outline = { 4: [5.6, -0.4], 5: [5.2, 0], 6: [5.2, 0], 7: [5, 0.6], 8: [4.7, 2], 9: [4.5, 4], 10: [4.4, 6] };
  grid.fill(where((x, y, z) => {
    if (!outline[y]) return false;
    const [width, cut] = outline[y];
    const c = cx + (out * (mid - z)) / 7;
    return (abs(x - c) / width) ** 2.7 + (abs(z - mid - cut / 2) / (half - cut / 2)) ** 2.7 <= 1;
  }), (x, y, z) => (y === 4 || z === toe + 5 ? s('hide', 0) : z < toe + 5 ? g.steel : g.hide));
  const ankle = heel - 5;
  grid.lathe([{ y: 9, cx, cz: ankle, rx: 4.8, rz: 5 }, { y: 15, cx, cz: ankle, rx: 5.2, rz: 5.2 }], g.hide);
  for (const y of [9, 12]) {
    grid.ellipse({ y, cx, cz: ankle, rx: 5.5, rz: 5.7 }, s('hide', 2));
    grid.box([cx + out * 4.2 - 1, y, ankle - 5], [cx + out * 4.2 + 1, y, ankle - 4], g.gold);
  }
  const tuft = (x, z) => noise(floor((polar(x, z, cx, ankle)[1] + PI) * 5), cx);
  grid.fill(where((x, y, z) => y >= (tuft(x, z) < 0.45 ? 13 : 14) && y <= 17 && len(x - cx, z - ankle) <= (y === 17 ? 5.6 : 6.4)),
    (x, y, z) => (tuft(x, z) < 0.4 ? s('linen', 0) : g.linen));
}

// The torso is one lathe, so the apron, belt and straps can ask it where the surface is.
const BODY = [
  [17, 38, 8.5, 7], [22, 38, 13.2, 10.4], [28, 37.5, 14.6, 12], [36, 37, 14.6, 11.6],
  [43, 36.5, 14.4, 10.2], [47, 36.5, 12, 8.6], [50, 36, 7.5, 7],
].map(([y, cz, rx, rz]) => ({ y, cx: 46, cz, rx, rz }));

/** z of the torso's front (-1) or back (+1) surface at `dx` from its centre line. */
const torsoZ = (dx, y, side) => {
  const { cz, rx, rz } = profileAt(BODY, y);
  return round(cz + side * rz * sqrt(max(0, 1 - (dx / rx) ** 2)));
};

function legsAndTorso() {
  grid.fill(capsule([40, 23, 37], [38, 17, 35.5], 6.4, 5.2), g.trousers);
  grid.fill(capsule([52, 23, 38], [55, 17, 39], 6.4, 5.2), g.trousers);
  grid.lathe(BODY, g.shirt);
  grid.lathe([BODY[0], BODY[1]], g.trousers);
  // Folds gathering into the belt: `tone` only, so the shape stays one material.
  grid.fill((x, y) => (y >= 26 && y <= 41 ? -1 : 1), g.shirt, {
    on: g.shirt,
    tone: (x, y, z) => {
      const a = Math.atan2(z - 37, x - 46);
      const fold = sin(a * 11 + sin(y * 0.28) * 1.4);
      if (y >= 27 + 13 * noise(floor((a + PI) * 1.75), 4)) return 0;
      return fold > 0.72 ? -1 : fold > 0.3 && fold < 0.5 ? 1 : 0;
    },
  });
  grid.ellipsoid([59, 45.5, 36.8], [6.4, 6.4, 6.4], g.shirt); // shoulders
  grid.ellipsoid([33, 43.8, 36.4], [6.2, 6.2, 6.4], g.shirt);
}

// A leather apron in three parts: a bib one cell proud of the chest, crossed straps, and a skirt
// that hangs in folds with a scorched, uneven hem.
function apron() {
  for (let y = 26; y <= 47; y++) {
    const half = round(table([[26, 13], [32, 12.4], [40, 9.5], [47, 8.5]], y));
    for (let dx = -half; dx <= half; dx++) {
      const z = torsoZ(dx, y, -1);
      const edge = abs(dx) >= half;
      dot(46 + dx, y, z - 1, edge ? s('leather', 4) : abs(dx) === half - 2 && y % 3 ? g.stitch : g.leather);
      if (edge) dot(46 + dx, y, z, s('leather', 4));
    }
  }
  for (const side of [-1, 1]) {
    for (let z = 26; z <= 43; z++) { // over the shoulder: lie on the highest filled cell
      for (let k = 0; k < 3; k++) {
        const x = 46 + side * (7 + k);
        let y = 53;
        while (y > 44 && grid.get(x, y, z) === '.') y--;
        if (y > 44) {
          dot(x, y + 1, z, k === 1 ? g.leather : s('leather', 4));
          dot(x, y, z, g.leather);
        }
      }
    }
    for (let y = 25; y <= 47; y++) { // crossing on the back
      const c = round(side * (-9 + (17 * (y - 25)) / 22));
      for (let k = -1; k <= 1; k++) dot(46 + c + k, y, torsoZ(c + k, y, 1) + 1, k === 0 ? g.leather : s('leather', 4));
    }
  }
  const skirtZ = (dx, y) => {
    const front = 37.6 - 12.8 * max(0, 1 - (abs(dx) / 15.6) ** 2.5) ** 0.4;
    const drop = (22 - y) / 12;
    return round(front - 0.8 * drop + 0.95 * drop * sin(dx * 0.95 + 0.6) - 1.8 * drop * Math.exp(-(((dx + 7.5) / 4) ** 2)));
  };
  for (let y = 10; y <= 23; y++) {
    const half = round(table([[10, 13.4], [23, 12.4]], y));
    for (let dx = -half; dx <= half; dx++) {
      const hem = 10 + (noise(dx, 77) < 0.3 ? 1 : 0) + ({ 4: 2, 5: 3, 6: 1 }[dx] ?? 0);
      if (y < hem) continue;
      const z = skirtZ(dx, y);
      let glyph = g.leather;
      if (abs(dx) === half || y === hem) glyph = s('leather', 4);
      if ((abs(dx) === half - 2 && y % 3) || (y === 12 && abs(dx) < half - 2 && dx % 3)) glyph = g.stitch;
      if ((dx >= 3 && dx <= 7 && y <= hem + 1) || (dx === 0 && y === 15) || (dx === -4 && y === 18)) glyph = s('leather', 0); // burns
      dot(46 + dx, y, z, glyph);
      for (let b = 1; b <= (y >= 20 ? 8 : 1); b++) grid.set(46 + dx, y, z + b, s('leather', 1), { mode: grid.get(46 + dx, y, z + b) === '.' ? 'place' : 'paint' });
    }
  }
  const z = skirtZ(9, 15) - 1; // tool pocket
  for (let dx = 7; dx <= 12; dx++) {
    for (let y = 13; y <= 18; y++) {
      grid.box([46 + dx, y, z], [46 + dx, y, z + 3], y === 18 ? s('leather', 4) : dx === 7 || dx === 12 || y === 13 ? s('leather', 1) : g.leather);
    }
  }
  grid.box([54, 18, z + 1], [55, 20, z + 2], g.steel); // chisel
  grid.box([54, 21, z], [55, 23, z + 1], g.oak);
  grid.box([57, 18, z + 1], [57, 22, z + 2], s('steel', 2)); // rule
}

// Belt, a big buckle with its own emblem, the hip gear, and the apron's bow at the back.
function beltAndGear() {
  for (let y = 22; y <= 25; y++) {
    const ring = { y, cx: 46, cz: 37.2, rx: 14.4 + (y - 22) * 0.27, rz: 13 + (y - 22) * 0.2 };
    grid.ellipse(ring, y === 22 || y === 25 ? s('hide', 2) : g.hide);
    if (y !== 23) continue;
    for (let i = 0; i < 22; i++) {
      const a = ((i + 0.5) / 22) * 2 * PI;
      dot(46 + ring.rx * cos(a), 23, ring.cz + ring.rz * sin(a), s('gold', 2));
    }
  }
  grid.box([40, 20, 22], [52, 27, 24], g.gold);
  for (const [x, y] of [[40, 20], [52, 20], [40, 27], [52, 27]]) grid.box([x, y, 22], [x, y, 24], '.');
  grid.box([42, 21, 22], [50, 26, 22], s('gold', 0));
  decal(['..#...#..', '.###.###.', '#..###..#', '#..###..#', '.###.###.', '..#...#..'], 46, 23.5, { '#': s('gold', 2) });
  grid.box([45, 23, 21], [47, 24, 21], g.ruby);

  grid.box([60, 16, 34], [64, 23, 41], g.hide); // pouch
  grid.box([60, 21, 33], [65, 24, 42], s('hide', 2));
  grid.box([65, 19, 37], [65, 20, 38], g.gold);
  grid.box([28, 12, 35], [29, 25, 36], g.oak); // spare hand hammer in its loop
  grid.box([27, 25, 32], [30, 28, 40], g.steel);
  grid.box([27, 25, 34], [30, 28, 34], s('steel', 0));
  grid.box([27, 25, 37], [30, 28, 37], s('steel', 0));
  grid.box([27, 21, 34], [31, 22, 37], g.hide);

  for (const side of [-1, 1]) {
    grid.ellipsoid([46 + side * 4, 25.5, 51.5], [3.6, 1.9, 1.4], g.leather);
    grid.fill(capsule([46 + side, 24, 51], [46 + side * 4, 16, 51], 1.1, 1.3), g.leather);
  }
  grid.box([45, 24, 50], [47, 26, 53], s('leather', 4));
}

// Upper arm, elbow, forearm, rolled sleeve and wrist wrap, then the fist closed round the haft.
// The hammer leans one cell out for every three up.
function hammerArm() {
  grid.fill(rod([59, 45.9, 36.8], [66, 46.9, 36.1], 5.9, 5.4), g.shirt);
  grid.ellipsoid([69, 47.6, 35.8], [4.9, 4.9, 4.9], g.skin);
  grid.fill(capsule([69.4, 48.5, 36], [68, 58, 35.2], 4.7, 3.3), g.skin);
  grid.ellipsoid([69.4, 51.3, 35.2], [4.3, 4.2, 4.3], g.skin);
  grid.cylinder([64, 46.8, 36.2], 'x', 6.1, 3, g.linen);
  grid.cylinder([63, 46.8, 36.2], 'x', 5.7, 1, s('shirt', 0));
  grid.fill(rod([68.6, 53.8, 35.5], [68.1, 57, 35.3], 4.2, 4.1), g.hide);
  grid.fill(rod([68.4, 54.8, 35.45], [68.3, 55.6, 35.4], 4.7), s('hide', 2));
  // A zigzag tattoo, on the outermost skin only so it wraps the arm.
  grid.fill((x, y) => (y >= 50 && y <= 52 && x >= 60 ? -1 : 1), g.ink, { on: g.skin, mode: 'paint' });
  for (let x = 60; x < 78; x++) {
    for (let z = 26; z < 44; z++) {
      const phase = (x + z) & 3;
      const line = 50 + (phase < 2 ? phase : 4 - phase);
      const rim = [[1, 0], [-1, 0], [0, 1], [0, -1]].some(([i, k]) => grid.get(x + i, line, z + k) === '.');
      for (let y = 50; y <= 52; y++) if (grid.get(x, y, z) === g.ink && !(y === line && rim)) dot(x, y, z, g.skin);
    }
  }
  const haft = (y) => 67 + round((y - 61) / 3);
  // The haft: a square with its corners cut, fatter at the two gold ferrules.
  const ferrule = (y) => y <= 55 || y === 66;
  grid.fill(where((x, y, z) => {
    if (y < 54 || y > 77) return false;
    const [dx, dz] = [abs(x - haft(y)), abs(z - 32)];
    return dx <= 2 && dz <= 2 && dx + dz <= (ferrule(y) ? 3 : 2);
  }), (x, y, z) => {
    if (ferrule(y) || y === 67) return g.gold;
    if (y === 65) return g.hide;
    return noise(x - haft(y), y >> 2, z - 32) < 0.3 ? s('oak', 0) : g.oak;
  });
  // Four fingers: a box round the haft with its edges rounded off and a dark line between fingers.
  grid.fill(where((x, y, z) => {
    if (y < 57 || y > 64) return false;
    const dx = x - haft(y);
    const inset = y === 57 || y === 64 ? 1 : 0;
    const edge = dx === -3 || dx === 4;
    return dx >= -3 && dx <= 4 && z >= 28 + inset && z <= 35 - inset && !(edge && (z <= 28 + inset || z >= 35 - inset));
  }), (x, y, z) => (y % 2 && x - haft(y) < 3 && z === 28 ? s('skin', 0) : g.skin));
  grid.fill(capsule([70.4, 61.6, 29.4], [66.4, 63, 27.9], 1.5, 1.2), g.skin); // thumb
  // The head: a bevelled square section along x, banded in steel and gold, tipped to follow the haft.
  const local = (x, y, z) => [x - 71, y - 72 + round((x - 71) / 3), z - 32];
  grid.fill(where((x, y, z) => {
    const [u, v, w] = local(x, y, z);
    const h = abs(u) >= 4 && abs(u) < 6 ? 3 : 4;
    return abs(u) <= 7 && abs(v) <= h && abs(w) <= h && !(abs(v) === h && abs(w) === h);
  }), (x, y, z) => {
    const [u, v, w] = local(x, y, z);
    if (abs(u) === 3) return g.gold;
    if (abs(u) === 7 && max(abs(v), abs(w)) >= 3) return s('steel', 2);
    return abs(u) >= 4 && abs(u) < 6 ? s('steel', 0) : g.steel;
  });
  const sigil = ['.#.', '###', '#.#', '###', '.#.'];
  decal(sigil, 71, 72, { '#': s('gold', 2) });
  grid.stamp(sigil, { '#': s('gold', 2) }, { side: 'back', at: [71, 72, 0] });
  grid.box([70, 76, 31], [72, 77, 33], g.oak);
  for (const x of [66, 70]) dot(x, 55, 31, s('gold', 2));
}

// The tongs are read by their outline, so they are thin and near-black against the pale anvil: two
// jaws clamping the bar's end from above and below, crossing at a brass-riveted pivot, and two reins
// that stay apart all the way back through the fist. The jaws sit over the horn, past the anvil
// face, which leaves daylight under the lower one.
function tongs() {
  const dark = s('iron', 1);
  grid.box([10, 32, 13], [11, 32, 17], dark);
  grid.box([10, 29, 13], [11, 29, 17], dark);
  grid.line([10, 32, 17], [10, 30, 21], dark); // the jaws cross at the pivot
  grid.line([11, 29, 17], [11, 32, 21], dark);
  grid.box([9, 30, 19], [12, 31, 20], g.iron);
  grid.box([8, 30, 19], [8, 31, 20], s('gold', 2));
  grid.fill(tube([[10.5, 32, 20, 0.9], [11, 37, 26, 0.9], [11, 41, 37, 0.9]]), dark);
  grid.fill(tube([[10.5, 30, 20, 0.9], [11, 31, 27, 0.9], [11, 33, 37, 0.9]]), dark);
}

function tongsArm() {
  grid.fill(rod([33, 44.3, 36.5], [24.5, 38.3, 37.5], 5.8, 5.2), g.shirt);
  grid.ellipsoid([22, 36.4, 37.8], [4.8, 4.8, 4.8], g.skin);
  grid.fill(capsule([22, 36.4, 37.8], [14, 35.8, 30], 4.6, 3.4), g.skin);
  grid.ellipsoid([19.4, 36.6, 34.8], [3.9, 4.4, 4.1], g.skin);
  grid.fill(rod([26.2, 39.6, 37.3], [23.9, 37.9, 37.6], 6.1), g.linen);
  grid.fill(rod([27.2, 40.3, 37.2], [26.3, 39.6, 37.3], 5.7), s('shirt', 0));
  grid.fill(rod([17.4, 36, 33.4], [14.9, 35.9, 30.9], 4.2, 4.1), g.hide);
  grid.fill(rod([16.6, 36, 32.6], [15.9, 36, 31.9], 4.7), s('hide', 2));
  // Fingers stacked along the reins; every other one stops short of the outer side, so they show.
  const palm = (z) => 35 + round((z - 26) / 4);
  grid.fill(where((x, y, z) => {
    if (z < 24 || z > 30 || x < 9 || x > 15 || abs(y - palm(z)) > 3) return false;
    const side = x === 9 || x === 15;
    const cap = abs(y - palm(z)) === 3;
    const tip = z === 24 || z === 30;
    return !(side && cap) && !(tip && (side || cap)) && !(z % 2 === 0 && x === 9);
  }), (x, y, z) => (z % 2 === 0 && x === 10 ? s('skin', 0) : g.skin));
  grid.fill(capsule([12.6, 38.4, 29], [12.2, 38, 24], 1.5, 1.2), g.skin); // thumb
}

// The head is a squarish superellipsoid with hair wrapped round the back in grooved strands, then
// the face built out from it: nose, cheeks, deep-set eyes, heavy brows.
function head() {
  const inHead = (x, y, z, grow = 0) => {
    const e = y > 61 ? 2.15 : 2.5;
    return (abs(x - 46) / (9 + grow)) ** e + (abs(y - 56) / ((y > 61 ? 12.6 : 10.7) + grow)) ** e + (abs(z - 34) / (9 + grow)) ** e <= 1;
  };
  grid.fill(where(inHead), g.skin);
  const strand = (x, y, z) => frac(Math.atan2(z - 34, x - 46) * 4.6 + 0.3 * sin(y * 0.4) + 0.2);
  grid.fill(where((x, y, z) => {
    if (y < 46 || y > 61 || z < (y > 53 ? 31 : 33) || inHead(x, y, z)) return false;
    return inHead(x, y, z, strand(x, y, z) < 0.25 ? 0.9 : 1.6 + (y < 51 ? 0.8 : 0));
  }), (x, y, z) => (strand(x, y, z) < 0.25 ? hGroove : strand(x, y, z) < 0.62 ? hShadow : hBody));
  grid.fill(where((x, y, z) => (y === 62 || y === 63) && !inHead(x, y, z) && inHead(x, y, z, 1.1)), g.hide); // headband
  for (let i = 0; i < 16; i++) {
    const a = (i / 16) * 2 * PI + 0.2;
    const [x, z] = [46 + 9.1 * cos(a), 34 + 9.1 * sin(a)];
    if (z > 27 && grid.get(round(x), 62, round(z)) === g.hide) dot(x, 62, z, s('gold', 2));
  }
  grid.box([44, 62, 24], [48, 63, 24], g.gold); // brow plate and its ruby
  grid.box([45, 61, 24], [47, 64, 24], g.gold);
  grid.box([45, 62, 23], [47, 63, 23], s('gold', 2));
  grid.box([46, 62, 23], [46, 63, 23], g.ruby);

  grid.ellipsoid([46, 56.6, 25.2], [1.7, 3.2, 2], g.skin);
  grid.ellipsoid([46, 53.9, 23], [2.7, 2.3, 3.2], g.flush);
  for (const side of [-1, 1]) {
    grid.ellipsoid([46 + side * 2.4, 53.3, 24.6], [1.5, 1.5, 1.6], g.flush);
    grid.ellipsoid([46 + side * 5.4, 54.2, 27], [3, 2.1, 2.5], g.skin);
    grid.ellipsoid([46 + side * 5.6, 54.4, 25.9], [1.7, 1.2, 1.7], g.flush);
    grid.ellipsoid([46 + side * 10.4, 55.6, 33.6], [2, 3.4, 2.6], g.skin); // ears
    grid.box([46 + side * 12, 55, 33], [46 + side * 12, 56, 34], s('skin', 0));
    grid.box([46 + side * 11, 51, 33], [46 + side * 11, 52, 34], g.gold);
  }
  for (const x0 of [49, 41]) { // eyes: both pupils pushed to low x, watching the bar
    for (let x = x0; x <= x0 + 2; x++) {
      for (let y = 56; y <= 58; y++) {
        grid.box([x, y, 20], [x, y, 25], '.');
        dot(x, y, 26, y === 58 ? s('skin', 0) : x === x0 + 2 ? g.white : y === 56 && x === x0 + 1 ? g.iris : g.pupil);
      }
    }
  }
  for (const side of [-1, 1]) { // brows, inner end low
    for (let k = 2; k <= 8; k++) {
      const y = 59 + floor((k - 2) / 3);
      const z = k < 6 ? 24 : k < 8 ? 25 : 26;
      grid.box([46 + side * k, y, z], [46 + side * k, y + 1, 28], hShadow);
      if (k > 2 && k < 8) dot(46 + side * k, y + 1, z, hBody);
    }
  }
}

/** A plait hanging in y: V-shaped lobes on an exact 45-degree rhythm, the two halves half a period
 *  apart, grooves cut one cell deep; then a ring and a pointed tuft. Integer arithmetic keeps each
 *  lobe identical, which is what makes it read as braided rather than as noise. */
function plait(cx, zAt, yTop, yBot, radius, period) {
  const tuftTop = yBot + round(radius);
  const ringTop = tuftTop + 2;
  for (let y = yTop; y >= yBot; y--) {
    const zc = zAt(y);
    for (let dx = -ceil(radius); dx <= radius; dx++) {
      for (let z = floor(zc - radius - 1); z <= zc + radius + 1; z++) {
        const phase = (y - abs(dx) + (dx > 0 ? period / 2 : 0) + 60) % period;
        let r = radius * 0.98;
        let glyph = hBody;
        if (y > ringTop) {
          if (phase === 0) [r, glyph] = [radius - 1, hGroove];
          else if (phase === period - 1) glyph = hCrest;
        } else if (y > tuftTop) {
          [r, glyph] = [radius + 0.2, g.gold];
        } else {
          [r, glyph] = [radius * (0.3 + (0.62 * (y - yBot)) / radius), (dx + 42) % 3 === 0 ? hBody : hShadow];
        }
        if (len(dx, (z - zc) * 1.12) <= r) dot(cx + dx, y, z, glyph);
      }
    }
  }
}

// A backing mass of strands, three plaits over it, then a moustache sweeping across the top.
function beard() {
  const top = [[0, 47], [3, 47.5], [4, 49.5], [5, 51], [6, 52], [7, 53.5], [8, 56], [9, 58], [12, 58]];
  for (let y = 38; y <= 61; y++) {
    const half = table([[38, 6.2], [42, 8.4], [46, 10.2], [53, 10.2], [56, 10], [61, 9.4]], y);
    for (let dx = -11; dx <= 11; dx++) {
      if (abs(dx) > half || y > table(top, abs(dx))) continue;
      const u = dx / half;
      const strand = u * 3.6 + 0.3 * sin(y * 0.33 + 2.5 * u) + 40.5;
      if (y < 38 + 4.5 * noise(floor(strand), 12) + abs(dx) * 0.25) continue;
      const groove = frac(strand) < 0.27;
      const front = round(29.4 - 7.4 * sqrt(max(0, 1 - (dx / (half + 0.6)) ** 2)) + (groove ? 1 : 0));
      for (let z = front; z <= 33; z++) {
        if (z >= front + 2 && abs(dx) < 9 && grid.get(46 + dx, y, z) !== '.') continue;
        const sweep = frac((z + y * 0.3) / 3.3); // cheek strands sweep down and forward
        const side = abs(dx) >= 8 && z > front;
        const glyph = side ? (sweep < 0.3 ? hGroove : sweep < 0.75 ? hShadow : hBody) : groove ? hGroove : hShadow;
        dot(46 + dx, y, z, glyph);
      }
    }
  }
  plait(38, () => 24, 45, 29, 2.9, 4);
  plait(54, () => 24, 45, 29, 2.9, 4);
  plait(46, () => 22.5, 46, 26, 4.5, 6);
  plait(46, (y) => round(table([[36, 50], [46, 49], [52, 47], [59, 45]], y)), 59, 35, 3.3, 4); // at the back
  for (const side of [-1, 1]) {
    const lobe = [[1.4, 51, 22.4, 1.7], [4.4, 50.2, 21.2, 2.2], [7.6, 47.4, 21.4, 1.9], [10.2, 45, 22.6, 1.4], [12.4, 45.2, 23.6, 1.1], [13.2, 47.2, 24.2, 0.8]];
    grid.fill(tube(lobe.map(([x, y, z, r]) => [46 + side * x, y, z, r]), { samples: 4 }),
      (x, y) => (frac((y * 1.3 + abs(x - 46) * 0.95) / 4.4) < 0.24 ? hCrest : hLight));
  }
  grid.box([45, 47, 24], [47, 48, 27], g.mouth);
  grid.box([45, 46, 23], [47, 46, 24], g.flush);
}

base();
stump();
anvil();
bar();
quenchBucket();
props();
boot(38, 26, 40, -1);
boot(55, 30, 44, 1);
legsAndTorso();
apron();
beltAndGear();
hammerArm();
tongs();
tongsArm();
head();
beard();

shade(grid, m);

// Firelight: what faces the bar climbs one ramp step, so the glow needs no extra colours; iron
// right under it takes an emissive ember.
const up = new Map([...m].flatMap(({ glyphs }) => glyphs.slice(1).map((next, i) => [glyphs[i], next])));
const irons = new Set(Array.from({ length: 5 }, (_, i) => s('iron', i)));
for (let y = 22; y <= 42; y++) {
  for (let z = 9; z <= 30; z++) {
    for (let x = 8; x <= 48; x++) {
      const here = grid.get(x, y, z);
      const reach = len(max(0, 20 - x, x - 33), y - 31, z - 16);
      const lit = up.get(here);
      if (irons.has(here)) {
        if (y <= 29 && len(max(0, 22 - x, x - 33), (y - 30) * 0.9, max(0, abs(z - 15) - 2)) < 2) dot(x, y, z, g.ember);
      } else if (lit && reach <= 9.5 + 1.5 * noise(x, y, z) && [[0, 0, -1], [-1, 0, 0], [0, -1, 0]].some(([i, j, k]) => grid.get(x + i, y + j, z + k) === '.')) {
        dot(x, y, z, lit);
      }
    }
  }
}

pruneStrays(grid, { max: 1 });
assertConnected(grid);

emit({
  grid,
  name: 'smith',
  scale: 0.03125,
  generatedFrom: 'smith.voxel.gen.mjs',
  // A hero prop with a full scene around it: 80x80x60 is deliberate, far over the per-model budget.
  budgetExempt: true,
  palette: m.palette,
  ramps: m.ramps,
  out: process.argv[2],
  header: [
    'Dwarf blacksmith at the anvil: hammer cocked in the right hand (+x), tongs and hot bar in the left.',
    'Front = row z=0. Asymmetric on purpose: stump + anvil at low x, quench bucket at high x.',
    'Budget-exempt: a hero prop with its own set, 80x80x60 on purpose.',
  ],
  layerComments: {
    0: 'y0 stone base', 4: 'y4 boot soles, stump roots, bucket foot', 16: 'y16 anvil foot', 22: 'y22 belt',
    29: 'y29 anvil face', 30: 'y30 the hot bar', 42: 'y42 beard gathers into the plaits', 56: 'y56 eyes',
    62: 'y62 headband', 68: 'y68 hammer head',
  },
});
