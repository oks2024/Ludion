import type { Command, ResponseBody } from '@ludion/protocol';
import { describe, expect, it } from 'vitest';
import type { FullResponse } from '../protocol/client';
import { componentSet } from '../protocol/commands';
import { gateClient, gateFor } from './editGate';
import { type EntityId, UndoHistory, executeUndo } from './undo';
import { runUndoStep } from './undoStep';

const E = (index: number, generation: number): EntityId => ({ index, generation });
const HERO = E(1, 0);
const CAMERA = E(2, 0);
const REFS = new Map([['CameraRig', ['/target']]]);

type Rig = { target: EntityId; distance: number };
type Cmd = { method: string; params: Record<string, any> };

/** Applies commands in send order, like the engine's queue; replies wait until released. */
function world() {
  const entities = new Map<string, Record<string, any>>([['2:0', { CameraRig: { target: HERO, distance: 5 } }]]);
  const sent: Cmd[] = [];
  const replies: (() => void)[] = [];
  let generation = 0;
  let closed = false;
  const key = (e: EntityId): string => `${e.index}:${e.generation}`;
  const apply = ({ method, params }: Cmd): unknown => {
    if (method === 'query.entities') {
      const found = [...entities].map(([k, components]) => {
        const [index, gen] = k.split(':').map(Number);
        return { entity: E(index!, gen!), components: structuredClone(components) };
      });
      return { kind: 'query_result', entities: found };
    }
    if (method === 'entity.spawn') {
      const entity = E(1, ++generation);
      entities.set(key(entity), structuredClone(params.components));
      return { kind: 'spawned', entity };
    }
    if (method === 'scene.load') {
      if (params.path === 'missing') throw new Error('no such scene');
      entities.clear();
      entities.set('2:0', { CameraRig: { target: HERO, distance: 99 } });
    }
    if (method === 'component.set') {
      const target = entities.get(key(params.entity));
      if (target === undefined) throw new Error('dead entity');
      target[params.component] = structuredClone(params.value);
    }
    return { kind: 'ack' };
  };
  const client = {
    callFull(command: Command): Promise<FullResponse> {
      if (closed) return Promise.reject(new Error('not connected'));
      const cmd = command as unknown as Cmd;
      sent.push(cmd);
      return new Promise((resolve, reject) => {
        let answer: () => void;
        try {
          const body = apply(cmd) as ResponseBody;
          answer = () => (closed ? reject(new Error('connection closed')) : resolve({ body, frame: 1, gameFrame: 1 }));
        } catch (error) {
          answer = () => reject(error);
        }
        replies.push(answer);
      });
    },
    async call(command: Command): Promise<ResponseBody> {
      return (await this.callFull(command)).body;
    },
  };
  let epoch = 0;
  const ownLoad = { then: (): void => {} };
  gateClient(client, () => epoch, () => ownLoad.then());
  const tick = (): Promise<void> => new Promise((r) => setTimeout(r, 0));
  return {
    client,
    ownLoad,
    sent,
    rig: (): Rig => entities.get('2:0')!.CameraRig,
    hero: (): EntityId => E(1, generation),
    replaceWorld: () => void (epoch += 1),
    close: () => void (closed = true),
    tick,
    /** Releases replies one at a time until `stop` holds or none is left. */
    async drain(order: 'oldest' | 'newest' = 'oldest', stop: () => boolean = () => false): Promise<void> {
      for (await tick(); !stop(); await tick()) {
        // A step sends its first command a timer after the writes it waited for.
        if (replies.length === 0) await tick();
        if (replies.length === 0) break;
        (order === 'oldest' ? replies.shift() : replies.pop())!();
      }
    },
    readSent: () => sent.some((c) => c.method === 'query.entities'),
  };
}

/** Undo of the delete respawns the hero and repairs the camera; the older step restores a distance. */
function history(): UndoHistory {
  const h = new UndoHistory();
  h.setEntityRefs(REFS);
  h.push({ kind: 'set', entity: CAMERA, component: 'CameraRig', before: { target: HERO, distance: 3 }, after: { target: HERO, distance: 5 } });
  h.push({ kind: 'destroy', entity: HERO, components: { Name: 'hero' } });
  return h;
}

const undo = (w: ReturnType<typeof world>, h: UndoHistory) =>
  gateFor(w.client).step((raw) => runUndoStep(h, executeUndo, raw));

const editRig = (w: ReturnType<typeof world>, distance: number) =>
  w.client.call(componentSet(CAMERA, 'CameraRig', { target: HERO, distance }));

describe('edit gate', () => {
  it.each(['oldest', 'newest'] as const)('restores both of two overlapping undos (%s reply first)', async (order) => {
    const w = world();
    const h = history();
    const first = undo(w, h);
    await w.drain(order, w.readSent);
    const second = undo(w, h);
    await w.drain(order);
    await Promise.all([first, second]);
    expect(w.rig()).toEqual({ target: w.hero(), distance: 3 });
  });

  it('keeps an edit sent during a repair, and the repaired reference with it', async () => {
    const w = world();
    const step = undo(w, history());
    await w.drain('oldest', w.readSent);
    const edit = editRig(w, 7);
    await w.drain();
    await Promise.all([step, edit]);
    expect(w.rig()).toEqual({ target: w.hero(), distance: 7 });
  });

  it('repairs an edit sent after the step from a value read before it', async () => {
    const w = world();
    const step = undo(w, history());
    await w.drain();
    await step;
    const edit = editRig(w, 7);
    await w.drain();
    await edit;
    expect(w.rig()).toEqual({ target: w.hero(), distance: 7 });
  });

  it('lets reads and sim commands through during a step', async () => {
    const w = world();
    const step = undo(w, history());
    void w.client.call({ method: 'sim.pause' });
    expect(w.sent.map((c) => c.method)).toContain('sim.pause');
    await w.drain();
    await step;
  });

  it('sends held edits in order and opens again after a step that throws', async () => {
    const w = world();
    const gate = gateFor(w.client);
    let fail = (_: Error): void => {};
    const step = gate.step(() => new Promise<never>((_, reject) => (fail = reject)));
    const edits = [editRig(w, 7), editRig(w, 8)];
    expect(w.sent).toHaveLength(0);
    const thrown = expect(step).rejects.toThrow('boom');
    fail(new Error('boom'));
    await thrown;
    await w.drain();
    await Promise.all(edits);
    expect(w.rig().distance).toBe(8);
    void editRig(w, 9);
    expect(w.rig().distance).toBe(9);
  });

  it('rejects held edits when the connection closes during a step, and opens again', async () => {
    const w = world();
    const step = undo(w, history());
    const edit = expect(editRig(w, 7)).rejects.toThrow('not connected');
    expect(w.sent.filter((c) => c.method === 'component.set')).toHaveLength(0);
    w.close();
    await w.drain();
    await step;
    await edit;
    await expect(editRig(w, 8)).rejects.toThrow('not connected');
  });

  it('never sends a held edit into another world, nor its remaps', async () => {
    const w = world();
    const step = undo(w, history());
    const edit = expect(editRig(w, 7)).rejects.toThrow('replaced');
    w.replaceWorld();
    await w.drain();
    await step;
    await edit;
    void editRig(w, 8);
    expect(w.rig().target).toEqual(HERO);
  });

  it('rejects edits held behind a scene load that lands', async () => {
    const w = world();
    const step = undo(w, history());
    const load = w.client.call({ method: 'scene.load', params: { path: 'other.yaml' } });
    const edit = expect(editRig(w, 7)).rejects.toThrow('replaced');
    await w.drain();
    await Promise.all([step, load, edit]);
  });

  it('keeps every field of the params while retargeting, unknown ones too', async () => {
    const w = world();
    const to = E(1, 9);
    await gateFor(w.client).step(async () => ({ remaps: [{ from: HERO, to }], refs: REFS }));
    const send = async (method: string, params: object): Promise<unknown> => {
      void w.client.callFull({ method, params } as unknown as Command).catch(() => {});
      await w.drain();
      return w.sent.at(-1);
    };
    const extra = { later: [1] };
    const value = { target: HERO, later: 2 };
    expect(await send('component.set', { entity: HERO, component: 'CameraRig', value, ...extra })).toEqual({
      method: 'component.set',
      params: { entity: to, component: 'CameraRig', value: { target: to, later: 2 }, ...extra },
    });
    expect(await send('entity.spawn', { parent: HERO, components: { CameraRig: value, Name: 'x' }, ...extra })).toEqual({
      method: 'entity.spawn',
      params: { parent: to, components: { CameraRig: { target: to, later: 2 }, Name: 'x' }, ...extra },
    });
    expect(await send('prefab.revert', { instance: HERO, ...extra })).toEqual({
      method: 'prefab.revert',
      params: { instance: to, ...extra },
    });
  });

  it('runs a step only after the edits already sent are answered', async () => {
    const w = world();
    const edit = editRig(w, 7);
    let started = false;
    const step = gateFor(w.client).step(async () => {
      started = true;
      return { remaps: [], refs: REFS };
    });
    await w.tick();
    expect(started).toBe(false);
    await w.drain();
    await Promise.all([edit, step]);
    expect(started).toBe(true);
  });
});

describe('an edit on its way', () => {
  it('is pending from the send to the answer, held behind a step too, and a save is none', async () => {
    const w = world();
    const pending = () => gateFor(w.client).pending();
    void w.client.call({ method: 'scene.save', params: {} } as Command);
    void w.client.call({ method: 'query.entities', params: {} } as unknown as Command);
    expect(pending()).toBe(false);
    await w.drain();

    const sent = editRig(w, 7);
    expect(pending()).toBe(true);
    await w.drain();
    await sent;
    expect(pending()).toBe(false);

    let release = () => {};
    const step = gateFor(w.client).step(async () => {
      await new Promise<void>((done) => (release = done));
      return { remaps: [], refs: REFS };
    });
    const held = editRig(w, 8);
    expect(pending()).toBe(true);
    await w.tick();
    release();
    await w.drain();
    await Promise.all([step, held]);
    expect(pending()).toBe(false);
  });
});

describe('an undo around a scene load', () => {
  const load = (w: ReturnType<typeof world>, path = 'other.yaml') =>
    w.client.call({ method: 'scene.load', params: { path } });
  const writes = (w: ReturnType<typeof world>) =>
    w.sent.slice(w.sent.findIndex((c) => c.method === 'scene.load') + 1).filter((c) => c.method !== 'query.entities');

  /** The app's wiring: the history clears on our own load's reply and again on `scene.changed`. */
  function loading() {
    const w = world();
    const h = history();
    w.ownLoad.then = () => h.clear();
    const changed = (lag: number) =>
      new Promise<void>((done) =>
        setTimeout(() => {
          w.replaceWorld();
          h.clear();
          done();
        }, lag),
      );
    return { w, h, changed };
  }

  it.each([3, 30])('does not run on the new scene (event %i ms after the reply)', async (lag) => {
    for (const pressed of ['before the reply', 'in the gap'] as const) {
      const { w, h, changed } = loading();
      const loaded = load(w);
      let step = pressed === 'before the reply' ? undo(w, h) : undefined;
      await w.drain();
      await loaded;
      const event = changed(lag);
      step ??= undo(w, h);
      await w.drain();
      await Promise.all([step, event]);
      expect(writes(w)).toEqual([]);
      expect(w.rig()).toEqual({ target: HERO, distance: 99 });
    }
  });

  it('leaves the history alone when it is dropped, and undo works afterwards', async () => {
    const w = world();
    const h = history();
    const loaded = load(w);
    const step = undo(w, h);
    await w.drain();
    await Promise.all([loaded, step]);
    expect(await step).toBeNull();
    expect(h.canUndo).toBe(true);
    h.clear();
    h.push({ kind: 'set', entity: CAMERA, component: 'CameraRig', before: { target: HERO, distance: 7 }, after: { target: HERO, distance: 99 } });
    const again = undo(w, h);
    await w.drain();
    await again;
    expect(w.rig().distance).toBe(7);
  });

  it('runs after a load that is refused', async () => {
    const { w, h } = loading();
    const loaded = expect(load(w, 'missing')).rejects.toThrow('no such scene');
    const step = undo(w, h);
    await w.drain();
    await Promise.all([loaded, step]);
    expect(w.sent.some((c) => c.method === 'entity.spawn')).toBe(true);
  });
});

describe('commands that run ticks', () => {
  const send = (w: ReturnType<typeof world>, method: string, params?: object) =>
    w.client.call({ method, ...(params === undefined ? {} : { params }) } as unknown as Command);
  const order = (w: ReturnType<typeof world>) =>
    w.sent.map((c) => c.method).filter((m) => m === 'scene.save' || m.startsWith('sim.') || m === 'sequence.seek');

  it('queue behind a held save in the order pressed, a pause among them', async () => {
    const w = world();
    const step = undo(w, history());
    const all = [
      send(w, 'scene.save', { path: 'a.yaml' }),
      send(w, 'sim.resume'),
      send(w, 'sim.step', { ticks: 1 }),
      send(w, 'sim.pause'),
      send(w, 'sequence.seek', {}),
    ];
    expect(order(w)).toEqual([]);
    await w.drain();
    await Promise.all([step, ...all]);
    expect(order(w)).toEqual(['scene.save', 'sim.resume', 'sim.step', 'sim.pause', 'sequence.seek']);
  });

  it('a pause with no resume ahead of it is not delayed; with nothing held all pass at once', async () => {
    const w = world();
    void send(w, 'sim.resume');
    expect(order(w)).toEqual(['sim.resume']);
    const step = undo(w, history());
    const save = send(w, 'scene.save', { path: 'a.yaml' });
    const pause = send(w, 'sim.pause');
    expect(order(w)).toEqual(['sim.resume', 'sim.pause']);
    await w.drain();
    await Promise.all([step, save, pause]);
  });
});

describe('a step that needs its request id', () => {
  it('sends through callFull, unrewritten, with the id reported', async () => {
    const seen: number[] = [];
    const client = {
      async callFull(_command: Command, onRequestId?: (id: number) => void): Promise<FullResponse> {
        onRequestId?.(42);
        return { body: { kind: 'ack' } as ResponseBody, frame: 1, gameFrame: 1 };
      },
    };
    gateClient(client, () => 0, () => {});
    const out = await gateFor(client).step(async (_raw, send) => {
      await send({ method: 'engine.restore', params: { snapshot: {} } }, (id) => void seen.push(id));
      return { remaps: [], refs: new Map() };
    });
    expect(out).not.toBeNull();
    expect(seen).toEqual([42]);
  });
});
