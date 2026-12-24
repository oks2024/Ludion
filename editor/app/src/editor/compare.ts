// Hold-to-compare: press a row's toggle and the frame shows what it looks like without that
// contribution; release and the exact prior value comes back.
//
// WHY THE ENGINE'S OWN A/B IS NOT ENOUGH. Every look verdict in the post-process arc was reached by
// comparison — `render --sweep` renders a contact sheet, `image-stats` scores defects. Both are
// offline instruments over a still frame. What a human directing a look live needs is the same
// comparison against the moving scene they are judging, which means writing the neutral value and
// then taking it back.
//
// RESTORE IS FROM THE CAPTURE, NEVER FROM A RECOMPUTATION. The Art Director plan's decision 7 turns
// on this: the release writes back the object captured at the press, so the round trip is net-zero
// *by construction* and a compare is therefore neither a mutation nor an undo entry. Recomputing the
// prior value — re-fetching it, or re-deriving it from the neutral patch — would make correctness a
// property of two code paths agreeing, and the session these tabs live in is SHARED with the Level
// Designer, where a `scene.save` from the other tab would persist whatever a comparison had left
// behind. So: one captured object in, the same values out.
//
// AND THE CAPTURE IS ISOLATED IN BOTH DIRECTIONS. It is cloned on the way in, so a caller that keeps
// editing the value it passed cannot rewrite history, and cloned on the way out, so a caller that
// mutates the restore patch cannot corrupt a session it might still hold.
//
// THE ABSENT COMPONENT IS A REAL CASE. The global-look singletons are opt-in and mostly unauthored:
// most scenes carry no `PostProcess`, and two of its shipped defaults are live — `exposure` at `1.3`
// and `dither` on — so comparing them is exactly as meaningful there. Pressing materializes a
// component carrying only the neutralized fields, and releasing removes it again: `component.remove`
// is the honest inverse of a fresh insert, the same rule `undo.ts` encodes for a `set` with no
// `before`.
//
// THE NEUTRAL IS THE CALLER'S. This module knows nothing about which component it is holding or what
// "off" means for it — the Art Director derives its neutral from the effect chain, the Lighter holds
// one `GiVolume` field at a time — so both arrive here as a plain patch and a component name. An
// empty patch means the caller had nothing to neutralize, and the press is refused rather than
// writing the value back to itself.
//
// Pure: no React — the reducer returns the commands and the caller sends them (see compare.test.ts);
// `CompareHolds` sends a retry over the link it is handed.

import type { Command, ResponseBody } from '@ludion/protocol';
import { ProtocolError } from '../protocol/client';
import { componentSet, entityRef } from '../protocol/commands';
import { isNewEngine } from '../shell/session';
import { type EntityRefIndex, remapRefsAt } from './entityRefs';
import type { EntityId, Remap } from './undo';

/** A JSON value as the compared components carry them: scalars, a closed enum's string, and the
 *  fixed triples. */
type JsonValue = number | boolean | string | null | readonly JsonValue[];

/** Deep-copies a component value so a session's capture shares no object with anything the caller
 *  holds. These components are scalars and fixed triples, so this is total over what can arrive. */
function cloneJson(value: unknown): unknown {
  if (Array.isArray(value)) {
    return value.map(cloneJson);
  }
  if (typeof value === 'object' && value !== null) {
    const out: Record<string, unknown> = {};
    for (const [key, element] of Object.entries(value as Record<string, unknown>)) {
      out[key] = cloneJson(element);
    }
    return out;
  }
  return value as JsonValue;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/** A comparison in progress: the component held, the entity it is held on, and the value to put back.
 *  `captured` is `null` when the entity carried no such component at the press — the release removes
 *  the component rather than restoring a value. `label` is the caller's own name for the row being
 *  held, carried so a view can tell which of several toggles owns the session. */
export interface CompareSession {
  readonly component: string;
  readonly label: string;
  readonly entity: EntityId;
  readonly captured: Readonly<Record<string, unknown>> | null;
  /** The fields the press wrote. */
  readonly neutral: Readonly<Record<string, unknown>>;
  /** The component as the press created it, when it was absent and could be read back. */
  created?: unknown;
}

/**
 * One wire write a comparison needs, with the two flags that make the caller dumb.
 *
 * `undoable` and `dirties` are `false` on *both* ends and always will be: a press and its release
 * cancel exactly, so recording either would put a no-op on the undo stack and mark a shared session
 * dirty for a change that did not happen.
 */
export interface ComparePatch {
  readonly command: Command;
  readonly undoable: false;
  readonly dirties: false;
}

/** The press: the session to hold and the write that neutralizes the row. */
export interface CompareStart {
  readonly session: CompareSession;
  readonly patch: ComparePatch;
}

function setPatch(component: string, entity: EntityId, value: Record<string, unknown>): ComparePatch {
  return {
    command: componentSet(entity, component, value),
    undoable: false,
    dirties: false,
  };
}

function removePatch(component: string, entity: EntityId): ComparePatch {
  return {
    command: { method: 'component.remove', params: { entity, component } },
    undoable: false,
    dirties: false,
  };
}

/**
 * Presses hold-to-compare on `component`.
 *
 * `current` is the entity's live value of it, or `null` when it carries none; `neutral` is the
 * partial value that switches the compared contribution off. Returns the session to keep until the
 * release and the write that applies it — the neutral's fields over a copy of everything else,
 * because `component.set` takes the whole component and never a patch.
 *
 * `null` when `neutral` is empty, i.e. the caller has nothing to neutralize (the Art Director's
 * tonemap: every operator is a curve, so there is no "without it" to show), so a view can offer the
 * toggle only where it means something.
 */
export function beginCompare(
  component: string,
  entity: EntityId,
  current: Readonly<Record<string, unknown>> | null,
  neutral: Readonly<Record<string, unknown>>,
  label = '',
): CompareStart | null {
  if (Object.keys(neutral).length === 0) {
    return null;
  }
  const captured = isRecord(current) ? (cloneJson(current) as Record<string, unknown>) : null;
  const value: Record<string, unknown> = { ...(cloneJson(captured ?? {}) as Record<string, unknown>) };
  for (const [name, off] of Object.entries(neutral)) {
    value[name] = cloneJson(off);
  }
  const written = cloneJson(neutral) as Record<string, unknown>;
  return { session: { component, label, entity, captured, neutral: written }, patch: setPatch(component, entity, value) };
}

/**
 * Releases the comparison: the write that puts the captured state back, byte for byte.
 *
 * Reads nothing but the session — no field table, no defaults, no re-fetch — which is what makes the
 * round trip net-zero rather than merely intended to be. A capture of `null` (the component was
 * absent at the press) releases as a `component.remove`, undoing the materialization the press did.
 */
export function endCompare(session: CompareSession): ComparePatch {
  if (session.captured === null) {
    return removePatch(session.component, session.entity);
  }
  return setPatch(session.component, session.entity, cloneJson(session.captured) as Record<string, unknown>);
}

/** The value a release restores, as data rather than as a command — for a caller that wants to show
 *  it, or to assert the round trip. `null` means the release removes the component. */
export function restoredValue(session: CompareSession): Record<string, unknown> | null {
  return session.captured === null ? null : (cloneJson(session.captured) as Record<string, unknown>);
}

/** The connection a retry is sent over. */
export interface EngineLink {
  readonly url: string | null;
  readonly callFull: (command: Command) => Promise<{ readonly body: ResponseBody; readonly frame: number | null }>;
}

const UNKNOWN_ENTITY = 'L0002';
const COMPONENT_ABSENT = 'L3006';

function sameJson(a: unknown, b: unknown): boolean {
  if (Array.isArray(a)) {
    return Array.isArray(b) && a.length === b.length && a.every((element, i) => sameJson(element, b[i]));
  }
  if (isRecord(a)) {
    return (
      isRecord(b) &&
      Object.keys(a).length === Object.keys(b).length &&
      Object.keys(a).every((key) => sameJson(a[key], b[key]))
    );
  }
  return a === b;
}

async function readComponent(call: EngineLink['callFull'], session: CompareSession): Promise<Record<string, unknown>> {
  const { entity, component } = session;
  const { body } = await call({ method: 'component.get', params: { entity: entityRef(entity), component } });
  const value = (body as { value?: unknown }).value;
  if (!isRecord(value)) {
    throw new Error(`component.get answered no value for ${component}`);
  }
  return value;
}

/** Puts back the compared fields that still hold the neutral value, leaving any other edit. */
async function putBack(session: CompareSession, call: EngineLink['callFull'], wanted: () => boolean): Promise<void> {
  const { entity, component, captured, neutral, created } = session;
  try {
    const live = await readComponent(call, session);
    const held = Object.keys(neutral).filter((name) => sameJson(live[name], neutral[name]));
    if (held.length === 0 || !wanted()) {
      return;
    }
    if (captured === null && sameJson(live, created)) {
      await call(removePatch(component, entity).command);
      return;
    }
    // A field left out takes the engine's default, which is what an absent component ran with.
    const value = { ...live };
    for (const name of held) {
      if (captured !== null && name in captured) {
        value[name] = cloneJson(captured[name]);
      } else {
        delete value[name];
      }
    }
    await call(setPatch(component, entity, value).command);
  } catch (error) {
    // The entity or the component is gone: there is nothing to put back.
    if (error instanceof ProtocolError && (error.code === UNKNOWN_ENTITY || error.code === COMPONENT_ABSENT)) {
      return;
    }
    throw error;
  }
}

/**
 * The comparisons the views are holding, for a caller that must see the authored values back first.
 *
 * A failed restore leaves the neutral value in the engine, so its record is kept until it has been
 * put back, the entity is gone or the world is replaced; until then `settle` rejects. After a change
 * of client nothing is sent before the engine has answered that it is the same one.
 */
export class CompareHolds {
  private readonly releasers = new Set<() => void>();
  private readonly running = new Set<Promise<unknown>>();
  private failed: CompareSession[] = [];
  private link: EngineLink | null = null;
  private url: string | null = null;
  /** Set while the engine behind `link` may not be the one holding the neutral values. */
  private doubt: { readonly since: number | null } | null = null;
  /** Respawns of this world, which a kept record follows before it is sent. */
  private remaps: (Remap & { readonly refs: EntityRefIndex })[] = [];
  /** Counts clears, so that a restore from before one records nothing. */
  private cleared = 0;
  private draining: Promise<void> = Promise.resolve();

  /** A view's release of whatever it holds; it must send its restore through `restore`. */
  register(release: () => void): () => void {
    this.releasers.add(release);
    return () => this.releasers.delete(release);
  }

  /** An undo or redo brought entities back under new ids. */
  remap(remaps: readonly Remap[], refs: EntityRefIndex): void {
    this.remaps.push(...remaps.map((r) => ({ ...r, refs })));
  }

  private follow(session: CompareSession): CompareSession {
    return this.remaps.reduce((record, { from, to, refs }) => {
      const same = record.entity.index === from.index && record.entity.generation === from.generation;
      const suffixes = refs.get(record.component) ?? [];
      const moved = (value: unknown): unknown => remapRefsAt(value, suffixes, from, to);
      return {
        ...record,
        entity: same ? to : record.entity,
        captured: record.captured === null ? null : (moved(record.captured) as Record<string, unknown>),
        created: record.created === undefined ? undefined : moved(record.created),
      };
    }, session);
  }

  connect(link: EngineLink | null, lastFrame: number | null): void {
    if (link !== null) {
      if (this.url !== null && link.url !== this.url) {
        this.clear();
      }
      this.url = link.url;
    }
    this.link = link;
    const held = this.failed.length + this.running.size > 0;
    if (!held) {
      // With no record to follow them, they may be a game's that has since restarted.
      this.remaps = [];
    }
    this.doubt = held ? { since: this.doubt?.since ?? lastFrame } : null;
  }

  /** Reads back a component the press created, so that a retry can tell whether it was edited. */
  async pressed(session: CompareSession, call: (command: Command) => ReturnType<EngineLink['callFull']>): Promise<void> {
    if (session.captured !== null) {
      return;
    }
    try {
      session.created = await readComponent(call, session);
    } catch {
      // Unread: a retry then keeps the component and puts back its fields only.
    }
  }

  restore(session: CompareSession, send: () => Promise<unknown>): Promise<unknown> {
    if (this.doubt !== null) {
      this.failed.push(session);
      this.retry().catch(() => {});
      return Promise.resolve();
    }
    const epoch = this.cleared;
    const sent = send();
    const tracked: Promise<unknown> = sent
      .catch(() => {
        if (epoch === this.cleared) {
          this.failed.push(session);
        }
      })
      .finally(() => this.running.delete(tracked));
    this.running.add(tracked);
    return sent;
  }

  /** Sends the failed restores again, one drain at a time. */
  retry(): Promise<void> {
    const next = this.draining.catch(() => {}).then(() => this.drain());
    this.draining = next;
    return next;
  }

  private async drain(): Promise<void> {
    await Promise.all(this.running);
    const first = this.failed.at(-1);
    if (first === undefined) {
      return;
    }
    const link = this.link;
    // Whatever is pending belongs to this world; a replacement ends the drain.
    const world = this.cleared;
    // Set while a put-back is what can fail, which a hand edit gets round.
    let sending: CompareSession | null = null;
    try {
      if (link === null) {
        throw new Error('the game is not connected');
      }
      const doubt = this.doubt;
      if (doubt !== null) {
        const { frame } = await link.callFull({ method: 'sim.hash' });
        if (frame === null || this.link !== link) {
          throw new Error('the game has not answered yet');
        }
        this.doubt = null;
        if (isNewEngine(doubt.since, frame)) {
          this.clear();
          return;
        }
      }
      // Newest first: a later press captured what an earlier one had left.
      for (const session of [...this.failed].reverse()) {
        if (world !== this.cleared) {
          return;
        }
        sending = session;
        await putBack(this.follow(session), link.callFull, () => world === this.cleared);
        this.failed = this.failed.filter((other) => other !== session);
      }
    } catch (error) {
      if (world !== this.cleared) {
        return;
      }
      const name = (sending ?? first).component;
      const why = error instanceof Error ? error.message : String(error);
      const byHand =
        sending === null
          ? ''
          : `Setting ${name} ${Object.keys(sending.neutral).join(' and ')} by hand to another value frees the save. `;
      throw new Error(
        `Could not put ${name} back after a comparison: ${why}. Nothing was saved. ${byHand}Reloading the scene gives it up.`,
      );
    }
  }

  async settle(): Promise<void> {
    for (const release of this.releasers) {
      release();
    }
    await this.retry();
  }

  /** The world was replaced: there is nothing left to restore into. */
  clear(): void {
    this.cleared += 1;
    this.failed = [];
    this.remaps = [];
  }
}
