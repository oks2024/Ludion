// Play and Edit against a real engine: what comes back after a body fell, after this editor or a
// second client edited or saved during Play, and after files changed on disk.
//
// Each test starts its own paused server (`editor/liveEngine.ts`) over a temporary folder and writes
// only there.

import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { Command, SceneChangedData } from '@ludion/protocol';
import { afterAll, describe, expect, it } from 'vitest';
import type { EditorMode } from '../App';
import { gateClient, gateFor } from '../editor/editGate';
import { engineUnavailable, said, serve, SLOW_MS } from '../editor/liveEngine';
import { parseSceneBase } from '../editor/scene-base';
import { executeUndo, UndoHistory } from '../editor/undo';
import { ProtocolClient } from '../protocol/client';
import { componentSet } from '../protocol/commands';
import { openSubscription } from '../protocol/subscription';
import type { DiagnosticView } from '../viewer/diagnostic';
import type { ChoiceRequest } from './choice';
import { createLeave } from './leave';
import { createPlaySession } from './playSession';
import { nextStart, type StartFrame } from './playedWorld';
import { sceneChangeOutcome } from './sceneChange';
import { createSceneSaver, type SaveResult } from './sceneSave';
import type { SaveTarget } from './playSession';
import { INITIAL_SESSION, isDirty, reduceSession, type SessionEvent } from './session';

const unavailable = await engineUnavailable();
if (unavailable !== null) console.warn(`playSession.live.test.ts skipped: ${unavailable}`);

const LEVEL = `format: 1
seed: 7
physics:
  space: free
entities:
  - name: eye
    components:
      Transform:
        translation:
          - 0
          - 2
          - 12
      Camera: {}
  - name: ball
    components:
      Transform:
        translation:
          - 0
          - 50
          - 0
      Collider:
        shape:
          sphere:
            radius: 0.5
        body:
          rigid:
            mass: 1.0
      Velocity: {}
`;

const BASE = `format: 1
seed: 7
entities:
  - name: eye
    components:
      Transform: {}
      Camera: {}
`;

const BASED = `format: 1
base: base.yaml
entities:
  - name: crate
    components:
      Transform: {}
`;

/** The one data-document kind `ludion serve` registers. */
const pattern = (speed: number): string => `format: 1
kind: pattern
name: cadence
bullets:
  pellet:
    life: 600
timeline:
  - at: 0
    bullet: pellet
    count: 2
    speed: ${speed}.0
`;

type Id = { index: number; generation: number };
type Row = { entity: Id; components: { Name: string; Transform: { translation: number[] } } };

/**
 * The engine boots with a `scene.load`, whose event waits for the first pass of its loop: a client
 * that subscribes before that pass gets it, and to an editor it is a replaced world, which refuses a
 * save under way. Resolves once `client`, which has sent its subscription to `scene.changed`, has had
 * that event if it ever will, by waiting for the event of a save sent now, which comes behind it.
 * Writes `boot-barrier.yaml` beside the served scene.
 */
async function pastBootEvent(client: Pick<ProtocolClient, 'call' | 'onEvent'>): Promise<void> {
  const path = 'boot-barrier.yaml';
  let off = (): void => {};
  const heard = new Promise<void>((resolve) => {
    off = client.onEvent((event) => {
      if (event.event === 'scene.changed' && event.data.path === path) resolve();
    });
  });
  await client.call({ method: 'scene.save', params: { path } });
  await heard;
  off();
}

/** Saves, and says why when the answer is another. */
async function expectSave(editor: { saveScene: () => Promise<SaveResult> }, kind: SaveResult['kind']): Promise<void> {
  const result = await editor.saveScene();
  expect(result, said(result)).toMatchObject({ kind });
}

/** The editor over a served `level.yaml`, wired as `App` wires it, and a second client. */
async function editorOn(temp: string) {
  const { url, child } = await serve(join(temp, 'level.yaml'), { paused: true });
  let epoch = 0;
  const history = new UndoHistory();
  const dial = () => gateClient(new ProtocolClient(), () => epoch, () => history.clear());
  let client = dial();
  const agent = new ProtocolClient();
  const close = () => {
    client.close();
    agent.close();
    child.kill();
  };
  await client.connect(url, SLOW_MS);
  await agent.connect(url, SLOW_MS);

  let state = INITIAL_SESSION;
  let label: EditorMode = 'edit';
  let startFrame: StartFrame = null;
  let selection: Id | null = null;
  const answers: string[] = [];
  const asked: string[] = [];
  const banners: string[] = [];
  const reloaded: string[] = [];
  const messages: string[] = [];
  /** Our restore as it was sent, and the `scene.changed` events, in the order they were seen. */
  const order: string[] = [];
  let onChoose = (): void => {};
  const choose = async (request: ChoiceRequest): Promise<string | null> => {
    asked.push(request.title);
    messages.push(request.message);
    onChoose();
    return answers.shift() ?? 'cancel';
  };
  const dispatch = (event: SessionEvent): void => {
    state = reduceSession(state, event);
    if (event.type === 'edit') play.on({ type: 'edit' });
  };
  const load = (path: string) =>
    client.callFull({ method: 'scene.load', params: { path } }, (id) => dispatch({ type: 'loadSent', id, path }));
  const play = createPlaySession({
    client: () => client,
    root: () => temp,
    label: () => label,
    setLabel: (next) => void (label = next),
    pressed: () => {},
    settleCompare: async () => {},
    clearCompare: () => {},
    scene: () => epoch,
    raiseScene: () => void (epoch += 1),
    live: () => ({
      dirty: isDirty(state),
      savePath: state.savePath,
      generator: { kind: 'none' },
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
    restoreSent: (id) => {
      order.push('restore sent');
      dispatch({ type: 'restoreSent', id });
    },
    lost: (scene) => dispatch({ type: 'heldLost', scene }),
    withdraw: () => {},
    rejected: (id) => dispatch({ type: 'rejected', id }),
    markUnsaved: () => dispatch({ type: 'edit' }),
    forgetPath: () => dispatch({ type: 'playRestored', savePath: '', dirty: true }),
    choose,
    report: (diagnostic: DiagnosticView | null) => void (diagnostic !== null && banners.push(diagnostic.message)),
    load,
  });

  const changed = (data: SceneChangedData, frame: number | null): void => {
    const own = new Map([...state.sent].map(([id, save]) => [id, save.path]));
    const outcome = sceneChangeOutcome(data, own, state.savePath, state.loads, state.restores);
    order.push(data.kind);
    const held = play.on({ type: 'changed', data, outcome });
    if (outcome.ownRestoreId === undefined) startFrame = nextStart(startFrame, { type: 'changed', kind: data.kind, frame });
    if (outcome.resetEditState) {
      epoch += 1;
      history.clear();
      selection = null;
    }
    dispatch({ type: 'changed', outcome, held });
  };
  const subscribe = (): void => {
    client.onEvent((event) => {
      if (event.event === 'scene.changed') changed(event.data, event.frame ?? null);
      if (event.event === 'asset.reloaded') {
        reloaded.push(event.data.path);
        play.on({ type: 'reloaded', path: event.data.path });
      }
    });
    openSubscription(client, 'scene.changed');
    openSubscription(client, 'asset.reloaded');
  };
  /** The connection closes and opens again, to the same process. */
  const reconnect = async (): Promise<void> => {
    client.close();
    const next = dial();
    await next.connect(url, SLOW_MS);
    client = next;
    // What `App` does for a new client.
    epoch += 1;
    history.clear();
    subscribe();
    dispatch({ type: 'attached', url });
    play.on({ type: 'client' });
  };
  subscribe();
  dispatch({ type: 'attached', url });
  state = { ...state, savePath: 'level.yaml' };
  await pastBootEvent(client);
  order.length = 0;

  const saver = createSceneSaver();
  const saveScene = async (target?: SaveTarget, playedAccepted = false): Promise<SaveResult> => {
    const path = target?.savePath ?? state.savePath;
    let sentId: number | null = null;
    const result = await saver(
      {
        path,
        generator: { kind: 'none' },
        unsaved: play.lostByReload(state, path, target?.dirty ?? isDirty(state)),
        startFrame: () => startFrame,
        scene: () => epoch,
        settleCompare: async () => {},
        load,
        call: (command, onRequestId) => client.callFull(command, onRequestId),
        choose,
        onSaveStarted: (id, sent) => {
          sentId = id;
          dispatch({ type: 'sent', id, path: sent });
          return () => dispatch({ type: 'rejected', id });
        },
        onPlayedConfirmed: () => {},
        takenPaths: async () => readdirSync(temp).filter((file) => file.endsWith('.yaml')),
      },
      { playedAccepted },
    );
    if (result.kind === 'saved') {
      startFrame = nextStart(startFrame, { type: 'saved', frame: result.frame });
      if (sentId !== null) dispatch({ type: 'saved', id: sentId });
      play.on({ type: 'saved', path: result.copyPath ?? path });
    }
    return result;
  };
  const leave = createLeave({
    flush: async () => {},
    session: () => play.view(state),
    entries: () => [],
    closes: () => false,
    terminals: () => [],
    canSave: () => true,
    scene: () => epoch,
    probePlayed: async () => false,
    inPlay: play.held,
    choose,
    save: (playedAccepted) => play.exitSave((target) => saveScene(target, playedAccepted)),
    leaveField: () => 'none',
    settle: async () => 'settled',
    refusals: () => 0,
    pending: () => false,
    rejectedField: () => null,
    report: (message) => void banners.push(message),
  });

  const rows = async (from: ProtocolClient = client): Promise<Row[]> =>
    ((await from.call({ method: 'query.entities', params: { filter: ['Name'], include: ['Name', 'Transform'] } })) as unknown as {
      entities: Row[];
    }).entities;
  const named = async (name: string): Promise<Row | undefined> =>
    (await rows()).find((row) => row.components.Name === name);
  const height = async (): Promise<number> => (await named('ball'))!.components.Transform.translation[1]!;
  /** Moves `name` sideways as an edit of this editor, with its undo entry. */
  const move = async (name: string, x: number): Promise<void> => {
    const row = (await named(name))!;
    const before = row.components.Transform;
    const after = { ...before, translation: [x, before.translation[1]!, before.translation[2]!] };
    await client.call(componentSet(row.entity, 'Transform', after));
    history.push({ kind: 'set', entity: row.entity, component: 'Transform', before, after });
    dispatch({ type: 'edit' });
  };
  const fall = async (): Promise<void> => {
    const from = await height();
    await expect.poll(height, { timeout: SLOW_MS }).toBeLessThan(from - 1);
  };
  const undo = async (): Promise<void> => {
    await gateFor(client).step(async (raw) => {
      await executeUndo(history, raw);
      return { remaps: [], refs: new Map() };
    });
  };
  const send = (command: Command) => agent.call(command);
  const file = (name = 'level.yaml'): string => readFileSync(join(temp, name), 'utf8');

  return {
    play,
    client: () => client,
    send,
    reconnect,
    select: (id: Id) => void (selection = id),
    selected: () => selection,
    saveScene,
    leave,
    answers,
    asked,
    banners,
    reloaded,
    history,
    named,
    move,
    fall,
    height,
    undo,
    file,
    close,
    dirty: () => isDirty(state),
    label: () => label,
    state: () => state,
    changed,
    messages,
    order,
    onChoose: (run: () => void) => void (onChoose = run),
  };
}

describe.skipIf(unavailable !== null)(
  `Play and Edit against a live engine${unavailable === null ? '' : ` (skipped: ${unavailable})`}`,
  () => {
    const temps: string[] = [];
    const folder = (files: Record<string, string>): string => {
      const temp = mkdtempSync(join(tmpdir(), 'ludion-play-'));
      temps.push(temp);
      for (const [name, text] of Object.entries(files)) {
        mkdirSync(join(temp, name, '..'), { recursive: true });
        writeFileSync(join(temp, name), text);
      }
      return temp;
    };
    afterAll(() => {
      for (const temp of temps) rmSync(temp, { recursive: true, force: true, maxRetries: 5 });
    }, SLOW_MS);

    /** Serves a folder, saves the scene once so that it is canonical, and runs `body`. */
    const over = (
      files: Record<string, string>,
      body: (editor: Awaited<ReturnType<typeof editorOn>>, temp: string) => Promise<void>,
    ) => async () => {
      const temp = folder(files);
      const editor = await editorOn(temp);
      try {
        await expectSave(editor, 'saved');
        await body(editor, temp);
      } finally {
        editor.close();
      }
    };

    it(
      'saves the same bytes after a body fell during Play',
      over({ 'level.yaml': LEVEL.replace('- 0\n          - 50', '- -0.0\n          - 50') }, async (editor) => {
        const authored = editor.file();
        expect(authored).toContain('- -0.0');
        await editor.play.play();
        await editor.fall();
        expect(await editor.play.edit()).toBe('back');
        expect(editor.asked).toEqual([]);
        expect(await editor.height()).toBe(50);
        expect(editor.dirty()).toBe(false);
        await expectSave(editor, 'saved');
        expect(editor.file()).toBe(authored);
        expect(editor.asked).toEqual([]);
      }),
      120_000,
    );

    it(
      'keeps an edit from before Play unsaved and undoable',
      over({ 'level.yaml': LEVEL }, async (editor) => {
        await editor.move('ball', 3);
        await editor.play.play();
        await editor.fall();
        expect(await editor.play.edit()).toBe('back');
        expect(editor.dirty()).toBe(true);
        expect((await editor.named('ball'))!.components.Transform.translation).toEqual([3, 50, 0]);
        await editor.undo();
        expect((await editor.named('ball'))!.components.Transform.translation).toEqual([0, 50, 0]);
      }),
      120_000,
    );

    it(
      'asks once about a second client’s spawn: Keep keeps it, Go back removes it',
      over({ 'level.yaml': LEVEL }, async (editor) => {
        const spawn = () =>
          editor.send({ method: 'entity.spawn', params: { components: { Name: 'agent', Transform: {} } } });
        await editor.play.play();
        await spawn();
        editor.answers.push('keep');
        expect(await editor.play.edit()).toBe('kept');
        expect(editor.asked).toEqual(['Keep the changes made during Play?']);
        expect(await editor.named('agent')).toBeDefined();
        expect(editor.dirty()).toBe(true);

        const before = (await editor.named('agent'))!.entity;
        await editor.play.play();
        await spawn();
        editor.answers.push('back');
        expect(await editor.play.edit()).toBe('back');
        expect(editor.asked).toHaveLength(2);
        const all = (await editor.client().call({
          method: 'query.entities',
          params: { filter: ['Name'], include: ['Name'] },
        })) as unknown as { entities: Row[] };
        expect(all.entities.filter((row) => row.components.Name === 'agent').map((row) => row.entity)).toEqual([before]);
      }),
      120_000,
    );

    it(
      'says a second client saved during Play, and a save afterwards puts the authored scene back',
      over({ 'level.yaml': LEVEL }, async (editor) => {
        const authored = editor.file();
        await editor.play.play();
        await editor.fall();
        await editor.send({ method: 'scene.save', params: { path: 'level.yaml' } });
        expect(editor.file()).not.toBe(authored);
        await expect.poll(() => editor.banners, { timeout: SLOW_MS }).toEqual([
          'level.yaml was saved while the game was running. Press Edit, then Save, to put the authored scene back.',
        ]);
        expect(await editor.play.edit()).toBe('back');
        expect(editor.dirty()).toBe(true);
        await expectSave(editor, 'saved');
        expect(editor.file()).toBe(authored);
        expect(editor.dirty()).toBe(false);
      }),
      120_000,
    );

    it(
      'writes the edit and the body where it was authored when closing during Play',
      over({ 'level.yaml': LEVEL }, async (editor) => {
        await editor.move('ball', 3);
        await editor.play.play();
        await editor.fall();
        editor.answers.push('save');
        expect(await editor.leave('close')).toBe(true);
        expect(editor.file()).toMatch(/- 3\.0\n\s+- 50\.0\n/);
        expect(editor.asked).toEqual(['Close the editor?']);
      }),
      120_000,
    );

    it(
      'holds the newest text of a data document reloaded before Play and during it',
      over({ 'level.yaml': LEVEL, 'patterns/cadence.yaml': pattern(1) }, async (editor, temp) => {
        const reload = async (speed: number): Promise<void> => {
          const seen = editor.reloaded.length;
          writeFileSync(join(temp, 'patterns', 'cadence.yaml'), pattern(speed));
          await editor.send({ method: 'asset.reload', params: { path: 'patterns/cadence.yaml' } });
          await expect.poll(() => editor.reloaded.length, { timeout: SLOW_MS }).toBeGreaterThan(seen);
        };
        const held = async (): Promise<string> => {
          const reply = await editor.client().call({ method: 'engine.snapshot' });
          return JSON.stringify((reply as unknown as { snapshot: { doc_reloads?: unknown } }).snapshot.doc_reloads);
        };
        await reload(2);
        await editor.play.play();
        await reload(3);
        // The host's watcher reloads the file too; after Edit it would hide a missing catch-up.
        await new Promise((resolve) => setTimeout(resolve, 2000));
        expect(await editor.play.edit()).toBe('back');
        expect(await held()).toContain('speed: 3');
      }),
      120_000,
    );

    it(
      'puts a clean based scene over its new base, and saves it unasked',
      over({ 'level.yaml': BASED, 'base.yaml': BASE }, async (editor, temp) => {
        await editor.play.play();
        // The host's watcher reloads it, with no request id, as for a file changed on disk.
        writeFileSync(join(temp, 'base.yaml'), BASE.replace('name: eye', 'name: lens'));
        await expect.poll(() => editor.named('lens'), { timeout: SLOW_MS }).toBeDefined();
        editor.answers.push('back');
        expect(await editor.play.edit()).toBe('back');
        await expect.poll(() => editor.named('lens'), { timeout: SLOW_MS }).toBeDefined();
        expect(await editor.named('eye')).toBeUndefined();
        expect(parseSceneBase(await editor.client().call({ method: 'engine.describe' }))).not.toBeNull();
        const asked = editor.asked.length;
        await expectSave(editor, 'saved');
        expect(editor.asked).toHaveLength(asked);
        expect(editor.file()).toContain('base: base.yaml');
        expect(editor.file()).not.toContain('lens');
      }),
      120_000,
    );

    // Never saved: after a save, the restore of a reloaded base loses the base record, and the load
    // that follows empties the selection anyway.
    it('keeps the selection when a base file was only touched during Play', async () => {
      const temp = folder({ 'level.yaml': BASED, 'base.yaml': BASE });
      const editor = await editorOn(temp);
      try {
        const crate = (await editor.named('crate'))!.entity;
        editor.select(crate);
        await editor.play.play();
        writeFileSync(join(temp, 'base.yaml'), BASE);
        await expect.poll(() => editor.reloaded.length, { timeout: SLOW_MS }).toBeGreaterThan(0);
        // The watcher may report one write twice, and a reload's events follow its reply.
        const settle = () => new Promise((resolve) => setTimeout(resolve, 2000));
        await settle();
        expect(await editor.play.edit()).toBe('back');
        await settle();
        expect(editor.banners).toEqual([]);
        expect(editor.selected()).toEqual(crate);
      } finally {
        editor.close();
      }
    }, 120_000);

    const GONE = 'Another client replaced the scene: Edit will not go back to the scene of before Play.';

    it(
      'drops the session and says so when a second client loads a scene during Play',
      over({ 'level.yaml': LEVEL }, async (editor) => {
        await editor.play.play();
        await editor.fall();
        await editor.send({ method: 'scene.load', params: { path: 'level.yaml' } });
        await expect.poll(() => editor.banners, { timeout: SLOW_MS }).toEqual([GONE]);
        expect(editor.play.held()).toBe(false);
        expect(await editor.play.edit()).toBe('paused');
        expect(editor.label()).toBe('edit');
      }),
      120_000,
    );

    it(
      'keeps the session when a second client restores during Play: Edit asks, and Go back returns',
      over({ 'level.yaml': LEVEL }, async (editor) => {
        const taken = (await editor.send({ method: 'engine.snapshot' })) as unknown as {
          snapshot: Record<string, unknown>;
        };
        await editor.move('ball', 3);
        await editor.play.play();
        await editor.fall();
        await editor.send({ method: 'engine.restore', params: { snapshot: taken.snapshot } });
        await expect.poll(() => editor.order, { timeout: SLOW_MS }).toContain('restore');
        expect(editor.play.held()).toBe(true);
        editor.answers.push('back');
        expect(await editor.play.edit()).toBe('back');
        expect(editor.asked).toEqual(['Keep the changes made during Play?']);
        expect((await editor.named('ball'))!.components.Transform.translation).toEqual([3, 50, 0]);
        expect(editor.state().savePath).toBe('level.yaml');
        expect(editor.dirty()).toBe(true);
        expect(editor.banners).toEqual([
          'Save is off: another client put the world into another state. Press Edit to go back to the scene as it was.',
        ]);
      }),
      120_000,
    );

    /** Large, so that a load of it is still running when what follows it arrives. */
    const BIG = `format: 1
seed: 7
entities:
${Array.from({ length: 3000 }, (_, i) => `  - name: e${i}\n    components:\n      Transform: {}\n`).join('')}`;

    /** Plays, lets the agent edit so that Edit asks, and sends `command` while the question is open,
     *  without waiting: the engine answers it in the pass of our restore or just before. */
    const raceGoingBack = async (editor: Awaited<ReturnType<typeof editorOn>>, command: Command) => {
      await editor.move('ball', 3);
      await editor.play.play();
      await editor.fall();
      await editor.send({ method: 'entity.spawn', params: { components: { Name: 'agent', Transform: {} } } });
      let sent: Promise<unknown> = Promise.resolve();
      editor.onChoose(() => void (sent = editor.send(command)));
      editor.answers.push('back');
      editor.order.length = 0;
      expect(await editor.play.edit()).toBe('back');
      await sent;
      editor.onChoose(() => {});
    };

    it(
      'keeps its own scene and path when a second client loads as Edit goes back',
      over({ 'level.yaml': LEVEL, 'other.yaml': BIG }, async (editor, temp) => {
        await raceGoingBack(editor, { method: 'scene.load', params: { path: 'other.yaml' } });
        const other = readFileSync(join(temp, 'other.yaml'), 'utf8');
        // The race was met: the load's event came after our restore was sent and before its own.
        expect(editor.order.filter((seen) => seen !== 'save')).toEqual(['restore sent', 'load', 'restore']);
        expect(editor.state().savePath).toBe('level.yaml');
        expect(editor.dirty()).toBe(true);
        expect(editor.banners).toEqual([
          'Another client loaded a scene as Edit went back. The scene of before Play is in place.',
        ]);
        expect(await editor.named('ball')).toBeDefined();
        await expectSave(editor, 'saved');
        expect(readFileSync(join(temp, 'other.yaml'), 'utf8')).toBe(other);
        expect(editor.file()).toContain('name: ball');
      }),
      120_000,
    );

    it(
      'leaves the scene unsaved when a second client saves it as Edit goes back',
      over({ 'level.yaml': LEVEL }, async (editor) => {
        await raceGoingBack(editor, { method: 'scene.save', params: { path: 'level.yaml' } });
        expect(editor.order).toEqual(['restore sent', 'save', 'restore']);
        expect(editor.file()).toContain('name: agent');
        expect(editor.dirty()).toBe(true);
        await expectSave(editor, 'saved');
        expect(editor.file()).not.toContain('name: agent');
        expect(editor.file()).toMatch(/- 3\.0\n\s+- 50\.0\n/);
      }),
      120_000,
    );

    // `ludion serve` cannot switch levels, so a switch and the loads around it are injected.
    const SWITCHED = { kind: 'switch', path: 'two.yaml' } as SceneChangedData;
    const FOREIGN = { kind: 'load', path: 'other.yaml', request_id: 900 } as SceneChangedData;

    it(
      'keeps the session, and says nothing, over a load without a request id',
      over({ 'level.yaml': LEVEL }, async (editor) => {
        await editor.move('ball', 3);
        await editor.play.play();
        editor.changed({ kind: 'load' } as SceneChangedData, null);
        expect(editor.play.held()).toBe(true);
        expect(editor.state().notices).toEqual([]);
        expect(await editor.play.edit()).toBe('back');
      }),
      120_000,
    );

    it(
      'warns of the held scene’s edits after a level switch, before a reload, a Keep and a load',
      over({ 'level.yaml': LEVEL }, async (editor) => {
        await editor.move('ball', 3);
        await editor.play.play();
        await editor.fall();
        editor.changed(SWITCHED, null);
        expect(editor.dirty()).toBe(false);
        expect(await editor.saveScene()).toEqual({ kind: 'cancelled' });
        expect(editor.messages.at(-1)).toContain('Reload scene throws away the unsaved edits to level.yaml.');
        await editor.send({ method: 'entity.spawn', params: { components: { Name: 'agent', Transform: {} } } });
        expect(await editor.play.edit()).toBe('cancelled');
        expect(editor.messages.at(-1)).toContain(
          'The unsaved edits to level.yaml are given up if you keep the changes.',
        );
        editor.changed(FOREIGN, null);
        expect(editor.banners).toEqual([GONE]);
        expect(editor.state().notices).toMatchObject([{ kind: 'replaced', scene: 'level.yaml' }]);
      }),
      120_000,
    );

    it(
      'goes back after the connection was closed and opened again during Play',
      over({ 'level.yaml': LEVEL }, async (editor) => {
        await editor.move('ball', 3);
        await editor.play.play();
        await editor.fall();
        await editor.reconnect();
        editor.answers.push('back');
        expect(await editor.play.edit()).toBe('back');
        expect(editor.asked).toEqual(['Keep the changes made during Play?']);
        expect((await editor.named('ball'))!.components.Transform.translation).toEqual([3, 50, 0]);
        expect(editor.dirty()).toBe(true);
        expect(editor.history.canUndo).toBe(false);
      }),
      120_000,
    );

    // The load runs a pass ahead of the restore, not in the same one, so that its event is sure to
    // arrive before the connection is closed and the reply never does.
    it(
      'keeps the way back, and no path, when the connection is lost after a load seen as Edit goes back',
      over({ 'level.yaml': LEVEL, 'other.yaml': LEVEL.replace('name: ball', 'name: stone') }, async (editor, temp) => {
        await editor.move('ball', 3);
        await editor.play.play();
        await editor.fall();
        const lost = editor.client();
        const ws = (lost as unknown as { ws: WebSocket }).ws;
        const send = ws.send.bind(ws);
        ws.send = (data) => {
          if (!String(data).includes('"engine.restore"')) return send(data);
          void (async () => {
            await editor.send({ method: 'scene.load', params: { path: 'other.yaml' } });
            await expect.poll(() => editor.order, { timeout: SLOW_MS }).toContain('load');
            send(data);
            lost.close();
          })();
        };
        const authored = editor.file();
        const other = readFileSync(join(temp, 'other.yaml'), 'utf8');

        expect(await editor.play.edit()).toBe('failed');
        expect(editor.play.held()).toBe(true);
        expect(editor.state().savePath).toBe('');
        expect(editor.dirty()).toBe(true);
        expect(editor.banners).toEqual([
          'The connection was lost as Edit went back. Save is off until you press Edit again, because it is not known which scene the engine holds.',
        ]);
        await editor.reconnect();
        await expectSave(editor, 'refused');
        expect(readFileSync(join(temp, 'other.yaml'), 'utf8')).toBe(other);
        expect(editor.file()).toBe(authored);

        editor.answers.push('back');
        expect(await editor.play.edit()).toBe('back');
        expect(editor.state().savePath).toBe('level.yaml');
        expect((await editor.named('ball'))!.components.Transform.translation).toEqual([3, 50, 0]);
      }),
      120_000,
    );
  },
);
