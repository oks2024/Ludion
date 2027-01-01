// Which top-level fields of a component value differ, so that undo writes only those a step changed.
// A value that is not an object is one field. The engine widens an `f32` and leaves out many fields
// at their default, so two forms of one value compare as the same.
// A field with a default that the engine now leaves out reads as that default, though another client
// may have removed it; a field without one that is now left out cannot be judged at all. Pure.

type Json = Record<string, unknown>;

/** What a field's schema says: its `default`, if any, and whether every number in it is an `f32`. */
export interface FieldFact {
  readonly default?: unknown;
  readonly f32: boolean;
}

/** Component name → top-level field → its facts. */
export type FieldFacts = ReadonlyMap<string, ReadonlyMap<string, FieldFact>>;

/** `unknown`: a side leaves out a field with no schema default, or a nested key. */
export type Verdict = 'same' | 'different' | 'unknown';

export function isObject(value: unknown): value is Json {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/** The keywords under which a schema holds other schemas. */
const SUBSCHEMAS = ['items', 'prefixItems', 'additionalProperties', 'anyOf', 'oneOf', 'allOf'];

/** The schema a local reference (`#/$defs/X`) names. */
function resolve(root: Json, ref: string): unknown {
  return ref
    .split('/')
    .slice(1)
    .reduce<unknown>((node, key) => (isObject(node) ? node[key.replace(/~1/g, '/').replace(/~0/g, '~')] : undefined), root);
}

/** Whether `property` holds numbers and every one of them is an `f32`. */
function isF32(property: unknown, root: Json): boolean {
  let float = false;
  let other = false;
  const visited = new Set<string>();
  const walk = (node: unknown): void => {
    if (Array.isArray(node)) node.forEach(walk);
    if (!isObject(node)) return;
    if (typeof node.$ref === 'string' && !visited.has(node.$ref)) {
      visited.add(node.$ref);
      walk(resolve(root, node.$ref));
    }
    if (node.format === 'float') float = true;
    else if (/^(double|u?int\d*)$/.test(String(node.format)) || [node.type].flat().includes('integer')) other = true;
    for (const keyword of SUBSCHEMAS) walk(node[keyword]);
    if (isObject(node.properties)) Object.values(node.properties).forEach(walk);
  };
  walk(property);
  return float && !other;
}

export function fieldFacts(description: unknown): FieldFacts {
  const out = new Map<string, ReadonlyMap<string, FieldFact>>();
  const components = isObject(description) ? description.components : undefined;
  if (!isObject(components)) return out;
  for (const [name, schema] of Object.entries(components)) {
    if (!isObject(schema) || !isObject(schema.properties)) continue;
    const fields = new Map<string, FieldFact>();
    for (const [field, property] of Object.entries(schema.properties)) {
      const fallback = isObject(property) && 'default' in property ? { default: property.default } : {};
      fields.set(field, { ...fallback, f32: isF32(property, schema) });
    }
    out.set(name, fields);
  }
  return out;
}

const isNumeric = (value: unknown): value is number | bigint => typeof value === 'number' || typeof value === 'bigint';

/** A number the engine widened from an `f32` is the one that was written, whole or not. */
function sameNumber(a: number | bigint, b: number | bigint, f32: boolean): boolean {
  if (Number.isNaN(a) && Number.isNaN(b)) return true;
  const fraction = typeof a === 'number' && typeof b === 'number' && !(Number.isInteger(a) && Number.isInteger(b));
  return f32 || fraction ? Math.fround(Number(a)) === Math.fround(Number(b)) : a === b;
}

/**
 * A nested key one side leaves out cannot be judged; keys missing on both sides are another variant.
 */
function deep(a: unknown, b: unknown, f32: boolean): Verdict {
  if (isNumeric(a) && isNumeric(b)) return sameNumber(a, b, f32) ? 'same' : 'different';
  if (Array.isArray(a)) {
    if (!Array.isArray(b) || a.length !== b.length) return 'different';
    return all(a.map((item, i) => deep(item, b[i], f32)));
  }
  if (isObject(a)) {
    if (!isObject(b)) return 'different';
    const [keys, others] = [Object.keys(a), Object.keys(b)];
    const shared = keys.filter((key) => key in b);
    if (shared.length < keys.length && shared.length < others.length) return 'different';
    const verdict = all(shared.map((key) => deep(a[key], b[key], f32)));
    const partial = keys.length !== others.length;
    return verdict === 'same' && partial ? 'unknown' : verdict;
  }
  return a === b ? 'same' : 'different';
}

function all(verdicts: readonly Verdict[]): Verdict {
  if (verdicts.includes('different')) return 'different';
  return verdicts.includes('unknown') ? 'unknown' : 'same';
}

/** Compares two values of `field`, `undefined` meaning left out. */
export function compareField(
  a: unknown,
  b: unknown,
  facts: ReadonlyMap<string, FieldFact> | undefined,
  field: string,
): Verdict {
  const fact = facts?.get(field);
  const fallback = fact !== undefined && 'default' in fact;
  if ((a === undefined) !== (b === undefined) && !fallback) return 'unknown';
  return deep(a === undefined ? fact?.default : a, b === undefined ? fact?.default : b, fact?.f32 === true);
}
