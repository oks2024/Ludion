// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { EditorView } from '@codemirror/view';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { drafts } from '../systems/drafts';
import { BuildView } from './BuildView';
import type { BuildState, CompileError } from './host';
import { RebuildHint } from './RebuildHint';

// The stand-in host: what `stage_build_state` answers, and the `stage://build` listeners.
const host = vi.hoisted(() => ({
  answer: null as unknown,
  hold: null as Promise<void> | null,
  listeners: new Set<(event: { payload: unknown }) => void>(),
  holdListen: null as Promise<void> | null,
  /** Files that are not on the disk. */
  gone: new Set<string>(),
  written: new Map<string, number>(),
  writes: [] as { path: string; text: string; createNew: boolean }[],
  refuse: null as string | null,
}));

vi.mock('@tauri-apps/api/core', () => ({
  invoke: async () => {
    await host.hold;
    return host.answer;
  },
}));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (_event: string, handler: (event: { payload: unknown }) => void) => {
    await host.holdListen;
    host.listeners.add(handler);
    return () => host.listeners.delete(handler);
  },
}));
vi.mock('../../shell/tauri', () => ({ isTauri: () => true }));
vi.mock('../../terminal/pty', () => {
  const there = (path: string) => {
    if (host.gone.has(path)) throw new Error('no such file');
  };
  return {
    readEditorFile: async (path: string) => {
      there(path);
      return Array.from({ length: 80 }, (_, i) => `// line ${i + 1}`).join('\n');
    },
    statEditorFile: async (path: string) => {
      there(path);
      return { mtimeMs: host.written.get(path) ?? 1 };
    },
    writeEditorFile: async (path: string, text: string, opts?: { createNew?: boolean }) => {
      if (host.refuse !== null) throw new Error(host.refuse);
      const createNew = opts?.createNew ?? false;
      if (createNew && !host.gone.has(path)) throw new Error('the file exists');
      host.gone.delete(path);
      host.written.set(path, 2);
      host.writes.push({ path, text, createNew });
      return { mtimeMs: 2 };
    },
  };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
// jsdom has no layout; CodeMirror measures after scrolling to a line.
Range.prototype.getClientRects = () => [] as unknown as DOMRectList;

const state = (more: Partial<BuildState>): BuildState => ({
  slot: 'game',
  run: 1,
  project: 'C:/games/moth',
  phase: 'building',
  done: null,
  total: null,
  current: null,
  waiting: false,
  elapsedMs: 0,
  stale: false,
  warning: null,
  failure: null,
  ...more,
});

const error = (line: number, file = 'C:/games/moth/src/movement.rs'): CompileError => ({
  title: `broken at ${line}`,
  code: null,
  file,
  shown: 'src/movement.rs',
  line,
  column: 1,
  origin: 'project',
  rendered: 'error: broken',
});

const failed = (errors: CompileError[]): BuildState =>
  state({
    phase: 'failed',
    failure: {
      kind: 'compile',
      title: "The game's code has errors.",
      advice: 'Open the first one.',
      details: 'technical text',
      errors,
      hidden: 0,
    },
  });

let element: HTMLDivElement;
let root: Root;
const calls: string[] = [];

beforeEach(() => {
  element = document.createElement('div');
  document.body.append(element);
  root = createRoot(element);
  host.answer = state({ phase: 'idle', run: 0 });
  host.hold = null;
  host.holdListen = null;
  host.gone.clear();
  host.written.clear();
  host.writes.length = 0;
  host.refuse = null;
  calls.length = 0;
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  act(() => root.unmount());
  element.remove();
  for (const draft of drafts.list()) drafts.drop(draft.path);
  expect(host.listeners.size).toBe(0);
});

const settle = () => act(async () => new Promise<void>((resolve) => setTimeout(resolve, 20)));

async function mount(): Promise<void> {
  act(() =>
    root.render(
      <>
        <RebuildHint projectDir="C:\games\moth" onRebuild={() => calls.push('rebuild')} />
        <BuildView
          projectDir="C:\games\moth"
          projectName="Moth"
          onStop={() => calls.push('stop')}
          onAgain={() => calls.push('again')}
        />
      </>,
    ),
  );
  await settle();
}

async function send(next: BuildState): Promise<void> {
  await act(async () => {
    for (const listener of host.listeners) listener({ payload: next });
  });
  await settle();
}

const text = () => element.textContent ?? '';
const title = () => element.querySelector('.build-panel h2')?.textContent;
const button = (name: string) =>
  [...element.querySelectorAll('button')].find(
    (b) => b.textContent === name || b.getAttribute('aria-label') === name,
  );
const click = async (name: string): Promise<void> => {
  await act(async () => button(name)!.click());
  await settle();
};
/** The kit's disabled button keeps the focus: it is marked, not `disabled`. */
const off = (name: string) => button(name)!.getAttribute('aria-disabled') === 'true';
const targetLine = () => element.querySelector('.cm-target-line')?.textContent;
const editor = () => EditorView.findFromDOM(element.querySelector<HTMLElement>('.cm-editor')!)!;
const doc = () => editor().state.doc.toString();
const type = (insert: string) => act(() => editor().dispatch({ changes: { from: 0, insert } }));
/** Past one poll of the open file. */
const poll = () => act(async () => new Promise<void>((resolve) => setTimeout(resolve, 1100)));
const maximized = () => element.querySelector('.build-view.maximized') !== null;

const MOVE = 'C:/games/moth/src/movement.rs';
const GONE = 'C:/games/moth/src/gone.rs';

describe('the build view', () => {
  it('follows the phases and ignores another slot and an older run', async () => {
    await mount();
    expect(element.querySelector('.build-panel')).toBeNull();
    await send(state({ phase: 'engine', run: 2 }));
    expect(title()).toBe("Getting the editor's engine ready");
    await send(state({ run: 2, done: 3, total: 4 }));
    expect(title()).toBe('Building Moth');
    expect(element.querySelector('[role=progressbar]')?.getAttribute('aria-valuenow')).toBe('75');
    await send(state({ run: 2, done: 3, total: 6 }));
    expect(element.querySelector('[role=progressbar]')?.getAttribute('aria-valuenow')).toBe('75');
    await send(state({ run: 1, phase: 'stopped' }));
    await send(state({ run: 3, phase: 'stopped', slot: 'model' }));
    expect(title()).toBe('Building Moth');
    await click('Stop');
    expect(calls).toEqual(['stop']);
    await send(state({ run: 2, phase: 'running' }));
    expect(element.querySelector('.build-panel')).toBeNull();
  });

  it('shows what the host holds when it mounts, and lets an event that came meanwhile win', async () => {
    host.answer = state({ phase: 'starting', run: 4 });
    await mount();
    expect(title()).toBe('Starting Moth');
    act(() => root.unmount());
    root = createRoot(element);

    let release = () => {};
    host.hold = new Promise((resolve) => (release = resolve));
    await mount();
    await send(state({ phase: 'stopped', run: 4 }));
    await act(async () => release());
    await settle();
    expect(title()).toBe('The build was stopped');
  });

  it('opens an error in the file at its line, and moves to the next one', async () => {
    await mount();
    await send(failed([error(42), error(7)]));
    const opens = [...element.querySelectorAll<HTMLButtonElement>('.build-error-open')];
    await act(async () => opens[0].click());
    await settle();
    expect(targetLine()).toBe('// line 42');
    await act(async () => opens[1].click());
    await settle();
    expect(targetLine()).toBe('// line 7');
  });

  it('says in place why a file cannot be opened, the raw reason last', async () => {
    await mount();
    host.gone.add(GONE);
    await send(failed([error(1, GONE)]));
    await click('Open');
    const notice = element.querySelector('.file-notice')!;
    expect([...notice.querySelectorAll('p')].map((p) => p.textContent)).toEqual([
      'This file could not be opened.',
      'Check that it is still there, then open it again.',
      'Error: no such file',
    ]);
    expect(notice.querySelector('.file-notice-reason')?.textContent).toBe('Error: no such file');
    expect(element.querySelector('.cm-editor')).toBeNull();
    await click('Close');
    expect(element.querySelector('.file-notice')).toBeNull();
  });

  it('keeps Details closed at first', async () => {
    await mount();
    await send(failed([error(1)]));
    expect(element.querySelector<HTMLDetailsElement>('.build-details')?.open).toBe(false);
  });

  it('will not build again over unsaved code of this game', async () => {
    await mount();
    await send(failed([error(1)]));
    act(() => drafts.edit('C:/games/other/src/lib.rs', 'x', null));
    expect(off('Build again')).toBe(false);
    await click('Open');
    const view = EditorView.findFromDOM(element.querySelector<HTMLElement>('.cm-editor')!)!;
    act(() => view.dispatch({ changes: { from: 0, insert: 'fn x() {}' } }));
    expect(off('Build again')).toBe(true);
    const reason = 'Save your code first: the build uses the saved files.';
    expect(button('Build again')!.getAttribute('aria-description')).toBe(reason);
    await click('Build again');
    expect(calls).toEqual([]);
    expect(text()).toContain(reason);
  });

  it('hints at a rebuild until closed, and again on the next run', async () => {
    await mount();
    await send(state({ phase: 'running', stale: true }));
    expect(text()).toContain("The game's code changed since it was built.");
    await click('Rebuild');
    expect(calls).toEqual(['rebuild']);
    await click('Close');
    await send(state({ phase: 'running', stale: true }));
    expect(text()).toBe('');
    await send(state({ phase: 'running', stale: true, run: 2 }));
    expect(button('Rebuild')).toBeDefined();
  });

  it('opens unsaved code from the blocked line, and building is on once it is saved', async () => {
    await mount();
    act(() => drafts.edit(MOVE, 'fn mine() {}', 1));
    await send(state({ phase: 'stopped' }));
    expect(off('Build again')).toBe(true);
    await click('Open movement.rs');
    expect(doc()).toBe('fn mine() {}');
    expect(targetLine()).toBeUndefined();
    await click('Save');
    expect(off('Build again')).toBe(false);
  });

  it('names the folder of two unsaved files with one name, and offers no other project', async () => {
    await mount();
    act(() => {
      drafts.edit('C:/games/moth/src/ai/mod.rs', 'a', 1);
      drafts.edit('C:/games/moth/src/input/mod.rs', 'b', 1);
      drafts.edit(MOVE, 'c', 1);
      drafts.edit('C:/games/other/src/lib.rs', 'd', 1);
    });
    await send(state({ phase: 'stopped' }));
    const offered = [...element.querySelectorAll('.build-blocked button')].map((b) => b.textContent);
    expect(offered).toEqual(['Open src/ai/mod.rs', 'Open src/input/mod.rs', 'Open movement.rs']);
  });

  it('shows nothing of another project', async () => {
    await mount();
    await send(state({ phase: 'running', stale: true, project: 'C:/games/other' }));
    expect(text()).toBe('');
    await send(state({ phase: 'building', project: 'C:/games/other' }));
    expect(element.querySelector('.build-panel')).toBeNull();
    expect(text()).toBe('');
    for (const project of [null, 'C:\\games\\moth', 'C:/games/moth']) {
      await send(state({ phase: 'running', stale: true, project }));
      expect(button('Rebuild')).toBeDefined();
      await send(state({ phase: 'building', project }));
      expect(title()).toBe('Building Moth');
    }
  });

  it('shows the unsaved code of a file that is gone, and saves it again', async () => {
    await mount();
    act(() => drafts.edit(GONE, 'fn kept() {}', 1));
    host.gone.add(GONE);
    await send(failed([error(1, GONE)]));
    await click('Open gone.rs');
    expect(doc()).toBe('fn kept() {}');
    expect(text()).toContain('This file could not be read. It may have been moved or deleted.');
    await click('Save it again');
    expect(host.writes).toEqual([{ path: GONE, text: 'fn kept() {}', createNew: true }]);
    expect(drafts.get(GONE)).toBeUndefined();
    await poll();
    expect(element.querySelector('[role=alert]')).toBeNull();
    expect(element.querySelector('.code-dirty')).toBeNull();
    expect(doc()).toContain('// line 1');
  });

  it('keeps the text when the open file goes, and when saving it again is refused', async () => {
    await mount();
    await send(failed([error(42)]));
    await click('Open');
    type('// mine\n');
    host.gone.add(MOVE);
    await click('Open');
    expect(doc().startsWith('// mine\n')).toBe(true);
    expect(text()).toContain('Your unsaved code is still here.');
    host.refuse = 'access denied';
    await click('Save it again');
    const notices = [...element.querySelectorAll('.file-notice')];
    expect(notices[1].textContent).toMatch(/^It could not be saved\..*check that the project's folder.*Error: access denied$/);
    expect(drafts.get(MOVE)?.text.startsWith('// mine\n')).toBe(true);
    expect(doc().startsWith('// mine\n')).toBe(true);
  });

  it('drops the lost-file line for good once the returned file is saved', async () => {
    await mount();
    act(() => drafts.edit(MOVE, 'fn kept() {}', 1));
    host.gone.add(MOVE);
    await send(state({ phase: 'stopped' }));
    await click('Open movement.rs');
    expect(element.querySelector('.file-notice')).not.toBeNull();
    host.gone.delete(MOVE);
    host.written.set(MOVE, 5);
    await poll();
    await click('Keep mine');
    await click('Save');
    expect(drafts.get(MOVE)).toBeUndefined();
    type('// more\n');
    expect(drafts.get(MOVE)).toBeDefined();
    expect(element.querySelector('.file-notice')).toBeNull();
  });

  it('discards the code of a file that is gone, and closes it', async () => {
    await mount();
    act(() => drafts.edit(GONE, 'fn kept() {}', 1));
    host.gone.add(GONE);
    await send(failed([error(1, GONE)]));
    await click('Open gone.rs');
    await click('Discard my code');
    expect(drafts.get(GONE)).toBeUndefined();
    expect(element.querySelector('.cm-editor')).toBeNull();
    expect(element.querySelector('.file-notice')).toBeNull();
    expect(host.writes).toEqual([]);
  });

  it('keeps an editor with unsaved code when another file cannot be opened', async () => {
    await mount();
    host.gone.add(GONE);
    await send(failed([error(42), error(1, GONE)]));
    const open = async (at: number) => {
      await act(async () => element.querySelectorAll<HTMLButtonElement>('.build-error-open')[at].click());
      await settle();
    };
    await open(0);
    type('// mine\n');
    await open(1);
    expect(doc().startsWith('// mine\n')).toBe(true);
    expect(element.querySelector('.file-notice')?.textContent).toContain('gone.rs could not be opened.');
    await open(0);
    expect(element.querySelector('.file-notice')).toBeNull();
  });

  it('ends the maximized code on a new run and on a failure', async () => {
    await mount();
    await send(failed([error(1)]));
    await click('Open');
    await click('Maximize');
    expect(maximized()).toBe(true);
    await send(failed([error(1)]));
    expect(maximized()).toBe(true);
    await send(state({ run: 2 }));
    expect(maximized()).toBe(false);
    expect(title()).toBe('Building Moth');
    expect(button('Stop')).toBeDefined();
    await click('Maximize');
    await send({ ...failed([error(1)]), run: 2 });
    expect(maximized()).toBe(false);
    expect(element.querySelector('.build-error')).not.toBeNull();
  });

  it('closes the code and keeps what was not saved', async () => {
    await mount();
    await send(failed([error(1)]));
    await click('Open');
    type('// mine\n');
    await click('Close');
    expect(element.querySelector('.cm-editor')).toBeNull();
    expect(drafts.get(MOVE)?.text.startsWith('// mine\n')).toBe(true);
    await click('Open movement.rs');
    expect(doc().startsWith('// mine\n')).toBe(true);
  });

  it('keeps one status element, with the words of the phase and no numbers', async () => {
    await mount();
    const status = element.querySelector('.build-announce')!;
    const same = () => {
      expect(element.querySelector('.build-announce')).toBe(status);
      expect(element.querySelectorAll('[role=status]')).toHaveLength(1);
      return status.textContent;
    };
    expect(status.getAttribute('role')).toBe('status');
    expect(same()).toBe('');
    await send(state({ done: 3, total: 4, current: 'serde', elapsedMs: 5000 }));
    expect(same()).toBe('Building Moth');
    await send(failed([error(1)]));
    expect(same()).toBe("The game's code has errors. Open the first one.");
    await send(state({ phase: 'running', run: 2 }));
    expect(same()).toBe('');
    await send(state({ phase: 'stopped', run: 3 }));
    expect(same()).toBe('The build was stopped');
  });

  it('words the code buttons for this place', async () => {
    await mount();
    await send(failed([error(1)]));
    await click('Open');
    expect(button('Save')!.title).toBe('Save (Ctrl+S)');
    expect(button('Maximize')!.title).toBe('Show only the code');
    await click('Maximize');
    expect(button('Restore')!.title).toBe('Show the build again');
  });

  it('moves to the same line again after scrolling away', async () => {
    const scroll = vi.spyOn(EditorView, 'scrollIntoView');
    await mount();
    await send(failed([error(42)]));
    await click('Open');
    const line = editor().state.doc.line(42).from;
    const moves = () => scroll.mock.calls.filter(([to]) => to === line).length;
    const first = moves();
    expect(first).toBeGreaterThan(0);
    act(() => editor().dispatch({ selection: { anchor: 0 }, scrollIntoView: true }));
    await click('Open');
    expect(moves()).toBe(first + 1);
  });

  it('leaves no listener when unmounted before it is listening', async () => {
    let release = () => {};
    host.holdListen = new Promise((resolve) => (release = resolve));
    await mount();
    act(() => root.unmount());
    root = createRoot(element);
    await act(async () => release());
    await settle();
    expect(host.listeners.size).toBe(0);
  });

  it('counts the time between two events and follows the next one', async () => {
    vi.useFakeTimers();
    const tick = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
    const emit = async (next: BuildState) => {
      act(() => {
        for (const listener of host.listeners) listener({ payload: next });
      });
      await tick(0);
    };
    act(() => root.render(<BuildView projectDir="C:/games/moth" projectName="Moth" onStop={() => {}} onAgain={() => {}} />));
    await tick(0);
    await emit(state({ phase: 'assets', elapsedMs: 5000 }));
    expect(text()).toContain('0:05');
    await tick(3000);
    expect(text()).toContain('0:08');
    await emit(state({ phase: 'assets', elapsedMs: 60_000 }));
    expect(text()).toContain('1:00');
    await tick(1000);
    expect(text()).toContain('1:01');
  });
});
