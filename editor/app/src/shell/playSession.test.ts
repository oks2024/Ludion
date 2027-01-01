import type { Command, ResponseBody, SceneChangedData } from '@ludion/protocol';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { EditorMode } from '../App';
import { gateClient } from '../editor/editGate';
import { UndoHistory, type EntityId } from '../editor/undo';
import { ProtocolError, type FullResponse } from '../protocol/client';
import type { DiagnosticView } from '../viewer/diagnostic';
import type { ChoiceRequest } from './choice';
import { createLeave, type LeaveDeps } from './leave';
import { createPlaySession, type SaveTarget } from './playSession';
import type { StartFrame } from './playedWorld';
import { sceneChangeOutcome } from './sceneChange';
import type { GeneratorState } from './sceneList';
import type { SaveResult } from './sceneSave';
import { INITIAL_SESSION, isDirty, reduceSession, type SessionEvent } from './session';

const E = (index: number, generation: number): EntityId => ({ index, generation });
const NONE: GeneratorState = { kind: 'none' };
const SAVED = { kind: 'saved', body: { kind: 'ok' }, frame: 1 } as unknown as SaveResult;

interface Options {
  readonly based?: boolean;
  readonly unedited?: boolean;
  /** An engine that reports no run state. */
  readonly older?: boolean;
  readonly paused?: () => boolean;
}

/** The editor around a fake engine, wired as `App` wires it. */
function rig(answers: (string | null)[] = [], options: Options = {}) {
  const engine = { edits: 5, running: false, based: options.based ?? false, world: 'authored', snapshot: '' };
  const layers = ['base.yaml', 'bases/root.yaml'];
  const sent: string[] = [];
  const reloaded: string[] = [];
  const fail = new Set<string>();
  /** Runs when a command is answered, ahead of the reply. */
  const during = new Map<string, () => void>();
  /** What the engine's connection does around our restore: events come after the replies. */
  const wire: {
    /** Runs after the restore's reply, ahead of its event. */
    between?: () => void;
    /** No event follows the reply. */
    silent?: boolean;
    /** The reply waits for this. */
    reply?: Promise<void>;
    report?: unknown;
  } = {};
  let nextId = 0;
  let lastId = 0;
  const client = {
    async callFull(command: Command, onRequestId?: (id: number) => void): Promise<FullResponse> {
      const id = ++nextId;
      onRequestId?.(id);
      lastId = id;
      const { method, params } = command as unknown as { method: string; params?: Record<string, unknown> };
      sent.push(method);
      await Promise.resolve();
      if (method === 'engine.restore') await wire.reply;
      during.get(method)?.();
      if (fail.has(method)) throw new ProtocolError({ code: 'L1405', message: `${method} refused` });
      let body: unknown = { kind: 'ack' };
      if (method === 'sim.pause') engine.running = false;
      else if (method === 'sim.resume') engine.running = true;
      else if (method === 'engine.describe') body = describeBody();
      else if (method === 'engine.snapshot') {
        engine.snapshot = engine.world;
        body = { kind: 'snapshot', snapshot: options.unedited ? { base_unedited: 'ab' } : {} };
      } else if (method === 'engine.restore') {
        engine.world = engine.snapshot;
        engine.edits += 1;
        body = { kind: 'restored', report: wire.report ?? {} };
        setTimeout(() => {
          wire.between?.();
          if (!wire.silent) changed({ kind: 'restore', request_id: id } as SceneChangedData);
        }, 0);
      } else if (method === 'asset.reload') reloaded.push(params!.path as string);
      return { body: body as ResponseBody, frame: 1, gameFrame: 1 };
    },
  };
  const describeBody = (): ResponseBody =>
    ({
      kind: 'engine_description',
      description: {
        ...(options.older ? {} : { run: { state: engine.running ? 'running' : 'paused', edits: engine.edits } }),
        ...(engine.based
          ? { scene_base: { scene: 'level.yaml', base: 'base.yaml', layers, inherited: [] } }
          : {}),
      },
    }) as unknown as ResponseBody;

  let epoch = 0;
  gateClient(client, () => epoch, () => {});
  let state = INITIAL_SESSION;
  const dispatch = (event: SessionEvent): void => {
    state = reduceSession(state, event);
    if (event.type === 'edit') play.on({ type: 'edit' });
  };
  let label: EditorMode = 'edit';
  let live: typeof client | null = client;
  let selection: EntityId | null = E(1, 0);
  let startFrame: StartFrame = 0;
  let generator: GeneratorState = NONE;
  const history = new UndoHistory();
  const asked: ChoiceRequest[] = [];
  const reported: (DiagnosticView | null)[] = [];
  const loaded: string[] = [];
  let presses = 0;
  let onChoose = (): void => {};
  const play = createPlaySession({
    ...(options.paused ? { paused: options.paused } : {}),
    client: () => live,
    root: () => '/projects/game/scenes',
    label: () => label,
    setLabel: (next) => void (label = next),
    pressed: () => void (presses += 1),
    settleCompare: async () => {},
    clearCompare: () => {},
    scene: () => epoch,
    raiseScene: () => void (epoch += 1),
    live: () => ({
      dirty: isDirty(state),
      savePath: state.savePath,
      generator,
      startFrame,
      selection,
      history: history.capture(),
    }),
    putBack: (held) => {
      if (held.history === null) history.clear();
      else history.put(held.history);
      selection = held.selection;
      startFrame = held.startFrame;
      dispatch({ type: 'playRestored', savePath: held.savePath, dirty: held.dirty });
    },
    restoreSent: (id) => dispatch({ type: 'restoreSent', id }),
    rejected: (id) => dispatch({ type: 'rejected', id }),
    markUnsaved: () => dispatch({ type: 'edit' }),
    forgetPath: () => dispatch({ type: 'playRestored', savePath: '', dirty: true }),
    lost: (scene) => dispatch({ type: 'heldLost', scene }),
    withdraw: (message) => {
      if (reported.at(-1)?.message === message) reported.push(null);
    },
    choose: async (request) => {
      asked.push(request);
      onChoose();
      return answers.length > 0 ? answers.shift()! : 'cancel';
    },
    report: (diagnostic) => void reported.push(diagnostic),
    load: async (path) => void loaded.push(path),
  });

  /** A `scene.changed` as `App`'s handler takes it. */
  const changed = (data: SceneChangedData): void => {
    const own = new Map([...state.sent].map(([id, save]) => [id, save.path]));
    const outcome = sceneChangeOutcome(data, own, state.savePath, state.loads, state.restores);
    if (outcome.resetEditState) {
      epoch += 1;
      history.clear();
      selection = null;
      startFrame = null;
    }
    const fate = play.on({ type: 'changed', data, outcome });
    dispatch({ type: 'changed', outcome, held: fate });
  };
  const edit = (): void => {
    engine.edits += 1;
    engine.world = 'edited';
    history.push({ kind: 'set', entity: E(1, 0), component: 'Transform', before: 1, after: 2 });
    dispatch({ type: 'edit' });
  };

  dispatch({ type: 'attached', url: 'ws://a' });
  dispatch({
    type: 'changed',
    outcome: { resetEditState: true, clearDirty: true, savePath: 'level.yaml', ownSaveId: null },
  });

  return {
    play,
    engine,
    sent,
    reloaded,
    loaded,
    fail,
    during,
    wire,
    asked,
    reported,
    history,
    changed,
    edit,
    client,
    dispatch,
    state: () => state,
    label: () => label,
    selection: () => selection,
    startFrame: () => startFrame,
    presses: () => presses,
    epoch: () => epoch,
    lastId: () => lastId,
    setLabel: (next: EditorMode) => void (label = next),
    setGenerator: (next: GeneratorState) => void (generator = next),
    disconnect: () => void (live = null),
    onChoose: (run: () => void) => void (onChoose = run),
    count: (method: string) => sent.filter((m) => m === method).length,
    banner: () => reported.at(-1)?.message ?? null,
  };
}

const foreignRestore = { kind: 'restore', request_id: 900 } as SceneChangedData;
const foreignLoad = { kind: 'load', path: 'other.yaml', request_id: 901 } as SceneChangedData;

describe('Play pressed', () => {
  it('takes the session after a pause, describe before snapshot, then resumes', async () => {
    const r = rig();
    await r.play.play();
    expect(r.sent).toEqual(['sim.pause', 'engine.describe', 'engine.snapshot', 'sim.resume']);
    expect(r.play.held()).toBe(true);
    expect(r.label()).toBe('play');
    expect(r.presses()).toBe(2);
  });

  it('only resumes under a Play label, held or not', async () => {
    const r = rig();
    r.setLabel('play');
    await r.play.play();
    expect(r.sent).toEqual(['sim.resume']);
    expect(r.play.held()).toBe(false);
  });

  it('only resumes while a session is held', async () => {
    const r = rig();
    await r.play.play();
    r.setLabel('edit');
    r.sent.length = 0;
    await r.play.play();
    expect(r.sent).toEqual(['sim.resume']);
    await r.play.edit();
    expect(r.count('engine.restore')).toBe(1);
  });

  it('twice, then Edit, restores once', async () => {
    const r = rig();
    await Promise.all([r.play.play(), r.play.play()]);
    await r.play.play();
    await r.play.edit();
    expect(r.count('engine.snapshot')).toBe(1);
    expect(r.count('engine.restore')).toBe(1);
  });

  it('a second press while a transition runs does nothing', async () => {
    const r = rig();
    const running = r.play.play();
    expect(r.play.busy()).toBe(true);
    expect(await r.play.edit()).toBe('busy');
    await running;
    expect(r.play.busy()).toBe(false);
    expect(r.count('engine.restore')).toBe(0);
  });

  it.each(['sim.pause', 'engine.describe', 'engine.snapshot'])(
    'a refused %s holds nothing, says why and runs the game',
    async (method) => {
      const r = rig();
      r.fail.add(method);
      await r.play.play();
      expect(r.play.held()).toBe(false);
      expect(r.banner()).toContain('refused');
      expect(r.sent.at(-1)).toBe('sim.resume');
      expect(r.label()).toBe('play');
    },
  );

  it('an engine without a run state is only resumed', async () => {
    const r = rig([], { older: true });
    await r.play.play();
    expect(r.play.held()).toBe(false);
    expect(r.count('engine.snapshot')).toBe(0);
    expect(r.banner()).toBeNull();
    expect(r.label()).toBe('play');
  });

  it('holds nothing when the world is replaced while the session is taken', async () => {
    const r = rig();
    r.during.set('engine.snapshot', () => r.changed(foreignLoad));
    await r.play.play();
    expect(r.play.held()).toBe(false);
  });

  it('shows Edit when the resume is refused', async () => {
    const r = rig();
    r.fail.add('sim.resume');
    await r.play.play();
    expect(r.label()).toBe('edit');
    expect(r.banner()).toContain('refused');
  });
});

describe('Edit pressed', () => {
  it('only pauses with nothing held', async () => {
    const r = rig();
    r.setLabel('play');
    expect(await r.play.edit()).toBe('paused');
    expect(r.sent).toEqual(['sim.pause']);
    expect(r.label()).toBe('edit');
  });

  it('goes back, unasked, with the mark, path, selection, start frame and history of Play', async () => {
    const r = rig();
    r.edit();
    await r.play.play();
    expect(await r.play.edit()).toBe('back');
    expect(r.asked).toEqual([]);
    expect(r.engine.world).toBe('edited');
    expect(isDirty(r.state())).toBe(true);
    expect(r.state().savePath).toBe('level.yaml');
    expect(r.selection()).toEqual(E(1, 0));
    expect(r.startFrame()).toBe(0);
    expect(r.history.canUndo).toBe(true);
    expect(r.label()).toBe('edit');
    expect(r.play.held()).toBe(false);
  });

  it('a clean scene stays clean, and a moved world raises its number once', async () => {
    const r = rig();
    await r.play.play();
    const epoch = r.epoch();
    await r.play.edit();
    expect(isDirty(r.state())).toBe(false);
    expect(r.epoch()).toBe(epoch + 1);
  });

  it('then Play, then Edit again, restores each time and not in between', async () => {
    const r = rig();
    await r.play.play();
    await r.play.edit();
    r.edit();
    await r.play.edit();
    expect(r.count('engine.restore')).toBe(1);
    expect(r.engine.world).toBe('edited');
  });

  it('asks when this editor edited during Play, and Keep keeps the changes', async () => {
    const r = rig(['keep']);
    await r.play.play();
    r.edit();
    expect(await r.play.edit()).toBe('kept');
    expect(r.asked[0].title).toBe('Keep the changes made during Play?');
    expect(r.asked[0].buttons.map((b) => b.label)).toEqual(['Go back', 'Keep the changes', 'Cancel']);
    expect(r.asked[0].cancel).toBe('cancel');
    expect(r.asked[0].initial).toBeUndefined();
    expect(r.count('engine.restore')).toBe(0);
    expect(r.engine.world).toBe('edited');
    expect(isDirty(r.state())).toBe(true);
    expect(r.history.canUndo).toBe(true);
    expect(r.play.held()).toBe(false);
    expect(r.label()).toBe('edit');
  });

  it('asks when another client edited during Play, and Go back drops it', async () => {
    const r = rig(['back']);
    await r.play.play();
    r.engine.edits += 1;
    r.engine.world = 'spawned';
    expect(await r.play.edit()).toBe('back');
    expect(r.asked).toHaveLength(1);
    expect(r.engine.world).toBe('authored');
    expect(isDirty(r.state())).toBe(false);
  });

  it('asks when a describe during Play showed other edits', async () => {
    const r = rig(['back']);
    await r.play.play();
    r.play.on({
      type: 'described',
      body: { kind: 'engine_description', description: { run: { state: 'running', edits: 6 } } } as never,
    });
    await r.play.edit();
    expect(r.asked).toHaveLength(1);
  });

  it.each([['cancel'], [null]])('%s runs the game again and keeps the session', async (answer) => {
    const r = rig([answer, 'back']);
    await r.play.play();
    r.edit();
    expect(await r.play.edit()).toBe('cancelled');
    expect(r.sent.at(-1)).toBe('sim.resume');
    expect(r.label()).toBe('play');
    expect(r.play.held()).toBe(true);
    expect(await r.play.edit()).toBe('back');
  });

  it.each(['sim.pause', 'engine.describe', 'engine.restore'])(
    'a refused %s keeps the session and shows the error',
    async (method) => {
      const r = rig();
      await r.play.play();
      r.sent.length = 0;
      r.fail.add(method);
      expect(await r.play.edit()).toBe('failed');
      expect(r.play.held()).toBe(true);
      expect(r.banner()).toContain('refused');
      expect(r.count('sim.resume')).toBe(0);
      expect(r.label()).toBe(method === 'sim.pause' ? 'play' : 'edit');
      expect(r.state().restores.size).toBe(0);
      r.fail.clear();
      expect(await r.play.edit()).toBe('back');
    },
  );

  it('does not restore when the session was dropped while the question was open', async () => {
    const r = rig(['back']);
    await r.play.play();
    r.edit();
    r.onChoose(() => r.changed(foreignLoad));
    expect(await r.play.edit()).toBe('replaced');
    expect(r.count('engine.restore')).toBe(0);
  });

  it.each(['before', 'after'])('our own restore event %s the reply keeps what was put back', async (when) => {
    const r = rig();
    r.edit();
    await r.play.play();
    if (when === 'before') {
      r.wire.silent = true;
      r.during.set('engine.restore', () =>
        r.changed({ kind: 'restore', request_id: r.lastId() } as SceneChangedData),
      );
    }
    const epoch = r.epoch();
    expect(await r.play.edit()).toBe('back');
    expect(r.epoch()).toBe(epoch + 1);
    expect(r.history.canUndo).toBe(true);
    expect(r.selection()).toEqual(E(1, 0));
    expect(r.startFrame()).toBe(0);
    expect(isDirty(r.state())).toBe(true);
    expect(r.state().notices).toEqual([]);
    expect(r.state().restores.size).toBe(0);
    expect(r.banner()).toBeNull();
  });
});

describe('what happens during Play', () => {
  it.each([
    ['a game switch', { kind: 'switch' }],
    ['a checkpoint', { kind: 'checkpoint_restore' }],
    ['a replay', { kind: 'load' }],
    ['a changed base', { kind: 'restore' }],
  ])('%s keeps the session', async (_name, data) => {
    const r = rig();
    await r.play.play();
    r.changed(data as SceneChangedData);
    expect(r.play.held()).toBe(true);
    await r.play.edit();
    expect(r.state().savePath).toBe('level.yaml');
    expect(r.count('engine.restore')).toBe(1);
  });

  it('a level switch leaves the edits from before Play unsaved after Edit', async () => {
    const r = rig();
    r.edit();
    await r.play.play();
    r.changed({ kind: 'switch' } as SceneChangedData);
    expect(isDirty(r.state())).toBe(false);
    expect(r.play.view(r.state()).savePath).toBe('level.yaml');
    expect(isDirty(r.play.view(r.state()))).toBe(true);
    await r.play.edit();
    expect(isDirty(r.state())).toBe(true);
    expect(r.state().savePath).toBe('level.yaml');
  });

  it('a load by a client drops the session', async () => {
    const r = rig();
    await r.play.play();
    r.changed(foreignLoad);
    expect(r.play.held()).toBe(false);
    await r.play.edit();
    expect(r.count('engine.restore')).toBe(0);
  });

  it.each([
    ['restore', foreignRestore],
    ['checkpoint restore', { kind: 'checkpoint_restore', request_id: 902 } as SceneChangedData],
  ])('a %s by a client keeps the session: Edit asks, and Go back gives the scene of Play', async (_name, data) => {
    const r = rig(['back']);
    r.edit();
    await r.play.play();
    // A client's restore counts as an edit; a scrubbed sequence sends the same event and does not.
    r.engine.edits += 1;
    r.engine.world = 'restored by the agent';
    r.changed(data);
    expect(r.play.held()).toBe(true);
    expect(r.banner()).toBe(SAVE_OFF);
    expect(r.state().notices).toEqual([]);
    expect(await r.play.edit()).toBe('back');
    expect(r.asked).toHaveLength(1);
    expect(r.engine.world).toBe('edited');
    expect(r.state().savePath).toBe('level.yaml');
    expect(isDirty(r.state())).toBe(true);
    expect(r.history.canUndo).toBe(true);
  });

  it('a scrubbed sequence keeps the session, and Edit goes back unasked', async () => {
    const r = rig();
    await r.play.play();
    r.changed(foreignRestore);
    expect(await r.play.edit()).toBe('back');
    expect(r.asked).toEqual([]);
    expect(r.state().savePath).toBe('level.yaml');
  });

  it('a recording that starts or ends keeps the session and loses nothing (a load without an id)', async () => {
    const r = rig();
    r.edit();
    await r.play.play();
    r.changed({ kind: 'load' } as SceneChangedData);
    expect(r.play.held()).toBe(true);
    expect(r.state().notices).toEqual([]);
  });

  it('a save by another client says so, and leaves the scene unsaved after Edit', async () => {
    const r = rig();
    await r.play.play();
    r.changed({ kind: 'save', path: 'level.yaml', request_id: 903 } as SceneChangedData);
    expect(r.banner()).toBe(
      'level.yaml was saved while the game was running. Press Edit, then Save, to put the authored scene back.',
    );
    await r.play.edit();
    expect(isDirty(r.state())).toBe(true);
  });

  it('an own save leaves it unsaved after Edit too, without that line', async () => {
    const r = rig();
    await r.play.play();
    r.dispatch({ type: 'sent', id: 50, path: 'level.yaml' });
    r.changed({ kind: 'save', path: 'level.yaml', request_id: 50 } as SceneChangedData);
    expect(r.banner()).toBeNull();
    await r.play.edit();
    expect(isDirty(r.state())).toBe(true);
  });

  it('an own save answered before its event still leaves it unsaved after Edit', async () => {
    const r = rig();
    await r.play.play();
    r.dispatch({ type: 'sent', id: 50, path: 'level.yaml' });
    r.dispatch({ type: 'saved', id: 50 });
    r.play.on({ type: 'saved', path: 'level.yaml' });
    await r.play.edit();
    r.changed({ kind: 'save', path: 'level.yaml', request_id: 50 } as SceneChangedData);
    expect(isDirty(r.state())).toBe(true);
  });

  it('a save to another path changes nothing', async () => {
    const r = rig();
    await r.play.play();
    r.changed({ kind: 'save', path: 'copy.yaml', request_id: 903 } as SceneChangedData);
    await r.play.edit();
    expect(isDirty(r.state())).toBe(false);
    expect(r.reported.filter((d) => d !== null)).toEqual([]);
  });

  it('a label that changes by itself does nothing', async () => {
    const r = rig();
    await r.play.play();
    r.setLabel('edit');
    r.setLabel('play');
    expect(r.play.held()).toBe(true);
    expect(r.count('engine.restore')).toBe(0);
  });

  it('a drop leaves nothing to go back to', async () => {
    const r = rig();
    await r.play.play();
    r.play.on({ type: 'drop' });
    expect(r.play.held()).toBe(false);
    expect(r.play.target()).toBeNull();
    await r.play.edit();
    expect(r.count('engine.restore')).toBe(0);
  });

  it.each([
    ['the same process', 6],
    ['a new process', 0],
    ['a new process with more edits', 40],
  ])('after a reconnect to %s Edit asks, and Go back returns with an empty history', async (_, edits) => {
    const r = rig(['back']);
    r.edit();
    await r.play.play();
    r.engine.edits = edits;
    r.play.on({ type: 'client' });
    expect(await r.play.edit()).toBe('back');
    expect(r.asked).toHaveLength(1);
    expect(r.banner()).toBeNull();
    expect(r.history.canUndo).toBe(false);
    expect(r.selection()).toEqual(E(1, 0));
    expect(isDirty(r.state())).toBe(true);
  });

  const LOST =
    'The connection to the game was lost during Play, as it is when the game is rebuilt. Changes made before that cannot be seen.';
  const SEEN = 'Changes were made during Play.';
  const CHOICE = 'Go back to the scene as it was, or keep the changes?';

  it.each([
    ['an edit seen', true, false, `${SEEN} ${CHOICE}`],
    ['a reconnect with nothing seen', false, true, `${LOST} ${CHOICE}`],
    ['an edit seen and a reconnect', true, true, `${LOST} ${SEEN} ${CHOICE}`],
  ])('asks after %s in words that are true of it', async (_, edited, lost, message) => {
    const r = rig();
    await r.play.play();
    if (edited) r.edit();
    if (lost) r.play.on({ type: 'client' });
    await r.play.edit();
    expect(r.asked.map((q) => q.message)).toEqual([message]);
  });
});

describe('after going back', () => {
  it('reloads what changed on disk during Play, but no shader', async () => {
    const r = rig();
    await r.play.play();
    for (const path of ['rules.yaml', 'fog.wgsl', 'rules.yaml', 'crate.png']) r.play.on({ type: 'reloaded', path });
    await r.play.edit();
    expect(r.reloaded).toEqual(['rules.yaml', 'crate.png']);
    expect(r.sent.indexOf('asset.reload')).toBeGreaterThan(r.sent.indexOf('engine.restore'));
  });

  it('a refused reload is shown and stops nothing', async () => {
    const r = rig();
    await r.play.play();
    r.play.on({ type: 'reloaded', path: 'a.png' });
    r.play.on({ type: 'reloaded', path: 'b.png' });
    r.fail.add('asset.reload');
    expect(await r.play.edit()).toBe('back');
    expect(r.count('asset.reload')).toBe(2);
    expect(r.banner()).toContain('refused');
  });

  it('loads the scene again when its base changed and nothing is unsaved', async () => {
    const r = rig([], { based: true, unedited: true });
    await r.play.play();
    r.engine.based = false;
    await r.play.edit();
    expect(r.loaded).toEqual(['level.yaml']);
  });

  it.each([
    ['the base record is still there', { based: true, unedited: true }, false, false],
    ['the snapshot held an edit', { based: true, unedited: false }, true, false],
    ['the scene was not based', { based: false, unedited: true }, true, false],
    ['the editor holds unsaved edits', { based: true, unedited: true }, true, true],
  ])('does not load when %s', async (_name, options, lost, dirty) => {
    const r = rig([], options);
    if (dirty) r.edit();
    await r.play.play();
    if (lost) r.engine.based = false;
    expect(await r.play.edit()).toBe('back');
    expect(r.loaded).toEqual([]);
  });
});

/** `createLeave` over the real play session, as `App` wires its exits. */
describe('Cancel from a game paused in Play', () => {
  const held = async (answers: string[]) => {
    const r = rig(answers, { paused: () => r.label() === 'edit' });
    await r.play.play();
    r.edit();
    r.setLabel('edit');
    r.sent.length = 0;
    return r;
  };

  it('leaves it paused after Edit', async () => {
    const r = await held(['cancel']);
    expect(await r.play.edit()).toBe('cancelled');
    expect(r.count('sim.resume')).toBe(0);
    expect(r.label()).toBe('edit');
    expect(r.play.held()).toBe(true);
  });

  it('leaves it paused after a way out that saves', async () => {
    const r = await held(['cancel']);
    const save = vi.fn(async (): Promise<SaveResult> => SAVED);
    expect(await r.play.exitSave(save)).toEqual({ kind: 'cancelled' });
    expect(r.count('sim.resume')).toBe(0);
    expect(save).not.toHaveBeenCalled();
  });
});

function leaving(answers: (string | null)[], r: ReturnType<typeof rig>) {
  const save = vi.fn(async (target?: SaveTarget): Promise<SaveResult> => {
    r.dispatch({ type: 'sent', id: 70, path: target?.savePath ?? r.state().savePath });
    r.dispatch({ type: 'saved', id: 70 });
    return SAVED;
  });
  const asked: ChoiceRequest[] = [];
  const deps: LeaveDeps = {
    flush: async () => {},
    session: () => r.play.view(r.state()),
    entries: () => [],
    closes: () => false,
    terminals: () => [],
    canSave: () => true,
    scene: () => r.epoch(),
    probePlayed: async () => false,
    inPlay: () => r.play.held(),
    choose: async (request) => {
      asked.push(request);
      return answers.shift() ?? 'cancel';
    },
    save: () => r.play.exitSave(save),
    leaveField: () => 'none',
    settle: async () => 'settled',
    refusals: () => 0,
    pending: () => false,
    rejectedField: () => null,
    report: () => {},
  };
  return { leave: createLeave(deps), save, asked };
}

describe('leaving during Play', () => {
  it.each(['close', 'switch', 'restart', 'scene', 'disconnect'] as const)('%s: Save goes back, then saves what was held', async (exit) => {
    const r = rig();
    r.edit();
    await r.play.play();
    const { leave, save, asked } = leaving(['save'], r);
    expect(await leave(exit)).toBe(true);
    expect(asked[0].buttons.map((b) => b.id)).toEqual(['save', 'discard', 'cancel']);
    expect(asked[0].buttons[0].label).toBe('Save');
    expect(r.count('engine.restore')).toBe(1);
    expect(save).toHaveBeenCalledWith({ savePath: 'level.yaml', generator: NONE, dirty: true });
    expect(isDirty(r.state())).toBe(false);
  });

  it('saves the held path after a level switch', async () => {
    const r = rig();
    r.edit();
    await r.play.play();
    r.changed({ kind: 'switch' } as SceneChangedData);
    r.setGenerator({ kind: 'unknown' });
    const { leave, save } = leaving(['save'], r);
    expect(await leave('close')).toBe(true);
    expect(save).toHaveBeenCalledWith({ savePath: 'level.yaml', generator: NONE, dirty: true });
  });

  it('Keep saves the live scene', async () => {
    const r = rig(['keep']);
    r.edit();
    await r.play.play();
    r.edit();
    const { leave, save } = leaving(['save'], r);
    expect(await leave('close')).toBe(true);
    expect(r.count('engine.restore')).toBe(0);
    expect(save).toHaveBeenCalledWith({ savePath: 'level.yaml', generator: NONE, dirty: true });
  });

  it('Cancel leaves the game running, nothing saved and the exit refused', async () => {
    const r = rig(['cancel']);
    r.edit();
    await r.play.play();
    r.edit();
    const { leave, save } = leaving(['save'], r);
    expect(await leave('close')).toBe(false);
    expect(r.engine.running).toBe(true);
    expect(r.play.held()).toBe(true);
    expect(save).not.toHaveBeenCalled();
  });

  it('a failed restore leaves it paused, nothing saved and the exit refused', async () => {
    const r = rig();
    r.edit();
    await r.play.play();
    r.fail.add('engine.restore');
    const { leave, save } = leaving(['save'], r);
    expect(await leave('close')).toBe(false);
    expect(r.engine.running).toBe(false);
    expect(r.play.held()).toBe(true);
    expect(save).not.toHaveBeenCalled();
  });

  it('with nothing held the save is the ordinary one', async () => {
    const r = rig();
    r.edit();
    const { leave, save } = leaving(['save'], r);
    expect(await leave('close')).toBe(true);
    expect(save).toHaveBeenCalledWith();
  });

  it('says that disconnecting gives up the way back', async () => {
    const r = rig();
    r.edit();
    await r.play.play();
    const { leave, asked } = leaving(['cancel'], r);
    await leave('disconnect');
    expect(asked[0].message).toBe(
      'level.yaml has unsaved changes. Disconnecting during Play gives up the way back to them.',
    );
  });
});

const GONE = 'Another client replaced the scene: Edit will not go back to the scene of before Play.';

describe('a restore of another client during Play', () => {
  it('says once why Save is off, and not at every step of a scrub', async () => {
    const r = rig();
    await r.play.play();
    r.changed(foreignRestore);
    r.changed(foreignRestore);
    expect(r.state().savePath).toBe('');
    expect(r.reported.filter((d) => d?.message === SAVE_OFF)).toHaveLength(1);
  });

  it('is not said of the game’s own level switch', async () => {
    const r = rig();
    await r.play.play();
    r.changed({ kind: 'switch' } as SceneChangedData);
    expect(r.banner()).toBeNull();
  });
});

describe('a held session dropped by another client', () => {
  it('says so after a load', async () => {
    const r = rig();
    await r.play.play();
    r.changed(foreignLoad);
    expect(r.banner()).toBe(GONE);
    expect(r.state().notices).toEqual([]);
  });

  const heldNotice = { kind: 'replaced', scene: 'level.yaml', url: 'ws://a' };

  it('names the held scene in one notice when it was unsaved', async () => {
    const r = rig();
    r.edit();
    await r.play.play();
    r.edit();
    r.changed(foreignLoad);
    expect(r.state().notices).toEqual([heldNotice]);
  });

  it('names it after a level switch, though the live mark is clean', async () => {
    const r = rig();
    r.edit();
    await r.play.play();
    r.changed({ kind: 'switch' } as SceneChangedData);
    expect(isDirty(r.state())).toBe(false);
    r.changed(foreignLoad);
    expect(r.state().notices).toEqual([heldNotice]);
  });

  it('names it when another client saved it during Play', async () => {
    const r = rig();
    await r.play.play();
    r.changed({ kind: 'save', path: 'level.yaml', request_id: 903 } as SceneChangedData);
    r.changed(foreignLoad);
    expect(r.state().notices).toEqual([heldNotice]);
  });

  it('says nothing for a load of this editor', async () => {
    const r = rig();
    await r.play.play();
    r.dispatch({ type: 'loadSent', id: 60, path: 'other.yaml' });
    r.changed({ kind: 'load', path: 'other.yaml', request_id: 60 } as SceneChangedData);
    expect(r.play.held()).toBe(false);
    expect(r.reported.filter((d) => d !== null)).toEqual([]);
  });

  it('says nothing when nothing was held', () => {
    const r = rig();
    r.changed(foreignLoad);
    expect(r.reported).toEqual([]);
  });
});

describe('what a game that exits takes with it', () => {
  it('is the held path, unsaved when either mark is set', async () => {
    const r = rig();
    expect(r.play.atStake(r.state())).toBeUndefined();
    await r.play.play();
    expect(r.play.atStake(r.state())).toEqual({ scene: 'level.yaml', unsaved: false });
    r.play.on({ type: 'drop' });
    r.edit();
    r.setLabel('edit');
    await r.play.play();
    r.changed({ kind: 'switch' } as SceneChangedData);
    expect(r.play.atStake(r.state())).toEqual({ scene: 'level.yaml', unsaved: true });
  });
});

describe('Keep, then no path to save to', () => {
  it('says why and refuses the way out', async () => {
    const r = rig(['keep']);
    r.edit();
    await r.play.play();
    r.changed({ kind: 'switch' } as SceneChangedData);
    r.edit();
    const { leave, save } = leaving(['save'], r);
    expect(await leave('close')).toBe(false);
    expect(save).not.toHaveBeenCalled();
    expect(r.banner()).toBe(
      'The changes are kept, but this world no longer comes from a scene file, so it cannot be saved here. Another client can write it with scene.save.',
    );
    expect(isDirty(r.state())).toBe(true);
  });
});

describe('base files after going back', () => {
  it('are not reloaded: the load that follows covers a changed one', async () => {
    const r = rig([], { based: true, unedited: true });
    await r.play.play();
    // The host's watcher reports absolute paths, the chain relative ones.
    const base = ['base.yaml', '/private/projects/game/scenes/base.yaml', 'C:\\game\\scenes\\bases\\root.yaml'];
    const other = ['crate.png', '/projects/game/scenes/patterns/base.yaml'];
    for (const path of [...base, ...other]) r.play.on({ type: 'reloaded', path });
    await r.play.edit();
    expect(r.reloaded).toEqual(other);
    expect(r.loaded).toEqual([]);
  });
});

const LOADED = 'Another client loaded a scene as Edit went back. The scene of before Play is in place.';
const SAVED_MEANWHILE =
  'level.yaml was saved by another client as Edit went back. Save to put the authored scene back.';
const UNCONFIRMED = 'The engine did not confirm that it went back. Check the scene before you save.';
const UNKNOWN =
  'The engine did not confirm that it went back, and the scene was replaced meanwhile. Save is off, because it is not known which scene the engine holds.';
const STILL = 'The engine has not answered yet: still going back.';
const REPLACED = 'Another client replaced the scene as Edit went back. The scene of before Play is in place.';
const LOST_PATH =
  'The connection was lost as Edit went back. Save is off until you press Edit again, because it is not known which scene the engine holds.';
const SAVE_OFF =
  'Save is off: another client put the world into another state. Press Edit to go back to the scene as it was.';

type Rig = ReturnType<typeof rig>;

/** Where another client's command falls around our restore. */
const PLACES = {
  'before the reply': (r: Rig, event: () => void) => void r.during.set('engine.restore', event),
  'between the reply and our event': (r: Rig, event: () => void) => void (r.wire.between = event),
};

describe('another client as Edit goes back', () => {
  it.each(Object.keys(PLACES) as (keyof typeof PLACES)[])(
    'a load %s is overridden by what is put back',
    async (place) => {
      const r = rig();
      r.edit();
      await r.play.play();
      PLACES[place](r, () => r.changed(foreignLoad));
      expect(await r.play.edit()).toBe('back');
      expect(r.state().savePath).toBe('level.yaml');
      expect(isDirty(r.state())).toBe(true);
      expect(r.history.canUndo).toBe(true);
      expect(r.selection()).toEqual(E(1, 0));
      expect(r.startFrame()).toBe(0);
      expect(r.state().notices).toEqual([]);
      expect(r.banner()).toBe(LOADED);
    },
  );

  it('a load after our event stands', async () => {
    const r = rig();
    r.edit();
    await r.play.play();
    expect(await r.play.edit()).toBe('back');
    r.changed(foreignLoad);
    expect(r.state().savePath).toBe('other.yaml');
    expect(isDirty(r.state())).toBe(false);
    expect(r.history.canUndo).toBe(false);
    expect(r.state().notices).toHaveLength(1);
  });

  it.each(Object.keys(PLACES) as (keyof typeof PLACES)[])(
    'a save of the held scene %s leaves it unsaved',
    async (place) => {
      const r = rig();
      await r.play.play();
      PLACES[place](r, () => r.changed({ kind: 'save', path: 'level.yaml', request_id: 903 } as SceneChangedData));
      expect(await r.play.edit()).toBe('back');
      expect(isDirty(r.state())).toBe(true);
      expect(r.banner()).toBe(SAVED_MEANWHILE);
    },
  );

  it('a refused restore with a load seen meanwhile ends the session, and says what is lost', async () => {
    const r = rig();
    r.edit();
    await r.play.play();
    r.fail.add('engine.restore');
    r.during.set('engine.restore', () => r.changed(foreignLoad));
    expect(await r.play.edit()).toBe('replaced');
    expect(r.play.held()).toBe(false);
    expect(r.banner()).toBe(GONE);
    expect(r.state().savePath).toBe('other.yaml');
    expect(r.state().notices).toEqual([{ kind: 'replaced', scene: 'level.yaml', url: 'ws://a' }]);
    expect(r.state().restores.size).toBe(0);
  });

  it('edits in the last moment are said to be gone', async () => {
    const r = rig();
    await r.play.play();
    let describes = 0;
    r.during.set('engine.describe', () => {
      describes += 1;
      if (describes === 2) r.engine.edits += 1;
    });
    expect(await r.play.edit()).toBe('back');
    expect(r.asked).toEqual([]);
    expect(r.banner()).toBe('The world was edited as Edit went back. Those edits are gone.');
  });

  it('says nothing of edits when it saw the scene replaced', async () => {
    const r = rig();
    await r.play.play();
    let describes = 0;
    r.during.set('engine.describe', () => {
      describes += 1;
      if (describes === 2) r.engine.edits += 1;
    });
    r.wire.between = () => r.changed(foreignLoad);
    expect(await r.play.edit()).toBe('back');
    expect(r.banner()).toBe(LOADED);
  });

  it('a restore of another client is not called a load', async () => {
    const r = rig();
    await r.play.play();
    r.wire.between = () => r.changed(foreignRestore);
    expect(await r.play.edit()).toBe('back');
    expect(r.banner()).toBe(REPLACED);
  });

  it('a connection lost after a load was seen keeps the session and no path until Edit', async () => {
    const r = rig(['back']);
    r.edit();
    await r.play.play();
    let close = (): void => {};
    r.wire.reply = new Promise((_, reject) => (close = () => reject(new Error('connection closed'))));
    const going = r.play.edit();
    await vi.waitFor(() => expect(r.count('engine.restore')).toBe(1));
    r.changed(foreignLoad);
    close();
    expect(await going).toBe('failed');
    expect(r.play.held()).toBe(true);
    expect(r.state().savePath).toBe('');
    expect(isDirty(r.state())).toBe(true);
    expect(r.state().restores.size).toBe(0);
    expect(r.label()).toBe('edit');
    expect(r.banner()).toBe(LOST_PATH);

    r.wire.reply = undefined;
    r.play.on({ type: 'client' });
    expect(await r.play.edit()).toBe('back');
    expect(r.state().savePath).toBe('level.yaml');
  });

  it('asks the count right before the restore, without waiting for it', async () => {
    const r = rig();
    await r.play.play();
    r.sent.length = 0;
    await r.play.edit();
    expect(r.sent).toEqual(['sim.pause', 'engine.describe', 'engine.describe', 'engine.restore']);
  });
});

describe('an engine that is late or silent', () => {
  /** Runs Edit with fake timers, to `ms`. */
  async function editFor(r: Rig, ms: number) {
    vi.useFakeTimers();
    const going = r.play.edit();
    await vi.advanceTimersByTimeAsync(ms);
    return going;
  }
  afterEach(() => void vi.useRealTimers());

  it('without an event, after 2 seconds: puts the state back and ends Edit with words', async () => {
    const r = rig();
    r.edit();
    await r.play.play();
    r.wire.silent = true;
    expect(await editFor(r, 2100)).toBe('unconfirmed');
    expect(r.play.held()).toBe(false);
    expect(r.state().savePath).toBe('level.yaml');
    expect(isDirty(r.state())).toBe(true);
    expect(r.history.canUndo).toBe(true);
    expect(r.label()).toBe('edit');
    expect(r.banner()).toBe(UNCONFIRMED);
  });

  it('without an event but with a replacement seen: keeps no path', async () => {
    const r = rig();
    await r.play.play();
    r.wire.silent = true;
    r.wire.between = () => r.changed(foreignLoad);
    expect(await editFor(r, 2100)).toBe('unconfirmed');
    expect(r.state().savePath).toBe('');
    expect(isDirty(r.state())).toBe(true);
    expect(r.history.canUndo).toBe(false);
    expect(r.selection()).toBeNull();
    expect(r.banner()).toBe(UNKNOWN);
  });

  it('refuses an exit’s Save when it was not confirmed', async () => {
    const r = rig();
    r.edit();
    await r.play.play();
    r.wire.silent = true;
    const { leave, save } = leaving(['save'], r);
    vi.useFakeTimers();
    const left = leave('close');
    await vi.advanceTimersByTimeAsync(2100);
    expect(await left).toBe(false);
    expect(save).not.toHaveBeenCalled();
  });

  it('says after 10 seconds without a reply that it is still going back, and goes on waiting', async () => {
    const r = rig();
    await r.play.play();
    let answer = (): void => {};
    r.wire.reply = new Promise((resolve) => (answer = resolve));
    vi.useFakeTimers();
    let outcome: string | null = null;
    const going = r.play.edit().then((done) => (outcome = done));
    await vi.advanceTimersByTimeAsync(9_000);
    expect(r.banner()).toBeNull();
    await vi.advanceTimersByTimeAsync(60_000);
    expect(r.banner()).toBe(STILL);
    expect(outcome).toBeNull();
    expect(r.play.held()).toBe(true);
    answer();
    await vi.advanceTimersByTimeAsync(100);
    await going;
    expect(outcome).toBe('back');
    expect(r.banner()).toBeNull();
  });

  it('a connection lost before the reply ends the wait with the error', async () => {
    const r = rig();
    await r.play.play();
    let close = (): void => {};
    r.wire.reply = new Promise((_, reject) => (close = () => reject(new Error('connection closed'))));
    vi.useFakeTimers();
    const going = r.play.edit();
    await vi.advanceTimersByTimeAsync(100);
    close();
    await vi.advanceTimersByTimeAsync(100);
    expect(await going).toBe('failed');
    expect(r.play.held()).toBe(true);
    expect(r.state().savePath).toBe('level.yaml');
    expect(r.banner()).toContain('connection closed');
  });

  it.each(['the reply', 'our event'])('a drop while waiting for %s ends the wait', async (what) => {
    const r = rig();
    await r.play.play();
    if (what === 'the reply') r.wire.reply = new Promise(() => {});
    else r.wire.silent = true;
    vi.useFakeTimers();
    const going = r.play.edit();
    await vi.advanceTimersByTimeAsync(100);
    r.play.on({ type: 'drop' });
    await vi.advanceTimersByTimeAsync(0);
    expect(await going).toBe('replaced');
    expect(r.play.busy()).toBe(false);
  });
});

describe('what would otherwise be silent', () => {
  it('a world replaced during the snapshot says that nothing is held', async () => {
    const r = rig();
    r.during.set('engine.snapshot', () => r.changed(foreignRestore));
    await r.play.play();
    expect(r.play.held()).toBe(false);
    expect(r.banner()).toBe('The scene was replaced as Play started: Edit will not go back to it.');
  });

  it('a failed snapshot gives the engine’s error and what it means', async () => {
    const r = rig();
    r.fail.add('engine.snapshot');
    await r.play.play();
    expect(r.banner()).toBe('engine.snapshot refused. Edit will not go back to this scene.');
  });

  it('a way out’s Save during a transition says so, and saves nothing', async () => {
    const r = rig();
    const running = r.play.play();
    const save = vi.fn(async (): Promise<SaveResult> => SAVED);
    expect(await r.play.exitSave(save)).toEqual({ kind: 'cancelled' });
    expect(save).not.toHaveBeenCalled();
    expect(r.banner()).toBe('Play or Edit is still under way. Try again.');
    await running;
  });

  it('names what going back left out', async () => {
    const r = rig();
    await r.play.play();
    r.wire.report = {
      entries: [
        { kind: 'component_unregistered', entity: E(1, 0), component: 'Gizmo' },
        { kind: 'component_undeserializable', entity: E(2, 0), component: 'Gizmo', error: 'bad' },
        { kind: 'component_migrated', entity: E(1, 0), component: 'Player', filled: ['hp'], removed: ['mana'] },
        { kind: 'snapshot_field_unknown', field: 'weather' },
      ],
    };
    await r.play.edit();
    expect(r.banner()).toBe(
      'The game was rebuilt since Play was pressed. Going back left out: Gizmo, Player.mana, weather.',
    );
  });

  it('says nothing of a report that left nothing out', async () => {
    const r = rig();
    await r.play.play();
    r.wire.report = { entries: [{ kind: 'component_migrated', entity: E(1, 0), component: 'Player', filled: ['hp'] }] };
    await r.play.edit();
    expect(r.banner()).toBeNull();
  });

  it('keeps those words when a reload afterwards is refused', async () => {
    const r = rig();
    await r.play.play();
    r.play.on({ type: 'reloaded', path: 'a.png' });
    r.fail.add('asset.reload');
    r.wire.between = () => r.changed(foreignLoad);
    await r.play.edit();
    expect(r.banner()).toBe(`${LOADED} asset.reload refused`);
  });

  it('a load between our event and an exit’s Save writes nothing', async () => {
    const r = rig();
    r.edit();
    await r.play.play();
    r.play.on({ type: 'reloaded', path: 'a.png' });
    r.during.set('asset.reload', () => r.changed(foreignLoad));
    const { leave, save } = leaving(['save'], r);
    expect(await leave('close')).toBe(false);
    expect(save).not.toHaveBeenCalled();
    expect(r.banner()).toBe('Another client replaced the scene as Edit went back. Nothing was saved.');
  });
});

describe('what a reload over the scene throws away', () => {
  it('is the live scene’s edits, or the held one’s while a session is held', async () => {
    const r = rig();
    expect(r.play.lostByReload(r.state(), 'level.yaml', false)).toBeNull();
    expect(r.play.lostByReload(r.state(), 'level.yaml', true)).toBe('level.yaml');
    r.edit();
    await r.play.play();
    r.changed({ kind: 'switch' } as SceneChangedData);
    expect(r.play.lostByReload(r.state(), 'two.yaml', false)).toBe('level.yaml');
    r.play.on({ type: 'drop' });
    await r.play.play();
    r.setLabel('edit');
  });

  it('is nothing for a clean held scene', async () => {
    const r = rig();
    await r.play.play();
    expect(r.play.lostByReload(r.state(), 'level.yaml', false)).toBeNull();
  });

  it('is asked about before the conflict banner’s Reload', async () => {
    const r = rig(['cancel', 'reload']);
    r.edit();
    await r.play.play();
    expect(await r.play.confirmReload(r.state())).toBe(false);
    expect(await r.play.confirmReload(r.state())).toBe(true);
    expect(r.asked[0].message).toBe(
      'Reload the scene? The unsaved edits to level.yaml are thrown away.',
    );
    expect(r.asked[0].buttons.map((b) => b.label)).toEqual(['Reload scene', 'Cancel']);
    expect(r.asked[0].cancel).toBe('cancel');
  });

  it('is not asked with nothing held or nothing unsaved', async () => {
    const r = rig();
    r.edit();
    expect(await r.play.confirmReload(r.state())).toBe(true);
    const clean = rig();
    await clean.play.play();
    expect(await clean.play.confirmReload(clean.state())).toBe(true);
    expect([...r.asked, ...clean.asked]).toEqual([]);
  });

  it('the Keep question says that the held scene’s edits are given up', async () => {
    const GIVEN_UP = 'The unsaved edits to level.yaml are given up if you keep the changes.';
    const r = rig(['cancel', 'cancel']);
    r.edit();
    await r.play.play();
    r.edit();
    await r.play.edit();
    expect(r.asked[0].message).not.toContain(GIVEN_UP);
    r.changed({ kind: 'switch' } as SceneChangedData);
    r.edit();
    await r.play.edit();
    expect(r.asked[1].message).toContain(GIVEN_UP);
  });
});

describe('our event later than the wait for it', () => {
  afterEach(() => void vi.useRealTimers());

  /** Edit ends without our event, which the returned `late` then delivers. */
  async function goneBack(r: Rig, between?: () => void) {
    r.edit();
    await r.play.play();
    r.wire.silent = true;
    r.wire.between = between;
    vi.useFakeTimers();
    const going = r.play.edit();
    await vi.advanceTimersByTimeAsync(2100);
    expect(await going).toBe('unconfirmed');
    const id = r.lastId();
    return () => r.changed({ kind: 'restore', request_id: id } as SceneChangedData);
  }
  const expectOurs = (r: Rig) => {
    expect(r.state().savePath).toBe('level.yaml');
    expect(isDirty(r.state())).toBe(true);
    expect(r.history.canUndo).toBe(false);
    expect(r.selection()).toBeNull();
    expect(r.startFrame()).toBe(0);
    expect(r.banner()).toBe(LOADED);
    expect(r.state().restores.size).toBe(0);
  };

  it('after a load seen during the wait: puts the path back, and Save is on again', async () => {
    const r = rig();
    const late = await goneBack(r, () => r.changed(foreignLoad));
    expect(r.state().savePath).toBe('');
    late();
    expectOurs(r);
  });

  it('after a load whose event came after the wait: puts the path back', async () => {
    const r = rig();
    const late = await goneBack(r);
    r.changed(foreignLoad);
    expect(r.state().savePath).toBe('other.yaml');
    late();
    expectOurs(r);
  });

  it('after a restore whose event came after the wait: does not call it a load', async () => {
    const r = rig();
    const late = await goneBack(r);
    r.changed(foreignRestore);
    late();
    expect(r.state().savePath).toBe('level.yaml');
    expect(r.banner()).toBe(REPLACED);
  });

  it('when it never comes: a load after an edit says what is lost', async () => {
    const r = rig();
    await goneBack(r);
    r.edit();
    r.changed(foreignLoad);
    expect(r.state().notices).toEqual([{ kind: 'replaced', scene: 'level.yaml', url: 'ws://a' }]);
  });

  it('after an edit, behind the load’s event: still puts the path back, unsaved', async () => {
    const r = rig();
    const late = await goneBack(r);
    r.edit();
    r.changed(foreignLoad);
    late();
    expect(r.state().savePath).toBe('level.yaml');
    expect(isDirty(r.state())).toBe(true);
  });

  it('with nothing seen: only takes the banner away', async () => {
    const r = rig();
    const late = await goneBack(r);
    expect(r.banner()).toBe(UNCONFIRMED);
    late();
    expect(r.banner()).toBeNull();
    expect(r.state().savePath).toBe('level.yaml');
    expect(r.history.canUndo).toBe(true);
    expect(r.selection()).toEqual(E(1, 0));
  });

  it('a save of the scene whose event came after the wait leaves it unsaved', async () => {
    const r = rig();
    await r.play.play();
    r.wire.silent = true;
    vi.useFakeTimers();
    const going = r.play.edit();
    await vi.advanceTimersByTimeAsync(2100);
    await going;
    const id = r.lastId();
    r.changed({ kind: 'save', path: 'level.yaml', request_id: 903 } as SceneChangedData);
    r.changed({ kind: 'restore', request_id: id } as SceneChangedData);
    expect(isDirty(r.state())).toBe(true);
    expect(r.banner()).toBe(SAVED_MEANWHILE);
  });

  it('a load after our late event stands', async () => {
    const r = rig();
    const late = await goneBack(r, () => r.changed(foreignLoad));
    late();
    r.changed(foreignLoad);
    expect(r.state().savePath).toBe('other.yaml');
    expect(isDirty(r.state())).toBe(false);
  });

  it('is forgotten by a reconnect: a later load says what is lost', async () => {
    const r = rig();
    await goneBack(r);
    r.play.on({ type: 'client' });
    r.edit();
    r.changed(foreignLoad);
    expect(r.state().notices).toEqual([{ kind: 'replaced', scene: 'level.yaml', url: 'ws://a' }]);
  });

  it.each(['a new transition', 'a drop'])('is forgotten by %s', async (what) => {
    const r = rig();
    const late = await goneBack(r, () => r.changed(foreignLoad));
    vi.useRealTimers();
    if (what === 'a drop') r.play.on({ type: 'drop' });
    else await r.play.edit();
    late();
    expect(r.state().savePath).toBe('');
  });
});

describe('the name of what is lost', () => {
  /** A clean scene is held, the game switches to `path` and that level is edited. */
  async function editedElsewhere(path?: string) {
    const r = rig();
    await r.play.play();
    r.changed({ kind: 'switch', path } as SceneChangedData);
    r.edit();
    return r;
  }

  it.each([
    ['two.yaml', 'two.yaml'],
    [undefined, 'level.yaml'],
  ])('is the live path (%s) when only the live world is unsaved', async (path, named) => {
    const r = await editedElsewhere(path);
    expect(r.play.atStake(r.state())).toEqual({ scene: named, unsaved: true });
    expect(r.play.lostByReload(r.state(), path ?? '', true)).toBe(named);
    r.changed(foreignLoad);
    expect(r.state().notices).toEqual([{ kind: 'replaced', scene: named, url: 'ws://a' }]);
  });
});
