// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { describe, expect, it, vi } from 'vitest';
import { unsavedList } from '../../shell/unsaved';
import { useSyncedFile, type SyncedFile } from './useSyncedFile';

const disk = vi.hoisted(() => ({ text: 'a: 1', mtimeMs: 1, readOnly: false }));

vi.mock('../../shell/tauri', () => ({ isTauri: () => true }));
vi.mock('../../terminal/pty', () => ({
  readEditorFile: async () => disk.text,
  statEditorFile: async () => ({ mtimeMs: disk.mtimeMs }),
  writeEditorFile: async (_path: string, text: string) => {
    if (disk.readOnly) throw new Error('read-only');
    disk.text = text;
    return { mtimeMs: ++disk.mtimeMs };
  },
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const settle = () => act(() => new Promise<void>((resolve) => setTimeout(resolve, 0)));

describe('useSyncedFile', () => {
  it('keeps a failed write across an unmount, and a discard reopens the disk', async () => {
    let file!: SyncedFile<string>;
    let replaced = 0;
    function Probe() {
      file = useSyncedFile('C:/game/a.yaml', {
        parse: (text) => text,
        source: (doc) => doc,
        onReplaced: () => (replaced += 1),
      });
      return null;
    }
    const mount = async () => {
      const root = createRoot(document.createElement('div'));
      act(() => root.render(<Probe />));
      await settle();
      return root;
    };

    const first = await mount();
    disk.readOnly = true;
    act(() => file.edit('a: 2', 'commit'));
    await settle();
    act(() => first.unmount());
    await settle();

    const second = await mount();
    expect(file.doc).toBe('a: 2');
    expect(file.phase).toBe('dirty');
    expect(unsavedList.entries().map((entry) => entry.label)).toEqual(['C:/game/a.yaml']);

    disk.readOnly = false;
    await act(async () => {
      await unsavedList.entries()[0].discard();
    });
    await settle();
    expect(file.doc).toBe('a: 1');
    expect(file.phase).toBe('clean');
    expect(disk.text).toBe('a: 1');
    expect(replaced).toBe(1);
    expect(unsavedList.entries()).toEqual([]);
    act(() => second.unmount());
  });
});
