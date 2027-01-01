// The YAML layer of a document form: read a file into an editable document, change one thing in it,
// and render it back as text a human would have written.
//
// WHY `parseDocument` AND NOT `parse`. A pattern file is hand-authored and the tab writes it on
// every edit, so a round trip that dropped the designer's header comments or re-ordered their keys
// would destroy work nobody asked us to touch. `yaml`'s document API edits the parsed tree in
// place: untouched nodes keep their comments, their order and their own formatting, and only the
// path being set is rebuilt.
//
// CHANGE NODES, NEVER REPLACE THEM. A comment lives on a node, so a value is changed in the node that
// holds it, a key is renamed in its pair and a list item is moved as it is. One catch: the library
// keeps the comment above the first entry on the list or map itself. Before an entry moves or goes,
// that comment is handed to it, and afterwards the new first entry's comment is handed back.
//
// BLOCK STYLE, ALWAYS. The engine's content walk reports a data document written in flow style as
// `L1005` and does not load it (`ludion docs patterns`), so nothing here may emit `{ }` or `[ ]`. Created nodes are block
// by default; the two ways flow could sneak back in are an EMPTY collection (`motion: []`) and a
// folded long scalar, so `removeAtPath` prunes a collection it just emptied and `renderDoc` writes
// with folding off.
//
// FLOATS KEEP THEIR POINT. A schema `number` holding `1` must be written `1.0`, or a doc a human
// edits here and a doc written from Rust disagree over a value that is the same. `float()` marks
// such a number; `setAtPath` turns each mark into a scalar with a minimum fraction digit.
//
// Pure: no React, no Tauri, no DOM.

import { Document, parseDocument, Scalar, isCollection, isMap, isNode, isScalar, isSeq } from 'yaml';
import type { Node } from 'yaml';
import type { FieldPath } from '../../viewer/inspect-fields';

/** An editable pattern file. Mutated in place by `setAtPath`/`removeAtPath`, the `yaml` document
 *  API's own contract. */
export type PatternFile = Document;

/** Marks a number the writer must give a fraction digit — every schema `number` (`f32`) field. */
export class Float {
  readonly value: number;

  constructor(value: number) {
    this.value = value;
  }
}

/** {@link Float}'s constructor, as an expression. */
export function float(value: number): Float {
  return new Float(value);
}

/** Parses `text`. A file whose YAML is broken throws with the parser's own message — the tab shows
 *  it rather than opening an empty form over a file it could not read. */
export function parseDoc(text: string): PatternFile {
  const doc = parseDocument(text);
  if (doc.errors.length > 0) {
    throw new Error(doc.errors[0].message);
  }
  return doc;
}

/** The document's plain-JS value: what the form derives its fields from. */
export function docValue(doc: PatternFile): Record<string, unknown> {
  const value: unknown = doc.toJS();
  return value !== null && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

/**
 * The shortest decimal that still round-trips to the same `f32` — `0.10000000149011612` back to
 * `0.1`.
 *
 * A schema default is an `f32` widened to a double, and writing the widened digits into a file a
 * human reads is a value nobody typed. This agrees with the Rust writer's f32 rule (`ludion-scene`
 * `format_f32_float`: an `f32` field is written as its shortest f32 decimal), so an editor edit and
 * `scene.save` spell the value alike. The search is the rule, not a table: raise the precision until
 * the candidate rounds to the same float.
 */
export function shortestFloat(value: number): number {
  const target = Math.fround(value);
  for (let digits = 1; digits <= 9; digits += 1) {
    const candidate = Number(target.toPrecision(digits));
    if (Math.fround(candidate) === target) {
      return candidate;
    }
  }
  return target;
}

/** Turns the `Float` marks in a value into scalars the writer gives a fraction digit to, leaving
 *  every other value for `yaml`'s own `createNode`. */
function toNode(value: unknown): unknown {
  if (value instanceof Float) {
    const scalar = new Scalar(shortestFloat(value.value));
    scalar.minFractionDigits = 1;
    return scalar;
  }
  if (Array.isArray(value)) {
    return value.map(toNode);
  }
  if (value !== null && typeof value === 'object') {
    return Object.fromEntries(Object.entries(value).map(([key, inner]) => [key, toNode(inner)]));
  }
  return value;
}

/** Writes `value` at `path`, creating the collections along the way (a numeric step makes a
 *  sequence, a named one a mapping — `yaml`'s own rule). An empty path is refused: the document's
 *  envelope (`format:`, `kind:`) is not the form's to replace. */
export function setAtPath(doc: PatternFile, path: FieldPath, value: unknown): void {
  if (path.length === 0) {
    return;
  }
  const next = toNode(value);
  const existing: unknown = doc.getIn([...path], true);
  const scalar = next instanceof Scalar ? next : null;
  const plain: unknown = scalar === null ? next : scalar.value;
  if (isScalar(existing) && (plain === null || typeof plain !== 'object')) {
    existing.value = plain;
    // The old spelling (`1e3`, `0x10`, its decimals) must not dictate the new one.
    delete existing.format;
    existing.minFractionDigits = scalar?.minFractionDigits;
    return;
  }
  // A collection is made into nodes now, so that a later edit can reach inside it.
  doc.setIn([...path], plain !== null && typeof plain === 'object' ? doc.createNode(next) : next);
}

/** The node a collection's entry keeps its comment on: a map pair's key, or the list item. */
function commentHolder(collection: unknown, index: number): Node | null {
  const entry: unknown = isMap(collection)
    ? collection.items[index]?.key
    : isSeq(collection)
      ? collection.items[index]
      : null;
  return isNode(entry) ? entry : null;
}

/** Runs `change` on a list or map with the head comment on its first entry, then gives the comment of
 *  whatever entry is first now back to the collection. */
function withHeadOnEntry(collection: unknown, change: () => void): void {
  if (!isCollection(collection)) {
    change();
    return;
  }
  const head = commentHolder(collection, 0);
  if (head !== null && collection.commentBefore != null) {
    head.commentBefore =
      head.commentBefore == null ? collection.commentBefore : `${collection.commentBefore}\n${head.commentBefore}`;
    collection.commentBefore = undefined;
  }
  change();
  const first = commentHolder(collection, 0);
  if (first !== null && first.commentBefore != null) {
    collection.commentBefore = first.commentBefore;
    first.commentBefore = undefined;
  }
}

/** Renames a map's key where it stands. `false`, and nothing changed, for an empty name, a name in
 *  use or a key that is not there. */
export function renameKey(doc: PatternFile, path: FieldPath, from: string, to: string): boolean {
  const map: unknown = doc.getIn([...path], true);
  if (!isMap(map) || to === '' || map.has(to)) {
    return false;
  }
  const pair = map.items.find((item) => String(isScalar(item.key) ? item.key.value : item.key) === from);
  if (pair === undefined) {
    return false;
  }
  if (isScalar(pair.key)) {
    pair.key.value = to;
  } else {
    pair.key = new Scalar(to);
  }
  return true;
}

/** Moves a list item, comments and all, to index `to`. Out of range changes nothing. */
export function moveItem(doc: PatternFile, path: FieldPath, from: number, to: number): boolean {
  const list: unknown = doc.getIn([...path], true);
  if (!isSeq(list) || from === to || from < 0 || to < 0 || from >= list.items.length || to >= list.items.length) {
    return false;
  }
  withHeadOnEntry(list, () => {
    const [moved] = list.items.splice(from, 1);
    list.items.splice(to, 0, moved);
  });
  return true;
}

/**
 * Removes whatever is at `path`, then prunes every ancestor the removal left empty.
 *
 * The pruning is the block-style rule, not tidiness: an emptied sequence renders `motion: []` —
 * flow style, which the content walk reports as `L1005` — and every field this form removes is `#[serde(default)]`
 * in Rust, so an absent key and an empty collection mean the same thing to the engine.
 */
export function removeAtPath(doc: PatternFile, path: FieldPath): void {
  if (path.length === 0) {
    return;
  }
  const remove = (target: FieldPath): void => {
    const parent: unknown = target.length === 1 ? doc.contents : doc.getIn(target.slice(0, -1), true);
    withHeadOnEntry(parent, () => {
      doc.deleteIn([...target]);
    });
  };
  remove(path);
  for (let end = path.length - 1; end > 0; end -= 1) {
    const parentPath = path.slice(0, end);
    const parent: unknown = doc.getIn([...parentPath], true);
    if (!isCollection(parent) || parent.items.length > 0) {
      return;
    }
    remove(parentPath);
  }
}

/** Reads whatever is at `path` as plain JS (`undefined` when a step is missing). Read off the
 *  converted document rather than `getIn`, which hands back a `yaml` node for a collection. */
export function valueAt(doc: PatternFile, path: FieldPath): unknown {
  let cur: unknown = docValue(doc);
  for (const step of path) {
    if (Array.isArray(cur)) {
      cur = cur[Number(step)];
    } else if (cur !== null && typeof cur === 'object') {
      cur = (cur as Record<string, unknown>)[String(step)];
    } else {
      return undefined;
    }
  }
  return cur;
}

/** The file's text. Folding is off: a wrapped long scalar is a shape the engine's strict YAML
 *  subset has no reason to accept, and a pattern's longest strings are asset paths. */
export function renderDoc(doc: PatternFile): string {
  return doc.toString({ lineWidth: 0 });
}
