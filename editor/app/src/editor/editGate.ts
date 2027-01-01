// Every command the main session sends goes through its client's gate, so that an undo step runs
// alone: its reference repair reads the world, then writes whole components, and any other write in
// between would be lost.
//
// The wire takes whole components only, so a later write built from a value read before a respawn
// still carries the dead id. The gate keeps every step's remaps and applies them to what goes out,
// until the world is replaced (ids with generations never come back within one world).

import type { Command } from '@ludion/protocol';
import { ProtocolError, type FullResponse } from '../protocol/client';
import { type EntityRefIndex, remapRefsAt } from './entityRefs';
import type { CallFn, EntityId, Remap } from './undo';

/** The one method `call`, `subscribe` and every sender end in. */
export interface GateClient {
  callFull(command: Command, onRequestId?: (id: number) => void): Promise<FullResponse>;
}

export interface EditGate {
  /**
   * Runs `run` once the writes already sent are answered, after any step queued before it, holding
   * every other write until it settles. `raw` is for the step's own commands, and `send` for one
   * that needs its request id; the remaps the step returns apply to everything sent afterwards.
   * Resolves null without calling `run` when the world was replaced, or a `scene.load` landed,
   * since the step was asked for.
   */
  step<T extends { readonly remaps: readonly Remap[]; readonly refs: EntityRefIndex }>(
    run: (raw: CallFn, send: GateClient['callFull']) => Promise<T>,
  ): Promise<T | null>;
  /** How many edits the engine has refused: those of a step's own commands and of a save are not
   *  counted. */
  refusals(): number;
  /** Whether an edit, a save being none, is sent and not answered, or waits to be sent. */
  pending(): boolean;
  /** Every remap of this world, oldest first. */
  remaps(): readonly Remap[];
}

const HELD = new Set(['component.set', 'component.remove', 'map.spawn', 'scene.load', 'scene.save', 'engine.restore', 'checkpoint.restore']);

/** Whether a command writes the world or its file, and so waits for a running step. */
export function isMutation(method: string): boolean {
  return (
    HELD.has(method) ||
    method.startsWith('entity.') ||
    (method.startsWith('prefab.') && method !== 'prefab.overrides')
  );
}

/** A mutation that changes what a save would write. A save has words of its own when it is refused. */
const isEdit = (method: string): boolean => method !== 'scene.save' && isMutation(method);

/** Commands that advance the sim: one that overtook a held save would put played ticks in the file. */
const TICKS = new Set(['sim.resume', 'sim.step', 'sequence.seek']);

/** Params that name the entity a command acts on. */
const TARGETS = ['entity', 'parent', 'instance'];

function isEntity(value: unknown, id: EntityId): boolean {
  const v = value as Partial<EntityId> | null | undefined;
  return v?.index === id.index && v.generation === id.generation;
}

/** Edits copies in place, so that every field goes out, known here or not. */
function rewrite(command: Command, remaps: readonly Remap[], refs: EntityRefIndex): Command {
  if (remaps.length === 0 || !('params' in command) || command.params === undefined) return command;
  const params = { ...command.params };
  let changed = false;
  const put = (key: string, value: unknown): void => {
    if (value === Reflect.get(params, key)) return;
    Reflect.set(params, key, value);
    changed = true;
  };
  for (const { from, to } of remaps) {
    for (const key of TARGETS) {
      if (isEntity(Reflect.get(params, key), from)) put(key, { index: to.index, generation: to.generation });
    }
    if (command.method === 'component.set') {
      const suffixes = refs.get(command.params.component);
      if (suffixes !== undefined) put('value', remapRefsAt(Reflect.get(params, 'value'), suffixes, from, to));
    } else if (command.method === 'entity.spawn') {
      let components: Record<string, unknown> | undefined = Reflect.get(params, 'components');
      for (const [name, suffixes] of refs) {
        const value = components?.[name];
        if (value === undefined) continue;
        const next = remapRefsAt(value, suffixes, from, to);
        if (next !== value) components = { ...components, [name]: next };
      }
      put('components', components);
    }
  }
  if (!changed) return command;
  const out = { ...command };
  Reflect.set(out, 'params', params);
  return out;
}

type Item =
  | {
      readonly kind: 'send';
      readonly command: Command;
      readonly onRequestId: ((id: number) => void) | undefined;
      /** Null for a command that applies to any world. */
      readonly world: number | null;
      readonly resolve: (reply: FullResponse) => void;
      readonly reject: (error: unknown) => void;
    }
  | { readonly kind: 'step'; readonly start: () => Promise<void> };

const REPLACED = 'The scene was replaced while this change waited for an undo or redo. It was not sent.';

function createGate(send: GateClient['callFull'], epoch: () => number, loaded: () => void) {
  const queue: Item[] = [];
  const inflight = new Set<Promise<unknown>>();
  let busy = false;
  let world = epoch();
  let remaps: Remap[] = [];
  let refs: EntityRefIndex = new Map();
  let refused = 0;
  /** Edits sent and not answered. */
  let unanswered = 0;
  /** Bumped by a `scene.load` that landed, ahead of the event that moves `epoch`. */
  let loads = 0;

  const current = (): number => {
    if (epoch() !== world) {
      world = epoch();
      remaps = [];
    }
    return world;
  };
  const stamp = (): number => current() + loads;

  const forward: GateClient['callFull'] = (command, onRequestId) => {
    current();
    const reply = send(rewrite(command, remaps, refs), onRequestId);
    const edit = isEdit(command.method);
    if (edit) unanswered += 1;
    const settled: Promise<unknown> = reply
      .then(
        () => {
          if (command.method === 'scene.load') {
            remaps = [];
            loads += 1;
            // Before `scene.changed`, so that no step runs the old world's history on the new one.
            loaded();
          }
        },
        (error: unknown) => {
          if (error instanceof ProtocolError && edit) refused += 1;
        },
      )
      .finally(() => {
        inflight.delete(settled);
        if (edit) unanswered -= 1;
      });
    inflight.add(settled);
    return reply;
  };

  const pump = async (): Promise<void> => {
    busy = true;
    for (let item = queue.shift(); item !== undefined; item = queue.shift()) {
      if (item.kind === 'step') {
        await item.start();
      } else if (item.world !== null && item.world !== stamp()) {
        item.reject(new Error(REPLACED));
      } else {
        const reply = forward(item.command, item.onRequestId);
        reply.then(item.resolve, item.reject);
        // What waits behind a load was built for the world it replaces.
        if (item.command.method === 'scene.load') await reply.catch(() => {});
      }
    }
    busy = false;
  };

  const callFull: GateClient['callFull'] = (command, onRequestId) => {
    const writes = isMutation(command.method);
    // A pause is only held to stay behind a resume.
    const held =
      writes ||
      TICKS.has(command.method) ||
      (command.method === 'sim.pause' && queue.some((i) => i.kind === 'send' && i.command.method === 'sim.resume'));
    if (!held) return send(command, onRequestId);
    if (!busy) return writes ? forward(command, onRequestId) : send(command, onRequestId);
    return new Promise((resolve, reject) => {
      queue.push({ kind: 'send', command, onRequestId, world: writes ? stamp() : null, resolve, reject });
    });
  };

  const raw: CallFn = async (command) => (await send(command)).body;

  const gate: EditGate = {
    step(run) {
      return new Promise((resolve, reject) => {
        const asked = stamp();
        const start = async (): Promise<void> => {
          try {
            if (inflight.size > 0) {
              await Promise.all(inflight);
              // The senders' own handlers record those writes before the step reads the history.
              await new Promise((done) => setTimeout(done, 0));
            }
            if (stamp() !== asked) {
              resolve(null);
              return;
            }
            const before = current();
            const out = await run(raw, send);
            if (current() === before && out.remaps.length > 0) {
              remaps = [...remaps, ...out.remaps];
              refs = out.refs;
            }
            resolve(out);
          } catch (error) {
            reject(error);
          }
        };
        queue.push({ kind: 'step', start });
        if (!busy) void pump();
      });
    },
    refusals: () => refused,
    pending: () => unanswered > 0 || queue.some((item) => item.kind === 'send' && isEdit(item.command.method)),
    remaps() {
      current();
      return remaps;
    },
  };
  return { gate, callFull };
}

const gates = new WeakMap<object, EditGate>();

/** Puts `client` behind a gate of its own; `epoch` moves whenever the world is replaced, and
 *  `loaded` runs when a `scene.load` of this client is answered. */
export function gateClient<C extends GateClient>(client: C, epoch: () => number, loaded: () => void): C {
  const { gate, callFull } = createGate(client.callFull.bind(client), epoch, loaded);
  client.callFull = callFull;
  gates.set(client, gate);
  return client;
}

export function gateFor(client: object): EditGate {
  const gate = gates.get(client);
  if (gate === undefined) throw new Error('this client has no edit gate');
  return gate;
}
