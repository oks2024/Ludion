// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { EditorView } from '@codemirror/view';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { unsavedList } from '../../shell/unsaved';
import { CodePanel } from './CodePanel';

const disk = vi.hoisted(() => ({
  files: new Map<string, { text: string; mtimeMs: number }>(),
  clock: 100,
  writes: [] as { path: string; text: string }[],
  hold: null as Promise<void> | null,
  holdRead: new Map<string, Promise<void>>(),
  unreadable: new Set<string>(),
}));

vi.mock('../../shell/tauri', () => ({ isTauri: () => true }));
vi.mock('../../terminal/pty', () => {
  const file = (path: string) => {
    const found = disk.files.get(path);
    if (disk.unreadable.has(path)) throw new Error(`locked ${path}`);
    if (found === undefined) throw new Error(`no such file ${path}`);
    return found;
  };
  return {
    readEditorFile: async (path: string) => {
      const { text } = file(path);
      await disk.holdRead.get(path);
      return text;
    },
    statEditorFile: async (path: string) => ({ mtimeMs: file(path).mtimeMs }),
    writeEditorFile: async (path: string, text: string) => {
      await disk.hold;
      disk.files.set(path, { text, mtimeMs: ++disk.clock });
      disk.writes.push({ path, text });
      return { mtimeMs: disk.clock };
    },
  };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
// jsdom has no layout; CodeMirror measures after scrolling to a line.
Range.prototype.getClientRects = () => [] as unknown as DOMRectList;

let host: HTMLDivElement;
let root: Root;
/** The drafts outlive a panel, so each test works on files of its own. */
let n = 0;
let a = '';
let b = '';

const put = (path: string, text: string) => disk.files.set(path, { text, mtimeMs: ++disk.clock });
const tick = (ms = 0) => act(() => vi.advanceTimersByTimeAsync(ms));

const open = (path: string) => openSource({ path, text: disk.files.get(path)!.text, line: 0 });

async function openSource(source: { path: string; text: string; line: number }): Promise<void> {
  act(() =>
    root.render(
      <CodePanel
        systemName="sys"
        source={source}
        status="ready"
        errorText={null}
        maximized={false}
        onToggleMaximize={() => {}}
        projectDir=""
        onOpenPath={() => {}}
      />,
    ),
  );
  await tick();
}

const view = () => EditorView.findFromDOM(host.querySelector<HTMLElement>('.cm-editor')!)!;
const text = () => view().state.doc.toString();
const type = (insert: string) => act(() => view().dispatch({ changes: { from: 0, insert } }));
const dirty = () => host.querySelector('.code-dirty') !== null;
const banner = () => host.querySelector('[role="alert"]') !== null;
const button = (name: string) => [...host.querySelectorAll('button')].find((el) => el.textContent === name)!;
const save = () => act(() => button('Save').click());
const ctrlS = () =>
  act(() => {
    view().contentDOM.dispatchEvent(new KeyboardEvent('keydown', { key: 's', ctrlKey: true, bubbles: true }));
  });

function mount(): void {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
}

function unmount(): void {
  act(() => root.unmount());
  host.remove();
}

beforeEach(() => {
  vi.useFakeTimers();
  n += 1;
  a = `C:/game/src/a${n}.rs`;
  b = `C:/game/src/b${n}.rs`;
  put(a, 'fn a() {}\n');
  put(b, 'fn b() {}\n');
  disk.writes.length = 0;
  disk.hold = null;
  disk.holdRead.clear();
  disk.unreadable.clear();
  mount();
});

afterEach(() => {
  unmount();
  vi.useRealTimers();
});

describe('CodePanel', () => {
  it('keeps the edit of a file across opening another one', async () => {
    await open(a);
    type('// mine\n');
    await open(b);
    expect(text()).toBe('fn b() {}\n');
    expect(dirty()).toBe(false);
    await open(a);
    expect(text()).toBe('// mine\nfn a() {}\n');
    expect(dirty()).toBe(true);
    expect(banner()).toBe(false);
  });

  it('keeps the edit across an unmount', async () => {
    await open(a);
    type('// mine\n');
    unmount();
    mount();
    await open(a);
    expect(text()).toBe('// mine\nfn a() {}\n');
    expect(dirty()).toBe(true);
  });

  it('shows the conflict banner for a draft whose file moved on disk', async () => {
    await open(a);
    type('// mine\n');
    await open(b);
    put(a, 'fn theirs() {}\n');
    await open(a);
    expect(text()).toBe('// mine\nfn a() {}\n');
    expect(banner()).toBe(true);
  });

  it('stays dirty when text changes during a save', async () => {
    await open(a);
    type('// one\n');
    let release = () => {};
    disk.hold = new Promise((resolve) => (release = resolve));
    save();
    await tick();
    type('// two\n');
    release();
    await tick();
    expect(disk.writes).toHaveLength(1);
    expect(dirty()).toBe(true);
  });

  it('settles the draft of a file whose save ends after another was opened', async () => {
    await open(a);
    type('// one\n');
    let release = () => {};
    disk.hold = new Promise((resolve) => (release = resolve));
    save();
    await tick();
    await open(b);
    release();
    await tick();
    expect(dirty()).toBe(false);
    await open(a);
    expect(dirty()).toBe(false);
    expect(text()).toBe('// one\nfn a() {}\n');
  });

  it('leaves the open file alone when a check of the previous one ends late', async () => {
    await open(a);
    let release = () => {};
    disk.holdRead.set(a, new Promise((resolve) => (release = resolve)));
    put(a, 'fn late() {}\n');
    await tick(1000);
    await open(b);
    release();
    await tick();
    expect(text()).toBe('fn b() {}\n');
  });

  it('shows the disk again when the open draft is discarded', async () => {
    await open(a);
    type('// mine\n');
    await act(async () => {
      await unsavedList.entries().find((entry) => entry.label.endsWith(`/a${n}.rs`))!.discard();
    });
    await tick();
    expect(text()).toBe('fn a() {}\n');
    expect(dirty()).toBe(false);
    expect(disk.writes).toEqual([]);
  });

  it('keeps the draft through a file that cannot be read', async () => {
    await open(a);
    type('// mine\n');
    await open(b);
    const source = disk.files.get(a)!;
    disk.files.delete(a);
    await openSource({ path: a, text: source.text, line: 0 });
    expect(text()).toBe('// mine\nfn a() {}\n');
    expect(dirty()).toBe(true);
  });

  it('writes nothing over a file that moved since the last check, until Keep mine', async () => {
    await open(a);
    type('// mine\n');
    put(a, 'fn theirs() {}\n');
    save();
    await tick();
    expect(disk.writes).toEqual([]);
    expect(banner()).toBe(true);
    expect(dirty()).toBe(true);
    save();
    ctrlS();
    await tick();
    expect(disk.writes).toEqual([]);
    act(() => button('Keep mine').click());
    save();
    await tick();
    expect(disk.writes.map((w) => w.text)).toEqual(['// mine\nfn a() {}\n']);
    expect(dirty()).toBe(false);
  });

  it('writes nothing for a draft opened on an unreadable disk that had moved', async () => {
    await open(a);
    type('// mine\n');
    await open(b);
    const source = { path: a, text: disk.files.get(a)!.text, line: 0 };
    put(a, 'fn theirs() {}\n');
    disk.unreadable.add(a);
    await openSource(source);
    disk.unreadable.clear();
    save();
    await tick();
    expect(disk.writes).toEqual([]);
    expect(banner()).toBe(true);
    expect(dirty()).toBe(true);
  });

  it('keeps the draft and says so when the disk cannot be read for a save', async () => {
    await open(a);
    type('// mine\n');
    disk.unreadable.add(a);
    save();
    await tick();
    expect(disk.writes).toEqual([]);
    expect(host.textContent).toContain('Save failed');
    expect(dirty()).toBe(true);
  });

  it('lands two quick saves, the second on the stamp of the first', async () => {
    await open(a);
    type('// one\n');
    let release = () => {};
    disk.hold = new Promise((resolve) => (release = resolve));
    save();
    await tick();
    type('// two\n');
    save();
    release();
    await tick();
    expect(disk.writes.map((w) => w.text)).toEqual(['// one\nfn a() {}\n', '// two\n// one\nfn a() {}\n']);
    expect(banner()).toBe(false);
    expect(dirty()).toBe(false);
  });

  it('lets a draft of a deleted file be discarded', async () => {
    await open(a);
    type('// mine\n');
    await open(b);
    disk.files.delete(a);
    await act(async () => {
      await unsavedList.entries().find((entry) => entry.label.endsWith(`/a${n}.rs`))!.discard();
    });
    expect(unsavedList.entries().some((entry) => entry.label.endsWith(`/a${n}.rs`))).toBe(false);
    expect(host.querySelector('.code-draft[title$="/a' + n + '.rs"]')).toBeNull();
  });

  it('saves a CRLF file with CRLF', async () => {
    put(a, 'fn a() {}\r\nfn z() {}\r\n');
    await open(a);
    type('// mine\n');
    save();
    await tick();
    expect(disk.writes[0].text).toBe('// mine\r\nfn a() {}\r\nfn z() {}\r\n');
  });
});
