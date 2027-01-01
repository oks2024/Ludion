// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ProtocolClient } from '../../protocol/client';
import { PatternEditor } from './PatternEditor';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const { undo } = vi.hoisted(() => ({ undo: vi.fn() }));

vi.mock('../../shell/host', () => ({
  listEditorDir: async () => [
    { relPath: 'one.yaml', name: 'one.yaml', isDir: false },
    { relPath: 'two.yaml', name: 'two.yaml', isDir: false },
  ],
}));
vi.mock('../../terminal/pty', () => ({
  readEditorFile: async () => 'kind: pattern\n',
  writeEditorFile: async () => {},
}));
vi.mock('../../shell/documentGate', () => ({ useDocumentGate: () => async () => true }));
// Every document is loaded at once, so nothing but a key of its own gives a document a new form.
vi.mock('../systems/useSyncedFile', () => {
  const doc = { toJS: () => ({}) };
  return {
    useSyncedFile: (path: string | null) => ({
      current: () => null,
      edit: () => {},
      doc: path === null ? null : doc,
      loadError: null,
      writeError: null,
      phase: 'idle',
      reload: () => {},
      keepMine: () => {},
      undo,
      canUndo: true,
    }),
  };
});
vi.mock('./yamlDoc', async (original) => ({ ...(await original<object>()), docValue: () => ({}) }));
vi.mock('./DocForm', () => ({ DocForm: () => <input data-probe="" /> }));

const mounted: (() => void)[] = [];

afterEach(() => {
  for (const unmount of mounted.splice(0)) unmount();
});

describe('PatternEditor', () => {
  it('gives another document a form of its own, so that no draft crosses over', async () => {
    const host = document.createElement('div');
    const root = createRoot(host);
    mounted.push(() => act(() => root.unmount()));
    const client = { call: async () => ({ kind: 'ok' }) } as unknown as ProtocolClient;
    await act(async () =>
      root.render(
        <PatternEditor client={client} subject={null} target={null} projectDir="/p" schema={null} onError={() => {}} />,
      ),
    );
    const pick = async (index: number) => {
      const select = host.querySelector<HTMLSelectElement>('select.fx-doc-pick')!;
      await act(async () => {
        select.value = select.options[index]!.value;
        select.dispatchEvent(new Event('change', { bubbles: true }));
      });
    };
    await pick(1);
    const probe = () => host.querySelector<HTMLInputElement>('input[data-probe]')!;
    probe().value = '1,5';

    await pick(2);

    expect(probe().value).toBe('');
  });

  it('keeps the undo and redo keys away from the scene', async () => {
    const host = document.body.appendChild(document.createElement('div'));
    const root = createRoot(host);
    mounted.push(() => {
      act(() => root.unmount());
      host.remove();
    });
    const client = { call: async () => ({ kind: 'ok' }) } as unknown as ProtocolClient;
    await act(async () =>
      root.render(
        <PatternEditor client={client} subject={null} target={null} projectDir="/p" schema={null} onError={() => {}} />,
      ),
    );
    const press = (key: string, shiftKey: boolean) => {
      const event = new KeyboardEvent('keydown', { key, shiftKey, ctrlKey: true, bubbles: true, cancelable: true });
      act(() => void host.querySelector('.fx-pattern')!.dispatchEvent(event));
      return event.defaultPrevented;
    };

    expect(press('y', false)).toBe(true);
    expect(press('Z', true)).toBe(true);
    expect(undo).not.toHaveBeenCalled();
    expect(press('z', false)).toBe(true);
    expect(undo).toHaveBeenCalledOnce();
  });
});
