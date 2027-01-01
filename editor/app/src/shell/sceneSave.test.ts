import { describe, expect, it, vi } from 'vitest';
import type { Command, ResponseBody } from '@ludion/protocol';
import { createSceneSaver, type SaveOptions, type SceneSaveDeps } from './sceneSave';
import { nextStart, type StartFrame } from './playedWorld';
import type { ChoiceRequest } from './choice';
import { beginCompare, CompareHolds, endCompare } from '../editor/compare';
import { ProtocolError } from '../protocol/client';
import { clientChanged } from './clientChange';
import { sceneChangeOutcome } from './sceneChange';
import { INITIAL_SESSION, isDirty, reduceSession, type SessionEvent } from './session';
import { SCENE_SAVE_CONFLICT_CODE, SCENE_SAVE_UNLOADABLE_CODE } from './saveResult';

const ACK = { kind: 'ack' } as unknown as ResponseBody;

interface Rig {
  readonly deps: SceneSaveDeps;
  readonly sent: Command[];
  readonly asked: ChoiceRequest[];
}

function rig(
  over: Partial<SceneSaveDeps> & {
    start?: number | null;
    now?: number;
    answer?: string | null;
    frameFails?: boolean;
  } = {},
): Rig {
  const sent: Command[] = [];
  const asked: ChoiceRequest[] = [];
  const { start = 40, now = 40, answer = 'cancel', frameFails = false, ...rest } = over;
  const deps: SceneSaveDeps = {
    path: 'main.yaml',
    generator: { kind: 'none' },
    unsaved: 'main.yaml',
    startFrame: () => start,
    scene: () => 0,
    settleCompare: () => Promise.resolve(),
    call: (command, onRequestId) => {
      sent.push(command);
      if (command.method === 'sim.hash' && frameFails) {
        return Promise.reject(new Error('busy'));
      }
      onRequestId?.(sent.length);
      return Promise.resolve({ body: ACK, frame: now });
    },
    choose: (request) => {
      asked.push(request);
      return Promise.resolve(answer);
    },
    onSaveStarted: () => () => {},
    onPlayedConfirmed: () => {},
    takenPaths: () => Promise.resolve(['main.yaml']),
    load: async (path) => {
      sent.push({ method: 'scene.load', params: { path } });
    },
    ...rest,
  };
  return { deps, sent, asked };
}

const methods = (sent: readonly Command[]): string[] => sent.map((command) => command.method);

describe('sceneSave', () => {
  it('saves a world that has not run without asking', async () => {
    const { deps, sent, asked } = rig();
    await expect(createSceneSaver()(deps)).resolves.toMatchObject({ kind: 'saved', frame: 40 });
    expect(asked).toEqual([]);
    expect(methods(sent)).toEqual(['sim.hash', 'scene.save']);
  });

  it('asks when the world ran, and Cancel sends no save', async () => {
    const { deps, sent, asked } = rig({ now: 900 });
    await expect(createSceneSaver()(deps)).resolves.toEqual({ kind: 'cancelled' });
    expect(asked).toHaveLength(1);
    expect(asked[0]?.cancel).toBe('cancel');
    expect(asked[0]?.buttons.map((b) => b.label)).toEqual(['Save anyway', 'Reload scene', 'Cancel']);
    expect(methods(sent)).not.toContain('scene.save');
  });

  it('asks when the start is unknown and the frame is above 0', async () => {
    const { deps, asked } = rig({ start: null, now: 5 });
    await createSceneSaver()(deps);
    expect(asked).toHaveLength(1);
  });

  it('asks when the frame read fails', async () => {
    const { deps, sent, asked } = rig({ frameFails: true });
    await expect(createSceneSaver()(deps)).resolves.toEqual({ kind: 'cancelled' });
    expect(asked).toHaveLength(1);
    expect(methods(sent)).not.toContain('scene.save');
  });

  it('says a reload loses the edits only when there are some', async () => {
    const dirty = rig({ now: 41 });
    const clean = rig({ now: 41, unsaved: null });
    await createSceneSaver()(dirty.deps);
    await createSceneSaver()(clean.deps);
    expect(dirty.asked[0]?.message).toContain('Reload scene throws away the unsaved edits to main.yaml.');
    expect(clean.asked[0]?.message).not.toContain('unsaved edits');
  });

  it('Save anyway saves', async () => {
    const { deps, sent } = rig({ now: 41, answer: 'save' });
    await expect(createSceneSaver()(deps)).resolves.toMatchObject({ kind: 'saved' });
    expect(methods(sent)).toEqual(['sim.hash', 'scene.save']);
  });

  it('Reload scene loads and does not save', async () => {
    const { deps, sent } = rig({ now: 41, answer: 'reload' });
    await expect(createSceneSaver()(deps)).resolves.toEqual({ kind: 'cancelled' });
    expect(methods(sent)).toEqual(['sim.hash', 'scene.load']);
  });

  it('a question already open refuses, and nothing is saved', async () => {
    const { deps, sent } = rig({ now: 41, answer: null });
    await expect(createSceneSaver()(deps)).resolves.toEqual({ kind: 'cancelled' });
    expect(methods(sent)).not.toContain('scene.save');
  });

  it('does not ask again when the caller already did', async () => {
    const { deps, asked, sent } = rig({ now: 41 });
    await createSceneSaver()(deps, { playedAccepted: true });
    expect(asked).toEqual([]);
    expect(methods(sent)).toContain('scene.save');
  });

  it('a scene replaced while the question was open is not saved', async () => {
    let scene = 0;
    const { deps, sent } = rig({
      now: 41,
      scene: () => scene,
      choose: () => {
        scene += 1;
        return Promise.resolve('save');
      },
    });
    await expect(createSceneSaver()(deps)).resolves.toMatchObject({ kind: 'refused' });
    expect(methods(sent)).not.toContain('scene.save');
  });

  it('a generated scene sends nothing', async () => {
    const { deps, sent } = rig({ now: 41, generator: { kind: 'generated', script: 'gen.rs' } });
    await expect(createSceneSaver()(deps)).resolves.toEqual({ kind: 'refused', reason: null });
    expect(sent).toEqual([]);
  });

  it('a second call while one runs does not save again, and the next one does', async () => {
    const { deps, sent } = rig();
    const save = createSceneSaver();
    const [first, second] = await Promise.all([save(deps), save(deps)]);
    expect([first.kind, second.kind]).toEqual(['saved', 'refused']);
    expect(methods(sent).filter((m) => m === 'scene.save')).toHaveLength(1);
    await expect(save(deps)).resolves.toMatchObject({ kind: 'saved' });
  });

  it('a rejected save is failed, cancels its registration and frees the next one', async () => {
    let cancelled = 0;
    const { deps } = rig({
      call: (command, onRequestId) => {
        if (command.method === 'sim.hash') {
          return Promise.resolve({ body: ACK, frame: 40 });
        }
        onRequestId?.(1);
        return Promise.reject(new Error('disk full'));
      },
      onSaveStarted: () => () => {
        cancelled += 1;
      },
    });
    const save = createSceneSaver();
    await expect(save(deps)).resolves.toMatchObject({ kind: 'failed' });
    await expect(save(deps)).resolves.toMatchObject({ kind: 'failed' });
    expect(cancelled).toBe(2);
  });

  it('restores a held comparison before the save goes out', async () => {
    const holds = new CompareHolds();
    const { deps, sent } = rig({ settleCompare: () => holds.settle() });
    const start = beginCompare('PostProcess', { index: 1, generation: 0 }, { exposure: 1.3 }, { exposure: 1 });
    if (start === null) throw new Error('no compare');
    let held = true;
    holds.register(() => {
      if (held) {
        held = false;
        void holds.restore(start.session, () => deps.call(endCompare(start.session).command));
      }
    });
    await createSceneSaver()(deps);
    expect(methods(sent)).toEqual(['component.set', 'sim.hash', 'scene.save']);
    expect(sent[0]).toMatchObject({ params: { value: { exposure: 1.3 } } });
  });

  it('does not save when a restore fails', async () => {
    const { deps, sent } = rig({ settleCompare: () => Promise.reject(new Error('rejected')) });
    await expect(createSceneSaver()(deps)).resolves.toMatchObject({ kind: 'failed' });
    expect(sent).toEqual([]);
  });
});

describe('CompareHolds', () => {
  it('waits for a restore already in flight', async () => {
    const holds = new CompareHolds();
    let finish = (): void => {};
    const held = beginCompare('GiVolume', { index: 1, generation: 0 }, null, { bounce: 0 })!;
    void holds.restore(held.session, () => new Promise<void>((resolve) => (finish = resolve)));
    let settled = false;
    const done = holds.settle().then(() => (settled = true));
    await Promise.resolve();
    expect(settled).toBe(false);
    finish();
    await done;
    expect(settled).toBe(true);
  });

  it('retries a failed restore at the next settle', async () => {
    const { holds, engine, hold } = engineRig();
    await hold();
    await holds.settle();
    expect(engine.value()).toEqual(AUTHORED);
  });

  it('refuses every save while the restore keeps failing, naming the component', async () => {
    const { holds, engine, hold } = engineRig();
    await hold();
    engine.setError = new Error('busy');
    await expect(holds.settle()).rejects.toThrow(/GiVolume.*[Rr]eloading the scene/);
    await expect(holds.settle()).rejects.toThrow('busy');
    engine.setError = null;
    await expect(holds.settle()).resolves.toBeUndefined();
    expect(engine.value()).toEqual(AUTHORED);
  });

  it('gives up a restore whose entity is gone', async () => {
    const { holds, engine, hold } = engineRig();
    await hold();
    engine.dead = true;
    await expect(holds.settle()).resolves.toBeUndefined();
  });

  it('keeps a hand edit made between the failure and the retry', async () => {
    const { holds, engine, hold } = engineRig();
    await hold();
    engine.components.set('GiVolume', { sky_visibility: 0, bounce: 3 });
    await holds.settle();
    expect(engine.value()).toEqual({ sky_visibility: 1, bounce: 3 });

    const edited = engineRig();
    await edited.hold();
    edited.engine.components.set('GiVolume', { sky_visibility: 0.5, bounce: 1 });
    await edited.holds.settle();
    expect(edited.engine.value()).toEqual({ sky_visibility: 0.5, bounce: 1 });
  });

  it('removes a component the press created, unless it was edited since', async () => {
    const plain = engineRig();
    await plain.hold(null);
    await plain.holds.settle();
    expect(plain.engine.value()).toBeUndefined();

    const edited = engineRig();
    await edited.hold(null);
    edited.engine.components.set('GiVolume', { sky_visibility: 0, bounce: 3 });
    await edited.holds.settle();
    expect(edited.engine.value()).toEqual({ sky_visibility: 1, bounce: 3 });
  });

  it('clear forgets failed restores', async () => {
    const { holds, engine, hold } = engineRig();
    await hold();
    holds.clear();
    await expect(holds.settle()).resolves.toBeUndefined();
    expect(engine.value()).toEqual({ sky_visibility: 0, bounce: 1 });
  });

  it('an unregistered view is not asked to release', async () => {
    const holds = new CompareHolds();
    let released = 0;
    const off = holds.register(() => (released += 1));
    off();
    await holds.settle();
    expect(released).toBe(0);
  });
});

const AUTHORED = { sky_visibility: 1, bounce: 1 };
const DEFAULTS: Record<string, unknown> = { sky_visibility: 1, bounce: 1 };
const ENTITY_ID = { index: 3, generation: 1 };

/** One entity's components behind the wire, and the holds connected to it. */
function engineRig() {
  const engine = {
    components: new Map<string, Record<string, unknown>>([['GiVolume', AUTHORED]]),
    frame: 100 as number | null,
    dead: false,
    generation: ENTITY_ID.generation,
    down: false,
    setError: null as Error | null,
    sent: [] as Command[],
    value: () => engine.components.get('GiVolume'),
  };
  const refuse = (code: string) => Promise.reject(new ProtocolError({ code, message: code }));
  const callFull = (command: Command, onRequestId?: (id: number) => void) => {
    if (engine.down) return Promise.reject(new Error('not connected'));
    engine.sent.push(command);
    onRequestId?.(engine.sent.length);
    const reply = (body: unknown) => Promise.resolve({ body: body as ResponseBody, frame: engine.frame });
    if (command.method === 'sim.hash' || command.method === 'scene.save') return reply(ACK);
    const { component, entity } = command.params as { component: string; entity: { generation: number } };
    if (engine.dead || entity.generation !== engine.generation) return refuse('L0002');
    const live = engine.components.get(component);
    if (command.method === 'component.set') {
      if (engine.setError !== null) return Promise.reject(engine.setError);
      engine.components.set(component, { ...DEFAULTS, ...(command.params.value as object) });
      return reply(ACK);
    }
    if (live === undefined) return refuse('L3006');
    if (command.method === 'component.remove') {
      engine.components.delete(component);
      return reply(ACK);
    }
    return reply({ kind: 'component_value', value: live });
  };
  const link = { url: 'ws://a', callFull };
  const holds = new CompareHolds();
  holds.connect(link, null);
  /** Presses and releases over a connection that drops the release. */
  const hold = async (current: Record<string, unknown> | null = AUTHORED) => {
    if (current === null) engine.components.delete('GiVolume');
    const start = beginCompare('GiVolume', ENTITY_ID, current, { sky_visibility: 0 })!;
    await callFull(start.patch.command);
    await holds.pressed(start.session, (command) => callFull(command));
    await holds.restore(start.session, () => Promise.reject(new Error('closed'))).catch(() => {});
    engine.sent.length = 0;
  };
  return { engine, link, holds, hold, callFull };
}

describe('a held comparison after delete and undo', () => {
  const remap = [{ from: ENTITY_ID, to: { index: 3, generation: 2 } }];

  it('follows the entity to its new id before calling it gone', async () => {
    const { holds, engine, hold } = engineRig();
    await hold();
    engine.generation = 2;
    holds.remap(remap, new Map());
    await holds.settle();
    expect(engine.value()).toEqual(AUTHORED);
  });

  it('follows references in the captured value', async () => {
    const { holds, engine, hold } = engineRig();
    const other = { index: 7, generation: 0 };
    const moved = { index: 7, generation: 4 };
    await hold({ sky_visibility: other, bounce: 1 } as unknown as Record<string, unknown>);
    holds.remap([{ from: other, to: moved }], new Map([['GiVolume', ['/sky_visibility']]]));
    await holds.settle();
    expect(engine.value()).toEqual({ sky_visibility: moved, bounce: 1 });
  });
});

describe('remaps across a change of client', () => {
  const remap = [{ from: ENTITY_ID, to: { index: 3, generation: 2 } }];
  const restart = (holds: CompareHolds, link: { url: string; callFull: ReturnType<typeof engineRig>['callFull'] }) => {
    holds.connect(null, 100);
    holds.connect(link, 100);
  };

  it('are forgotten when nothing is held, so a later restore keeps its own id', async () => {
    const { holds, engine, link, hold } = engineRig();
    holds.remap(remap, new Map());
    restart(holds, link);
    await hold();
    await holds.settle();
    expect(engine.value()).toEqual(AUTHORED);
  });

  it('stay while a record is pending', async () => {
    const { holds, engine, link, hold } = engineRig();
    await hold();
    engine.generation = 2;
    holds.remap(remap, new Map());
    restart(holds, link);
    await holds.settle();
    expect(engine.value()).toEqual(AUTHORED);
  });
});

describe('the way out of a refused save', () => {
  it('names the field, and setting it by hand frees the save', async () => {
    const { holds, engine, hold } = engineRig();
    await hold();
    engine.setError = new Error('invalid');
    await expect(holds.settle()).rejects.toThrow(/sky_visibility.*by hand/);
    engine.components.set('GiVolume', { sky_visibility: 0.4, bounce: 1 });
    await expect(holds.settle()).resolves.toBeUndefined();
    expect(engine.value()).toEqual({ sky_visibility: 0.4, bounce: 1 });
  });
});

describe('a world replaced while restores are pending', () => {
  it.each(['reads', 'fails'] as const)('writes nothing into the new one, and reports nothing (the read %s)', async (read) => {
    const { engine, holds, hold, callFull } = engineRig();
    await hold();
    engine.components.set('Fog', { density: 1 });
    const fog = beginCompare('Fog', ENTITY_ID, { density: 1 }, { density: 0 })!;
    await callFull(fog.patch.command);
    await holds.restore(fog.session, () => Promise.reject(new Error('closed'))).catch(() => {});

    let replaced = false;
    holds.connect(
      {
        url: 'ws://a',
        callFull: async (command) => {
          const reply = await callFull(command);
          if (command.method !== 'component.get' || replaced) return reply;
          replaced = true;
          // The new scene's author wrote the neutral values.
          engine.components.set('GiVolume', { sky_visibility: 0, bounce: 1 });
          engine.components.set('Fog', { density: 0 });
          holds.clear();
          if (read === 'fails') throw new Error('gone');
          return reply;
        },
      },
      100,
    );
    await expect(holds.settle()).resolves.toBeUndefined();
    expect(engine.value()).toEqual({ sky_visibility: 0, bounce: 1 });
    expect(engine.components.get('Fog')).toEqual({ density: 0 });
  });
});

describe('a held comparison across a reconnect', () => {
  const drop = (holds: CompareHolds, engine: { down: boolean }) => {
    engine.down = true;
    holds.connect(null, 100);
  };

  it('puts the authored value back on the same engine before the save', async () => {
    const { engine, link, holds, hold, callFull } = engineRig();
    await hold();
    drop(holds, engine);
    engine.down = false;
    engine.frame = 160;
    clientChanged({ start: 100, epoch: 1 }, holds, link, 100);
    const { deps } = rig({
      start: 160,
      now: 160,
      settleCompare: () => holds.settle(),
      call: callFull,
    });
    await expect(createSceneSaver()(deps)).resolves.toMatchObject({ kind: 'saved' });
    const wire = methods(engine.sent);
    expect(wire.indexOf('component.set')).toBeGreaterThan(-1);
    expect(wire.indexOf('component.set')).toBeLessThan(wire.indexOf('scene.save'));
    expect(engine.value()).toEqual(AUTHORED);
  });

  it('sends it again as soon as the engine answers, without a save', async () => {
    const { engine, link, holds, hold } = engineRig();
    await hold();
    drop(holds, engine);
    engine.down = false;
    clientChanged({ start: 100, epoch: 1 }, holds, link, 100);
    await vi.waitFor(() => expect(engine.value()).toEqual(AUTHORED));
  });

  it('refuses the save while the engine has not answered, and sends nothing', async () => {
    const { engine, link, holds, hold } = engineRig();
    await hold();
    drop(holds, engine);
    await expect(holds.settle()).rejects.toThrow();
    holds.connect(link, 100);
    await expect(holds.settle()).rejects.toThrow();
    expect(engine.sent).toEqual([]);
  });

  it('resends nothing to a new engine or another address', async () => {
    for (const [url, frame] of [['ws://a', 4], ['ws://b', 500]] as const) {
      const { engine, link, holds, hold } = engineRig();
      await hold();
      drop(holds, engine);
      engine.down = false;
      engine.frame = frame;
      holds.connect({ ...link, url }, 100);
      await holds.settle();
      expect(methods(engine.sent).filter((m) => m.startsWith('component.'))).toEqual([]);
    }
  });

  it('a client change moves the epoch and forgets the start frame', () => {
    const next = clientChanged({ start: 40, epoch: 2 }, new CompareHolds(), null, 40);
    expect(next).toEqual({ start: nextStart(40, { type: 'connected' }), epoch: 3 });
  });
});

/** The app's side of the saver: a world at `now`, and the start it remembers between saves. */
function session() {
  const world = { now: 500, frameFails: false, saveError: null as Error | null, answer: 'save' };
  let start: StartFrame = nextStart(null, { type: 'connected' });
  let asked = 0;
  const saver = createSceneSaver();
  const save = async (options: SaveOptions = {}) => {
    const { deps } = rig({
      startFrame: () => start,
      call: (command) => {
        if (command.method === 'sim.hash' && world.frameFails) return Promise.reject(new Error('busy'));
        if (command.method === 'scene.save' && world.saveError !== null) return Promise.reject(world.saveError);
        return Promise.resolve({ body: ACK, frame: world.now });
      },
      choose: () => {
        asked += 1;
        return Promise.resolve(world.answer);
      },
      onPlayedConfirmed: (frame) => {
        start = nextStart(start, { type: 'confirmed', frame });
      },
    });
    const result = await saver(deps, options);
    if (result.kind === 'saved') start = nextStart(start, { type: 'saved', frame: result.frame });
    return result.kind;
  };
  return { world, save, asked: () => asked };
}

describe('how often the played question comes', () => {
  it('once after connecting to a game that ran, then only after the world advanced again', async () => {
    const { world, save, asked } = session();
    expect(await save()).toBe('saved');
    expect(asked()).toBe(1);
    expect(await save()).toBe('saved');
    expect(asked()).toBe(1);
    world.now += 30;
    await save();
    expect(asked()).toBe(2);
  });

  it('a confirmed answer stands through a conflict and a failed save', async () => {
    for (const error of [new Error('L0402: conflict'), new Error('disk full')]) {
      const { world, save, asked } = session();
      world.saveError = error;
      expect(await save()).not.toBe('saved');
      world.saveError = null;
      expect(await save({ force: true })).toBe('saved');
      expect(asked()).toBe(1);
    }
  });

  it('a confirmation from an exit dialog stands too', async () => {
    const { world, save, asked } = session();
    world.saveError = new Error('disk full');
    await save({ playedAccepted: true, playedFrame: world.now });
    world.saveError = null;
    await save();
    expect(asked()).toBe(0);
  });

  it('Cancel, Reload and an unreadable frame confirm nothing', async () => {
    for (const answer of ['cancel', 'reload']) {
      const { world, save, asked } = session();
      world.answer = answer;
      await save();
      await save();
      expect(asked()).toBe(2);
    }
    const { world, save, asked } = session();
    world.frameFails = true;
    world.saveError = new Error('disk full');
    await save();
    await save({ playedAccepted: true, playedFrame: null });
    world.frameFails = false;
    await save();
    expect(asked()).toBe(2);
  });
});

const BASE_LOST = new ProtocolError({ code: 'L3060', message: 'the base record is gone' });

/** `scene.check` on a path with no file. */
const ABSENT = { kind: 'scene_checked', valid: false, diagnostics: [{ code: 'L1015' }] } as unknown as ResponseBody;

/** An engine that lost the base of `main.yaml`: it refuses that path and takes any other. */
function baseLost(
  over: Parameters<typeof rig>[0] & {
    copyError?: Error;
    /** The `scene.check` answer, by path and by how often that path was asked. */
    check?: (path: string, nth: number) => ResponseBody | Error;
  } = {},
) {
  const sent: Command[] = [];
  const started: string[] = [];
  const undone: string[] = [];
  const { copyError, check = () => ABSENT, ...rest } = over;
  const checked: string[] = [];
  const made = rig({
    answer: 'copy',
    call: (command, onRequestId) => {
      sent.push(command);
      onRequestId?.(sent.length);
      if (command.method === 'scene.check') {
        const { path } = command.params;
        checked.push(path);
        const answer = check(path, checked.filter((other) => other === path).length);
        return answer instanceof Error ? Promise.reject(answer) : Promise.resolve({ body: answer, frame: 40 });
      }
      if (command.method === 'scene.save') {
        const { path } = command.params as { path: string };
        if (path === 'main.yaml') return Promise.reject(BASE_LOST);
        if (copyError !== undefined) return Promise.reject(copyError);
      }
      return Promise.resolve({ body: ACK, frame: 40 });
    },
    onSaveStarted: (_id, path) => {
      started.push(path);
      return () => undone.push(path);
    },
    ...rest,
  });
  const saves = () => sent.filter((c) => c.method === 'scene.save').map((c) => c.params);
  return { ...made, saves, started, undone, checked };
}

describe('a save refused because the base is lost', () => {
  it.each([{}, { force: true }])('asks, and Cancel sends nothing more (%o)', async (options) => {
    const { deps, asked, saves, undone } = baseLost({ answer: 'cancel' });
    await expect(createSceneSaver()(deps, options)).resolves.toEqual({ kind: 'cancelled' });
    expect(asked.map((q) => q.title)).toEqual(['Save a full copy?']);
    expect(saves()).toHaveLength(1);
    expect(undone).toEqual(['main.yaml']);
  });

  it('a question already open sends nothing more', async () => {
    const { deps, saves } = baseLost({ answer: null });
    await expect(createSceneSaver()(deps)).resolves.toEqual({ kind: 'cancelled' });
    expect(saves()).toHaveLength(1);
  });

  it('copy sends one forced save to a free name and never forces the original', async () => {
    const { deps, saves, started, undone } = baseLost({
      takenPaths: () => Promise.resolve(['main.yaml', 'Main-Full.yaml']),
    });
    await expect(createSceneSaver()(deps)).resolves.toMatchObject({ kind: 'saved', copyPath: 'main-full-2.yaml' });
    expect(saves()).toEqual([{ path: 'main.yaml' }, { path: 'main-full-2.yaml', force: true }]);
    expect(started).toEqual(['main.yaml', 'main-full-2.yaml']);
    expect(undone).toEqual(['main.yaml']);
  });

  it('writes nothing when the world is replaced while asking', async () => {
    let scene = 0;
    const { deps, saves } = baseLost({
      scene: () => scene,
      choose: () => {
        scene += 1;
        return Promise.resolve('copy');
      },
    });
    await expect(createSceneSaver()(deps)).resolves.toMatchObject({ kind: 'refused', reason: expect.stringContaining('changed') });
    expect(saves()).toHaveLength(1);
  });

  it('writes nothing when the world is replaced during the second listing', async () => {
    let scene = 0;
    let listed = 0;
    const { deps, saves } = baseLost({
      scene: () => scene,
      takenPaths: () => {
        listed += 1;
        if (listed === 2) scene += 1;
        return Promise.resolve([]);
      },
    });
    await expect(createSceneSaver()(deps)).resolves.toMatchObject({ kind: 'refused' });
    expect(saves()).toHaveLength(1);
  });

  it('writes nothing when the name is taken meanwhile', async () => {
    let listed = 0;
    const { deps, saves } = baseLost({
      takenPaths: () => Promise.resolve(++listed === 1 ? [] : ['main-full.yaml']),
    });
    await expect(createSceneSaver()(deps)).resolves.toMatchObject({
      kind: 'refused',
      reason: expect.stringContaining('main-full.yaml'),
    });
    expect(saves()).toHaveLength(1);
  });

  it.each([1, 2])('fails with the engine error when listing %i fails', async (failing) => {
    let listed = 0;
    const { deps, asked, saves } = baseLost({
      takenPaths: () => (++listed === failing ? Promise.reject(new Error('no folder')) : Promise.resolve([])),
    });
    await expect(createSceneSaver()(deps)).resolves.toEqual({ kind: 'failed', error: BASE_LOST });
    expect(asked).toHaveLength(failing - 1);
    expect(saves()).toHaveLength(1);
  });

  it('a failed copy is failed with its own error and its registration undone', async () => {
    const copyError = new Error('disk full');
    const { deps, undone } = baseLost({ copyError });
    await expect(createSceneSaver()(deps)).resolves.toEqual({ kind: 'failed', error: copyError });
    expect(undone).toEqual(['main.yaml', 'main-full.yaml']);
  });

  it('L3058 is still a conflict and asks nothing', async () => {
    const { deps, asked } = rig({
      call: (command) =>
        command.method === 'sim.hash'
          ? Promise.resolve({ body: ACK, frame: 40 })
          : Promise.reject(new ProtocolError({ code: 'L3058', message: 'changed on disk' })),
    });
    await expect(createSceneSaver()(deps)).resolves.toEqual({ kind: 'conflict' });
    expect(asked).toEqual([]);
  });

  it('after a copy the mark clears and the next Save is a plain save of the copy', async () => {
    let state = reduceSession(INITIAL_SESSION, {
      type: 'changed',
      outcome: { resetEditState: true, clearDirty: true, savePath: 'main.yaml', ownSaveId: null },
    });
    const dispatch = (event: SessionEvent) => {
      state = reduceSession(state, event);
    };
    dispatch({ type: 'edit' });
    const { deps, asked, saves } = baseLost();
    const save = createSceneSaver();
    let sentId = 0;
    const run = () =>
      save({
        ...deps,
        path: state.savePath,
        onSaveStarted: (id, path) => {
          sentId = id;
          dispatch({ type: 'sent', id, path });
          return () => dispatch({ type: 'rejected', id });
        },
      });
    await expect(run()).resolves.toMatchObject({ kind: 'saved' });
    const own = new Map([...state.sent].map(([id, sent]) => [id, sent.path]));
    dispatch({
      type: 'changed',
      outcome: sceneChangeOutcome({ kind: 'save', path: 'main-full.yaml', request_id: sentId }, own, state.savePath),
    });
    dispatch({ type: 'saved', id: sentId });
    expect(isDirty(state)).toBe(false);
    expect(state.savePath).toBe('main-full.yaml');

    await expect(run()).resolves.toMatchObject({ kind: 'saved' });
    expect(saves().at(-1)).toEqual({ path: 'main-full.yaml' });
    expect(asked).toHaveLength(1);
  });
});

const checkedBody = (valid: boolean, ...codes: string[]) =>
  ({ kind: 'scene_checked', valid, diagnostics: codes.map((code) => ({ code })) }) as unknown as ResponseBody;

describe('the copy never lands on a file the engine sees', () => {
  it.each([
    ['a valid scene', checkedBody(true)],
    ['a broken scene', checkedBody(false, 'L1001')],
    ['more than one finding', checkedBody(false, 'L1015', 'L1001')],
  ])('skips a name where the engine has %s', async (_what, present) => {
    const { deps, asked, saves } = baseLost({ check: (path) => (path === 'main-full.yaml' ? present : ABSENT) });
    await expect(createSceneSaver()(deps)).resolves.toMatchObject({ kind: 'saved', copyPath: 'main-full-2.yaml' });
    expect(asked[0]?.message).toContain('main-full-2.yaml');
    expect(saves().at(-1)).toEqual({ path: 'main-full-2.yaml', force: true });
  });

  it('asks the engine again before sending, and refuses a name that is taken by then', async () => {
    const { deps, saves, checked } = baseLost({ check: (_path, nth) => (nth === 1 ? ABSENT : checkedBody(true)) });
    await expect(createSceneSaver()(deps)).resolves.toMatchObject({
      kind: 'refused',
      reason: expect.stringContaining('already taken'),
    });
    expect(checked).toEqual(['main-full.yaml', 'main-full.yaml']);
    expect(saves()).toHaveLength(1);
  });

  it('gives up after a bounded number of names, asking nothing', async () => {
    const { deps, asked, saves, checked } = baseLost({ check: () => checkedBody(true) });
    await expect(createSceneSaver()(deps)).resolves.toMatchObject({ kind: 'refused', reason: expect.stringContaining('free name') });
    expect(checked).toHaveLength(20);
    expect(asked).toEqual([]);
    expect(saves()).toHaveLength(1);
  });

  it.each([1, 2])('a failed check %i writes nothing', async (failing) => {
    const error = new Error('not connected');
    const { deps, asked, saves } = baseLost({ check: (_path, nth) => (nth === failing ? error : ABSENT) });
    await expect(createSceneSaver()(deps)).resolves.toEqual({ kind: 'failed', error });
    expect(asked).toHaveLength(failing - 1);
    expect(saves()).toHaveLength(1);
  });

  it('writes nothing when the world is replaced during the last check', async () => {
    let scene = 0;
    const { deps, saves } = baseLost({
      scene: () => scene,
      check: (_path, nth) => {
        if (nth === 2) scene += 1;
        return ABSENT;
      },
    });
    await expect(createSceneSaver()(deps)).resolves.toMatchObject({ kind: 'refused', reason: expect.stringContaining('changed') });
    expect(saves()).toHaveLength(1);
  });
});

const refusal = (code: string, ...related: string[]) =>
  new ProtocolError({ code, message: code, related: related.map((r) => ({ code: r, message: r })) } as never);

/** An engine that answers the plain save of `main.yaml` with `plain`, and takes any forced save. */
function refusing(
  plain: Error | null | ((nth: number) => Error | null),
  over: Parameters<typeof rig>[0] & { forced?: Error } = {},
) {
  const sent: Command[] = [];
  const undone: string[] = [];
  const { forced, ...rest } = over;
  let plains = 0;
  const made = rig({
    answer: 'copy',
    call: (command, onRequestId) => {
      sent.push(command);
      onRequestId?.(sent.length);
      if (command.method === 'scene.check') {
        return Promise.resolve({ body: ABSENT, frame: 40 });
      }
      if (command.method === 'scene.save') {
        const force = (command.params as { force?: boolean }).force === true;
        const error = force ? forced : typeof plain === 'function' ? plain((plains += 1)) : plain;
        if (error) return Promise.reject(error);
      }
      return Promise.resolve({ body: ACK, frame: 40 });
    },
    onSaveStarted: (_id, path) => () => undone.push(path),
    ...rest,
  });
  const saves = () => sent.filter((c) => c.method === 'scene.save').map((c) => c.params);
  return { ...made, saves, undone };
}

const UNLOADABLE = refusal(SCENE_SAVE_UNLOADABLE_CODE);
const PLAIN = { path: 'main.yaml' };
const FORCED = { path: 'main.yaml', force: true };
const COPIED = { path: 'main-copy.yaml', force: true };

describe('a save refused because the scene would not open', () => {
  it('copy forces only the copy', async () => {
    const { deps, saves } = refusing(UNLOADABLE);
    await expect(createSceneSaver()(deps)).resolves.toMatchObject({
      kind: 'saved',
      copyPath: 'main-copy.yaml',
      copyKind: 'unloadable',
    });
    expect(saves()).toEqual([PLAIN, COPIED]);
  });

  it('replace forces the scene itself, after the answer', async () => {
    const { deps, saves } = refusing(UNLOADABLE, { answer: 'replace' });
    const result = await createSceneSaver()(deps);
    expect(result).toMatchObject({ kind: 'saved' });
    expect(result).not.toHaveProperty('copyPath');
    expect(saves()).toEqual([PLAIN, PLAIN, FORCED]);
  });

  /** The first plain save is refused as unloadable, the one after "Replace anyway" with `second`. */
  const then = (second: Error | null) => (nth: number) => (nth === 1 ? UNLOADABLE : second);

  it('replace after a repair is the plain save', async () => {
    const { deps, saves } = refusing(then(null), { answer: 'replace' });
    await expect(createSceneSaver()(deps)).resolves.toMatchObject({ kind: 'saved' });
    expect(saves()).toEqual([PLAIN, PLAIN]);
  });

  it.each([
    ['unloadable over a changed file', refusal(SCENE_SAVE_UNLOADABLE_CODE, SCENE_SAVE_CONFLICT_CODE)],
    ['a conflict', refusal(SCENE_SAVE_CONFLICT_CODE)],
  ])('replace forces nothing when the file changed while asking: %s', async (_what, second) => {
    const { deps, saves } = refusing(then(second), { answer: 'replace' });
    await expect(createSceneSaver()(deps)).resolves.toEqual({
      kind: 'refused',
      reason: 'main.yaml changed on disk while the question was open. Nothing was written; save again.',
    });
    expect(saves()).toEqual([PLAIN, PLAIN]);
  });

  it('replace fails with the error of the second plain save', async () => {
    const error = new Error('busy');
    const { deps, saves } = refusing(then(error), { answer: 'replace' });
    await expect(createSceneSaver()(deps)).resolves.toEqual({ kind: 'failed', error });
    expect(saves()).toEqual([PLAIN, PLAIN]);
  });

  it('replace forces at once when the question said that the file changed', async () => {
    const { deps, saves } = refusing(refusal(SCENE_SAVE_UNLOADABLE_CODE, SCENE_SAVE_CONFLICT_CODE), {
      answer: 'replace',
    });
    await expect(createSceneSaver()(deps)).resolves.toMatchObject({ kind: 'saved' });
    expect(saves()).toEqual([PLAIN, FORCED]);
  });

  it.each(['cancel', null])('%s sends nothing more', async (answer) => {
    const { deps, saves } = refusing(UNLOADABLE, { answer });
    await expect(createSceneSaver()(deps)).resolves.toEqual({ kind: 'cancelled' });
    expect(saves()).toEqual([PLAIN]);
  });

  it.each(['copy', 'replace'])('writes nothing when the world is replaced while asking (%s)', async (answer) => {
    let scene = 0;
    const { deps, saves } = refusing(UNLOADABLE, {
      scene: () => scene,
      choose: () => {
        scene += 1;
        return Promise.resolve(answer);
      },
    });
    await expect(createSceneSaver()(deps)).resolves.toMatchObject({ kind: 'refused' });
    expect(saves()).toEqual([PLAIN]);
  });

  it('writes nothing when the name is taken meanwhile', async () => {
    let listed = 0;
    const { deps, saves } = refusing(UNLOADABLE, {
      takenPaths: () => Promise.resolve(++listed === 1 ? [] : ['main-copy.yaml']),
    });
    await expect(createSceneSaver()(deps)).resolves.toMatchObject({
      kind: 'refused',
      reason: expect.stringContaining('main-copy.yaml'),
    });
    expect(saves()).toEqual([PLAIN]);
  });

  it.each(['copy', 'replace'])('a failed %s is failed with its own error and unregistered', async (answer) => {
    const forced = new Error('disk full');
    const { deps, undone } = refusing(UNLOADABLE, { answer, forced });
    await expect(createSceneSaver()(deps)).resolves.toEqual({ kind: 'failed', error: forced });
    const sent = answer === 'copy' ? ['main-copy.yaml'] : ['main.yaml', 'main.yaml'];
    expect(undone).toEqual(['main.yaml', ...sent]);
  });

  it('without a listing asks with two buttons', async () => {
    const { deps, asked, saves } = refusing(UNLOADABLE, {
      answer: 'cancel',
      takenPaths: () => Promise.reject(new Error('no folder')),
    });
    await expect(createSceneSaver()(deps)).resolves.toEqual({ kind: 'cancelled' });
    expect(asked[0]?.buttons.map((b) => b.id)).toEqual(['replace', 'cancel']);
    expect(saves()).toEqual([PLAIN]);
  });

  it('Keep mine over a loadable text sends plain, then forced', async () => {
    const { deps, asked, saves } = refusing(refusal(SCENE_SAVE_CONFLICT_CODE));
    await expect(createSceneSaver()(deps, { force: true })).resolves.toMatchObject({ kind: 'saved' });
    expect(asked).toEqual([]);
    expect(saves()).toEqual([PLAIN, FORCED]);
  });

  const UNPARSEABLE = () => refusal(SCENE_SAVE_CONFLICT_CODE, SCENE_SAVE_UNLOADABLE_CODE);

  it('a conflict that also will not load shows the banner first', async () => {
    const { deps, asked, saves } = refusing(UNPARSEABLE());
    await expect(createSceneSaver()(deps)).resolves.toEqual({ kind: 'conflict' });
    expect(asked).toEqual([]);
    expect(saves()).toEqual([PLAIN]);
  });

  it('Keep mine on it asks, and forces nothing until Replace anyway', async () => {
    const cancelled = refusing(UNPARSEABLE(), { answer: 'cancel' });
    await expect(createSceneSaver()(cancelled.deps, { force: true })).resolves.toEqual({ kind: 'cancelled' });
    expect(cancelled.asked[0]?.message).toContain('changed on disk');
    expect(cancelled.saves()).toEqual([PLAIN]);

    const replaced = refusing(UNPARSEABLE(), { answer: 'replace' });
    await expect(createSceneSaver()(replaced.deps, { force: true })).resolves.toMatchObject({ kind: 'saved' });
    expect(replaced.saves()).toEqual([PLAIN, FORCED]);
  });

  it('Keep mine over an unloadable text asks before any force', async () => {
    const { deps, asked, saves } = refusing(refusal(SCENE_SAVE_UNLOADABLE_CODE, SCENE_SAVE_CONFLICT_CODE), {
      answer: 'cancel',
    });
    await expect(createSceneSaver()(deps, { force: true })).resolves.toEqual({ kind: 'cancelled' });
    expect(asked[0]?.message).toContain('changed on disk');
    expect(saves()).toEqual([PLAIN]);
  });
});
