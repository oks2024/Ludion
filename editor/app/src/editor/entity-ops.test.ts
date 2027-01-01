import type { Command, ResponseBody } from '@ludion/protocol';
import { describe, expect, it } from 'vitest';
import { mutationToEntries } from './mutations';
import { type CallFn, type EntityId, UndoHistory, executeUndo } from './undo';
import { destroyEntity, duplicateEntity, spawnArchetype } from './entity-ops';

// --- helpers -----------------------------------------------------------------------------------

const E = (index: number, generation: number): EntityId => ({ index, generation });

/** The `method` off a recorded command, past the generated union's index signature. */
function methodOf(command: Command): string {
  return (command as { method: string }).method;
}

/** The `params` off a recorded command. */
function paramsOf(command: Command): Record<string, unknown> {
  return (command as { params?: Record<string, unknown> }).params ?? {};
}

/** A `CallFn` that records every command and answers via a per-method dispatch table. A handler that
 *  is a function is invoked (and may throw to simulate a rejection); anything else is returned as-is. */
function mockCall(
  calls: Command[],
  table: Record<string, ((command: Command) => ResponseBody) | ResponseBody>,
): CallFn {
  return async (command) => {
    calls.push(command);
    const entry = table[methodOf(command)];
    if (entry === undefined) {
      throw new Error(`unexpected method ${methodOf(command)}`);
    }
    return typeof entry === 'function' ? entry(command) : entry;
  };
}

const describeBody = {
  kind: 'engine_description',
  description: { components: { Transform: {}, Sprite: {}, Parent: {}, Name: {} } },
} as unknown as ResponseBody;

// --- spawnArchetype ----------------------------------------------------------------------------

describe('spawnArchetype', () => {
  const command = { method: 'entity.spawn', params: { name: 'Sprite', components: {} } } as Command;

  it('returns the spawn record and the fresh entity id', async () => {
    const calls: Command[] = [];
    const call = mockCall(calls, { 'entity.spawn': { kind: 'spawned', entity: E(5, 0) } as ResponseBody });
    const result = await spawnArchetype(command, call);
    expect(result.error).toBeUndefined();
    expect(result.newEntity).toEqual(E(5, 0));
    expect(result.records).toEqual([{ command, body: { kind: 'spawned', entity: E(5, 0) } }]);
  });

  it('fails when the response carries no entity', async () => {
    const calls: Command[] = [];
    const call = mockCall(calls, { 'entity.spawn': { kind: 'spawned' } as ResponseBody });
    const result = await spawnArchetype(command, call);
    expect(result.newEntity).toBeUndefined();
    expect(result.records).toEqual([]);
    expect(result.error).toBeInstanceOf(Error);
  });

  it('captures a rejection into error', async () => {
    const boom = new Error('rejected');
    const call: CallFn = () => Promise.reject(boom);
    const result = await spawnArchetype(command, call);
    expect(result.error).toBe(boom);
    expect(result.records).toEqual([]);
  });
});

// --- duplicateEntity ---------------------------------------------------------------------------

describe('duplicateEntity', () => {
  it('spawns a copy with a free name and an offset, keeping a parent outside the set', async () => {
    const selected = {
      Transform: { translation: [1, 2, 3] },
      Sprite: { size: [1, 1] },
      Name: 'brick',
      Parent: E(9, 0),
    };
    const calls: Command[] = [];
    const call = mockCall(calls, {
      'engine.describe': describeBody,
      'query.entities': {
        kind: 'query_result',
        entities: [
          { entity: E(1, 0), components: selected },
          { entity: E(2, 0), components: {} },
        ],
      } as unknown as ResponseBody,
      'entity.spawn': { kind: 'spawned', entity: E(7, 0) } as ResponseBody,
    });

    const result = await duplicateEntity(E(1, 0), call);

    expect(result.error).toBeUndefined();
    expect(result.newEntity).toEqual(E(7, 0));
    expect(result.records).toHaveLength(1);
    const spawn = result.records[0]!.command;
    expect(methodOf(spawn)).toBe('entity.spawn');
    // Name rides inside components; no `name` param (passing both is L3014). Parent copied verbatim.
    expect(paramsOf(spawn).name).toBeUndefined();
    expect(paramsOf(spawn).components).toEqual({ ...selected, Name: 'brick-2', Transform: { translation: [1.5, 2, 3] } });
    // The include list is the full registry component set from engine.describe.
    const query = calls.find((c) => methodOf(c) === 'query.entities')!;
    expect(paramsOf(query).include).toEqual(['Transform', 'Sprite', 'Parent', 'Name']);
  });

  it('fails when the selection is absent from the sweep', async () => {
    const calls: Command[] = [];
    const call = mockCall(calls, {
      'engine.describe': describeBody,
      'query.entities': { kind: 'query_result', entities: [{ entity: E(2, 0), components: {} }] } as unknown as ResponseBody,
    });
    const result = await duplicateEntity(E(1, 0), call);
    expect(result.newEntity).toBeUndefined();
    expect(result.records).toEqual([]);
    expect(result.error).toBeInstanceOf(Error);
    // Never reached the spawn.
    expect(calls.some((c) => methodOf(c) === 'entity.spawn')).toBe(false);
  });

  it('captures a rejection (e.g. describe fails) into error', async () => {
    const boom = new Error('describe rejected');
    const call = mockCall([], { 'engine.describe': () => { throw boom; } });
    const result = await duplicateEntity(E(1, 0), call);
    expect(result.error).toBe(boom);
    expect(result.records).toEqual([]);
  });
});

// --- destroyEntity -----------------------------------------------------------------------------

describe('destroyEntity', () => {
  it('sends one cascading entity.destroy and returns its record', async () => {
    const calls: Command[] = [];
    const call = mockCall(calls, {
      'entity.destroy': {
        kind: 'entity_destroyed',
        components: { Name: 'x' },
        descendants: [{ entity: E(10, 0), components: { Parent: E(4, 0) } }],
      } as ResponseBody,
    });
    const result = await destroyEntity(E(4, 0), call);
    expect(result.error).toBeUndefined();
    expect(calls.map(methodOf)).toEqual(['entity.destroy']);
    expect(result.records).toHaveLength(1);
    expect(paramsOf(result.records[0]!.command).entity).toEqual(E(4, 0));
  });

  it('captures a rejection into error with no records', async () => {
    const boom = new Error('destroy rejected');
    const call = mockCall([], { 'entity.destroy': () => { throw boom; } });
    const result = await destroyEntity(E(4, 0), call);
    expect(result.error).toBe(boom);
    expect(result.records).toEqual([]);
  });
});

describe('duplicateEntity — presentation ids', () => {
  const flagOf = (command: Command): unknown => (command.method === 'entity.spawn' ? command.params.presentation : undefined);
  async function duplicate(id: EntityId): Promise<Command> {
    const calls: Command[] = [];
    const call = mockCall(calls, {
      'engine.describe': describeBody,
      'query.entities': {
        kind: 'query_result',
        entities: [{ entity: id, components: { Transform: {} } }],
      } as unknown as ResponseBody,
      'entity.spawn': { kind: 'spawned', entity: E(7, 0) } as ResponseBody,
    });
    await duplicateEntity(id, call);
    return calls.find((c) => methodOf(c) === 'entity.spawn')!;
  }

  it('sends the flag for a presentation id', async () => {
    expect(flagOf(await duplicate(E(16777216, 0)))).toBe(true);
  });

  it('sends no flag for a sim id', async () => {
    expect('presentation' in paramsOf(await duplicate(E(3, 0)))).toBe(false);
  });
});

/** A fake engine over `initial`, with enough of the prefab methods to copy a two-part instance. */
function fakeWorld(initial: readonly [EntityId, Record<string, unknown>][], failOn?: (command: Command) => boolean) {
  const world = new Map(initial.map(([id, c]) => [id.index, { id, components: structuredClone(c) }]));
  let next = 100;
  const add = (components: Record<string, unknown>): EntityId => {
    const id = E(next++, 0);
    world.set(id.index, { id, components: structuredClone(components) });
    return id;
  };
  const call: CallFn = async (command) => {
    const params = paramsOf(command) as Record<string, never>;
    if (failOn?.(command)) throw new Error('refused');
    const reply = (body: unknown): ResponseBody => body as ResponseBody;
    switch (methodOf(command)) {
      case 'engine.describe': {
        const ref = { 'x-entity-ref': {} };
        const components = { Name: {}, Transform: {}, Parent: ref, Joint: { properties: { a: ref, b: ref } }, PrefabInstance: { properties: { root: ref } }, UiGroup: {}, UiText: { properties: { group: ref } } };
        return reply({ kind: 'engine_description', description: { components } });
      }
      case 'query.entities':
        return reply({ kind: 'query_result', entities: [...world.values()].map((e) => ({ entity: e.id, components: e.components })) });
      case 'entity.spawn':
        return reply({ kind: 'spawned', entity: add(params.components) });
      case 'component.set':
        world.get((params.entity as EntityId).index)!.components[params.component as string] = params.value;
        return reply({ kind: 'component_set' });
      case 'entity.destroy':
        if (!world.delete((params.entity as EntityId).index)) throw new Error('L0002');
        return reply({ kind: 'entity_destroyed', components: {}, descendants: [] });
      case 'prefab.overrides':
        return reply({
          kind: 'prefab_overrides',
          instances: [{ name: 'lamp', presentation: false, overrides: { bulb: ['/Light/intensity'], base: ['/Transform'] }, removed: [] }],
        });
      case 'prefab.spawn': {
        const name = params.name as string;
        const base = add({ Name: `${name}/base`, Transform: {} });
        const bulb = add({ Name: `${name}/bulb`, Parent: base, Light: { intensity: 1 } });
        for (const [id, part] of [[base, 'base'], [bulb, 'bulb']] as const) {
          world.get(id.index)!.components.PrefabInstance = { source: 'lamp.prefab.yaml', part, root: base };
        }
        return reply({ kind: 'prefab_spawned', entities: [base, bulb] });
      }
      default:
        throw new Error(`unexpected ${methodOf(command)}`);
    }
  };
  const named = (name: string) => [...world.values()].find((e) => e.components.Name === name)!;
  return { call, world, named };
}

describe('duplicateEntity: what the designer sees', () => {
  const table: [EntityId, Record<string, unknown>][] = [
    [E(1, 0), { Name: 'table', Transform: { translation: [0, 0, 0] } }],
    [E(2, 0), { Name: 'leg', Parent: E(1, 0), Joint: { a: E(1, 0), b: E(3, 0) } }],
    [E(3, 0), { Name: 'floor' }],
  ];

  it('copies descendants, remaps references inside the set and undoes in one step', async () => {
    const { call, world, named } = fakeWorld(table);
    const result = await duplicateEntity(E(1, 0), call);
    expect(result.error).toBeUndefined();
    expect(result.records).toHaveLength(2);
    const copy = named('table-2');
    expect(result.newEntity).toEqual(copy.id);
    const leg = [...world.values()].find((e) => e.components.Name === 'leg' && e.id.index >= 100)!;
    expect(leg.components.Parent).toEqual(copy.id);
    expect(leg.components.Joint).toEqual({ a: copy.id, b: E(3, 0) });

    const history = new UndoHistory();
    history.pushGroup(result.records.flatMap((record) => mutationToEntries(record)));
    expect((await executeUndo(history, call))?.ok).toBe(true);
    expect(world.size).toBe(3);
  });

  const lamp: [EntityId, Record<string, unknown>][] = [
    [E(1, 0), { Name: 'lamp/base', Transform: { translation: [4, 0, 0] }, PrefabInstance: { source: 'lamp.prefab.yaml', part: 'base', root: E(1, 0) } }],
    [E(2, 0), { Name: 'lamp/bulb', Parent: E(1, 0), Light: { intensity: 9 }, PrefabInstance: { source: 'lamp.prefab.yaml', part: 'bulb', root: E(1, 0) } }],
  ];

  it('copies a prefab instance as a new instance with its pose and changes', async () => {
    const { call, named } = fakeWorld(lamp);
    const result = await duplicateEntity(E(1, 0), call);
    expect(result.error).toBeUndefined();
    expect(result.notes).toEqual([]);
    expect(result.records).toHaveLength(2);
    expect(named('lamp-2/base').components.Transform).toEqual({ translation: [4.5, 0, 0] });
    expect(named('lamp-2/bulb').components.Light).toEqual({ intensity: 9 });
  });

  it('refuses one part of an instance and offers to unpack', async () => {
    const { call, world } = fakeWorld(lamp);
    const result = await duplicateEntity(E(2, 0), call);
    expect(String(result.error)).toContain('unpack');
    expect(world.size).toBe(2);
  });

  it('removes what it spawned when a later call fails', async () => {
    let spawns = 0;
    const { call, world } = fakeWorld(table, (c) => c.method === 'entity.spawn' && ++spawns === 2);
    const result = await duplicateEntity(E(1, 0), call);
    expect(result.error).toBeInstanceOf(Error);
    expect(result.records).toEqual([]);
    expect(world.size).toBe(3);
  });

  it('copies the main camera as a switched-off view, and a view under a free name', async () => {
    const { call, named } = fakeWorld([
      [E(1, 0), { Name: 'eye', Camera: {} }],
      [E(2, 0), { Name: 'radar', Camera: {}, RenderView: { name: 'radar' } }],
    ]);
    await duplicateEntity(E(1, 0), call);
    await duplicateEntity(E(2, 0), call);
    expect(named('eye-2').components.RenderView).toEqual({ name: 'camera', enabled: false });
    expect(named('radar-2').components.RenderView).toEqual({ name: 'radar-2' });
  });

  it('offsets every kind of screen piece', async () => {
    const kinds = ['UiText', 'UiShape', 'UiGroup', 'UiRadial', 'SubtitleView'];
    const { call, named } = fakeWorld(kinds.map((kind, i) => [E(i + 1, 0), { Name: kind, [kind]: { offset: [10, 10] } }]));
    for (const [i, kind] of kinds.entries()) {
      await duplicateEntity(E(i + 1, 0), call);
      expect(named(`${kind}-2`).components[kind]).toEqual({ offset: [26, 26] });
    }
  });

  it('copies the members of a screen group into the new group', async () => {
    const { call, world, named } = fakeWorld([
      [E(1, 0), { Name: 'panel', UiGroup: { offset: [0, 0] } }],
      [E(2, 0), { Name: 'title', UiText: { offset: [5, 5], group: E(1, 0) } }],
    ]);
    const result = await duplicateEntity(E(1, 0), call);
    expect(result.records).toHaveLength(2);
    const title = [...world.values()].find((e) => e.components.Name === 'title' && e.id.index >= 100)!;
    expect(title.components.UiText).toEqual({ offset: [5, 5], group: named('panel-2').id });
  });

  it('leaves out what a scene has only one of, and says so', async () => {
    const singles = { CameraRig: {}, AudioListener: {}, DirectionalLight: {}, Environment: {}, PostProcess: {}, GiVolume: {} };
    const { call, named } = fakeWorld([[E(1, 0), { Name: 'world', Mesh: {}, ...singles }]]);
    const result = await duplicateEntity(E(1, 0), call);
    expect(Object.keys(named('world-2').components)).toEqual(['Name', 'Mesh']);
    expect(result.notes).toHaveLength(6);
  });

  it('refuses a copy that would be empty, and says why', async () => {
    const { call, world } = fakeWorld([
      [E(1, 0), { Name: 'sun', Transform: {}, DirectionalLight: {} }],
      [E(2, 0), { Name: 'sky', Environment: {}, PostProcess: {} }],
    ]);
    const sun = await duplicateEntity(E(1, 0), call);
    expect((sun.error as Error).message).toBe('A scene has one sun, so it cannot be duplicated.');
    const sky = await duplicateEntity(E(2, 0), call);
    expect((sky.error as Error).message).toBe('A scene has one sky settings and one picture settings, so it cannot be duplicated.');
    expect(world.size).toBe(2);
  });

  it('gives a copied look profile a free name, and keeps its settings', async () => {
    const { call, named } = fakeWorld([[E(1, 0), { Name: 'night', PostProfile: { name: 'night' }, PostProcess: {} }]]);
    await duplicateEntity(E(1, 0), call);
    expect(named('night-2').components).toMatchObject({ PostProfile: { name: 'night-2' }, PostProcess: {} });
  });
});

