// Free-placed shapes for voxel generators. A shape is a function `(x, y, z) => distance` in cell
// units, negative inside; `Grid#fill` writes the cells where it is <= 0. Coordinates are cell
// centres, so a half-cell centre (`(w - 1) / 2`) keeps an even-width model symmetric.
//
// Generated models are byte-gated across machines: only `Math.sqrt` of explicit sums here (never
// `Math.hypot`), and no randomness.
//
// Distances are exact for spheres and boxes and approximate for tapered, scaled and combined
// shapes: trust the sign, not the magnitude.

/** Shortest segment that still has a direction. */
const ZERO_LENGTH = 1e-9;

/** A solid sphere. A radius of 0 is the single point at `center`. */
export function sphere(center, r) {
  const [cx, cy, cz] = vector(center, 'sphere', 'center');
  radius(r, 'sphere', 'r');
  return (x, y, z) => length(x - cx, y - cy, z - cz) - r;
}

/** An axis-aligned ellipsoid, inside the same cells as `Grid#ellipsoid`. */
export function ellipsoid(center, radii) {
  const [cx, cy, cz] = vector(center, 'ellipsoid', 'center');
  const [rx, ry, rz] = vector(radii, 'ellipsoid', 'radii');
  if (rx <= 0 || ry <= 0 || rz <= 0) {
    fail('ellipsoid', 'radii', 'must all be above 0', radii, 'give every axis a radius, 0.5 for one cell thick');
  }
  const thinnest = Math.min(rx, ry, rz);
  return (x, y, z) => {
    const px = (x - cx) / rx;
    const py = (y - cy) / ry;
    const pz = (z - cz) / rz;
    const k0 = length(px, py, pz);
    const k1 = length(px / rx, py / ry, pz / rz);
    return k1 === 0 ? -thinnest : (k0 * (k0 - 1)) / k1;
  };
}

/** An axis-aligned box from its centre and half sizes; `round` is the edge radius. */
export function box(center, half, { round = 0 } = {}) {
  const [cx, cy, cz] = vector(center, 'box', 'center');
  const [hx, hy, hz] = vector(half, 'box', 'half');
  if (hx < 0 || hy < 0 || hz < 0) fail('box', 'half', 'must not be negative', half, 'pass half sizes, not corners');
  radius(round, 'box', 'round');
  if (round > Math.min(hx, hy, hz)) {
    fail('box', 'round', 'must not exceed the smallest half size', round, 'lower `round` or thicken the box');
  }
  return (x, y, z) => {
    const qx = Math.abs(x - cx) - hx + round;
    const qy = Math.abs(y - cy) - hy + round;
    const qz = Math.abs(z - cz) - hz + round;
    return length(Math.max(qx, 0), Math.max(qy, 0), Math.max(qz, 0))
      + Math.min(Math.max(qx, qy, qz), 0) - round;
  };
}

/** A box over an inclusive cell range, the pair `Grid#box` takes. Either corner may be the low one. */
export function slab(from, to, { round = 0 } = {}) {
  vector(from, 'slab', 'from');
  vector(to, 'slab', 'to');
  const center = from.map((v, i) => (v + to[i]) / 2);
  const half = from.map((v, i) => (Math.abs(to[i] - v) + 1) / 2);
  radius(round, 'slab', 'round');
  if (round > Math.min(...half)) {
    fail('slab', 'round', 'must not exceed half the thinnest side', round, 'lower `round` or thicken the slab');
  }
  return box(center, half, { round });
}

/**
 * A tapered limb with round ends: radius `ra` at `a`, `rb` at `b`. Both end spheres are whole, so
 * equal points give the larger sphere.
 */
export function capsule(a, b, ra, rb = ra) {
  vector(a, 'capsule', 'a');
  vector(b, 'capsule', 'b');
  radius(ra, 'capsule', 'ra');
  radius(rb, 'capsule', 'rb');
  const ends = [sphere(a, ra), sphere(b, rb)];
  const [dx, dy, dz] = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
  const len = length(dx, dy, dz);
  if (len <= ZERO_LENGTH) return union(...ends);
  const len2 = dx * dx + dy * dy + dz * dz;
  return (x, y, z) => {
    const t = clamp01(((x - a[0]) * dx + (y - a[1]) * dy + (z - a[2]) * dz) / len2);
    const side = length(x - a[0] - dx * t, y - a[1] - dy * t, z - a[2] - dz * t) - (ra + (rb - ra) * t);
    return Math.min(side, ends[0](x, y, z), ends[1](x, y, z));
  };
}

/** A tapered cylinder with flat ends at `a` and `b`. Equal points give no shape. */
export function rod(a, b, ra, rb = ra) {
  const [ax, ay, az] = vector(a, 'rod', 'a');
  vector(b, 'rod', 'b');
  radius(ra, 'rod', 'ra');
  radius(rb, 'rod', 'rb');
  const [dx, dy, dz] = [b[0] - ax, b[1] - ay, b[2] - az];
  const len = length(dx, dy, dz);
  if (len <= ZERO_LENGTH) return () => Infinity;
  return (x, y, z) => {
    const px = x - ax;
    const py = y - ay;
    const pz = z - az;
    const h = (px * dx + py * dy + pz * dz) / len;
    const across = Math.sqrt(Math.max(0, px * px + py * py + pz * pz - h * h));
    return Math.max(across - (ra + (rb - ra) * clamp01(h / len)), -h, h - len);
  };
}

/**
 * A ring of radius `R` around `axis` ('x', 'y', 'z' or a direction vector) through `center`, with a
 * round cross-section of radius `r`.
 */
export function torus(center, axis, R, r) {
  const [cx, cy, cz] = vector(center, 'torus', 'center');
  const [ux, uy, uz] = direction(axis, 'torus', 'axis');
  radius(R, 'torus', 'R');
  radius(r, 'torus', 'r');
  return (x, y, z) => {
    const px = x - cx;
    const py = y - cy;
    const pz = z - cz;
    const h = px * ux + py * uy + pz * uz;
    const across = Math.sqrt(Math.max(0, px * px + py * py + pz * pz - h * h)) - R;
    return Math.sqrt(across * across + h * h) - r;
  };
}

/**
 * A tube along the Catmull-Rom curve through `[x, y, z, radius]` points, `samples` segments between
 * each pair. One point is a sphere.
 */
export function tube(points, { samples = 12 } = {}) {
  if (!Array.isArray(points) || points.length === 0) {
    fail('tube', 'points', 'must be a non-empty array', points, 'pass [x, y, z, radius] points');
  }
  points.forEach((p, i) => {
    if (!Array.isArray(p) || p.length !== 4 || !p.every(Number.isFinite) || p[3] < 0) {
      fail('tube', `points[${i}]`, 'must be four finite numbers with a radius >= 0', p, 'write [x, y, z, radius]');
    }
  });
  if (!Number.isInteger(samples) || samples < 1) {
    fail('tube', 'samples', 'must be a positive integer', samples, 'leave it out for 12');
  }
  if (points.length === 1) return sphere(points[0].slice(0, 3), points[0][3]);
  const at = (j) => points[Math.min(points.length - 1, Math.max(0, j))];
  const path = [points[0]];
  for (let k = 0; k < points.length - 1; k++) {
    for (let i = 1; i <= samples; i++) {
      const t = i / samples;
      const [p0, p1, p2, p3] = [at(k - 1), at(k), at(k + 1), at(k + 2)];
      path.push(p1.map((_, c) => 0.5 * (2 * p1[c] + (p2[c] - p0[c]) * t
        + (2 * p0[c] - 5 * p1[c] + 4 * p2[c] - p3[c]) * t * t
        + (3 * p1[c] - p0[c] - 3 * p2[c] + p3[c]) * t * t * t)));
    }
  }
  // The spline may undershoot a radius that tapers to 0.
  return union(...path.slice(1).map((p, i) => capsule(
    path[i].slice(0, 3), p.slice(0, 3), Math.max(0, path[i][3]), Math.max(0, p[3]),
  )));
}

/** Every cell inside any of the shapes. */
export function union(...parts) {
  shapeList(parts, 'union');
  return (x, y, z) => {
    let d = Infinity;
    for (const part of parts) d = Math.min(d, part(x, y, z));
    return d;
  };
}

/**
 * Smooth union: where the two nearest parts are within `k` cells of each other, the join is filled
 * in. Order does not matter, so mirrored parts stay mirrored.
 */
export function blend(k, ...parts) {
  radius(k, 'blend', 'k');
  shapeList(parts, 'blend');
  return (x, y, z) => {
    let near = Infinity;
    let next = Infinity;
    for (const part of parts) {
      const d = part(x, y, z);
      if (d < near) {
        next = near;
        near = d;
      } else if (d < next) {
        next = d;
      }
    }
    if (!(next - near < k)) return near;
    const h = (k - (next - near)) / k;
    return near - h * h * k * 0.25;
  };
}

/** `shape` with every one of `cuts` removed. */
export function subtract(shape, ...cuts) {
  shapeList([shape, ...cuts], 'subtract');
  return (x, y, z) => {
    let d = shape(x, y, z);
    for (const cut of cuts) d = Math.max(d, -cut(x, y, z));
    return d;
  };
}

/** The cells inside all of the shapes. */
export function intersect(...parts) {
  shapeList(parts, 'intersect');
  return (x, y, z) => {
    let d = -Infinity;
    for (const part of parts) d = Math.max(d, part(x, y, z));
    return d;
  };
}

/** Grows `shape` by `r` cells; a negative `r` shrinks it. */
export function inflate(shape, r) {
  shapeList([shape], 'inflate');
  if (!Number.isFinite(r)) fail('inflate', 'r', 'must be a finite number', r, 'pass cells to grow by');
  return (x, y, z) => shape(x, y, z) - r;
}

/** `shape` shifted by `offset`. */
export function move(shape, offset) {
  shapeList([shape], 'move');
  const [ox, oy, oz] = vector(offset, 'move', 'offset');
  return (x, y, z) => shape(x - ox, y - oy, z - oz);
}

/**
 * `shape` turned `degrees` about the `axis` ('x', 'y' or 'z') line through `about`, right-hand rule:
 * about x, +y tips toward +z; about y, +z toward +x; about z, +x toward +y.
 */
export function rotate(shape, { about, axis, degrees } = {}) {
  shapeList([shape], 'rotate');
  vector(about, 'rotate', 'about');
  if (!Object.hasOwn(AXES, axis)) fail('rotate', 'axis', "must be 'x', 'y', or 'z'", axis, 'name the axis to turn about');
  if (!Number.isFinite(degrees)) fail('rotate', 'degrees', 'must be a finite number', degrees, 'pass an angle in degrees');
  const [i, j] = AXES[axis];
  // Quarter turns are exact, so a turned shape lands on the same cells as one written that way.
  const quarter = degrees / 90;
  const [cos, sin] = Number.isInteger(quarter)
    ? [[1, 0], [0, 1], [-1, 0], [0, -1]][((quarter % 4) + 4) % 4]
    : [Math.cos((degrees * Math.PI) / 180), Math.sin((degrees * Math.PI) / 180)];
  return (x, y, z) => {
    const p = [x - about[0], y - about[1], z - about[2]];
    const u = p[i];
    const v = p[j];
    p[i] = cos * u + sin * v;
    p[j] = cos * v - sin * u;
    return shape(p[0] + about[0], p[1] + about[1], p[2] + about[2]);
  };
}

/** The plane each rotation axis turns, as (from, toward) coordinate indices. */
const AXES = { x: [1, 2], y: [2, 0], z: [0, 1] };

function length(x, y, z) {
  return Math.sqrt(x * x + y * y + z * z);
}

function clamp01(v) {
  return Math.min(1, Math.max(0, v));
}

function fail(what, name, rule, got, fix) {
  throw new Error(`${what} \`${name}\` ${rule}, got ${JSON.stringify(got) ?? String(got)}: ${fix}`);
}

function vector(value, what, name) {
  if (!Array.isArray(value) || value.length !== 3 || !value.every(Number.isFinite)) {
    fail(what, name, 'must be three finite numbers', value, 'write [x, y, z]');
  }
  return value;
}

function radius(value, what, name) {
  if (!Number.isFinite(value) || value < 0) {
    fail(what, name, 'must be a finite number >= 0', value, 'pass a size in cells');
  }
}

/** The unit vector of an axis name or a direction. */
function direction(value, what, name) {
  if (value === 'x') return [1, 0, 0];
  if (value === 'y') return [0, 1, 0];
  if (value === 'z') return [0, 0, 1];
  const len = Array.isArray(value) && value.length === 3 && value.every(Number.isFinite)
    ? length(...value)
    : 0;
  if (len <= ZERO_LENGTH) fail(what, name, "must be 'x', 'y', 'z' or a non-zero [x, y, z]", value, 'name an axis');
  return value.map((v) => v / len);
}

function shapeList(parts, what) {
  if (parts.length === 0 || parts.some((part) => typeof part !== 'function')) {
    throw new Error(
      `${what} needs shapes, got ${parts.length === 0 ? 'none' : parts.map((p) => typeof p).join(', ')}: `
      + 'pass the functions returned by sphere, box, capsule and the like',
    );
  }
}
