import type { Command, ResponseBody } from '@ludion/protocol';
import { describe, expect, it } from 'vitest';
import {
  type CallFn,
  type EntityId,
  type UndoEntry,
  UNDO_LIMIT,
  UndoHistory,
  joinDeletes,
  executeRedo,
  executeUndo,
  PRESENTATION_BASE,
  inverseCommand,
  redoCommand,
  respawnCommand,
  stepDiagnostic,
} from './undo';
import { ProtocolError } from '../protocol/client';
import { runUndoStep } from './undoStep';
import { mutationToEntries } from './mutations';
import { spawnEntries } from './prefab-place';

const CORE_REFS = new Map([
  ['Parent', ['']],
  ['PrefabInstance', ['/root']],
]);

// --- test helpers ------------------------------------------------------------------------------

/**
 * A recording `CallFn`: remembers every edit sent and returns whatever `respond` yields. A read is not
 * an edit: the repair's is not recorded, and finds no entity unless `respond` answers it, and the one
 * before a `set` is answered here, with a component that shows no other client's change. With
 * `reads`, that one goes to `respond` as an edit does.
 */
function recordingCaller(
  respond: (cmd: Command) => ResponseBody | Promise<ResponseBody>,
  { reads = false }: { reads?: boolean } = {},
): {
  call: CallFn;
  calls: Command[];
} {
  const calls: Command[] = [];
  const call: CallFn = async (cmd) => {
    if (!reads && methodOf(cmd) === 'component.get') {
      return { kind: 'component_value', value: {} } as unknown as ResponseBody;
    }
    const read = methodOf(cmd) === 'query.entities';
    if (!read) calls.push(cmd);
    const body = await respond(cmd);
    return read && body === ACK ? ({ kind: 'query_result', entities: [] } as unknown as ResponseBody) : body;
  };
  return { call, calls };
}

const ACK = { kind: 'ack' } as ResponseBody;

/** A `spawned` reply carrying the fresh id the ECS handed back. */
function spawned(entity: EntityId): ResponseBody {
  return { kind: 'spawned', entity } as ResponseBody;
}

/** The `method` of a recorded command (the discriminant). */
function methodOf(cmd: Command): string {
  return (cmd as { method: string }).method;
}

/** The `params` of a recorded command, read structurally past the index-signature. */
function paramsOf(cmd: Command): {
  entity?: EntityId;
  component?: string;
  value?: unknown;
  components?: Record<string, unknown>;
} {
  return (cmd as { params: { entity?: EntityId; component?: string; value?: unknown; components?: Record<string, unknown> } }).params;
}

const E = (index: number, generation: number): EntityId => ({ index, generation });

// --- command derivation ------------------------------------------------------------------------

describe('inverseCommand', () => {
  it('inverts a fresh-insert set (before === null) with component.remove', () => {
    const entry: UndoEntry = { kind: 'set', entity: E(1, 0), component: 'Sprite', before: null, after: { tint: 1 } };
    const cmd = inverseCommand(entry);
    expect(methodOf(cmd)).toBe('component.remove');
    expect(paramsOf(cmd)).toEqual({ entity: E(1, 0), component: 'Sprite' });
  });

  it('inverts an overwriting set with a restoring component.set of the before value', () => {
    const entry: UndoEntry = { kind: 'set', entity: E(2, 0), component: 'Transform', before: { x: 1 }, after: { x: 9 } };
    const cmd = inverseCommand(entry);
    expect(methodOf(cmd)).toBe('component.set');
    expect(paramsOf(cmd)).toEqual({ entity: E(2, 0), component: 'Transform', value: { x: 1 } });
  });

  it('inverts a remove with a restoring component.set of the before value', () => {
    const entry: UndoEntry = { kind: 'remove', entity: E(3, 0), component: 'Light', before: { lux: 5 } };
    const cmd = inverseCommand(entry);
    expect(methodOf(cmd)).toBe('component.set');
    expect(paramsOf(cmd)).toEqual({ entity: E(3, 0), component: 'Light', value: { lux: 5 } });
  });

  it('inverts a destroy with entity.spawn of the captured components (Name left in the map)', () => {
    const components = { Name: 'crate', Transform: { x: 4 } };
    const entry: UndoEntry = { kind: 'destroy', entity: E(4, 0), components };
    const cmd = inverseCommand(entry);
    expect(methodOf(cmd)).toBe('entity.spawn');
    expect(paramsOf(cmd)).toEqual({ components });
  });

  it('inverts a spawn with entity.destroy of the entity', () => {
    const entry: UndoEntry = { kind: 'spawn', entity: E(5, 0), components: { Transform: {} } };
    const cmd = inverseCommand(entry);
    expect(methodOf(cmd)).toBe('entity.destroy');
    expect(paramsOf(cmd)).toEqual({ entity: E(5, 0) });
  });
});

describe('redoCommand', () => {
  it('re-applies a set forward with the after value', () => {
    const entry: UndoEntry = { kind: 'set', entity: E(1, 0), component: 'Transform', before: { x: 1 }, after: { x: 9 } };
    const cmd = redoCommand(entry);
    expect(methodOf(cmd)).toBe('component.set');
    expect(paramsOf(cmd)).toEqual({ entity: E(1, 0), component: 'Transform', value: { x: 9 } });
  });

  it('re-applies a fresh-insert set forward with the after value (still component.set)', () => {
    const entry: UndoEntry = { kind: 'set', entity: E(1, 0), component: 'Sprite', before: null, after: { tint: 2 } };
    const cmd = redoCommand(entry);
    expect(methodOf(cmd)).toBe('component.set');
    expect(paramsOf(cmd)).toEqual({ entity: E(1, 0), component: 'Sprite', value: { tint: 2 } });
  });

  it('re-applies a remove forward with component.remove', () => {
    const entry: UndoEntry = { kind: 'remove', entity: E(3, 0), component: 'Light', before: { lux: 5 } };
    const cmd = redoCommand(entry);
    expect(methodOf(cmd)).toBe('component.remove');
    expect(paramsOf(cmd)).toEqual({ entity: E(3, 0), component: 'Light' });
  });

  it('re-applies a destroy forward with entity.destroy', () => {
    const entry: UndoEntry = { kind: 'destroy', entity: E(4, 0), components: { Name: 'crate' } };
    const cmd = redoCommand(entry);
    expect(methodOf(cmd)).toBe('entity.destroy');
    expect(paramsOf(cmd)).toEqual({ entity: E(4, 0) });
  });

  it('re-applies a spawn forward with entity.spawn of the captured components', () => {
    const components = { Transform: { x: 0 } };
    const entry: UndoEntry = { kind: 'spawn', entity: E(5, 0), components };
    const cmd = redoCommand(entry);
    expect(methodOf(cmd)).toBe('entity.spawn');
    expect(paramsOf(cmd)).toEqual({ components });
  });
});

// --- reparent entries ----------------------------------------------------------------------------

describe('reparent entries', () => {
  const reparent: UndoEntry = { kind: 'reparent', entity: E(1, 0), before: E(7, 0), after: null };
  const reparentParams = (cmd: Command): unknown => (cmd as { params: unknown }).params;

  it('inverts to entity.reparent back to the old parent, keeping local', () => {
    const cmd = inverseCommand(reparent);
    expect(methodOf(cmd)).toBe('entity.reparent');
    expect(reparentParams(cmd)).toEqual({ entity: E(1, 0), parent: E(7, 0), keep: 'local' });
  });

  it('redoes to entity.reparent onto the new parent (null = root), keeping local', () => {
    const cmd = redoCommand(reparent);
    expect(methodOf(cmd)).toBe('entity.reparent');
    expect(reparentParams(cmd)).toEqual({ entity: E(1, 0), parent: null, keep: 'local' });
  });

  it('remap rewrites the entity and both parent refs', async () => {
    const h = new UndoHistory();
    h.push({ kind: 'reparent', entity: E(1, 0), before: E(7, 0), after: E(7, 0) });
    h.remap(E(7, 0), E(9, 1));
    const { call, calls } = recordingCaller(() => ACK);
    await executeUndo(h, call);
    expect(reparentParams(calls[0]!)).toEqual({ entity: E(1, 0), parent: E(9, 1), keep: 'local' });
  });

  it('a [reparent, set Transform] group restores the exact bits both ways, in order', async () => {
    const h = new UndoHistory();
    h.pushGroup([
      reparent,
      { kind: 'set', entity: E(1, 0), component: 'Transform', before: { t: 'old' }, after: { t: 'new' } },
    ]);
    const { call, calls } = recordingCaller(() => ACK);

    await executeUndo(h, call);
    expect(calls.map(methodOf)).toEqual(['component.set', 'entity.reparent']);
    expect(paramsOf(calls[0]!).value).toEqual({ t: 'old' });
    expect(reparentParams(calls[1]!)).toEqual({ entity: E(1, 0), parent: E(7, 0), keep: 'local' });

    calls.length = 0;
    await executeRedo(h, call);
    expect(calls.map(methodOf)).toEqual(['entity.reparent', 'component.set']);
    expect(reparentParams(calls[0]!)).toEqual({ entity: E(1, 0), parent: null, keep: 'local' });
    expect(paramsOf(calls[1]!).value).toEqual({ t: 'new' });
  });
});

// --- UndoHistory stack semantics ---------------------------------------------------------------

describe('UndoHistory', () => {
  it('starts empty', () => {
    const h = new UndoHistory();
    expect(h.canUndo).toBe(false);
    expect(h.canRedo).toBe(false);
  });

  it('push makes an entry undoable', () => {
    const h = new UndoHistory();
    h.push({ kind: 'remove', entity: E(1, 0), component: 'X', before: {} });
    expect(h.canUndo).toBe(true);
    expect(h.canRedo).toBe(false);
  });

  it('clear empties both stacks', async () => {
    const h = new UndoHistory();
    h.push({ kind: 'set', entity: E(1, 0), component: 'X', before: { a: 0 }, after: { a: 1 } });
    const { call } = recordingCaller(() => ACK);
    await executeUndo(h, call); // moves the entry to the redo stack
    expect(h.canRedo).toBe(true);
    h.clear();
    expect(h.canUndo).toBe(false);
    expect(h.canRedo).toBe(false);
  });
});

describe('executeUndo / executeRedo — nothing to do', () => {
  it('returns null when the undo stack is empty', async () => {
    const h = new UndoHistory();
    const { call, calls } = recordingCaller(() => ACK);
    expect(await executeUndo(h, call)).toBeNull();
    expect(calls).toHaveLength(0);
  });

  it('returns null when the redo stack is empty', async () => {
    const h = new UndoHistory();
    const { call, calls } = recordingCaller(() => ACK);
    expect(await executeRedo(h, call)).toBeNull();
    expect(calls).toHaveLength(0);
  });
});

describe('push clears the redo branch', () => {
  it('drops any redo entry when a new edit is recorded', async () => {
    const h = new UndoHistory();
    h.push({ kind: 'set', entity: E(1, 0), component: 'X', before: { a: 0 }, after: { a: 1 } });
    const { call } = recordingCaller(() => ACK);
    await executeUndo(h, call);
    expect(h.canRedo).toBe(true);
    h.push({ kind: 'set', entity: E(2, 0), component: 'Y', before: { b: 0 }, after: { b: 1 } });
    expect(h.canRedo).toBe(false);
    expect(h.canUndo).toBe(true);
  });
});

describe('undo → redo round-trip', () => {
  it('restores canUndo/canRedo across a full cycle and re-sends the forward command', async () => {
    const h = new UndoHistory();
    h.push({ kind: 'set', entity: E(7, 0), component: 'Transform', before: { x: 1 }, after: { x: 5 } });

    const { call, calls } = recordingCaller(() => ACK);

    const undo = await executeUndo(h, call);
    expect(undo).toEqual({ ok: true, entries: [expect.objectContaining({ kind: 'set' })], remaps: [] });
    expect(h.canUndo).toBe(false);
    expect(h.canRedo).toBe(true);
    expect(methodOf(calls[0]!)).toBe('component.set');
    expect(paramsOf(calls[0]!).value).toEqual({ x: 1 }); // undo sends the BEFORE value

    const redo = await executeRedo(h, call);
    expect(redo).toEqual({ ok: true, entries: [expect.objectContaining({ kind: 'set' })], remaps: [] });
    expect(h.canUndo).toBe(true);
    expect(h.canRedo).toBe(false);
    expect(methodOf(calls[1]!)).toBe('component.set');
    expect(paramsOf(calls[1]!).value).toEqual({ x: 5 }); // redo sends the AFTER value
  });
});

// --- structural change: destroy → undo → respawn → id remap ------------------------------------

describe('destroy → undo respawns and remaps references', () => {
  it('rewrites OTHER entries on both stacks and retargets subsequent undo at the NEW id', async () => {
    const old = E(5, 0);
    const fresh = E(9, 1); // ECS hands back a brand-new index+generation
    const components = { Name: 'crate', Transform: { x: 3 } };

    const h = new UndoHistory();
    // An earlier edit to the same entity sits UNDER the destroy on the undo stack.
    h.push({ kind: 'set', entity: old, component: 'Transform', before: { x: 1 }, after: { x: 3 } });
    h.push({ kind: 'destroy', entity: old, components });

    const { call, calls } = recordingCaller((cmd) =>
      methodOf(cmd) === 'entity.spawn' ? spawned(fresh) : ACK,
    );

    // Undo the destroy -> respawn -> fresh id, remap reported.
    const undoDestroy = await executeUndo(h, call);
    expect(methodOf(calls[0]!)).toBe('entity.spawn');
    expect(paramsOf(calls[0]!).components).toEqual(components);
    expect(undoDestroy).toEqual({
      ok: true,
      entries: [{ kind: 'destroy', entity: fresh, components }],
      remaps: [{ from: old, to: fresh }],
    });

    // The earlier `set` entry still under the undo stack was remapped onto the new id.
    const undoSet = await executeUndo(h, call);
    expect(undoSet).toEqual({
      ok: true,
      entries: [expect.objectContaining({ kind: 'set', entity: fresh })],
      remaps: [],
    });
    expect(methodOf(calls[1]!)).toBe('component.set');
    expect(paramsOf(calls[1]!).entity).toEqual(fresh); // targets the NEW id, not old
  });

  it('redo of the respawned destroy targets the new id (not the original)', async () => {
    const old = E(5, 0);
    const fresh = E(9, 1);
    const components = { Name: 'crate' };

    const h = new UndoHistory();
    h.push({ kind: 'destroy', entity: old, components });

    const { call, calls } = recordingCaller((cmd) =>
      methodOf(cmd) === 'entity.spawn' ? spawned(fresh) : ACK,
    );

    await executeUndo(h, call); // respawn -> destroy entry now carries `fresh`, sits on redo stack

    const redo = await executeRedo(h, call);
    expect(redo).toEqual({ ok: true, entries: [{ kind: 'destroy', entity: fresh, components }], remaps: [] });
    expect(methodOf(calls[1]!)).toBe('entity.destroy');
    expect(paramsOf(calls[1]!).entity).toEqual(fresh); // re-destroys the NEW id
    expect(paramsOf(calls[1]!).entity).not.toEqual(old);
  });
});

// --- redo of a spawn also yields a fresh id ----------------------------------------------------

describe('redo of a spawn respawns with a fresh id', () => {
  it('remaps and retargets just like undo-of-destroy', async () => {
    const old = E(2, 0);
    const fresh = E(11, 3);
    const components = { Transform: { x: 0 } };

    const h = new UndoHistory();
    h.push({ kind: 'spawn', entity: old, components });

    const { call, calls } = recordingCaller((cmd) =>
      methodOf(cmd) === 'entity.spawn' ? spawned(fresh) : ACK,
    );

    // Undo the spawn -> entity.destroy(old), moves onto redo stack unchanged.
    const undo = await executeUndo(h, call);
    expect(methodOf(calls[0]!)).toBe('entity.destroy');
    expect(undo).toEqual({ ok: true, entries: [{ kind: 'spawn', entity: old, components }], remaps: [] });

    // Redo the spawn -> entity.spawn -> fresh id, remap reported, entry retargeted onto undo stack.
    const redo = await executeRedo(h, call);
    expect(methodOf(calls[1]!)).toBe('entity.spawn');
    expect(redo).toEqual({
      ok: true,
      entries: [{ kind: 'spawn', entity: fresh, components }],
      remaps: [{ from: old, to: fresh }],
    });
    expect(h.canUndo).toBe(true);
    expect(h.canRedo).toBe(false);
  });
});

// --- failure handling --------------------------------------------------------------------------

describe('a rejected call drops the entry and leaves the rest of the stack intact', () => {
  it('executeUndo drops the failing entry, returns the error, keeps deeper entries', async () => {
    const boom = new Error('entity gone');
    const h = new UndoHistory();
    h.push({ kind: 'set', entity: E(1, 0), component: 'A', before: { v: 0 }, after: { v: 1 } });
    h.push({ kind: 'set', entity: E(2, 0), component: 'B', before: { v: 0 }, after: { v: 1 } });

    let failNext = true;
    const { call } = recordingCaller(() => {
      if (failNext) {
        failNext = false;
        throw boom;
      }
      return ACK;
    });

    const failed = await executeUndo(h, call);
    expect(failed).toEqual({ ok: false, entry: expect.objectContaining({ kind: 'set', entity: E(2, 0) }), error: boom });
    // The failing entry is gone from BOTH stacks (not wedged, not moved to redo).
    expect(h.canRedo).toBe(false);
    // The deeper entry survives and can still be undone.
    expect(h.canUndo).toBe(true);
    const ok = await executeUndo(h, call);
    expect(ok).toEqual({ ok: true, entries: [expect.objectContaining({ entity: E(1, 0) })], remaps: [] });
    expect(h.canRedo).toBe(true);
  });

  it('executeRedo drops the failing entry too', async () => {
    const boom = new Error('nope');
    const h = new UndoHistory();
    h.push({ kind: 'set', entity: E(1, 0), component: 'A', before: { v: 0 }, after: { v: 1 } });

    // Undo succeeds (moves entry to redo), then the redo fails.
    let calls = 0;
    const { call } = recordingCaller(() => {
      calls += 1;
      if (calls === 2) throw boom;
      return ACK;
    });

    await executeUndo(h, call);
    expect(h.canRedo).toBe(true);
    const failed = await executeRedo(h, call);
    expect(failed).toEqual({ ok: false, entry: expect.objectContaining({ kind: 'set' }), error: boom });
    // Dropped: not re-stacked onto undo, not left on redo.
    expect(h.canRedo).toBe(false);
    expect(h.canUndo).toBe(false);
  });
});

// --- remap precision ---------------------------------------------------------------------------

describe('remap matches on index AND generation', () => {
  it('does not touch an entry whose id shares the index but differs in generation', async () => {
    const h = new UndoHistory();
    // Two edits, same index (5), different generation.
    h.push({ kind: 'set', entity: E(5, 0), component: 'A', before: { v: 1 }, after: { v: 2 } }); // under
    h.push({ kind: 'set', entity: E(5, 9), component: 'B', before: { v: 3 }, after: { v: 4 } }); // top

    h.remap(E(5, 0), E(5, 1));

    const { call, calls } = recordingCaller(() => ACK);

    // Top entry (gen 9) must be untouched by the remap of gen 0.
    await executeUndo(h, call);
    expect(paramsOf(calls[0]!).entity).toEqual(E(5, 9));

    // The under entry (gen 0) was remapped to gen 1.
    await executeUndo(h, call);
    expect(paramsOf(calls[1]!).entity).toEqual(E(5, 1));
  });
});

// --- groups: a multi-entry step undoes/redoes as one, in mirrored order --------------------------

describe('a group undoes its members in reverse applied order and redoes them forward', () => {
  it('sends inverses B→A on undo and forwards A→B on redo', async () => {
    const h = new UndoHistory();
    h.pushGroup([
      { kind: 'set', entity: E(1, 0), component: 'A', before: { x: 1 }, after: { x: 2 } },
      { kind: 'set', entity: E(2, 0), component: 'B', before: { y: 3 }, after: { y: 4 } },
    ]);

    const { call, calls } = recordingCaller(() => ACK);

    const undo = await executeUndo(h, call);
    expect(calls.map((c) => paramsOf(c).component)).toEqual(['B', 'A']); // reverse of applied order
    expect(paramsOf(calls[0]!).value).toEqual({ y: 3 }); // B's before
    expect(paramsOf(calls[1]!).value).toEqual({ x: 1 }); // A's before
    expect(undo).toEqual({ ok: true, entries: expect.any(Array), remaps: [] });
    expect(h.canUndo).toBe(false);
    expect(h.canRedo).toBe(true);

    calls.length = 0;
    await executeRedo(h, call);
    expect(calls.map((c) => paramsOf(c).component)).toEqual(['A', 'B']); // applied order
    expect(paramsOf(calls[0]!).value).toEqual({ x: 2 }); // A's after
    expect(paramsOf(calls[1]!).value).toEqual({ y: 4 }); // B's after
    expect(h.canUndo).toBe(true);
    expect(h.canRedo).toBe(false);
  });

  it('pushGroup ignores an empty array', () => {
    const h = new UndoHistory();
    h.pushGroup([]);
    expect(h.canUndo).toBe(false);
  });
});

// --- deep remap: entity refs inside `Parent` component values are rewritten too ------------------

describe('remap rewrites Parent refs inside component values on both stacks', () => {
  const old = E(1, 0);
  const fresh = E(5, 0);
  const ref = (e: EntityId) => ({ index: e.index, generation: e.generation });

  it('rewrites set/remove before and destroy components for entries on the UNDO stack', async () => {
    const h = new UndoHistory();
    h.setEntityRefs(CORE_REFS);
    h.pushGroup([
      { kind: 'set', entity: E(7, 0), component: 'Parent', before: ref(old), after: ref(E(2, 0)) },
      { kind: 'remove', entity: E(8, 0), component: 'Parent', before: ref(old) },
      { kind: 'destroy', entity: E(9, 0), components: { Parent: ref(old), Name: 'c' } },
    ]);

    h.remap(old, fresh);

    const { call, calls } = recordingCaller(() => ACK);
    await executeUndo(h, call);
    // Reverse applied order: destroy inverse (spawn), then remove inverse (set), then set inverse (set).
    expect(methodOf(calls[0]!)).toBe('entity.spawn');
    expect(paramsOf(calls[0]!).components).toEqual({ Parent: ref(fresh), Name: 'c' });
    expect(methodOf(calls[1]!)).toBe('component.set');
    expect(paramsOf(calls[1]!).value).toEqual(ref(fresh)); // remove's before, rewritten
    expect(methodOf(calls[2]!)).toBe('component.set');
    expect(paramsOf(calls[2]!).value).toEqual(ref(fresh)); // set's before, rewritten (after {2,0} left alone)
  });

  it('rewrites set after and spawn components for entries on the REDO stack', async () => {
    const h = new UndoHistory();
    h.setEntityRefs(CORE_REFS);
    h.push({ kind: 'set', entity: E(7, 0), component: 'Parent', before: ref(E(6, 0)), after: ref(old) });
    h.push({ kind: 'spawn', entity: E(9, 0), components: { Parent: ref(old) } });

    const ack = recordingCaller(() => ACK);
    await executeUndo(h, ack.call); // spawn -> redo
    await executeUndo(h, ack.call); // set  -> redo

    h.remap(old, fresh);

    const { call, calls } = recordingCaller(() => ACK);
    await executeRedo(h, call); // set redo sends its (rewritten) after
    expect(methodOf(calls[0]!)).toBe('component.set');
    expect(paramsOf(calls[0]!).value).toEqual(ref(fresh));
    await executeRedo(h, call); // spawn redo sends its (rewritten) components
    expect(methodOf(calls[1]!)).toBe('entity.spawn');
    expect(paramsOf(calls[1]!).components).toEqual({ Parent: ref(fresh) });
  });
});

describe('remap rewrites PrefabInstance.root inside component values', () => {
  const old = E(1, 0);
  const fresh = E(5, 0);
  const ref = (e: EntityId) => ({ index: e.index, generation: e.generation });
  const link = (root: EntityId) => ({ source: 'a.prefab.yaml', part: 'body', root: ref(root) });

  it('follows root in a remove entry and a destroy components map, leaving other fields and components', async () => {
    const h = new UndoHistory();
    h.setEntityRefs(CORE_REFS);
    h.pushGroup([
      { kind: 'remove', entity: E(8, 0), component: 'PrefabInstance', before: link(old) },
      { kind: 'destroy', entity: E(9, 0), components: { PrefabInstance: link(old), Name: 'c' } },
      { kind: 'remove', entity: E(10, 0), component: 'Sprite', before: { root: ref(old) } },
    ]);

    h.remap(old, fresh);

    const { call, calls } = recordingCaller(() => ACK);
    await executeUndo(h, call);
    expect(paramsOf(calls[0]!).value).toEqual({ root: ref(old) }); // unrelated component untouched
    expect(paramsOf(calls[1]!).components).toEqual({ PrefabInstance: link(fresh), Name: 'c' });
    expect(paramsOf(calls[2]!).value).toEqual(link(fresh));
  });
});

describe('respawning an instance root repairs its own PrefabInstance.root', () => {
  const ref = (e: EntityId) => ({ index: e.index, generation: e.generation });

  it('sends a follow-up set with the new id, and stays correct across two undo/redo cycles', async () => {
    const first = E(5, 0);
    const second = E(9, 1);
    const third = E(12, 2);
    const fresh = [second, third];
    let n = 0;
    const h = new UndoHistory();
    h.setEntityRefs(CORE_REFS);
    h.push({
      kind: 'destroy',
      entity: first,
      components: { PrefabInstance: { source: 'a.prefab.yaml', part: 'body', root: ref(first) }, Name: 'a' },
    });
    const { call, calls } = recordingCaller((cmd) => (methodOf(cmd) === 'entity.spawn' ? spawned(fresh[n++]!) : ACK));

    await executeUndo(h, call); // respawn as `second`
    expect(methodOf(calls[1]!)).toBe('component.set');
    expect(paramsOf(calls[1]!).entity).toEqual(second);
    expect(paramsOf(calls[1]!).component).toBe('PrefabInstance');
    expect(paramsOf(calls[1]!).value).toEqual({ source: 'a.prefab.yaml', part: 'body', root: ref(second) });

    await executeRedo(h, call); // destroy second
    await executeUndo(h, call); // respawn as `third`
    expect(paramsOf(calls[3]!).components).toEqual({
      PrefabInstance: { source: 'a.prefab.yaml', part: 'body', root: ref(second) },
      Name: 'a',
    }); // the stored self-ref follows the id, so the spawn is not sent a dead root twice
    expect(paramsOf(calls[4]!).entity).toEqual(third);
    expect(paramsOf(calls[4]!).value).toMatchObject({ root: ref(third) });
  });

  it('adds no follow-up when the root is a live entity outside the group', async () => {
    const h = new UndoHistory();
    h.setEntityRefs(CORE_REFS);
    h.push({
      kind: 'destroy',
      entity: E(6, 0),
      components: { PrefabInstance: { source: 'a.prefab.yaml', part: 'lid', root: ref(E(5, 0)) } },
    });
    const { call, calls } = recordingCaller((cmd) => (methodOf(cmd) === 'entity.spawn' ? spawned(E(9, 1)) : ACK));
    await executeUndo(h, call);
    expect(calls).toHaveLength(1);
  });

  it('repairs parts that respawned before their instance root, over two cycles', async () => {
    // Part `a` is the instance root but a child of `b`, so the group spawns `b` first.
    const a0 = E(1, 0);
    const b0 = E(2, 0);
    const link = (root: EntityId, part: string) => ({ source: 'p.prefab.yaml', part, root: ref(root) });
    const h = new UndoHistory();
    h.setEntityRefs(CORE_REFS);
    h.pushGroup([
      { kind: 'spawn', entity: b0, components: { Name: 'b', PrefabInstance: link(a0, 'b') } },
      { kind: 'spawn', entity: a0, components: { Name: 'a', Parent: ref(b0), PrefabInstance: link(a0, 'a') } },
    ]);
    const world = new Map<string, Record<string, unknown>>();
    let next = 10;
    const key = (e: EntityId) => `${e.index}:${e.generation}`;
    const { call } = recordingCaller((cmd) => {
      const p = paramsOf(cmd);
      if (methodOf(cmd) === 'entity.spawn') {
        const e = E(next++, 0);
        world.set(key(e), { ...p.components });
        return spawned(e);
      }
      if (methodOf(cmd) === 'component.set') {
        world.get(key(p.entity!))![p.component!] = p.value;
      } else if (methodOf(cmd) === 'entity.destroy') {
        world.delete(key(p.entity!));
      }
      return ACK;
    });

    for (let cycle = 0; cycle < 2; cycle++) {
      await executeUndo(h, call); // destroy both
      expect(world.size).toBe(0);
      await executeRedo(h, call); // respawn b, then a
      const live = [...world.values()];
      const a = [...world.entries()].find(([, c]) => c.Name === 'a')![0];
      expect(live).toHaveLength(2);
      for (const c of live) {
        expect(key((c.PrefabInstance as { root: EntityId }).root)).toBe(a);
      }
    }
  });
});

// --- mid-group failure drops the whole group ----------------------------------------------------

describe('a failure mid-group aborts the rest and drops the group from history', () => {
  it('reports the offending entry, makes no further calls, and wedges nothing', async () => {
    const boom = new Error('entity gone');
    const h = new UndoHistory();
    h.pushGroup([
      { kind: 'set', entity: E(1, 0), component: 'A', before: { x: 1 }, after: { x: 2 } },
      { kind: 'set', entity: E(2, 0), component: 'B', before: { y: 3 }, after: { y: 4 } },
    ]);

    // Undo runs in reverse: the FIRST call (B's inverse) throws.
    const { call, calls } = recordingCaller(() => {
      throw boom;
    });

    const failed = await executeUndo(h, call);
    expect(failed).toEqual({
      ok: false,
      entry: expect.objectContaining({ kind: 'set', entity: E(2, 0) }),
      error: boom,
    });
    expect(calls).toHaveLength(1); // remaining member (A) never ran
    expect(h.canUndo).toBe(false); // group dropped, not re-stacked
    expect(h.canRedo).toBe(false); // and nothing partial on the redo stack
  });

  it('keeps already-executed members done when a later member fails', async () => {
    const boom = new Error('nope');
    const h = new UndoHistory();
    h.pushGroup([
      { kind: 'set', entity: E(1, 0), component: 'A', before: { x: 1 }, after: { x: 2 } },
      { kind: 'set', entity: E(2, 0), component: 'B', before: { y: 3 }, after: { y: 4 } },
    ]);

    // Reverse order: B succeeds, then A throws.
    let n = 0;
    const { call, calls } = recordingCaller(() => {
      n += 1;
      if (n === 2) throw boom;
      return ACK;
    });

    const failed = await executeUndo(h, call);
    expect(failed).toEqual({ ok: false, entry: expect.objectContaining({ entity: E(1, 0) }), error: boom, landed: true });
    expect(calls).toHaveLength(2); // B ran (and stays applied), A attempted and failed
    expect(h.canUndo).toBe(false);
    expect(h.canRedo).toBe(false);
  });
});

// --- acceptance: cascade undo (remove child's Parent, destroy parent) ----------------------------

describe('acceptance: undoing a [remove-child-Parent, destroy-parent] cascade', () => {
  it('respawns the parent, remaps its fresh id into the pending remove, and reports the remap', async () => {
    const P = E(1, 0);
    const C = E(2, 0);
    const fresh = E(5, 0);
    const pComponents = { Name: 'parent', Transform: { x: 0 } };

    const h = new UndoHistory();
    h.setEntityRefs(CORE_REFS);
    // Applied order: the child's Parent was removed first, then the parent was destroyed.
    h.pushGroup([
      { kind: 'remove', entity: C, component: 'Parent', before: { index: 1, generation: 0 } },
      { kind: 'destroy', entity: P, components: pComponents },
    ]);

    const { call, calls } = recordingCaller((cmd) =>
      methodOf(cmd) === 'entity.spawn' ? spawned(fresh) : ACK,
    );

    const result = await executeUndo(h, call);

    // 1) Destroy inverse first: respawn P from its captured components.
    expect(methodOf(calls[0]!)).toBe('entity.spawn');
    expect(paramsOf(calls[0]!).components).toEqual(pComponents);
    // 2) Then the remove inverse: restore C's Parent — pointing at P's NEW id, not the dead {1,0}.
    expect(methodOf(calls[1]!)).toBe('component.set');
    expect(paramsOf(calls[1]!)).toEqual({ entity: C, component: 'Parent', value: { index: 5, generation: 0 } });
    expect(calls).toHaveLength(2);

    expect(result).toEqual({
      ok: true,
      entries: expect.any(Array),
      remaps: [{ from: P, to: fresh }],
    });
    // The step lands on the redo stack as one group.
    expect(h.canUndo).toBe(false);
    expect(h.canRedo).toBe(true);
  });
});

// --- every marked entity-ref field follows a respawn --------------------------------------------

describe('undo remaps every engine-marked entity-ref field, not just Parent and PrefabInstance', () => {
  const ref = (e: EntityId) => ({ index: e.index, generation: e.generation });
  const P = E(1, 0);
  const C = E(2, 0);
  const P2 = E(11, 1);
  const C2 = E(12, 1);
  const REFS = new Map([
    ['Parent', ['']],
    ['PatternPlayer', ['/target']],
    ['Volley', ['/source']],
    ['Leash', ['/holder']],
  ]);

  it('sends a child PatternPlayer.target the parent id the fake just handed back', async () => {
    const h = new UndoHistory();
    h.setEntityRefs(REFS);
    h.pushGroup([
      { kind: 'destroy', entity: C, components: { Parent: ref(P), PatternPlayer: { target: ref(P), pattern: 'ring' } } },
      { kind: 'destroy', entity: P, components: { Name: 'p' } },
    ]);
    const fresh = [C2, P2];
    let n = 0;
    const { call, calls } = recordingCaller((cmd) => (methodOf(cmd) === 'entity.spawn' ? spawned(fresh[n++]!) : ACK));

    await executeUndo(h, call);

    expect(calls.map(paramsOf).filter((p) => p.component !== undefined)).toEqual([
      { entity: C2, component: 'Parent', value: ref(P2) },
      { entity: C2, component: 'PatternPlayer', value: { target: ref(P2), pattern: 'ring' } },
    ]);
  });

  it('repairs a parent field that names a child respawned after it', async () => {
    const h = new UndoHistory();
    h.setEntityRefs(REFS);
    h.pushGroup([
      { kind: 'destroy', entity: C, components: { Parent: ref(P) } },
      { kind: 'destroy', entity: P, components: { Volley: { source: ref(C) } } },
    ]);
    const fresh = [C2, P2];
    let n = 0;
    const { call, calls } = recordingCaller((cmd) => (methodOf(cmd) === 'entity.spawn' ? spawned(fresh[n++]!) : ACK));

    await executeUndo(h, call);

    expect(calls.map(methodOf)).toEqual(['entity.spawn', 'entity.spawn', 'component.set']);
    expect(paramsOf(calls[1]!).components).toEqual({ Volley: { source: ref(C2) } });
    expect(paramsOf(calls[2]!)).toEqual({ entity: C2, component: 'Parent', value: ref(P2) });
  });

  it('follows a game-registered component with no name list in the editor', async () => {
    const h = new UndoHistory();
    h.setEntityRefs(REFS);
    h.pushGroup([
      { kind: 'destroy', entity: C, components: { Leash: { holder: ref(P), slack: 2 } } },
      { kind: 'destroy', entity: P, components: { Name: 'p' } },
    ]);
    const fresh = [C2, P2];
    let n = 0;
    const { call, calls } = recordingCaller((cmd) => (methodOf(cmd) === 'entity.spawn' ? spawned(fresh[n++]!) : ACK));

    await executeUndo(h, call);

    expect(paramsOf(calls[2]!)).toEqual({ entity: C2, component: 'Leash', value: { holder: ref(P2), slack: 2 } });
  });
});

describe('UndoHistory cap', () => {
  const entry = (n: number): UndoEntry => ({ kind: 'spawn', entity: n as unknown as EntityId } as unknown as UndoEntry);

  it('keeps the newest UNDO_LIMIT groups and still redoes', () => {
    const h = new UndoHistory();
    for (let i = 0; i < UNDO_LIMIT + 5; i += 1) h.push(entry(i));
    const popped: UndoEntry[][] = [];
    for (let g = h.popUndo(); g !== undefined; g = h.popUndo()) popped.push(g);
    expect(popped).toHaveLength(UNDO_LIMIT);
    expect(popped.at(-1)).toEqual([entry(5)]);
    h.pushRedo(popped[0]!);
    expect(h.canRedo).toBe(true);
    h.pushUndo(h.popRedo()!);
    expect(h.canUndo).toBe(true);
  });
});

// --- presentation entities respawn from the presentation range -----------------------------------

describe('presentation entities respawn flagged', () => {
  const P = (n: number, generation = 0): EntityId => E(PRESENTATION_BASE + n, generation);
  const ref = (e: EntityId) => ({ index: e.index, generation: e.generation });
  /** The flag as sent, read through a weak cast so this compiles under protocol types that predate it. */
  const flagOf = (cmd: Command): unknown => (cmd.method === 'entity.spawn' ? cmd.params.presentation : undefined);
  /** A caller that answers each spawn with the next presentation-range id (or a sim id for sim spawns). */
  function engineLike(): { call: CallFn; calls: Command[] } {
    let next = 100;
    return recordingCaller((cmd) => {
      if (methodOf(cmd) !== 'entity.spawn') return ACK;
      const id = flagOf(cmd) === true ? P(next++) : E(next++, 0);
      return spawned(id);
    });
  }

  it('flags exactly the ids at or above the base', () => {
    expect(flagOf(respawnCommand(E(PRESENTATION_BASE - 1, 0), {}))).toBeUndefined();
    expect('presentation' in paramsOf(respawnCommand(E(3, 0), {}))).toBe(false);
    expect(flagOf(respawnCommand(E(PRESENTATION_BASE, 0), {}))).toBe(true);
  });

  it('flags the redo of a placed presentation prefab, parent first, and repairs each PrefabInstance.root', async () => {
    const root = P(1);
    const arm = P(2);
    const link = (part: string) => ({ source: 'a.prefab.yaml', part, root: ref(root) });
    const byKey = new Map<string, Record<string, unknown>>([
      [`${arm.index}:${arm.generation}`, { Parent: ref(root), PrefabInstance: link('arm') }],
      [`${root.index}:${root.generation}`, { PrefabInstance: link('root') }],
    ]);
    const h = new UndoHistory();
    h.setEntityRefs(CORE_REFS);
    h.pushGroup(spawnEntries(byKey, [arm, root]));
    const { call, calls } = engineLike();
    await executeUndo(h, call); // destroys both
    calls.length = 0;
    await executeRedo(h, call); // respawns both
    const spawns = calls.filter((c) => methodOf(c) === 'entity.spawn');
    expect(spawns.map(flagOf)).toEqual([true, true]);
    expect((paramsOf(spawns[0]!).components as Record<string, unknown>).Parent).toBeUndefined();
    const freshRoot = P(100);
    expect((paramsOf(spawns[1]!).components as { Parent: EntityId }).Parent).toEqual(ref(freshRoot));
    // The child spawns after the root, so its stored root ref was already remapped; only the root
    // (which spawned holding its own dead id) needs a repair.
    expect((paramsOf(spawns[1]!).components as { PrefabInstance: { root: EntityId } }).PrefabInstance.root).toEqual(
      ref(freshRoot),
    );
    const repairs = calls.filter((c) => methodOf(c) === 'component.set' && paramsOf(c).component === 'PrefabInstance');
    expect(repairs).toHaveLength(1);
    expect(paramsOf(repairs[0]!).entity).toEqual(freshRoot);
    expect((paramsOf(repairs[0]!).value as { root: EntityId }).root).toEqual(ref(freshRoot));
  });

  it('flags every part, the root last, when undoing the delete of a placed prefab', async () => {
    const root = P(1);
    const arm = P(2);
    const entries = mutationToEntries({
      command: { method: 'entity.destroy', params: { entity: root } } as Command,
      body: {
        kind: 'entity_destroyed',
        components: { Name: 'root' },
        descendants: [{ entity: arm, components: { Name: 'arm', Parent: ref(root) } }],
      } as unknown as ResponseBody,
    });
    const h = new UndoHistory();
    h.setEntityRefs(CORE_REFS);
    h.pushGroup(entries);
    const { call, calls } = engineLike();
    const result = await executeUndo(h, call);
    expect(result).toMatchObject({ ok: true });
    const spawns = calls.filter((c) => methodOf(c) === 'entity.spawn');
    expect(spawns.map(flagOf)).toEqual([true, true]);
    expect((paramsOf(spawns[1]!).components as Record<string, unknown>).Name).toBe('root');
    const parent = paramsOf(calls.find((c) => methodOf(c) === 'component.set')!).value as EntityId;
    expect(parent.index).toBeGreaterThanOrEqual(PRESENTATION_BASE); // remapped to the fresh root
    expect(parent).not.toEqual(ref(root));
  });

  it('flags the undo of deleting one child, under its live parent, and stays flagged on later cycles', async () => {
    const parent = P(1);
    const child = P(2);
    const h = new UndoHistory();
    h.setEntityRefs(CORE_REFS);
    h.push({ kind: 'destroy', entity: child, components: { Name: 'c', Parent: ref(parent) } });
    const { call, calls } = engineLike();
    for (let cycle = 0; cycle < 2; cycle++) {
      await executeUndo(h, call);
      await executeRedo(h, call);
    }
    const spawns = calls.filter((c) => methodOf(c) === 'entity.spawn');
    expect(spawns).toHaveLength(2);
    for (const spawn of spawns) {
      expect(flagOf(spawn)).toBe(true);
      expect((paramsOf(spawn).components as { Parent: EntityId }).Parent).toEqual(ref(parent));
    }
  });

  it('flags only the presentation member of a mixed group', async () => {
    const h = new UndoHistory();
    h.setEntityRefs(CORE_REFS);
    h.pushGroup([
      { kind: 'destroy', entity: P(2), components: { Name: 'visual' } },
      { kind: 'destroy', entity: E(4, 0), components: { Name: 'body' } },
    ]);
    const { call, calls } = engineLike();
    await executeUndo(h, call);
    const spawns = calls.filter((c) => methodOf(c) === 'entity.spawn');
    expect(spawns.map((c) => (paramsOf(c).components as { Name: string }).Name)).toEqual(['visual', 'body']);
    expect(spawns.map(flagOf)).toEqual([true, undefined]);
  });

  it('inverse and redo of destroy/spawn entries flag by the entry id', () => {
    const entry: UndoEntry = { kind: 'destroy', entity: P(1), components: {} };
    expect(flagOf(inverseCommand(entry))).toBe(true);
    expect(flagOf(redoCommand({ kind: 'spawn', entity: P(1), components: {} }))).toBe(true);
    expect('presentation' in paramsOf(inverseCommand({ kind: 'destroy', entity: E(1, 0), components: {} }))).toBe(false);
  });
});

describe('undo and redo of a delete of two subtrees', () => {
  /** `a` (with its `leaf`) and `c` (with its `tip`) deleted as one step. */
  async function deletedTwo(refuse?: (cmd: Command) => unknown) {
    const { engine, history } = family(refuse);
    engine.add('tip', 'c');
    const before = engine.saved();
    const deletes: UndoEntry[][] = [];
    for (const name of ['a', 'c']) {
      const command = { method: 'entity.destroy', params: { entity: engine.named(name) } } as Command;
      deletes.push(mutationToEntries({ command, body: await engine.call(command) }));
    }
    history.pushGroup(joinDeletes(deletes));
    return { engine, history, before, after: engine.saved() };
  }

  it('undoes and redoes them as one step, time after time', async () => {
    const { engine, history, before, after } = await deletedTwo();
    engine.calls.length = 0;

    expect(await executeUndo(history, engine.call)).toMatchObject({ ok: true });
    expect(engine.saved()).toEqual(before);
    expect(spawnsOf(engine.calls)).toEqual(['tip', 'c', 'leaf', 'a']);

    engine.calls.length = 0;
    expect(await executeRedo(history, engine.call)).toMatchObject({ ok: true });
    // The respawns have new ids, and each victim is destroyed by its own.
    expect(engine.calls.map(methodOf)).toEqual(['entity.destroy', 'entity.destroy']);
    expect(engine.saved()).toEqual(after);
    expect(history.canRedo).toBe(false);

    expect(await executeUndo(history, engine.call)).toMatchObject({ ok: true });
    expect(engine.saved()).toEqual(before);
    expect(history.canUndo).toBe(false);

    // A history captured and put back keeps the two apart.
    history.put(history.capture());
    expect(await executeRedo(history, engine.call)).toMatchObject({ ok: true });
    expect(engine.saved()).toEqual(after);
  });

  it('keeps what was deleted to undo and the rest to redo when the second is refused', async () => {
    let refusing = false;
    let destroys = 0;
    const { engine, history, before, after } = await deletedTwo((cmd) =>
      refusing && methodOf(cmd) === 'entity.destroy' && ++destroys === 2 ? refusal('not now') : undefined,
    );
    await executeUndo(history, engine.call);
    refusing = true;

    const refused = await executeRedo(history, engine.call);

    expect(refused).toMatchObject({ ok: false, landed: true });
    expect(engine.saved()).toEqual(before.filter((row) => !/^\d+ (a|leaf) /.test(row)));
    refusing = false;
    expect(await executeRedo(history, engine.call)).toMatchObject({ ok: true });
    expect(engine.saved()).toEqual(after);
    expect(await executeUndo(history, engine.call)).toMatchObject({ ok: true });
    expect(await executeUndo(history, engine.call)).toMatchObject({ ok: true });
    expect(engine.saved()).toEqual(before);
  });
});

// --- references held by live entities ----------------------------------------------------------

/** A world that hands back fresh ids on spawn and keeps what `component.set` writes. */
function fakeWorld(refuse: (cmd: Command) => boolean = () => false) {
  const live = new Map<number, { entity: EntityId; components: Record<string, unknown> }>();
  let next = 100;
  const { call, calls } = recordingCaller((cmd) => {
    if (refuse(cmd)) throw new Error('refused');
    const p = paramsOf(cmd);
    switch (methodOf(cmd)) {
      case 'entity.spawn': {
        const entity = E(next++, 0);
        live.set(entity.index, { entity, components: p.components! });
        return spawned(entity);
      }
      case 'entity.destroy':
        live.delete(p.entity!.index);
        return ACK;
      case 'component.set':
        live.get(p.entity!.index)!.components[p.component!] = p.value;
        return ACK;
      case 'query.entities':
        return { kind: 'query_result', entities: [...live.values()] } as unknown as ResponseBody;
      default:
        return ACK;
    }
  });
  const add = (entity: EntityId, components: Record<string, unknown>) => live.set(entity.index, { entity, components });
  const get = (entity: EntityId, component: string) => live.get(entity.index)?.components[component];
  return { call, calls, add, get };
}

const RIG_REFS = new Map([['CameraRig', ['/target']]]);
const HERO = E(1, 0);
const CAMERA = E(2, 0);

function rigHistory(): UndoHistory {
  const h = new UndoHistory();
  h.setEntityRefs(RIG_REFS);
  return h;
}

describe('references held by live entities', () => {
  it('points them at the respawned entity after undoing a destroy', async () => {
    const world = fakeWorld();
    world.add(CAMERA, { CameraRig: { target: HERO, distance: 5 } });
    const h = rigHistory();
    h.push({ kind: 'destroy', entity: HERO, components: {} });
    const result = await executeUndo(h, world.call);
    expect(result).toMatchObject({ ok: true });
    expect(world.get(CAMERA, 'CameraRig')).toEqual({ target: E(100, 0), distance: 5 });
  });

  it('points them at the respawned entity after redoing an undone spawn', async () => {
    const world = fakeWorld();
    world.add(HERO, {});
    world.add(CAMERA, { CameraRig: { target: HERO } });
    const h = rigHistory();
    h.push({ kind: 'spawn', entity: HERO, components: {} });
    await executeUndo(h, world.call);
    await executeRedo(h, world.call);
    expect(world.get(CAMERA, 'CameraRig')).toEqual({ target: E(100, 0) });
  });

  it('repairs references to what came back when a later part of the group is refused', async () => {
    let spawns = 0;
    const world = fakeWorld((cmd) => methodOf(cmd) === 'entity.spawn' && ++spawns === 2);
    world.add(CAMERA, { CameraRig: { target: HERO } });
    const h = rigHistory();
    h.pushGroup([
      { kind: 'destroy', entity: HERO, components: {} },
      { kind: 'destroy', entity: E(3, 0), components: {} },
    ]);
    const result = await executeUndo(h, world.call);
    expect(result).toMatchObject({ ok: false });
    expect(world.get(CAMERA, 'CameraRig')).toEqual({ target: E(100, 0) });
  });

  it('counts the step as done and names the entity when a repair write fails', async () => {
    const world = fakeWorld((cmd) => methodOf(cmd) === 'component.set');
    world.add(CAMERA, { Name: 'camera', CameraRig: { target: HERO } });
    const h = rigHistory();
    h.push({ kind: 'destroy', entity: HERO, components: {} });
    const result = await executeUndo(h, world.call);
    expect(result).toMatchObject({ ok: true, unrestored: [{ entity: CAMERA, name: 'camera', component: 'CameraRig' }] });
    expect(h.canRedo).toBe(true);
    expect(stepDiagnostic(result!)?.message).toContain('CameraRig of camera: refused');
  });
});

describe('an edit recorded while a step runs', () => {
  const set = (component: string): UndoEntry => ({
    kind: 'set',
    entity: E(1, 0),
    component,
    before: { a: 0 },
    after: { a: 1 },
  });

  /** A caller during whose first command the editor records `entry`, as a gizmo does at pointer-up. */
  function recording(h: UndoHistory, entry: UndoEntry): CallFn {
    let recorded = false;
    return recordingCaller(() => {
      if (!recorded) h.push(entry);
      recorded = true;
      return ACK;
    }).call;
  }

  it('leaves an undo with nothing to redo', async () => {
    const h = new UndoHistory();
    h.push(set('A'));
    await executeUndo(h, recording(h, set('B')));
    expect(h.canRedo).toBe(false);
    expect(h.popUndo()).toEqual([set('B')]);
  });

  it('stays on top of the group a redo puts back', async () => {
    const h = new UndoHistory();
    h.push(set('A'));
    await executeUndo(h, recordingCaller(() => ACK).call);
    await executeRedo(h, recording(h, set('B')));
    expect(h.popUndo()).toEqual([set('B')]);
    expect(h.popUndo()).toEqual([set('A')]);
  });
});

describe('undo and redo of a set touch only the fields that step changed', () => {
  const entity = E(1, 0);
  const set = (component: string, before: unknown, after: unknown): UndoEntry => ({
    kind: 'set',
    entity,
    component,
    before,
    after,
  });

  /** An engine where `entity` holds `held` now. */
  function holding(held: unknown) {
    return recordingCaller((cmd) =>
      methodOf(cmd) === 'component.get' ? ({ kind: 'component_value', value: held } as ResponseBody) : ACK,
      { reads: true },
    );
  }

  /** What went out, the reads aside. */
  const written = (calls: Command[]): unknown[] =>
    calls.filter((c) => methodOf(c) !== 'component.get').map((c) => paramsOf(c).value);

  const still = [0, 0, 0];
  const turned = [0, 90, 0];
  const moved = set('Transform', { translation: still, rotation: still }, { translation: [0.1, 0, 0], rotation: still });
  const wide = [0.10000000149011612, 0, 0];

  it('leaves a rotation another client made since the move', async () => {
    const h = new UndoHistory();
    h.push(moved);
    const { call, calls } = holding({ translation: wide, rotation: turned });
    await executeUndo(h, call);
    expect(written(calls)).toEqual([{ translation: still, rotation: turned }]);
  });

  it('redoes over what undo left, beside the other client’s field', async () => {
    const h = new UndoHistory();
    h.push(moved);
    const { call, calls } = holding({ translation: still, rotation: turned });
    await executeUndo(h, holding({ translation: wide, rotation: turned }).call);
    await executeRedo(h, call);
    expect(written(calls)).toEqual([{ translation: [0.1, 0, 0], rotation: turned }]);
  });

  it('skips a field another client changed, says so and sends nothing', async () => {
    const h = new UndoHistory();
    h.setEntityRefs(new Map());
    h.push(moved);
    const { call, calls } = holding({ translation: [7, 0, 0], rotation: still });
    const report = await runUndoStep(h, executeUndo, call);
    expect(written(calls)).toEqual([]);
    expect(report.edited).toBe(false);
    expect(report.diagnostic?.message).toBe(
      '`translation` of `Transform` was changed since; left as it is.',
    );
  });

  it('skips a whole value another client changed', async () => {
    const h = new UndoHistory();
    h.push(set('Name', 'crate', 'box'));
    const { call, calls } = holding('barrel');
    const result = await executeUndo(h, call);
    expect(written(calls)).toEqual([]);
    expect(stepDiagnostic(result!)?.message).toBe('`Name` was changed since; left as it is.');
  });

  it('overwrites a field with no default that the step left out, and says so', async () => {
    const h = new UndoHistory();
    h.push(set('AudioEmitter', { sound: 'a', rate: 2 }, { sound: 'a' }));
    const { call, calls } = holding({ sound: 'a', rate: 3 });
    const result = await executeUndo(h, call);
    expect(written(calls)).toEqual([{ sound: 'a', rate: 2 }]);
    expect(stepDiagnostic(result!)?.message).toBe(
      '`rate` of `AudioEmitter` may have been changed since; it was overwritten.',
    );
  });

  it.each([
    [
      'a field both sides hold, with a nested key only the engine has',
      set('X', { blend: { mode: 'a' } }, { blend: { mode: 'b' } }),
      { blend: { mode: 'b', time: 0.5 } },
      '`blend` of `X`',
    ],
    ['a whole value with such a key', set('Tags', [{ a: 1 }], [{ a: 2 }]), [{ a: 2, b: 1 }], '`Tags`'],
  ])('says so for %s', async (_, entry, held, name) => {
    const h = new UndoHistory();
    h.push(entry);
    const { call, calls } = holding(held);
    const result = await executeUndo(h, call);
    expect(written(calls)).toHaveLength(1);
    expect(stepDiagnostic(result!)?.message).toBe(`${name} may have been changed since; it was overwritten.`);
  });

  it('reads a field the engine leaves out as its default', async () => {
    const h = new UndoHistory();
    h.setEntityRefs(new Map(), new Map([['Emitter', new Map([['gain', { default: 1, f32: true }]])]]));
    h.push(set('Emitter', { gain: 2 }, { gain: 1 }));
    const { call, calls } = holding({});
    await executeUndo(h, call);
    expect(written(calls)).toEqual([{ gain: 2 }]);
  });

  it('knows a respawned reference the world still holds by its old id', async () => {
    const [child, parent, other, fresh] = [E(2, 0), E(3, 0), E(4, 0), E(3, 1)];
    const h = new UndoHistory();
    h.setEntityRefs(new Map([['PatternPlayer', ['/target']]]));
    h.pushGroup([
      { kind: 'set', entity: child, component: 'PatternPlayer', before: { target: other }, after: { target: parent } },
      { kind: 'destroy', entity: parent, components: {} },
    ]);
    const { call, calls } = recordingCaller((cmd) => {
      if (methodOf(cmd) === 'entity.spawn') return spawned(fresh);
      if (methodOf(cmd) !== 'component.get') return ACK;
      return { kind: 'component_value', value: { target: parent } } as unknown as ResponseBody;
    }, { reads: true });
    await executeUndo(h, call);
    const sets = calls.filter((c) => methodOf(c) === 'component.set');
    expect(sets.map((c) => paramsOf(c).value)).toEqual([{ target: other }]);
  });

  it('puts a component that is one entity reference back whole', async () => {
    const h = new UndoHistory();
    h.setEntityRefs(new Map([['Parent', ['']]]));
    h.push(set('Parent', E(5, 0), E(7, 0)));
    const { call, calls } = holding(E(7, 1));
    await executeUndo(h, call);
    expect(written(calls)).toEqual([]);
  });

  const refusing = (error: unknown): CallFn => async () => {
    throw error;
  };
  const gone = new ProtocolError({ code: 'L2002', message: 'no such entity' } as never);

  it.each([
    ['a lost connection keeps the group', new Error('closed'), true],
    ['a refusal by the engine drops it', gone, false],
  ])('%s when the read fails', async (_, error, kept) => {
    const h = new UndoHistory();
    h.push(moved);
    const undone = await executeUndo(h, refusing(error));
    expect(undone).toMatchObject({ ok: false, error });
    expect([h.canUndo, h.canRedo]).toEqual([kept, false]);

    const again = new UndoHistory();
    again.push(moved);
    await executeUndo(again, holding({ translation: wide, rotation: still }).call);
    await executeRedo(again, refusing(error));
    expect([again.canUndo, again.canRedo]).toEqual([false, kept]);
  });

  it.each([
    ['an undo that succeeds', executeUndo, null],
    ['an undo that loses the connection', executeUndo, new Error('closed')],
    ['a redo that succeeds', executeRedo, null],
    ['a redo that loses the connection', executeRedo, new Error('closed')],
  ])('puts the group of %s on neither stack once cleared', async (_, step, error) => {
    const h = new UndoHistory();
    h.push(moved);
    if (step === executeRedo) await executeUndo(h, holding({ translation: wide, rotation: still }).call);
    await step(h, async (cmd) => {
      h.clear();
      if (error !== null) throw error;
      const held = step === executeRedo ? still : wide;
      return methodOf(cmd) === 'component.get'
        ? ({ kind: 'component_value', value: { translation: held, rotation: still } } as unknown as ResponseBody)
        : ACK;
    });
    expect([h.canUndo, h.canRedo]).toEqual([false, false]);
  });

  it('drops a group whose connection was lost after part of it landed', async () => {
    const h = new UndoHistory();
    h.pushGroup([moved, { kind: 'remove', entity, component: 'Light', before: { lux: 5 } }]);
    const { call } = recordingCaller((cmd) => {
      if (methodOf(cmd) === 'component.get') throw new Error('closed');
      return ACK;
    }, { reads: true });
    await executeUndo(h, call);
    expect([h.canUndo, h.canRedo]).toEqual([false, false]);
  });
});

describe('UndoHistory capture and put', () => {
  const set = (after: number): UndoEntry => ({ kind: 'set', entity: E(1, 0), component: 'T', before: 0, after });

  it('a later edit does not reach the copy, and the copy goes back', () => {
    const history = new UndoHistory();
    history.push(set(1));
    history.push(set(2));
    history.pushRedo(history.popUndo()!);
    const copy = history.capture();
    history.push(set(3));
    history.remap(E(1, 0), E(1, 1));
    history.put(copy);
    expect(history.popRedo()).toEqual([set(2)]);
    expect(history.popUndo()).toEqual([set(1)]);
    expect(history.canUndo).toBe(false);
    history.put(copy);
    expect(history.popUndo()).toEqual([set(1)]);
  });

  it('put counts as a clearing and keeps the entity refs', () => {
    const history = new UndoHistory();
    history.setEntityRefs(CORE_REFS);
    const copy = history.capture();
    const clearings = history.clearings;
    history.put(copy);
    expect(history.clearings).toBe(clearings + 1);
    expect(history.entityRefs).toBe(CORE_REFS);
  });
});

// --- a deleted subtree ------------------------------------------------------------------------

/** A refusal as the engine sends one. */
const refusal = (message: string, code = 'L0002'): ProtocolError => new ProtocolError({ code, message });

interface Slot {
  entity: EntityId;
  components: Record<string, unknown>;
}

/**
 * Slots handed out as `ludion-ecs` does it: a destroy frees the root, then its descendants by
 * ascending index, and a spawn takes the slot freed last. The two index ranges have a list each. A
 * spawn under a dead parent is refused. `refuse` returns what a command fails with, if anything.
 */
function slotEngine(refuse: (cmd: Command) => unknown = () => undefined) {
  const slots = new Map<number, Slot>();
  const generations = new Map<number, number>();
  const free = [[] as number[], [] as number[]];
  const next = [0, PRESENTATION_BASE];
  const alive = (id: EntityId): boolean => slots.get(id.index)?.entity.generation === id.generation;
  const parentOf = (s: Slot): EntityId | undefined => s.components.Parent as EntityId | undefined;
  const childrenOf = (id: EntityId): Slot[] =>
    [...slots.values()].filter((s) => parentOf(s)?.index === id.index && parentOf(s)?.generation === id.generation);
  const spawn = (components: Record<string, unknown>, presentation = false): EntityId => {
    const range = presentation ? 1 : 0;
    const index = free[range]!.pop() ?? next[range]!++;
    const entity = E(index, generations.get(index) ?? 0);
    slots.set(index, { entity, components: structuredClone(components) });
    return entity;
  };
  const destroy = (id: EntityId) => {
    const under: Slot[] = [];
    const walk = (of: EntityId) => {
      for (const child of childrenOf(of)) {
        under.push(child);
        walk(child.entity);
      }
    };
    walk(id);
    const root = slots.get(id.index)!;
    const descendants = [...under].sort((a, b) => a.entity.index - b.entity.index);
    for (const slot of [root, ...descendants]) {
      const { index, generation } = slot.entity;
      slots.delete(index);
      generations.set(index, generation + 1);
      free[index >= PRESENTATION_BASE ? 1 : 0]!.push(index);
    }
    return { root, descendants: under };
  };
  const calls: Command[] = [];
  const call: CallFn = async (cmd) => {
    const p = paramsOf(cmd);
    if (methodOf(cmd) !== 'component.get' && methodOf(cmd) !== 'query.entities') calls.push(cmd);
    const failure = refuse(cmd);
    if (failure !== undefined) throw failure;
    if (methodOf(cmd) === 'query.entities') {
      const asked = (cmd.params as { entities?: EntityId[] }).entities;
      const entities = [...slots.values()].filter((s) => asked === undefined || asked.some((id) => alive(id) && id.index === s.entity.index));
      return { kind: 'query_result', entities } as unknown as ResponseBody;
    }
    if (methodOf(cmd) === 'entity.spawn') {
      const parent = p.components!.Parent as EntityId | undefined;
      if (parent !== undefined && !alive(parent)) throw refusal('no such parent');
      return spawned(spawn(p.components!, (cmd.params as { presentation?: boolean }).presentation));
    }
    if (!alive(p.entity!)) throw refusal('the entity is not alive');
    if (methodOf(cmd) === 'entity.destroy') {
      const { root, descendants } = destroy(p.entity!);
      return {
        kind: 'entity_destroyed',
        components: root.components,
        descendants: descendants.map((s) => ({ entity: s.entity, components: s.components })),
      } as unknown as ResponseBody;
    }
    slots.get(p.entity!.index)!.components[p.component!] = p.value;
    return ACK;
  };
  /** The world as a save would see it: by slot, parents by name. */
  const saved = (): string[] =>
    [...slots.values()]
      .sort((a, b) => a.entity.index - b.entity.index)
      .map((s) => {
        const parent = parentOf(s);
        const held = parent === undefined ? '' : ` under ${alive(parent) ? slots.get(parent.index)!.components.Name : 'a dead entity'}`;
        return `${s.entity.index} ${s.components.Name as string}${held}`;
      });
  const named = (name: string): EntityId => [...slots.values()].find((s) => s.components.Name === name)!.entity;
  /** An `entity.destroy` recorded as the app records one. */
  const remove = async (history: UndoHistory, name: string): Promise<void> => {
    const command = { method: 'entity.destroy', params: { entity: named(name) } } as Command;
    history.pushGroup(mutationToEntries({ command, body: await call(command) }));
  };
  const add = (name: string, parent?: string, presentation = false): EntityId =>
    spawn({ Name: name, ...(parent === undefined ? {} : { Parent: named(parent) }) }, presentation);
  return { call, calls, add, named, remove, destroy, saved, spawn, slots };
}

/** `top` > `parent` > (`a` > `leaf`), `b`, `c`, with a bystander in between, all out of order. */
function family(refuse?: (cmd: Command) => unknown) {
  const engine = slotEngine(refuse);
  engine.add('top');
  engine.add('parent', 'top');
  engine.add('b', 'parent');
  engine.add('bystander');
  engine.add('a', 'parent');
  engine.add('c', 'parent');
  engine.add('leaf', 'a');
  const history = new UndoHistory();
  history.setEntityRefs(CORE_REFS);
  return { engine, history };
}

const spawnsOf = (calls: Command[]): string[] =>
  calls.filter((c) => methodOf(c) === 'entity.spawn').map((c) => paramsOf(c).components!.Name as string);

describe('undo and redo of a deleted subtree', () => {
  it('puts every entity back into its slot, also after redo and undo', async () => {
    const { engine, history } = family();
    const before = engine.saved();
    await engine.remove(history, 'parent');
    engine.calls.length = 0;

    expect(await executeUndo(history, engine.call)).toMatchObject({ ok: true });
    expect(engine.saved()).toEqual(before);
    expect(spawnsOf(engine.calls)).toEqual(['leaf', 'c', 'a', 'b', 'parent']);

    engine.calls.length = 0;
    expect(await executeRedo(history, engine.call)).toMatchObject({ ok: true });
    expect(engine.calls.map(methodOf)).toEqual(['entity.destroy']);
    expect(await executeUndo(history, engine.call)).toMatchObject({ ok: true });
    expect(engine.saved()).toEqual(before);
  });

  it('brings back with the next undo a child added between undo and redo', async () => {
    const { engine, history } = family();
    await engine.remove(history, 'parent');
    await executeUndo(history, engine.call);
    engine.add('theirs', 'parent');
    const before = engine.saved();

    await executeRedo(history, engine.call);
    expect(engine.saved()).toEqual(['0 top', '3 bystander']);
    await executeUndo(history, engine.call);

    expect(engine.saved()).toEqual(before);
  });

  /** The family's `parent` deleted, with an older edit of the bystander below on the stack. */
  async function deleted(refuse: (cmd: Command) => unknown) {
    const { engine, history } = family(refuse);
    const bystander = engine.named('bystander');
    history.push({ kind: 'set', entity: bystander, component: 'T', before: 0, after: 1 });
    const older = history.capture();
    await engine.remove(history, 'parent');
    const before = engine.saved();
    engine.calls.length = 0;
    return { engine, history, older, before };
  }

  /** Refuses the spawn of `name`. */
  const refusing = (name: string) => (cmd: Command) =>
    methodOf(cmd) === 'entity.spawn' && paramsOf(cmd).components!.Name === name
      ? refusal('no such parent')
      : undefined;

  it.each(['parent', 'a'])('takes the whole step back and drops it when the spawn of %s is refused', async (name) => {
    const { engine, history, older, before } = await deleted(refusing(name));

    const result = await executeUndo(history, engine.call);

    expect(result).toMatchObject({ ok: false });
    expect(result).not.toHaveProperty('remaps');
    expect(result).not.toHaveProperty('landed');
    expect(stepDiagnostic(result!)!.message).toBe('no such parent. This delete can no longer be undone.');
    expect(engine.saved()).toEqual(before);
    expect(history.capture()).toEqual(older);
    engine.calls.length = 0;
    expect(await executeUndo(history, engine.call)).toMatchObject({ ok: true });
    expect(engine.calls.map(methodOf)).toEqual(['component.set']);
  });

  it('counts a spawn that is gone already as taken back', async () => {
    const refuse = refusing('parent');
    let theirs = false;
    const { engine, history, older, before } = await deleted((cmd) => {
      if (methodOf(cmd) === 'entity.destroy' && theirs && engine.slots.size > 3) {
        // Another client got there first.
        engine.destroy(paramsOf(cmd).entity!);
      }
      return refuse(cmd);
    });
    theirs = true;

    const result = await executeUndo(history, engine.call);

    expect(result).not.toHaveProperty('landed');
    expect(stepDiagnostic(result!)!.message).toContain('This delete can no longer be undone.');
    expect(engine.saved()).toEqual(before);
    expect(history.capture()).toEqual(older);
  });

  it('cleans nothing up when the connection is lost, and says how many are loose', async () => {
    let spawns = 0;
    const { engine, history } = await deleted((cmd) =>
      methodOf(cmd) === 'entity.spawn' && ++spawns === 3 ? new Error('the connection closed') : undefined,
    );

    const result = await executeUndo(history, engine.call);

    expect(result).toMatchObject({ ok: false, landed: true });
    expect(engine.calls.map(methodOf)).toEqual(['entity.spawn', 'entity.spawn', 'entity.spawn']);
    expect(stepDiagnostic(result!)!.message).toContain('At least 2 entities were restored without their parent');
  });

  it('sets the other parents when one is refused, and takes nothing back', async () => {
    const { engine, history } = await deleted((cmd) =>
      methodOf(cmd) === 'component.set' && paramsOf(cmd).entity!.index === 6 ? refusal('refused') : undefined,
    );

    const result = await executeUndo(history, engine.call);

    expect(result).toMatchObject({ ok: false, landed: true });
    expect(engine.saved()).toEqual([
      '0 top', '1 parent under top', '2 b under parent', '3 bystander', '4 a under parent', '5 c under parent', '6 leaf',
    ]);
    expect(engine.calls.map(methodOf)).not.toContain('entity.destroy');
    expect(stepDiagnostic(result!)!.message).toBe('refused. At least 1 entity was restored without their parent. Check the scene before saving.');
  });

  it('gives back what another client put under a single restored entity before the redo', async () => {
    const { engine, history } = family();
    await engine.remove(history, 'c');
    await executeUndo(history, engine.call);
    engine.add('theirs', 'c');
    const before = engine.saved();

    await executeRedo(history, engine.call);
    await executeUndo(history, engine.call);

    expect(engine.saved()).toEqual(before);
  });

  /** `parent` deleted, and then its own parent by another client. */
  async function orphaned(refuse: (cmd: Command) => unknown = () => undefined) {
    const deletion = await deleted(refuse);
    deletion.engine.destroy(deletion.engine.named('top'));
    return { ...deletion, before: deletion.engine.saved() };
  }

  it('sends no spawn when the parent of the deleted entity is gone', async () => {
    let spawns = 0;
    const { engine, history, older, before } = await orphaned((cmd) => {
      // Another client would add a child at the last spawn.
      if (methodOf(cmd) === 'entity.spawn' && ++spawns === 5) engine.add('theirs', 'leaf');
      return undefined;
    });

    const result = await executeUndo(history, engine.call);

    expect(engine.calls).toEqual([]);
    expect(engine.saved()).toEqual(before);
    expect(result).not.toHaveProperty('landed');
    expect(stepDiagnostic(result!)!.message).toBe('The parent of this entity is gone. This delete can no longer be undone.');
    expect(history.capture()).toEqual(older);
  });

  it('keeps the step when the connection is lost as the parent is looked for', async () => {
    const { engine, history } = await deleted((cmd) =>
      methodOf(cmd) === 'query.entities' ? new Error('the connection closed') : undefined,
    );
    const held = history.capture();

    const result = await executeUndo(history, engine.call);

    expect(result).toMatchObject({ ok: false });
    expect(engine.calls).toEqual([]);
    expect(history.capture()).toEqual(held);
  });

  it('goes on when the engine refuses to look for the parent', async () => {
    const { engine, history } = await deleted((cmd) =>
      methodOf(cmd) === 'query.entities' && (cmd.params as { entities?: unknown }).entities !== undefined
        ? refusal('no')
        : undefined,
    );

    expect(await executeUndo(history, engine.call)).toMatchObject({ ok: true });
  });

  it('says that an entity of another client went with what was taken back', async () => {
    const refuse = refusing('parent');
    const { engine, history } = await deleted((cmd) => {
      if (methodOf(cmd) === 'entity.spawn' && paramsOf(cmd).components!.Name === 'parent') {
        // Put under `b`, which was spawned just before.
        engine.spawn({ Name: 'theirs', Parent: engine.named('b') });
      }
      return refuse(cmd);
    });

    const result = await executeUndo(history, engine.call);

    expect(result).toMatchObject({ ok: false, landed: true });
    expect(stepDiagnostic(result!)!.message).toBe(
      'no such parent. An entity that another client had added went with it. This delete can no longer be undone.',
    );
  });

  it('says how many are loose when the connection is lost among the parents', async () => {
    let sets = 0;
    const { engine, history } = await deleted((cmd) =>
      methodOf(cmd) === 'component.set' && ++sets === 2 ? new Error('the connection closed') : undefined,
    );

    const result = await executeUndo(history, engine.call);

    expect(stepDiagnostic(result!)!.message).toContain('At least 3 entities were restored without their parent');
  });
});

describe('a cut history', () => {
  const entry = (i: number): UndoEntry => ({ kind: 'set', entity: E(i, 0), component: 'T', before: 0, after: i });

  it('is noted by the cap, forgotten by a clear and carried by a capture', () => {
    const h = new UndoHistory();
    for (let i = 0; i < UNDO_LIMIT; i += 1) h.push(entry(i));
    expect(h.isCut).toBe(false);
    h.pushGroup([entry(UNDO_LIMIT)]);
    expect(h.isCut).toBe(true);
    const copy = h.capture();
    h.clear();
    expect(h.isCut).toBe(false);
    h.put(copy);
    expect(h.isCut).toBe(true);
  });

  it('is said by an undo on the emptied stack, and not by a redo', async () => {
    const h = new UndoHistory();
    h.setEntityRefs(CORE_REFS);
    const { call } = recordingCaller(() => ACK);
    for (let i = 0; i <= UNDO_LIMIT; i += 1) h.push(entry(i));
    for (let i = 0; i < UNDO_LIMIT; i += 1) await executeUndo(h, call);

    const undo = await runUndoStep(h, executeUndo, call);

    expect(undo).toMatchObject({ stepped: true, edited: false });
    expect(undo.diagnostic!.message).toBe('Older steps are no longer available.');
    const empty = new UndoHistory();
    empty.setEntityRefs(CORE_REFS);
    expect((await runUndoStep(empty, executeUndo, call)).stepped).toBe(false);
    for (let i = 0; i < UNDO_LIMIT; i += 1) await executeRedo(h, call);
    expect((await runUndoStep(h, executeRedo, call)).stepped).toBe(false);
  });
});
