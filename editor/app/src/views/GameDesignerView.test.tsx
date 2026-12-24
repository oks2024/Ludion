// @vitest-environment jsdom
import { act, type ComponentProps } from 'react';
import { createRoot } from 'react-dom/client';
import { EditorView } from '@codemirror/view';
import { describe, expect, it, vi } from 'vitest';
import type { SystemDesc } from '../editor/systems/match';
import { GameDesignerView } from './GameDesignerView';

const SOURCE = 'fn one() {}\nfn two() {}\n';

vi.mock('../shell/tauri', () => ({ isTauri: () => true }));
vi.mock('../terminal/pty', () => ({
  readEditorFile: async (path: string) => {
    if (path !== 'C:/game/src/lib.rs') throw new Error(`no such file ${path}`);
    await new Promise((resolve) => setTimeout(resolve, 5));
    return SOURCE;
  },
  statEditorFile: async () => ({ mtimeMs: 1 }),
  writeEditorFile: async () => ({ mtimeMs: 2 }),
}));
vi.mock('../editor/HierarchyPanel', () => ({ HierarchyPanel: () => null }));
vi.mock('../viewer/Viewport', () => ({ Viewport: () => null }));
vi.mock('../terminal/TerminalDrawer', () => ({ TerminalDrawer: () => null }));
vi.mock('../editor/systems/SystemsDataTabs', () => ({
  SystemsDataTabs: ({ onOpenSystem }: { onOpenSystem: (system: SystemDesc) => void }) =>
    ['one', 'two'].map((name) => (
      <button key={name} data-system={name} onClick={() => onOpenSystem({ name, fnPath: `g::${name}` } as SystemDesc)} />
    )),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
// jsdom has no layout; CodeMirror measures after scrolling to a line.
Range.prototype.getClientRects = () => [] as unknown as DOMRectList;

describe('GameDesignerView', () => {
  it('keeps the edit when another system of the same file is opened', async () => {
    const host = document.createElement('div');
    document.body.append(host);
    const root = createRoot(host);
    const props = { projectDir: 'C:/game' } as ComponentProps<typeof GameDesignerView>;
    act(() => root.render(<GameDesignerView {...props} />));
    // Two steps, as in the app: the click renders while the source is still being read.
    const open = async (name: string) => {
      act(() => host.querySelector<HTMLButtonElement>(`[data-system="${name}"]`)!.click());
      // The view resolves the source, then the panel reads the file it names.
      for (let i = 0; i < 2; i += 1) await act(() => new Promise<void>((resolve) => setTimeout(resolve, 20)));
    };
    const view = () => EditorView.findFromDOM(host.querySelector<HTMLElement>('.cm-editor')!)!;

    await open('one');
    act(() => view().dispatch({ changes: { from: 0, insert: '// mine\n' } }));
    await open('two');

    expect(view().state.doc.toString()).toBe(`// mine\n${SOURCE}`);
    expect(host.querySelector('.code-dirty')).not.toBeNull();
    act(() => root.unmount());
  });
});
