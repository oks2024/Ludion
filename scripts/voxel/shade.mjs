// Materials as ramps, and the pass that picks each surface cell's step from its surroundings: dark in
// creases, light on edges, plus whatever `tone` the shape calls stored.
//
// Generated models are byte-gated across machines: colours are quantised to hex here, at the source,
// and there is no randomness.

import { EMPTY } from './grid.mjs';

/** How many distinct glyphs a voxel palette holds: printable ASCII without the space and `.`. */
const GLYPH_LIMIT = 93;

/** The order glyphs are handed out in, letters first so text views stay readable. */
const GLYPHS = (() => {
  const ascii = Array.from({ length: 94 }, (_, i) => String.fromCharCode(33 + i)).filter((g) => g !== EMPTY);
  const rank = (g) => [/[A-Z]/, /[a-z]/, /[0-9]/, /./].findIndex((kind) => kind.test(g));
  return ascii.sort((a, b) => rank(a) - rank(b) || a.charCodeAt(0) - b.charCodeAt(0));
})();

const STEP_COUNTS = [1, 3, 5, 7];

/**
 * The two ways a surface is read. `radius` is the neighbourhood (the squared radius of a ball of
 * cells); `edge` and `crease` are how far the open share of it must rise above, or fall below, a flat
 * face's before the cell turns light or dark.
 */
export const PRESETS = {
  hard: { radius: 5, edge: 0.19, crease: 0.07 },
  soft: { radius: 10, edge: 0.26, crease: 0.11 },
};

/** Where shadows and lights lean, as OKLCH hues. */
const COOL_HUE = 285;
const WARM_HUE = 95;

/**
 * One mid colour to `steps` hexes, dark to light; the middle one is `hex`. `dark` and `light` are how
 * far the ends sit from it in OKLab lightness, `cool` and `warm` how many degrees their hues turn
 * toward blue-violet and yellow. A colour outside sRGB loses chroma, never a channel.
 *
 * @param {string} hex `"#rrggbb"`.
 * @param {{steps?: 1|3|5|7, dark?: number, light?: number, cool?: number, warm?: number}} [options]
 * @returns {string[]}
 */
export function ramp(hex, { steps = 3, dark = 0.12, light = 0.09, cool = 12, warm = 8 } = {}) {
  checkHex(hex, 'ramp `hex`');
  if (!STEP_COUNTS.includes(steps)) {
    throw new Error(`ramp \`steps\` must be 1, 3, 5, or 7, got ${steps}: an odd count keeps your colour in the middle`);
  }
  for (const [name, value] of Object.entries({ dark, light, cool, warm })) {
    if (!Number.isFinite(value) || value < 0) {
      throw new Error(`ramp \`${name}\` must be a finite number >= 0, got ${value}: leave it out for the default`);
    }
  }
  const [L, a, b] = oklab(hex);
  const chroma = Math.sqrt(a * a + b * b);
  const hue = (Math.atan2(b, a) * 180) / Math.PI;
  const mid = (steps - 1) / 2;
  // Near black and near white the ends close in, so the steps stay distinct.
  const down = Math.min(dark, L * 0.6);
  const up = Math.min(light, (1 - L) * 0.8);
  return Array.from({ length: steps }, (_, i) => {
    if (i === mid) return hex.toLowerCase();
    const t = (i - mid) / mid;
    const k = Math.abs(t);
    const h = t < 0 ? turn(hue, COOL_HUE, cool * k) : turn(hue, WARM_HUE, warm * k);
    return toHex(L + (t < 0 ? -down : up) * k, chroma * (1 - 0.15 * k), (h * Math.PI) / 180);
  });
}

/**
 * The materials of a model: a ramp of glyphs each, and the palette and `ramps` `emit` takes.
 *
 * ```js
 * const m = new Materials({ iron: { hex: '#6b6f78', metallic: 0.7, roughness: 0.4, glyph: 'I' } });
 * grid.box([0, 0, 0], [7, 3, 3], m.glyph.iron);
 * shade(grid, m);
 * emit({ grid, palette: m.palette, ramps: m.ramps });
 * ```
 */
export class Materials {
  #palette = {};
  #list = [];

  /**
   * @param {Record<string, {hex: string|string[], steps?: 1|3|5|7, preset?: 'hard'|'soft',
   *   glyph?: string, dark?: number, light?: number, cool?: number, warm?: number,
   *   roughness?: number, metallic?: number, emissive?: number, porosity?: number}>} materials
   *   `hex` is the mid colour, or the whole ramp dark to light. `glyph` fixes the middle step's glyph.
   */
  constructor(materials) {
    const entries = Object.entries(materials).map(([name, spec]) => [name, spec, colours(name, spec)]);
    const needed = entries.reduce((sum, [, , hexes]) => sum + hexes.length, 0);
    if (needed > GLYPH_LIMIT) {
      const counts = entries.map(([name, , hexes]) => `${name} ${hexes.length}`).join(', ');
      throw new Error(
        `a palette holds ${GLYPH_LIMIT} glyphs and these materials need ${needed} (${counts}): `
        + 'lower `steps` on the longest ones or merge materials',
      );
    }
    const taken = new Map();
    for (const [name, { glyph }] of entries) {
      if (glyph === undefined) continue;
      if (!GLYPHS.includes(glyph)) {
        throw new Error(`material \`${name}\` \`glyph\` must be one printable character other than '.', got ${JSON.stringify(glyph)}`);
      }
      if (taken.has(glyph)) {
        throw new Error(`materials \`${taken.get(glyph)}\` and \`${name}\` both fix glyph '${glyph}': change one`);
      }
      taken.set(glyph, name);
    }
    const free = GLYPHS.filter((g) => !taken.has(g))[Symbol.iterator]();
    /** Each material's middle glyph, what the shape calls take. */
    this.glyph = {};
    for (const [name, spec, hexes] of entries) {
      const mid = (hexes.length - 1) / 2;
      const glyphs = hexes.map((_, i) => (i === mid && spec.glyph !== undefined ? spec.glyph : free.next().value));
      const scalars = Object.fromEntries(SCALARS.filter((k) => spec[k] !== undefined).map((k) => [k, spec[k]]));
      hexes.forEach((color, i) => { this.#palette[glyphs[i]] = { color, ...scalars }; });
      this.glyph[name] = glyphs[mid];
      this.#list.push({ name, glyphs, preset: spec.preset ?? 'hard' });
    }
  }

  /** The glyph of step `i` of a material, 0 the darkest. */
  step(name, i) {
    const material = this.#list.find((m) => m.name === name);
    if (!material) throw new Error(`no material \`${name}\`: there are ${this.#list.map((m) => m.name).join(', ')}`);
    if (!Number.isInteger(i) || i < 0 || i >= material.glyphs.length) {
      throw new Error(`material \`${name}\` has steps 0..${material.glyphs.length - 1}, got ${i}`);
    }
    return material.glyphs[i];
  }

  get palette() {
    return this.#palette;
  }

  /** One dark-to-light glyph string per material with more than one step. */
  get ramps() {
    return this.#list.filter((m) => m.glyphs.length > 1).map((m) => m.glyphs.join(''));
  }

  /** `{name, glyphs, preset}` per material, in the order given. */
  [Symbol.iterator]() {
    return this.#list[Symbol.iterator]();
  }
}

/**
 * Picks a ramp step for every surface cell that holds a material's middle glyph: the lightest on an
 * edge, the darkest in a crease, the middle on a face, then `tone` steps from there. A cell the
 * author gave another step is left as it is. The ground under y = 0 counts as filled. Run it last.
 *
 * @param {import('./grid.mjs').Grid} grid
 * @param {Materials} materials
 * @param {{hard?: {radius?: number, edge?: number, crease?: number},
 *   soft?: {radius?: number, edge?: number, crease?: number}}} [options] Overrides of {@link PRESETS}.
 * @returns {Record<string, number[]>} Surface cells per step, dark to light, for each material.
 */
export function shade(grid, materials, options = {}) {
  const presets = {};
  for (const name of Object.keys(PRESETS)) {
    const preset = { ...PRESETS[name], ...options[name] };
    presets[name] = { ...preset, ...ball(preset.radius) };
  }
  const byGlyph = new Map();
  const stats = {};
  for (const material of materials) {
    material.glyphs.forEach((g, i) => byGlyph.set(g, { material, i }));
    stats[material.name] = material.glyphs.map(() => 0);
  }
  const open = (x, y, z) => y >= 0 && grid.get(x, y, z) === EMPTY;
  // Every step is decided from which cells are filled, which shading never changes.
  for (let y = 0; y < grid.h; y++) {
    for (let z = 0; z < grid.d; z++) {
      for (let x = 0; x < grid.w; x++) {
        const found = byGlyph.get(grid.get(x, y, z));
        if (!found) continue;
        if (!FACES.some(([i, j, k]) => open(x + i, y + j, z + k))) continue;
        const { material } = found;
        const mid = (material.glyphs.length - 1) / 2;
        let step = found.i;
        if (step === mid) {
          const preset = presets[material.preset];
          let empty = 0;
          for (const [i, j, k] of preset.cells) if (open(x + i, y + j, z + k)) empty++;
          const bend = empty / preset.cells.length - preset.flat;
          const light = bend > preset.edge ? mid : bend < -preset.crease ? -mid : 0;
          const tone = grid.tone(x, y, z);
          step = Math.min(2 * mid, Math.max(0, Math.round(mid + light + tone)));
          grid.set(x, y, z, material.glyphs[step], { tone });
        }
        stats[material.name][step] += 1;
      }
    }
  }
  return stats;
}

const FACES = [[1, 0, 0], [-1, 0, 0], [0, 1, 0], [0, -1, 0], [0, 0, 1], [0, 0, -1]];

/** The cells within a squared radius, and the share of them a flat face leaves open. */
function ball(radius) {
  const r = Math.floor(Math.sqrt(radius));
  const cells = [];
  for (let y = -r; y <= r; y++) {
    for (let z = -r; z <= r; z++) {
      for (let x = -r; x <= r; x++) if (x * x + y * y + z * z <= radius) cells.push([x, y, z]);
    }
  }
  return { cells, flat: cells.filter(([, y]) => y > 0).length / cells.length };
}

const SCALARS = ['roughness', 'metallic', 'emissive', 'porosity'];
const KEYS = ['hex', 'steps', 'preset', 'glyph', 'dark', 'light', 'cool', 'warm', ...SCALARS];

/** A material's hexes, dark to light, checking its spec on the way. */
function colours(name, spec) {
  const unknown = Object.keys(spec).filter((k) => !KEYS.includes(k));
  if (unknown.length > 0) {
    throw new Error(`material \`${name}\` has unknown \`${unknown.join('`, `')}\`: the keys are ${KEYS.join(', ')}`);
  }
  const { hex, steps, preset, dark, light, cool, warm } = spec;
  if (preset !== undefined && !Object.hasOwn(PRESETS, preset)) {
    throw new Error(`material \`${name}\` \`preset\` must be 'hard' or 'soft', got ${preset}`);
  }
  if (!Array.isArray(hex)) {
    checkHex(hex, `material \`${name}\` \`hex\``);
    return ramp(hex, { steps, dark, light, cool, warm });
  }
  if (!STEP_COUNTS.includes(hex.length) || (steps !== undefined && steps !== hex.length)) {
    throw new Error(`material \`${name}\` lists ${hex.length} hexes${steps === undefined ? '' : ` for ${steps} steps`}: list 1, 3, 5, or 7, dark to light, and leave \`steps\` out`);
  }
  for (const h of hex) checkHex(h, `material \`${name}\` \`hex\``);
  return hex.map((h) => h.toLowerCase());
}

function checkHex(hex, what) {
  if (typeof hex !== 'string' || !/^#[0-9a-f]{6}$/i.test(hex)) {
    throw new Error(`${what} must be "#rrggbb", got ${JSON.stringify(hex)}`);
  }
}

/** `hue` turned toward `target` by at most `degrees`, the short way round. */
function turn(hue, target, degrees) {
  const gap = ((target - hue + 540) % 360) - 180;
  return hue + Math.sign(gap) * Math.min(Math.abs(gap), degrees);
}

const toLinear = (v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
const toSrgb = (v) => (v <= 0.0031308 ? v * 12.92 : 1.055 * v ** (1 / 2.4) - 0.055);

/** `"#rrggbb"` in OKLab. */
function oklab(hex) {
  const [r, g, b] = [1, 3, 5].map((i) => toLinear(parseInt(hex.slice(i, i + 2), 16) / 255));
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  return [
    0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
    1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
    0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
  ];
}

/** OKLab to linear sRGB, out of range when the colour is. */
function linearRgb(L, a, b) {
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
  return [
    4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s,
  ];
}

/** OKLCH (hue in radians) to hex, at the most chroma up to `chroma` that sRGB holds. */
function toHex(L, chroma, hue) {
  const at = (c) => linearRgb(L, c * Math.cos(hue), c * Math.sin(hue));
  const fits = (rgb) => rgb.every((v) => v >= -1e-4 && v <= 1 + 1e-4);
  let rgb = at(chroma);
  if (!fits(rgb)) {
    let lo = 0;
    let hi = chroma;
    for (let i = 0; i < 24; i++) {
      const c = (lo + hi) / 2;
      if (fits(at(c))) lo = c;
      else hi = c;
    }
    rgb = at(lo);
  }
  const byte = (v) => Math.round(toSrgb(Math.min(1, Math.max(0, v))) * 255).toString(16).padStart(2, '0');
  return `#${rgb.map(byte).join('')}`;
}
