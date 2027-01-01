// Undo/redo core for the editor.
//
// Design (Plan/phase-6-editing.md, decision #2): undo lives entirely in the client and is
// *response-powered*. There is no engine-side stack and no `undo.*` protocol method — every undo
// or redo is an ordinary protocol command derived from data the mutation's own response carried
// back (`component.set` → `{previous}`, `component.remove` → `{previous}`, `entity.destroy` →
// `{components}`). The one read is before an overwriting set is undone or redone: the wire takes whole
// components, so only the fields the step changed are put into the value the entity holds now. Parity
// holds by construction: any client (the agent included) gets the same affordance for free, because the
// inverse is just another public command.
//
// The one structural wrinkle is destroy→undo. Undoing a destroy respawns the entity, and the ECS
// hands back a *fresh* `EntityId` (a new generation, possibly a new index) — the old id is dead
// forever. So on respawn we `remap` every other stack entry that still referenced the old id onto
// the new one, and hand the caller the remap so it can fix its selection. Redoing a spawn has the
// same shape (a fresh id), so it is handled identically.
//
// This module is deliberately transport-free: the executors take an injected `CallFn`, so the
// whole state machine is unit-testable without a WebSocket (see undo.test.ts).

import type { Command, ResponseBody } from '@ludion/protocol';
import { ProtocolError } from '../protocol/client';
import { componentSet } from '../protocol/commands';
import { stringifyWire } from '../protocol/wireJson';
import { type DiagnosticView, diagnosticText, toDiagnostic } from '../viewer/diagnostic';
import { type EntityRefIndex, type Unrestored, remapRefsAt, repairLiveRefs } from './entityRefs';
import { type FieldFacts, compareField, isObject } from './fieldDiff';
import { mutationToEntries } from './mutations';

const NO_SUFFIXES: readonly string[] = [];
const NO_REFS: EntityRefIndex = new Map();
const NO_FACTS: FieldFacts = new Map();

/** An entity handle as it appears on the wire. */
export type EntityId = { index: number; generation: number };

/**
 * One reversible edit, carrying exactly the data needed to invert *and* replay it.
 *
 * - `set` with `before === null` means the set was a fresh insert (the component was absent), so its
 *   inverse is a `component.remove`, not a restoring `component.set`.
 * - `destroy`/`spawn` carry the full component map so undo can reconstruct the entity.
 * - `reparent` moves the entity with `keep: 'local'` both ways; the local `Transform` bits ride a
 *   sibling `set` entry in the same group (a `keep: 'world'` round trip would not restore them exactly).
 */
export type UndoEntry =
  | { kind: 'set'; entity: EntityId; component: string; before: unknown | null; after: unknown }
  | { kind: 'remove'; entity: EntityId; component: string; before: unknown }
  /** `victim` ends one delete's entries in a step that holds several. Such a step must go through
   *  {@link joinDeletes}, or redo loses all but the last. */
  | { kind: 'destroy'; entity: EntityId; components: Record<string, unknown>; victim?: true }
  | { kind: 'spawn'; entity: EntityId; components: Record<string, unknown> }
  | { kind: 'reparent'; entity: EntityId; before: EntityId | null; after: EntityId | null };

/** An injected command transport, so the executors below need no real socket in tests. */
export type CallFn = (cmd: Command) => Promise<ResponseBody>;

/** A single old→new id substitution produced when a respawn hands back a fresh handle. */
export type Remap = { from: EntityId; to: EntityId };

/**
 * The outcome of one undo/redo step (a *group* of one or more entries).
 *
 * On success `entries` is the retargeted group as it was moved to the opposite stack (applied order),
 * and `remaps` lists every respawn substitution the step performed, in the order they happened — the
 * caller follows its selection through them. On failure the offending `entry` and `error` are
 * reported and the whole group is dropped from history; `landed` says that some command took effect
 * before it, and `remaps` what respawned. `idle` marks a step that sent nothing, and `notes` says what
 * it left or overwrote of changes made since.
 */
export type StepResult =
  | null // nothing to undo/redo
  | { ok: true; entries: UndoEntry[]; remaps: Remap[]; idle?: true; notes?: string[]; unrestored?: Unrestored[] }
  | {
      ok: false;
      entry: UndoEntry;
      error: unknown;
      landed?: true;
      remaps?: Remap[];
      notes?: string[];
      unrestored?: Unrestored[];
    };

/** `failure` with `message` after its own, or `message` alone. */
function also(failure: DiagnosticView | null, message: string): DiagnosticView {
  return failure === null
    ? { code: null, message, help: null }
    : { ...failure, message: `${failure.message}. ${message}` };
}

/** What a step's banner says: its failure, its notes, the references it could not restore, or nothing. */
export function stepDiagnostic(result: NonNullable<StepResult>): DiagnosticView | null {
  const thrown = result.ok ? null : toDiagnostic(result.error);
  const failure = result.notes === undefined ? thrown : also(thrown, result.notes.join(' '));
  if (result.unrestored === undefined) return failure;
  const lost = result.unrestored.map(({ entity, name, component, error }) => {
    const holder =
      entity === null
        ? 'references to the restored entity (the world could not be read)'
        : `the reference in ${component} of ${name ?? `entity ${entity.index}v${entity.generation}`}`;
    return `${holder}: ${diagnosticText(toDiagnostic(error))}`;
  });
  return also(failure, `Not restored, set again before saving: ${lost.join('; ')}`);
}

/** True when two ids name the same live handle (index *and* generation must match). */
function sameEntity(a: EntityId, b: EntityId): boolean {
  return a.index === b.index && a.generation === b.generation;
}

/** A copy of `entry` retargeted at `entity` (kind and payload preserved). */
function withEntity(entry: UndoEntry, entity: EntityId): UndoEntry {
  return { ...entry, entity };
}

/** The component's entity-ref field suffixes, or none when the engine marks no field in it. */
function suffixesOf(refs: EntityRefIndex, component: string): readonly string[] {
  return refs.get(component) ?? NO_SUFFIXES;
}

/** `components` with every marked entity-ref field equal to `from` rewritten to `to`. */
function remapComponents(
  components: Record<string, unknown>,
  refs: EntityRefIndex,
  from: EntityId,
  to: EntityId,
): Record<string, unknown> {
  let out = components;
  for (const [name, suffixes] of refs) {
    const value = out[name];
    if (value === undefined) continue;
    const remapped = remapRefsAt(value, suffixes, from, to);
    if (remapped !== value) out = { ...out, [name]: remapped };
  }
  return out;
}

/**
 * `entry` with every reference to `from` rewritten to `to`: its own `entity` field, and the entity
 * refs buried inside component values — every field the engine marks as an entity ref (`refs`;
 * `before`/`after` on `set`/`remove`, the `components` map on `destroy`/`spawn`). Other component
 * values are left alone.
 */
function remapEntry(entry: UndoEntry, refs: EntityRefIndex, from: EntityId, to: EntityId): UndoEntry {
  const e = sameEntity(entry.entity, from) ? withEntity(entry, to) : entry;
  switch (e.kind) {
    case 'set': {
      const suffixes = suffixesOf(refs, e.component);
      if (suffixes.length === 0) return e;
      return {
        ...e,
        before: remapRefsAt(e.before, suffixes, from, to),
        after: remapRefsAt(e.after, suffixes, from, to),
      };
    }
    case 'remove': {
      const suffixes = suffixesOf(refs, e.component);
      if (suffixes.length === 0) return e;
      return { ...e, before: remapRefsAt(e.before, suffixes, from, to) };
    }
    case 'destroy':
    case 'spawn': {
      const components = remapComponents(e.components, refs, from, to);
      return components === e.components ? e : { ...e, components };
    }
    case 'reparent':
      return { ...e, before: remapNullableRef(e.before, from, to), after: remapNullableRef(e.after, from, to) };
    default: {
      const never: never = e;
      return never;
    }
  }
}

/** A typed, nullable entity id with `from` rewritten to a fresh plain `to`. */
function remapNullableRef(id: EntityId | null, from: EntityId, to: EntityId): EntityId | null {
  return id !== null && sameEntity(id, from) ? { index: to.index, generation: to.generation } : id;
}

/** {@link remapEntry} across a whole group. */
function remapGroup(group: UndoEntry[], refs: EntityRefIndex, from: EntityId, to: EntityId): UndoEntry[] {
  return group.map((e) => remapEntry(e, refs, from, to));
}

/** The first id of the engine's presentation range (`ludion_ecs::PRESENTATION_BASE`). */
export const PRESENTATION_BASE = 16777216;

/**
 * An `entity.spawn` that recreates `old` with `components`: presentation entities come back from the
 * presentation range, sim ones as sim. The flag is omitted when false.
 */
export function respawnCommand(old: EntityId, components: Record<string, unknown>): Command {
  return {
    method: 'entity.spawn',
    params: { components, ...(old.index >= PRESENTATION_BASE ? { presentation: true } : {}) },
  };
}

/**
 * The single protocol command that undoes `entry`.
 *
 * `set`(fresh insert) → `component.remove`; `set`(overwrite)/`remove` → restoring `component.set`;
 * `destroy` → `entity.spawn` of the captured components (a `Name` component, if present, is left in
 * the map — the wire accepts writing `Name` directly); `spawn` → `entity.destroy`.
 */
export function inverseCommand(entry: UndoEntry): Command {
  switch (entry.kind) {
    case 'set':
      if (entry.before === null) {
        return {
          method: 'component.remove',
          params: { entity: entry.entity, component: entry.component },
        };
      }
      return componentSet(entry.entity, entry.component, entry.before as object);
    case 'remove':
      return componentSet(entry.entity, entry.component, entry.before as object);
    case 'destroy':
      return respawnCommand(entry.entity, entry.components);
    case 'spawn':
      return {
        method: 'entity.destroy',
        params: { entity: entry.entity },
      };
    case 'reparent':
      return {
        method: 'entity.reparent',
        params: { entity: entry.entity, parent: entry.before, keep: 'local' },
      };
    default: {
      const never: never = entry;
      return never;
    }
  }
}

/**
 * The single protocol command that re-applies `entry` forward — the mirror of {@link inverseCommand}
 * (`set` → `component.set(after)`, `remove` → `component.remove`, `destroy` → `entity.destroy`,
 * `spawn` → `entity.spawn`).
 */
export function redoCommand(entry: UndoEntry): Command {
  switch (entry.kind) {
    case 'set':
      return componentSet(entry.entity, entry.component, entry.after as object);
    case 'remove':
      return {
        method: 'component.remove',
        params: { entity: entry.entity, component: entry.component },
      };
    case 'destroy':
      return {
        method: 'entity.destroy',
        params: { entity: entry.entity },
      };
    case 'spawn':
      return respawnCommand(entry.entity, entry.components);
    case 'reparent':
      return {
        method: 'entity.reparent',
        params: { entity: entry.entity, parent: entry.after, keep: 'local' },
      };
    default: {
      const never: never = entry;
      return never;
    }
  }
}

/** How many steps back any editor history remembers — bounds memory, not reach. */
export const UNDO_LIMIT = 64;

/** What an undo says once it has run through all that is left of a longer history. */
export const HISTORY_CUT = 'Older steps are no longer available.';

/** Both stacks of a history, as they were at one moment. */
export interface HistoryCopy {
  readonly undo: readonly (readonly UndoEntry[])[];
  readonly redo: readonly (readonly UndoEntry[])[];
  readonly cut: boolean;
}

/**
 * Two stacks of *groups*. Each stack element is an ordered `UndoEntry[]` that undoes/redoes as ONE
 * user-visible step — a lone inspector edit is a group of one; a cascade (e.g. destroying a parent,
 * which first removes each child's `Parent` then destroys) is a group of several. Recording an edit
 * clears the redo branch (the standard linear history model).
 *
 * `remap` keeps ids current on *both* stacks after a respawn: it rewrites each entry's own `entity`
 * field AND the entity refs buried inside component values, in every field the engine marks as an
 * entity ref (see {@link remapEntry}).
 */
export class UndoHistory {
  private undoStack: UndoEntry[][] = [];
  private redoStack: UndoEntry[][] = [];
  private recorded = 0;
  private cleared = 0;
  private cut = false;
  private refs: EntityRefIndex | null = null;
  private facts: FieldFacts = NO_FACTS;

  /** The ref-bearing component fields of the connected engine, or `null` until loaded. */
  get entityRefs(): EntityRefIndex | null {
    return this.refs;
  }

  /** What the connected engine's schemas say of each field, loaded with {@link entityRefs}. */
  get fieldFacts(): FieldFacts {
    return this.facts;
  }

  /**
   * Sets what the engine's schemas say. It belongs to the engine, so {@link clear} keeps it; a new
   * client resets it to `null`.
   */
  setEntityRefs(refs: EntityRefIndex | null, facts: FieldFacts = NO_FACTS): void {
    this.refs = refs;
    this.facts = facts;
  }

  /** Drops the oldest groups beyond {@link UNDO_LIMIT}; the redo stack only holds popped undo groups. */
  private cap(): void {
    if (this.undoStack.length > UNDO_LIMIT) {
      this.undoStack.splice(0, this.undoStack.length - UNDO_LIMIT);
      this.cut = true;
    }
  }

  /** Records a single edit as its own one-entry undoable group and drops any redo branch. */
  push(entry: UndoEntry): void {
    this.recorded += 1;
    this.undoStack.push([entry]);
    this.cap();
    this.redoStack = [];
  }

  /** Records several entries (applied order) as ONE undoable group and drops any redo branch. Empty groups are ignored. */
  pushGroup(entries: UndoEntry[]): void {
    if (entries.length === 0) return;
    this.recorded += 1;
    this.undoStack.push([...entries]);
    this.cap();
    this.redoStack = [];
  }

  /** How many groups have been recorded, for a step to tell whether one was while it ran. */
  get recordedGroups(): number {
    return this.recorded;
  }

  /** How often the history was cleared, for a step to tell whether it was while it ran. */
  get clearings(): number {
    return this.cleared;
  }

  /** Whether the limit has dropped a group since the last {@link clear}. */
  get isCut(): boolean {
    return this.cut;
  }

  get canUndo(): boolean {
    return this.undoStack.length > 0;
  }

  get canRedo(): boolean {
    return this.redoStack.length > 0;
  }

  /** Empties both stacks (called on `scene.load`). */
  clear(): void {
    this.cleared += 1;
    this.cut = false;
    this.undoStack = [];
    this.redoStack = [];
  }

  capture(): HistoryCopy {
    const copy = (stack: readonly (readonly UndoEntry[])[]) => stack.map((group) => [...group]);
    return { undo: copy(this.undoStack), redo: copy(this.redoStack), cut: this.cut };
  }

  /** Puts a captured history back. It counts as a clearing: a step or a drag that runs meanwhile
   *  belongs to the world that is gone. */
  put(history: HistoryCopy): void {
    this.cleared += 1;
    this.cut = history.cut;
    this.undoStack = history.undo.map((group) => [...group]);
    this.redoStack = history.redo.map((group) => [...group]);
  }

  /**
   * Rewrites every reference to `from` into `to` across every entry on *both* stacks (the entry's own
   * `entity`, plus the marked entity-ref fields inside component values). Called after a respawn
   * hands back a fresh id so entries stacked above the destroy keep pointing at the live entity.
   */
  remap(from: EntityId, to: EntityId): void {
    const refs = this.refs ?? NO_REFS;
    this.undoStack = this.undoStack.map((g) => remapGroup(g, refs, from, to));
    this.redoStack = this.redoStack.map((g) => remapGroup(g, refs, from, to));
  }

  /** Removes and returns the top undo group, or `undefined` when empty. */
  popUndo(): UndoEntry[] | undefined {
    return this.undoStack.pop();
  }

  /** Removes and returns the top redo group, or `undefined` when empty. */
  popRedo(): UndoEntry[] | undefined {
    return this.redoStack.pop();
  }

  /**
   * Puts a group back on the undo stack without clearing redo (used when a redo re-enters history),
   * below the `newer` groups recorded since it was taken.
   */
  pushUndo(group: UndoEntry[], newer = 0): void {
    this.undoStack.splice(Math.max(0, this.undoStack.length - newer), 0, group);
    this.cap();
  }

  /** Pushes a group onto the redo stack (used when an undo moves a group across). */
  pushRedo(group: UndoEntry[]): void {
    this.redoStack.push(group);
  }
}

function componentsOf(entry: UndoEntry): Record<string, unknown> | null {
  return entry.kind === 'destroy' || entry.kind === 'spawn' ? entry.components : null;
}

/** Reads the discriminant `kind` off a response body, side-stepping the index-signature narrowing hole. */
function spawnedEntity(body: ResponseBody): EntityId | null {
  const b = body as { kind?: unknown; entity?: { index?: unknown; generation?: unknown } };
  if (b.kind !== 'spawned' || b.entity === undefined) return null;
  const { index, generation } = b.entity;
  if (typeof index !== 'number' || typeof generation !== 'number') return null;
  return { index, generation };
}

/** The entries of several deletes as one step, each given as `mutationToEntries` lays it out: the
 *  descendants, then the victim. */
export function joinDeletes(deletes: readonly (readonly UndoEntry[])[]): UndoEntry[] {
  return deletes.flatMap((entries) =>
    entries.map((entry, i) => (i === entries.length - 1 && entry.kind === 'destroy' ? { ...entry, victim: true } : entry)),
  );
}

/** A group of destroys: one cascade, or more when joined by {@link joinDeletes}. */
function isSubtree(group: readonly UndoEntry[]): boolean {
  return group.length > 1 && group.every((entry) => entry.kind === 'destroy');
}

/** The cascades of a delete's group, in applied order. */
function cascades(group: readonly UndoEntry[]): UndoEntry[][] {
  const out: UndoEntry[][] = [];
  let start = 0;
  group.forEach((entry, i) => {
    if (i === group.length - 1 || (entry.kind === 'destroy' && entry.victim)) {
      out.push(group.slice(start, i + 1));
      start = i + 1;
    }
  });
  return out;
}

/**
 * The order that puts deleted subtrees back into their slots, the last deleted first. A destroy frees
 * the victim's slot, then its descendants' by ascending index, and a spawn takes the slot freed last.
 */
function spawnOrder(group: readonly UndoEntry[]): number[] {
  // Spawned or destroyed in between, the slots differ from the old ones.
  let end = group.length;
  return cascades(group)
    .reverse()
    .flatMap((cascade) => {
      const start = end - cascade.length;
      const descendants = [...cascade.keys()].slice(0, -1).map((i) => start + i);
      descendants.sort((a, b) => group[b]!.entity.index - group[a]!.entity.index);
      const victim = end - 1;
      end = start;
      return [...descendants, victim];
    });
}

/** The spawn of a descendant, whose parent may not live yet. */
function orphanSpawn(entry: UndoEntry): Command {
  const components = { ...componentsOf(entry) };
  delete components.Parent;
  return respawnCommand(entry.entity, components);
}

/** Destroys what a refused step had spawned, last first. `left` counts those still there; `theirs`
 *  says that an entity under one of them, which only another client can have put there, went too. */
async function takeBack(call: CallFn, spawned: readonly Remap[]): Promise<{ left: number; theirs: boolean }> {
  let left = 0;
  let theirs = false;
  for (const { to } of [...spawned].reverse()) {
    try {
      const body = await call({ method: 'entity.destroy', params: { entity: to } });
      theirs ||= ((body as { descendants?: unknown[] }).descendants?.length ?? 0) > 0;
    } catch (error) {
      // `L0002`: not alive, so somebody else has destroyed it.
      if (!(error instanceof ProtocolError && error.code === 'L0002')) left += 1;
    }
  }
  return { left, theirs };
}

/** Whether the engine says that `entity` is not there. */
async function isGone(call: CallFn, entity: EntityId): Promise<boolean> {
  const body = await call({ method: 'query.entities', params: { filter: [], include: [], entities: [entity] } });
  return (body as { entities?: unknown[] }).entities?.length === 0;
}

const loose = (count: number): string => {
  const what =
    count === 0
      ? 'Entities may have been'
      : count === 1
        ? 'At least 1 entity was'
        : `At least ${count} entities were`;
  return `${what} restored without their parent. Check the scene before saving.`;
};

/** An overwriting `set`, the one kind of entry that is merged into what the entity holds now. */
type SetEntry = Extract<UndoEntry, { kind: 'set' }>;

interface Merge {
  /** What to write, or null when none of the step's fields is put back. */
  readonly send: { readonly value: unknown } | null;
  readonly notes: readonly string[];
}

const changedSince = (name: string): string => `${name} was changed since; left as it is.`;

const overwritten = (name: string): string => `${name} may have been changed since; it was overwritten.`;

/**
 * Puts `to` in place of `from`, the value the step left, for the fields where they differ and `current`
 * still holds what the step left. The rest of `current` stays. A value that is no object, or is one
 * entity reference (`isRef`), is put back whole.
 */
function merge(
  component: string,
  from: unknown,
  to: unknown,
  current: unknown,
  facts: FieldFacts,
  isRef: boolean,
): Merge {
  if (isRef || !isObject(from) || !isObject(to) || !isObject(current)) {
    const whole = (a: unknown, b: unknown) => compareField(a, b, undefined, '');
    if (whole(from, to) === 'same') return { send: null, notes: [] };
    const held = whole(current, from);
    const name = `\`${component}\``;
    if (held === 'different') return { send: null, notes: [changedSince(name)] };
    return { send: { value: to }, notes: held === 'unknown' && current !== undefined ? [overwritten(name)] : [] };
  }
  const fields = facts.get(component);
  const value: Record<string, unknown> = { ...current };
  const notes: string[] = [];
  let put = false;
  for (const field of new Set([...Object.keys(from), ...Object.keys(to)])) {
    if (compareField(from[field], to[field], fields, field) === 'same') continue;
    const verdict = compareField(current[field], from[field], fields, field);
    const name = `\`${field}\` of \`${component}\``;
    if (verdict === 'different') {
      notes.push(changedSince(name));
      continue;
    }
    // The engine fills nested keys, so a step that sent a partial nested value gets the note although
    // nobody else touched it.
    if (verdict === 'unknown' && current[field] !== undefined) notes.push(overwritten(name));
    put = true;
    if (to[field] === undefined) delete value[field];
    else value[field] = to[field];
  }
  return { send: put ? { value } : null, notes };
}

/** The component `entry` set, as the entity holds it now, respawned ids read as their new ones. */
async function readCurrent(
  call: CallFn,
  entry: SetEntry,
  refs: EntityRefIndex,
  remaps: readonly Remap[],
): Promise<unknown> {
  const body = await call({ method: 'component.get', params: { entity: entry.entity, component: entry.component } });
  let value = (body as { value?: unknown }).value;
  for (const { from, to } of remaps) value = remapRefsAt(value, suffixesOf(refs, entry.component), from, to);
  return value;
}

/**
 * Runs one popped `group` as a single step: sends each member's command in `execOrder` over the
 * indices, and moves the retargeted group onto the opposite stack via `pushBack`.
 *
 * Respawns are the reason this is a state machine rather than a loop of independent calls. The moment
 * a member's reply carries a fresh id, `remap` is applied *before the next member runs* to: the
 * remaining not-yet-executed members (a member's own `entity` or its `Parent` ref may point at the id
 * that just changed), the members already executed (they must re-run against the live id on the
 * opposite stack), and both history stacks. Because the working group `wg` holds the entire group and
 * is remapped whole each time, all three fall out of one `remapGroup` + one `history.remap`.
 *
 * A respawn carries the dead ids of entities that have not respawned yet (a part's instance root, a
 * parent's reference to a child), and the new id exists only once that entity has respawned. So once the
 * group has run, a follow-up `component.set` writes the remapped value of every ref-bearing component of
 * every respawned entry whose remaps changed it.
 *
 * An overwriting `set` is read first and written through {@link merge}. When that read fails without an
 * answer from the engine and nothing has landed, the group goes back where it was (`putBack`).
 *
 * Deleted subtrees are spawned in {@link spawnOrder}, the descendants without their `Parent`, which the
 * follow-up writes. Before the first, the parent of each deleted entity is looked for: without one the
 * group is dropped. When the engine refuses a spawn all the same, what was spawned is destroyed again.
 * A lost connection leaves no way to do that, and the step says so.
 *
 * A rejected call otherwise DROPS the whole group (already popped, never re-stacked, no partial group on the
 * opposite stack) so a stale member — e.g. its entity was destroyed by a running sim — can't wedge
 * the history. Members executed before the failure stay executed; that is accepted (never-wedge > all-or-nothing).
 *
 * History holds only what the editor edited, so a step that respawned anything, failed or not, ends by
 * rewriting the references other live entities hold ({@link repairLiveRefs}); those writes are not recorded.
 */
async function runGroup(
  history: UndoHistory,
  call: CallFn,
  group: UndoEntry[],
  toCommand: (entry: UndoEntry) => Command,
  execOrder: 'reverse' | 'forward',
  pushBack: (group: UndoEntry[]) => void,
  putBack: (group: UndoEntry[]) => void,
): Promise<StepResult> {
  let wg = [...group];
  const remaps: Remap[] = [];
  const refs = history.entityRefs ?? NO_REFS;
  const sentRefs = new Map<number, Map<string, string>>();
  const subtree = execOrder === 'reverse' && isSubtree(group);
  const forward = [...wg.keys()];
  const indices = subtree ? spawnOrder(group) : execOrder === 'reverse' ? forward.reverse() : forward;
  let landed = false;
  const notes: string[] = [];
  const said = (): { notes?: string[] } => (notes.length > 0 ? { notes } : {});
  const failed = (entry: UndoEntry, error: unknown): NonNullable<StepResult> => ({
    ok: false,
    entry,
    error,
    ...(landed ? { landed: true as const } : {}),
    ...(remaps.length > 0 ? { remaps } : {}),
    ...said(),
  });
  // A subtree's spawns may be taken back, so the history learns their ids only once they stand.
  const keep = (): void => {
    if (subtree) for (const { from, to } of remaps) history.remap(from, to);
  };
  const finish = async (result: NonNullable<StepResult>): Promise<StepResult> => {
    const unrestored = await repairLiveRefs(remaps, refs, call);
    return unrestored.length === 0 ? result : { ...result, unrestored };
  };

  // By index into the group, which keeps its order while the ids change.
  const victims = new Set<number>();
  if (subtree) {
    let end = 0;
    for (const cascade of cascades(group)) {
      end += cascade.length;
      victims.add(end - 1);
    }
  }
  for (const i of victims) {
    const victim = wg[i]!;
    const parent = componentsOf(victim)?.Parent as EntityId | undefined;
    if (parent === undefined) continue;
    try {
      if (await isGone(call, parent)) {
        notes.push('This delete can no longer be undone.');
        return failed(victim, new Error('The parent of this entity is gone'));
      }
    } catch (error) {
      // A refusal of the look leaves the spawns to tell.
      if (toDiagnostic(error).code === null) {
        putBack(group);
        return failed(victim, error);
      }
    }
  }

  for (const i of indices) {
    const entry = wg[i]!;
    let command: Command;
    if (entry.kind === 'set' && entry.before !== null) {
      let current: unknown;
      try {
        current = await readCurrent(call, entry, refs, remaps);
      } catch (error) {
        // A refusal is for good (the entity or component is gone); a lost connection is not.
        if (toDiagnostic(error).code === null && !landed) putBack(group);
        return finish(failed(entry, error));
      }
      const [from, to] = execOrder === 'reverse' ? [entry.after, entry.before] : [entry.before, entry.after];
      const isRef = suffixesOf(refs, entry.component).includes('');
      const merged = merge(entry.component, from, to, current, history.fieldFacts, isRef);
      notes.push(...merged.notes);
      if (merged.send === null) continue;
      command = componentSet(entry.entity, entry.component, merged.send.value as object);
    } else if (subtree && !victims.has(i)) {
      command = orphanSpawn(entry);
    } else {
      command = toCommand(entry);
    }
    let body: ResponseBody;
    try {
      body = await call(command);
    } catch (error) {
      if (!subtree) return finish(failed(entry, error));
      if (error instanceof ProtocolError) {
        const { left, theirs } = await takeBack(call, remaps);
        if (theirs) {
          landed = true;
          notes.push('An entity that another client had added went with it.');
        }
        if (left === 0) {
          // A dead parent's id never lives again, so a group kept would block every older step.
          notes.push('This delete can no longer be undone.');
          return { ok: false, entry, error, ...(theirs ? { landed: true as const } : {}), ...said() };
        }
        notes.push(loose(left));
      } else {
        notes.push(loose(remaps.length));
      }
      keep();
      return finish(failed(entry, error));
    }
    landed = true;
    const newId = spawnedEntity(body);
    if (newId !== null) {
      const from = entry.entity;
      const sent = new Map<string, string>();
      const components = componentsOf(entry);
      for (const name of refs.keys()) {
        if (components?.[name] !== undefined) sent.set(name, stringifyWire(components[name]));
      }
      // Left out of the spawn, so written whatever it compares to.
      if (subtree && !victims.has(i) && components?.Parent !== undefined) sent.set('Parent', '');
      sentRefs.set(i, sent);
      wg = remapGroup(wg, refs, from, newId);
      if (!subtree) history.remap(from, newId);
      remaps.push({ from, to: newId });
    }
  }

  keep();
  let orphans = subtree ? group.length - victims.size : 0;
  let refused: { readonly entry: UndoEntry; readonly error: unknown } | null = null;

  // A respawned entity was sent the old ids of entities not yet respawned, whose new ids exist only
  // now, so repair every ref-bearing component the remaps changed after it was sent.
  for (const [i, sent] of sentRefs) {
    const entry = wg[i]!;
    const components = componentsOf(entry);
    for (const [name, before] of [...sent].sort(([x], [y]) => (x < y ? -1 : x > y ? 1 : 0))) {
      const value = components?.[name];
      if (value === undefined || stringifyWire(value) === before) continue;
      try {
        await call(componentSet(entry.entity, name, value as object));
        if (name === 'Parent' && before === '') orphans -= 1;
      } catch (error) {
        if (!subtree) return finish(failed(entry, error));
        // One refusal must not leave the others without their parent.
        if (error instanceof ProtocolError) {
          refused ??= { entry, error };
          continue;
        }
        if (orphans > 0) notes.push(loose(orphans));
        return finish(failed(entry, error));
      }
    }
  }
  if (refused !== null) {
    if (orphans > 0) notes.push(loose(orphans));
    return finish(failed(refused.entry, refused.error));
  }

  pushBack(wg);
  return finish({ ok: true, entries: wg, remaps, ...(landed ? {} : { idle: true as const }), ...said() });
}

/**
 * How a step puts a group on a stack: not at all once the history was cleared, for the group is of the
 * world that went with it.
 */
function unlessCleared(history: UndoHistory): (push: () => void) => void {
  const clearings = history.clearings;
  return (push) => {
    if (history.clearings === clearings) push();
  };
}

/**
 * Undoes the top group: pop it and send each member's {@link inverseCommand} in REVERSE of applied
 * order, then move the retargeted group onto the redo stack. Fresh-id remaps and failure handling
 * are documented on {@link runGroup}.
 */
export async function executeUndo(history: UndoHistory, call: CallFn): Promise<StepResult> {
  const group = history.popUndo();
  if (group === undefined) return null;
  const popped = history.recordedGroups;
  const restack = unlessCleared(history);
  return runGroup(
    history,
    call,
    group,
    inverseCommand,
    'reverse',
    (g) =>
      restack(() => {
        // An edit recorded meanwhile ended the redo branch.
        if (history.recordedGroups === popped) history.pushRedo(g);
      }),
    (g) => restack(() => history.pushUndo(g, history.recordedGroups - popped)),
  );
}

/**
 * Destroys the victims of a delete in applied order, the rest going with each in the engine's order.
 * What the replies list is what the next undo restores: it may hold more than was undone. Refused after
 * the first, what is gone becomes the undo step and the rest stays to redo.
 */
async function redoSubtree(
  call: CallFn,
  group: UndoEntry[],
  pushBack: (group: UndoEntry[]) => void,
  putRest: (group: UndoEntry[]) => void,
): Promise<StepResult> {
  const parts = cascades(group);
  const deleted: UndoEntry[][] = [];
  // A group that was never joined stays so.
  const gone = (): UndoEntry[] => (group.some((e) => e.kind === 'destroy' && e.victim) ? joinDeletes(deleted) : deleted.flat());
  for (const [n, part] of parts.entries()) {
    const victim = part[part.length - 1]!;
    const command = redoCommand(victim);
    let body: ResponseBody;
    try {
      body = await call(command);
    } catch (error) {
      if (n === 0) return { ok: false, entry: victim, error };
      pushBack(gone());
      putRest(parts.slice(n).flat());
      return { ok: false, entry: victim, error, landed: true };
    }
    const listed = mutationToEntries({ command, body });
    deleted.push(listed.length > 0 ? listed : part);
  }
  const entries = gone();
  pushBack(entries);
  return { ok: true, entries, remaps: [] };
}

/**
 * Redoes the top undone group: pop it and send each member's {@link redoCommand} in applied order,
 * then move the retargeted group back onto the undo stack. Mirror of {@link executeUndo} — redoing a
 * spawn respawns and yields a new id just as undoing a destroy does. A delete goes by
 * {@link redoSubtree}.
 */
export async function executeRedo(history: UndoHistory, call: CallFn): Promise<StepResult> {
  const group = history.popRedo();
  if (group === undefined) return null;
  const popped = history.recordedGroups;
  const restack = unlessCleared(history);
  const pushBack = (g: UndoEntry[]): void => restack(() => history.pushUndo(g, history.recordedGroups - popped));
  const pushRest = (g: UndoEntry[]): void =>
    restack(() => {
      if (history.recordedGroups === popped) history.pushRedo(g);
    });
  // One entity too: another client may have put something under it since the undo.
  if (group.every((entry) => entry.kind === 'destroy')) return redoSubtree(call, group, pushBack, pushRest);
  return runGroup(history, call, group, redoCommand, 'forward', pushBack, pushRest);
}
