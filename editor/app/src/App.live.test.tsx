// The editor's shell, mounted and connected to a real engine: how `App` joins Play, Edit, Save and
// every way out of a session. Each test presses the page's own buttons and then reads the file on
// disk or asks the engine through a second client.
//
// Only the Tauri host is faked, with the views that need a canvas or start an engine of their own.

import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { Command, ResponseBody } from '@ludion/protocol';
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { parse } from 'yaml';
import App from './App';
import { engineUnavailable, serve, SLOW_MS, type Served } from './editor/liveEngine';
import { ProtocolClient } from './protocol/client';
import { componentSet } from './protocol/commands';
import { openSubscription } from './protocol/subscription';
import { normalizePath, PROJECT_DIR_KEY } from './shell/projectDir';
import { parseRun } from './shell/runLabel';
import type { StageStatus } from './shell/host';
import { resetStores } from './workspace/store/resetStores';

// The DOM is installed by hand. Vitest's `jsdom` environment would rewrite `import.meta.url` in
// `liveEngine.ts` to an http address, and no socket opens under it: Node's `WebSocket` dispatches
// the global `Event`, which has to stay Node's. A DOM event is therefore made with `dom.Event`.
const dom = await vi.hoisted(async () => {
  const { Event, WebSocket } = globalThis;
  const { builtinEnvironments } = await import('vitest/runtime');
  await builtinEnvironments.jsdom.setup(globalThis, {});
  const { window } = (globalThis as unknown as { jsdom: { window: Window & typeof globalThis } }).jsdom;
  Object.assign(globalThis, { Event, WebSocket, IS_REACT_ACT_ENVIRONMENT: true });
  return window;
});

/** What the fake host was told, and the callbacks `App` gave it. */
const host = vi.hoisted(() => ({
  game: null as unknown,
  calls: [] as string[],
  status: null as ((next: unknown) => void) | null,
  close: null as ((event: { preventDefault(): void }) => Promise<void>) | null,
}));

const stopped = (): StageStatus => ({
  slot: 'game',
  phase: 'stopped',
  url: null,
  scene: null,
  message: null,
  code: null,
  listener: null,
});

vi.mock('./shell/tauri', () => ({ isTauri: () => true }));
vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({
    onCloseRequested: async (handler: NonNullable<typeof host.close>) => {
      host.close = handler;
      return () => {};
    },
  }),
}));
vi.mock('@tauri-apps/plugin-dialog', () => ({ ask: async () => false, open: async () => null }));
vi.mock('./shell/host', async (original) => ({
  ...(await original<object>()),
  onStageStatus: async (_slot: string, handler: (next: unknown) => void) => {
    host.status = handler;
    return () => {};
  },
  stageStatus: async (slot: string) => (slot === 'game' ? host.game : stopped()),
  stageStart: async (slot: string, opts: { project?: string }) => {
    host.calls.push(`start ${slot} ${opts.project}`);
    host.game = { ...stopped(), phase: 'starting' };
    return host.game;
  },
  stageStop: async (slot: string) => {
    host.calls.push(`stop ${slot}`);
  },
  listEditorDir: async (path: string, ext: string) =>
    readdirSync(path)
      .filter((name) => name.endsWith(ext))
      .map((name) => ({ relPath: name, name, isDir: false })),
}));
vi.mock('./terminal/pty', async (original) => ({
  ...(await original<object>()),
  editorPaths: async () => ({ repoRoot: '/no-checkout', personasDir: '', relayScript: '', launchProject: null }),
  projectInfo: async (dir: string) => ({ dir, name: 'game', defaultScene: 'level.yaml' }),
  readEditorFile: async (path: string) => readFileSync(path, 'utf8'),
  writeEditorContext: async () => {},
}));
vi.mock('./shell/useTrust', () => ({ useTrust: () => {}, ensureTrusted: async () => ({ ok: true }) }));

vi.mock('./viewer/Viewport', () => ({ Viewport: () => null }));
vi.mock('./terminal/TerminalDrawer', () => ({ TerminalDrawer: () => null }));
vi.mock('./editor/PrefabBrowser', () => ({ PrefabBrowser: () => null }));
vi.mock('./views/GameDesignerView', () => ({ GameDesignerView: () => null }));
vi.mock('./views/VoxelArtistView', () => ({ VoxelArtistView: () => null }));
vi.mock('./views/ModelsView', () => ({ ModelsView: () => null }));
vi.mock('./views/GenerationView', () => ({ GenerationView: () => null }));
vi.mock('./views/EffectsView', () => ({ EffectsView: () => null }));
vi.mock('./views/ArtDirectorView', () => ({ ArtDirectorView: () => null }));
vi.mock('./views/LighterView', () => ({ LighterView: () => null }));
vi.mock('./perf/PerformanceView', () => ({ PerformanceView: () => null }));

const unavailable = await engineUnavailable();
if (unavailable !== null) console.warn(`App.live.test.tsx skipped: ${unavailable}`);

/** A scene with one body that falls for as long as the sim runs. */
const scene = (body: string): string => `format: 1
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
  - name: ${body}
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

type Row = {
  entity: { index: number; generation: number };
  components: { Name: string; Transform: { translation: number[] } };
};

// Every client that dials, so that a test can cut the app's and the cleanup can silence them all.
const dialled = vi.spyOn(ProtocolClient.prototype, 'connect');
const clients = (): ProtocolClient[] => dialled.mock.contexts as ProtocolClient[];

const cleanups: (() => void | Promise<void>)[] = [];

afterEach(async () => {
  for (const cleanup of cleanups.splice(0).reverse()) await cleanup();
  dialled.mockClear();
});

/** The files `barrier` saves to, which `saves` does not count. */
const BARRIER = 'barrier-';

const pause = () => act(() => new Promise<void>((done) => setTimeout(done, 20)));

/** Whether a press of `b` does anything. */
const takesPress = (b: HTMLButtonElement): boolean => !b.disabled && b.getAttribute('aria-disabled') !== 'true';

/** Waits for a state of the page or of the engine. */
async function until<T>(what: string, look: () => T | Promise<T>): Promise<NonNullable<T>> {
  const end = Date.now() + SLOW_MS / 2;
  for (;;) {
    const seen = await look();
    if (seen) return seen;
    if (Date.now() > end) throw new Error(`waited for ${what}; the page shows: ${document.body.textContent}`);
    await pause();
  }
}

const all = <T extends Element = HTMLElement>(selector: string): T[] => [...document.querySelectorAll<T>(selector)];

const button = (within: string, label: string): HTMLButtonElement | undefined =>
  all<HTMLButtonElement>(`${within} button`).find(
    (b) => (b.querySelector('.label') ?? b).textContent?.trim() === label,
  );

async function press(within: string, label: string): Promise<void> {
  // A click on a disabled button does nothing, so the wait is for one that takes it.
  const found = await until(`the button ${label}`, () => {
    const b = button(within, label);
    return b !== undefined && takesPress(b) ? b : undefined;
  });
  await act(async () => found.click());
}

async function type(input: HTMLInputElement, text: string): Promise<void> {
  const value = Object.getOwnPropertyDescriptor(dom.HTMLInputElement.prototype, 'value')!;
  await act(async () => {
    input.focus();
    value.set!.call(input, text);
    input.dispatchEvent(new dom.Event('input', { bubbles: true }));
  });
}

const dirty = (): boolean => document.querySelector('.sessionbar .dirty-dot') !== null;
const active = (): string => document.querySelector('.segmented button.active')?.textContent ?? '';
const question = (): string => document.querySelector('.choice-dialog')?.textContent ?? '';
const banners = (): string => all('.app-banner').map((b) => b.textContent).join(' ');
const answer = async (label: string): Promise<void> => press('.choice-dialog', label);

/** A project folder with two scenes, its game served paused, the mounted editor attached to it with
 *  `level.yaml` loaded, and a second client. */
async function editor() {
  const project = (): string => {
    const dir = mkdtempSync(join(tmpdir(), 'ludion-app-'));
    cleanups.push(() => rmSync(dir, { recursive: true, force: true }));
    writeFileSync(join(dir, 'level.yaml'), scene('ball'));
    writeFileSync(join(dir, 'other.yaml'), scene('stone'));
    return dir;
  };
  const dir = project();
  const served: Served = await serve(join(dir, 'level.yaml'), { paused: true });
  cleanups.push(() => void served.child.kill());

  const agent = new ProtocolClient();
  await agent.connect(served.url, SLOW_MS);
  /** The scene events as the engine sent them to the second client. */
  const events: { kind: string; path: string | null }[] = [];
  agent.onEvent((event) => {
    if (event.event === 'scene.changed') events.push({ kind: event.data.kind, path: event.data.path ?? null });
  });
  openSubscription(agent, 'scene.changed');

  host.game = stopped();
  host.calls = [];
  host.close = null;
  localStorage.clear();
  localStorage.setItem(PROJECT_DIR_KEY, dir);
  resetStores();
  const node = document.createElement('div');
  document.body.append(node);
  const root = createRoot(node);
  await act(async () => root.render(<App />));
  cleanups.push(async () => {
    await act(async () => root.unmount());
    node.remove();
    // A closed socket must not start a reconnect in an editor that is gone.
    for (const client of clients()) {
      (client as unknown as { closeListeners: Set<unknown> }).closeListeners.clear();
      client.close();
    }
  });

  const send = (command: Command): Promise<ResponseBody> => agent.call(command);
  const entity = async (name: string): Promise<Row | undefined> => {
    const body = await send({ method: 'query.entities', params: { filter: [], include: ['Name', 'Transform'] } });
    return (body as unknown as { entities: Row[] }).entities.find((row) => row.components.Name === name);
  };
  const at = async (name = 'ball'): Promise<number[]> => (await entity(name))!.components.Transform.translation;

  const path = join(dir, 'level.yaml');
  const text = (file = path): string => readFileSync(file, 'utf8');
  /** Where the saved file has `name`. */
  const saved = (name = 'ball', file = path): number[] | undefined =>
    (parse(text(file)) as { entities: { name: string; components: Row['components'] }[] }).entities.find(
      (row) => row.name === name,
    )?.components.Transform.translation;
  const saves = (): (string | null)[] =>
    events.filter((e) => e.kind === 'save' && !e.path?.startsWith(BARRIER)).map((e) => e.path);

  /** Returns once the page has had the reply to everything it has sent: the engine answers a
   *  connection in order, and the page then gets a turn of its own. */
  const answered = async (): Promise<void> => {
    for (const client of clients().filter((c) => c !== agent && c.isConnected)) {
      await act(async () => void (await client.call({ method: 'engine.describe' })));
    }
    await pause();
  };

  /** What goes ahead of a check that something did not happen: `answered`, and then a save of the
   *  second client to a file of its own. The engine sends events after replies, so the event of this
   *  later save is what says that an earlier one would be here. */
  let barriers = 0;
  const barrier = async (): Promise<void> => {
    await answered();
    const path = `${BARRIER}${++barriers}.yaml`;
    await send({ method: 'scene.save', params: { path } });
    await until('the event of the barrier', () => events.some((e) => e.path === path));
    await pause();
  };

  const connect = async (): Promise<void> => {
    const input = await until('the connect form', () =>
      document.querySelector<HTMLInputElement>('input[aria-label="Server URL"]'),
    );
    await type(input, served.url);
    await press('.connect-form', 'Connect');
    await until('the session', () => document.querySelector('.sessionbar'));
  };
  await connect();
  await until('the paused label', () => active() === 'Edit');
  // The picker is how the page learns which file the world is saved to.
  const picker = await until('the scene picker', () =>
    document.querySelector<HTMLButtonElement>('.scene-picker > button'),
  );
  await act(async () => picker.click());
  const row = await until('the scene row', () =>
    document.querySelector<HTMLButtonElement>('.scene-picker-row[title="level.yaml"]'),
  );
  // Save is offered as soon as the page knows a path, which the engine's boot may have given it
  // (`pastBootEvent`): the wait is for the event of this load, which comes behind that one.
  let loaded = false;
  for (const client of clients().filter((c) => c !== agent && c.isConnected)) {
    client.onEvent((event) => {
      if (event.event === 'scene.changed' && event.data.kind === 'load' && event.data.request_id != null) loaded = true;
    });
  }
  await act(async () => row.click());
  await until('the event of the load', () => loaded);
  // The event can come ahead of the reply, on which the page counts the load: a Play pressed
  // between the two takes no snapshot. The second round is for the pause sent on that reply.
  await answered();
  await answered();
  await until('Save to be offered', () => button('.sessionbar', 'Save')?.disabled === false);

  const save = async (): Promise<void> => press('.sessionbar', 'Save');

  /** Selects the ball in the tree and gives the inspector's box of its translation on `axis`. */
  const field = async (axis = 0): Promise<HTMLInputElement> => {
    const ball = await until('the tree row', () =>
      all<HTMLButtonElement>('.tree-row').find((r) => r.querySelector('.name')?.textContent === 'ball'),
    );
    await act(async () => ball.click());
    return until('the translation field', () =>
      all('.inspector .card')
        .find((card) => card.querySelector('.card-title')?.textContent === 'Transform')
        ?.querySelectorAll<HTMLInputElement>('.field input.field-input')[axis],
    );
  };
  /** Types the ball's x in the inspector and leaves the box. */
  const move = async (x: number): Promise<void> => {
    const input = await field();
    await type(input, String(x));
    await act(async () => input.blur());
    await until('the edit in the engine', async () => (await at())[0] === x);
    await until('the unsaved mark', dirty);
  };

  /** Presses Play and waits until the ball has fallen. */
  const play = async (): Promise<void> => {
    await press('.segmented', 'Play');
    await until('the fall', async () => (await at())[1]! < 49);
    // The engine can be ahead of the page, which ignores Edit until it has the reply to the resume.
    await answered();
    await until('the Play label', () => active() === 'Play');
  };
  const edit = async (): Promise<void> => press('.segmented', 'Edit');
  /** Edit, and the scene of before Play is back. */
  const goBack = async (): Promise<void> => {
    await edit();
    await until('the authored scene', async () => (await at())[1] === 50 && active() === 'Edit');
  };

  const runState = async () => parseRun(await send({ method: 'engine.describe' }))!.state;

  /** Asks the window to close; `decided` waits for the editor's verdict. */
  const close = () => {
    const event = { preventDefault: vi.fn() };
    let settled = false;
    act(() => void host.close!(event).then(() => (settled = true)));
    return { event, decided: () => until('the close to be decided', () => settled) };
  };

  const status = async (next: Partial<StageStatus>): Promise<void> => {
    host.game = { ...stopped(), ...next };
    await act(async () => host.status!(host.game));
  };

  return {
    dir,
    project,
    url: served.url,
    child: served.child,
    agent,
    send,
    entity,
    at,
    text,
    saved,
    saves,
    events,
    connect,
    save,
    field,
    move,
    play,
    edit,
    goBack,
    runState,
    close,
    status,
    answered,
    barrier,
  };
}

const ctrlS = (target: Element): Promise<void> =>
  act(async () => void target.dispatchEvent(new dom.KeyboardEvent('keydown', { key: 's', ctrlKey: true, bubbles: true })));

/** Nothing more comes from a game that is gone once every socket to it has closed. */
async function silent(): Promise<void> {
  await until('every connection to close', () => clients().every((client) => !client.isConnected));
  await pause();
}

const spawn = (name: string): Command => ({
  method: 'entity.spawn',
  params: { components: { Name: name, Transform: {} } },
});

describe.skipIf(unavailable !== null)('the mounted editor', { timeout: SLOW_MS }, () => {
  it('saves the same bytes after a Play that moved a body', async () => {
    const app = await editor();
    await app.save();
    await until('the first save', () => app.saves().length === 1);
    const before = app.text();

    await app.play();
    await app.goBack();
    await app.save();

    await until('the second save', () => app.saves().length === 2);
    expect(app.text()).toBe(before);
  });

  it('gives the unsaved mark and one Undo back on Edit', async () => {
    const app = await editor();
    await app.move(3);
    await app.play();

    await app.goBack();

    await until('the unsaved mark', dirty);
    await press('.sessionbar .btn-group', 'Undo');
    await until('the old value', async () => (await app.at())[0] === 0);
    await until('Undo to be spent', () => button('.sessionbar .btn-group', 'Undo')!.disabled);
  });

  it('writes nothing when the question of Ctrl+S during Play is cancelled', async () => {
    const app = await editor();
    const before = app.text();
    await app.move(3);
    await app.play();

    await act(async () => {
      window.dispatchEvent(new dom.KeyboardEvent('keydown', { key: 's', ctrlKey: true, bubbles: true }));
    });
    await until('the question', () => question().includes('Saving also writes everything it moved'));
    await answer('Cancel');

    await until('no question', () => question() === '');
    await app.barrier();
    expect(await app.runState()).toBe('running');
    expect(app.saves()).toEqual([]);
    expect(app.text()).toBe(before);
    expect(dirty()).toBe(true);
  });

  it('saves the authored scene with the edit before the window closes', async () => {
    const app = await editor();
    await app.move(3);
    await app.play();

    const { event, decided } = app.close();
    await until('the question', () => question().includes('Close the editor?'));
    await answer('Save');
    await decided();

    expect(app.saved()).toEqual([3, 50, 0]);
    expect(event.preventDefault).not.toHaveBeenCalled();
  });

  it('keeps the window and the running game when closing is cancelled', async () => {
    const app = await editor();
    const before = app.text();
    await app.move(3);
    await app.play();

    const { event, decided } = app.close();
    await until('the question', () => question().includes('Close the editor?'));
    await answer('Cancel');
    await decided();
    await app.barrier();

    expect(app.text()).toBe(before);
    expect(event.preventDefault).toHaveBeenCalledOnce();
    expect(active()).toBe('Play');
    expect(await app.runState()).toBe('running');
  });

  it('asks about an edit of another client, and keeps it or drops it', async () => {
    const app = await editor();
    await app.play();
    await app.send(spawn('first'));
    await app.edit();
    await until('the question', () => question().includes('Keep the changes made during Play?'));
    await answer('Keep the changes');
    await until('Edit', () => active() === 'Edit');
    await app.barrier();
    expect(await app.entity('first')).toBeDefined();
    const kept = (await app.at())[1]!;
    expect(kept).toBeLessThan(49);

    await press('.segmented', 'Play');
    await until('a further fall', async () => (await app.at())[1]! < kept - 1);
    await app.answered();
    await app.send(spawn('second'));
    await app.edit();
    await until('the question', () => question().includes('Keep the changes made during Play?'));
    await answer('Go back');

    await until('the spawn to go', async () => (await app.entity('second')) === undefined);
    expect(await app.entity('first')).toBeDefined();
    expect((await app.at())[1]).toBe(kept);
  });

  it('saves the authored scene with the edit before a project switch', async () => {
    const app = await editor();
    await app.move(3);
    await app.play();
    const next = app.project();

    await act(async () => document.querySelector<HTMLButtonElement>('.project-switcher > button')!.click());
    const input = await until('the path field', () =>
      document.querySelector<HTMLInputElement>('.project-switcher-input'),
    );
    await type(input, next);
    await press('.project-switcher-path', 'Open');
    await until('the question', () => question().includes('Switch project?'));
    await app.barrier();
    expect(host.calls).not.toContain('stop game');
    await answer('Save');

    await until('the switch', () => host.calls.includes(`start game ${normalizePath(next)}`));
    expect(app.saved()).toEqual([3, 50, 0]);
    expect(host.calls).toContain('stop game');
  });

  it('gives up the held scene on a disconnect that discards', async () => {
    const app = await editor();
    const before = app.text();
    await app.move(3);
    await app.play();

    await act(async () => document.querySelector<HTMLButtonElement>('.conn-chip')!.click());
    await until('the question', () => question().includes('gives up the way back'));
    await answer('Disconnect');
    await until('the connect form', () => document.querySelector('.connect-form'));
    await app.barrier();
    expect(app.text()).toBe(before);
    expect(app.saves()).toEqual([]);

    await app.connect();
    await until('the running label', () => active() === 'Play');
    await app.edit();

    await until('Edit', () => active() === 'Edit');
    await app.barrier();
    expect(await app.runState()).toBe('paused');
    expect((await app.at())[1]).toBeLessThan(49);
    expect(question()).toBe('');
    expect(app.events.some((e) => e.kind === 'restore')).toBe(false);
  });

  it('marks Play and Edit while a press is unanswered, and then takes one Edit', async () => {
    const app = await editor();
    const client = clients().find((c) => c !== app.agent && c.isConnected)!;
    const callFull = client.callFull.bind(client);
    let release = (): void => {};
    const held = new Promise<void>((done) => (release = done));
    const spy = vi.spyOn(client, 'callFull').mockImplementation(async (command, onRequestId) => {
      const reply = await callFull(command, onRequestId);
      if (command.method === 'sim.resume') await held;
      return reply;
    });
    cleanups.push(() => spy.mockRestore());
    const marks = (): (string | null)[] =>
      all('.segmented button').map((b) => b.getAttribute('aria-disabled'));

    await press('.segmented', 'Play');
    await until('the marks', () => marks().every((mark) => mark === 'true'));
    await until('the fall', async () => (await app.at())[1]! < 49);
    await act(async () => button('.segmented', 'Edit')!.click());
    await app.barrier();
    expect(await app.runState()).toBe('running');
    expect(marks()).toEqual(['true', 'true']);

    await act(async () => release());
    await until('the marks to go', () => marks().every((mark) => mark === null));
    await app.goBack();
  });

  it('goes back after the connection dropped and came back', async () => {
    const app = await editor();
    await app.move(3);
    await app.play();

    const dials = clients().length;
    const attached = clients().filter((client) => client !== app.agent && client.isConnected);
    expect(attached).toHaveLength(1);
    await act(async () => (attached[0] as unknown as { ws: WebSocket }).ws.close());
    await until('the new connection', () => clients().length > dials && clients().at(-1)!.isConnected);
    await until('the banner to go', () => document.querySelector('.reconnect-banner') === null);
    await app.edit();
    await until('the question', () => question().includes('The connection to the game was lost during Play'));
    await answer('Go back');
    await until('the authored scene', async () => (await app.at())[1] === 50 && active() === 'Edit');

    expect((await app.at())[0]).toBe(3);
    await until('the unsaved mark', dirty);
  });

  it('says why Save is off after another client’s restore, and Edit brings the path back', async () => {
    const app = await editor();
    await app.play();
    // Taken during Play, so that restoring it leaves the game running.
    const taken = (await app.send({ method: 'engine.snapshot' })) as unknown as {
      snapshot: Record<string, unknown>;
    };

    await app.send({ method: 'engine.restore', params: { snapshot: taken.snapshot } });

    await until('the reason', () => banners().includes('Save is off: another client put the world'));
    await until('Save to be off', () => button('.sessionbar', 'Save')!.disabled);
    await app.edit();
    await until('the question', () => question().includes('Keep the changes made during Play?'));
    await answer('Go back');
    await until('Save to be offered', () => button('.sessionbar', 'Save')!.disabled === false);
    expect((await app.at())[1]).toBe(50);
    await app.barrier();
    expect(banners()).not.toContain('Save is off');
  });

  it('says once that the edits are lost when the game exits during Play', async () => {
    const app = await editor();
    await app.move(3);
    await app.play();

    app.child.kill();
    await app.status({ phase: 'exited', url: app.url, code: 1 });

    await until('the notice', () => banners().includes('are lost'));
    await until('the connect form', () => document.querySelector('.connect-form'));
    await silent();
    expect(banners().match(/unsaved edits to level\.yaml/g)).toHaveLength(1);
  });

  it('says that the held edits are lost when another client’s save had cleared the mark', async () => {
    const app = await editor();
    await app.move(3);
    await app.play();
    await app.send({ method: 'scene.save', params: { path: 'level.yaml' } });
    await until('the warning', () => banners().includes('was saved while the game was running'));
    await until('the mark to go', () => !dirty());

    app.child.kill();
    await app.status({ phase: 'exited', url: app.url, code: 1 });

    await until('the notice', () => banners().includes('are lost'));
    await until('the connect form', () => document.querySelector('.connect-form'));
    await silent();
    expect(banners().match(/unsaved edits to level\.yaml are lost/g)).toHaveLength(1);
  });

  it('saves the other scene after another client loaded it during Play', async () => {
    const app = await editor();
    const before = app.text();
    const other = join(app.dir, 'other.yaml');
    await app.move(3);
    await app.play();

    await app.send({ method: 'scene.load', params: { path: 'other.yaml' } });
    await until('the banner', () => banners().includes('Edit will not go back'));
    await app.edit();
    await until('Edit', () => active() === 'Edit');
    const stone = (await app.entity('stone'))!.entity;
    await app.send(componentSet(stone, 'Name', 'rock' as unknown as object));
    await app.save();
    await until('the save or its question', () => app.saves().length > 0 || question() !== '');
    if (question() !== '') await answer('Save anyway');

    await until('the save', () => app.saves().length === 1);
    await app.barrier();
    expect(app.saves()).toEqual(['other.yaml']);
    expect(app.saved('rock', other)).toBeDefined();
    expect(app.saved('ball', other)).toBeUndefined();
    expect(app.text()).toBe(before);
    expect(app.events.some((e) => e.kind === 'restore')).toBe(false);
  });

  it('saves what was typed in a field on Ctrl+S, and leaves no unsaved mark', async () => {
    const app = await editor();
    const input = await app.field();
    await type(input, '2.5');

    await ctrlS(input);

    await until('the save', () => app.saves().length === 1);
    await until('no unsaved mark', () => !dirty());
    await app.barrier();
    expect(app.saved()).toEqual([2.5, 50, 0]);
    expect(dirty()).toBe(false);
  });

  it('neither sends nor saves a rejected field on Ctrl+S', async () => {
    const app = await editor();
    const before = app.text();
    const input = await app.field();
    await type(input, '1,5');

    await ctrlS(input);

    await until('the reason', () => banners().includes('Not saved: `translation[0]` holds something that is not valid.'));
    await app.barrier();
    expect(app.saves()).toEqual([]);
    expect(app.text()).toBe(before);
    expect((await app.at())[0]).toBe(0);
    expect(input.value).toBe('1,5');
    expect(document.activeElement).toBe(input);
  });

  it('saves the present value on Ctrl+S in a box nobody typed in', async () => {
    const app = await editor();
    const input = await app.field();
    const height = await app.field(1);
    await act(async () => input.focus());
    const ball = (await app.entity('ball'))!.entity;
    await app.send(componentSet(ball, 'Transform', { translation: [7, 51, 0] }));
    // The box with the focus keeps its text, so the other one says that the inspector has read it.
    await until('the inspector to read the change', () => height.value === '51');

    await ctrlS(input);

    await until('the save', () => app.saves().length === 1);
    await until('the present value in the box', () => input.value === '7');
    await app.barrier();
    expect(app.saved()).toEqual([7, 51, 0]);
    expect(await app.at()).toEqual([7, 51, 0]);
  });

  it('does not save on Ctrl+S after a value the engine refused', async () => {
    const app = await editor();
    await app.move(3);
    const before = app.text();
    // Past what an `f32` holds, which only the engine knows.
    const input = await app.field();
    await type(input, '1e39');

    await ctrlS(input);

    await until('the reason', () => banners().includes('Not saved: the engine refused the last edit.'));
    await app.barrier();
    expect(app.saves()).toEqual([]);
    expect(app.text()).toBe(before);
    expect(dirty()).toBe(true);
  });

  it('does not save from the button beside a text that is not valid', async () => {
    const app = await editor();
    await app.move(3);
    const before = app.text();
    const input = await app.field();
    await type(input, '1,5');
    await act(async () => input.blur());

    await app.save();

    await until('the reason', () => banners().includes('Not saved: `translation[0]` holds something that is not valid.'));
    await app.barrier();
    expect(app.saves()).toEqual([]);
    expect(app.text()).toBe(before);
    expect(document.activeElement).toBe(input);
  });

  it('closes on Discard beside a text that is not valid, and on Save says why it does not', async () => {
    const app = await editor();
    await app.move(3);
    const before = app.text();
    const input = await app.field();
    await type(input, '1,5');
    await act(async () => input.blur());

    const first = app.close();
    await until('the question', () => question().includes('Close the editor?'));
    await answer('Save');
    await first.decided();
    expect(first.event.preventDefault).toHaveBeenCalledOnce();
    expect(banners()).toContain('Not saved: `translation[0]` holds something that is not valid.');

    const second = app.close();
    await until('the question again', () => question().includes('Close the editor?'));
    await answer('Cancel');
    await second.decided();
    expect(second.event.preventDefault).toHaveBeenCalledOnce();

    const third = app.close();
    await until('the question once more', () => question().includes('Close the editor?'));
    await answer('Discard');
    await third.decided();

    expect(third.event.preventDefault).not.toHaveBeenCalled();
    await app.barrier();
    expect(app.saves()).toEqual([]);
    expect(app.text()).toBe(before);
  });

  it('does not save a way out of a paused Play beside a text that is not valid', async () => {
    const app = await editor();
    await app.move(3);
    await app.play();
    await app.send({ method: 'sim.pause' });
    await until('Play to be held', () => banners().includes('Paused during Play') || document.body.textContent!.includes('Paused during Play'));
    const before = app.text();
    const input = await app.field();
    await type(input, '1,5');
    await act(async () => input.blur());

    const { event, decided } = app.close();
    await until('the question', () => question().includes('Close the editor?'));
    await answer('Save');
    await decided();

    expect(event.preventDefault).toHaveBeenCalledOnce();
    expect(banners()).toContain('holds something that is not valid');
    await app.barrier();
    expect(app.saves()).toEqual([]);
    expect(app.text()).toBe(before);
  });

  it('asks about a value typed and not left when a clean scene is closed, and Save writes it', async () => {
    const app = await editor();
    const input = await app.field();
    await type(input, '2.5');

    const { event, decided } = app.close();
    await until('the question', () => question().includes('Close the editor?'));
    await answer('Save');
    await decided();

    expect(event.preventDefault).not.toHaveBeenCalled();
    expect(app.saved()).toEqual([2.5, 50, 0]);
  });

  it('does not save on closing after a value the engine refused', async () => {
    const app = await editor();
    await app.move(3);
    const before = app.text();
    const input = await app.field();
    await type(input, '1e39');

    const { event, decided } = app.close();
    await until('the question', () => question().includes('Close the editor?'));
    await answer('Save');
    await decided();

    expect(event.preventDefault).toHaveBeenCalledOnce();
    expect(banners()).toContain('Not saved: the engine refused the last edit.');
    await app.barrier();
    expect(app.saves()).toEqual([]);
    expect(app.text()).toBe(before);
  });
});

describe.skipIf(unavailable !== null)('objects in the mounted editor', { timeout: SLOW_MS }, () => {
  type App = Awaited<ReturnType<typeof editor>>;
  const listed = async (app: App) => {
    const body = await app.send({ method: 'query.entities', params: { filter: [], include: ['Name', 'Camera', 'RenderView'] } });
    return (body as unknown as { entities: { components: { Name?: string; Camera?: object; RenderView?: object } }[] }).entities;
  };
  const names = async (app: App) => (await listed(app)).map((e) => e.components.Name).sort();
  const rowNamed = (name: string) =>
    until(`the row ${name}`, () =>
      all<HTMLButtonElement>('.tree-row').find((r) => r.querySelector('.name')?.textContent === name),
    );
  const key = async (key: string, more: object = {}, target: EventTarget = window): Promise<void> => {
    await act(async () => {
      target.dispatchEvent(new dom.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...more }));
    });
  };
  const select = async (name: string): Promise<void> => {
    const row = await rowNamed(name);
    await act(async () => row.click());
  };
  const undo = () => press('.sessionbar .btn-group', 'Undo');

  it('deletes by key and brings the object back with one Undo', async () => {
    const app = await editor();
    await select('ball');

    await key('Delete');

    await until('the ball to go', async () => (await names(app)).join() === 'eye');
    await undo();
    await until('the ball back', async () => (await names(app)).join() === 'ball,eye');
  });

  it('duplicates by key, selects the copy and undoes it in one step', async () => {
    const app = await editor();
    await select('ball');

    await key('d', { ctrlKey: true });

    await until('the copy', async () => (await names(app)).includes('ball-2'));
    await until('the copy selected', () => document.querySelector('.tree-row.selected .name')?.textContent === 'ball-2');
    await undo();
    await until('no copy', async () => (await names(app)).join() === 'ball,eye');
  });

  it('leaves the keys alone while typing and during Play', async () => {
    const app = await editor();
    await select('ball');
    const field = await until('a field', () => document.querySelector<HTMLInputElement>('.inspector input.field-input'));

    await key('Delete', {}, field);
    await app.play();
    await key('Delete');

    await app.barrier();
    expect((await names(app)).join()).toBe('ball,eye');
  });

  it('copies the value of a field that is still being typed in', async () => {
    const app = await editor();
    await select('ball');
    const field = await until('a field', () =>
      all('.inspector .card')
        .find((card) => card.querySelector('.card-title')?.textContent === 'Transform')
        ?.querySelectorAll<HTMLInputElement>('.field input.field-input')[0],
    );
    await type(field, '3');

    await press('.kitshelf', 'Duplicate');

    await until('the copy with the typed value', async () => (await app.entity('ball-2'))?.components.Transform.translation[0] === 3.5);
  });

  it('takes no other edit while a copy is being made', async () => {
    const app = await editor();
    await select('ball');
    let release = (): void => {};
    const held = new Promise<void>((resolve) => (release = resolve));
    const client = clients().find((c) => c !== app.agent && c.isConnected)!;
    const callFull = client.callFull.bind(client);
    let asked = 0;
    const slow = vi.spyOn(client, 'callFull').mockImplementation(async (command, onRequestId) => {
      if (command.method === 'entity.spawn') {
        asked += 1;
        await held;
      }
      return callFull(command, onRequestId);
    });
    cleanups.push(() => slow.mockRestore());

    await key('d', { ctrlKey: true });
    await until('the spawn asked', () => asked === 1);
    await key('Delete');
    await key('d', { ctrlKey: true });
    await key('z', { ctrlKey: true });
    expect(takesPress(button('.sessionbar .btn-group', 'Undo')!)).toBe(false);
    await act(async () => release());

    await until('the copy selected', () => document.querySelector('.tree-row.selected .name')?.textContent === 'ball-2');
    await app.barrier();
    expect((await names(app)).join()).toBe('ball,ball-2,eye');
  });

  it('adds a camera from the kit without a second main camera', async () => {
    const app = await editor();

    await press('.kitshelf', 'Camera');

    await until('the camera', async () => (await names(app)).includes('Camera'));
    const main = (await listed(app)).filter((e) => e.components.Camera !== undefined && e.components.RenderView === undefined);
    expect(main).toHaveLength(1);
    await app.send({ method: 'render.bounds', params: {} });
  });

  it('duplicates and deletes from the menu of a row', async () => {
    const app = await editor();
    const menu = async (name: string, item: string): Promise<void> => {
      const row = await rowNamed(name);
      await act(async () => {
        row.dispatchEvent(new dom.MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
      });
      await press('.object-menu', item);
    };

    await menu('ball', 'Duplicate');
    await until('the copy', async () => (await names(app)).includes('ball-2'));
    await menu('ball-2', 'Delete');

    await until('the copy gone', async () => (await names(app)).join() === 'ball,eye');
  });
});
