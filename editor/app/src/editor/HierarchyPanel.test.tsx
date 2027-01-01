// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import type { Command, ResponseBody } from '@ludion/protocol';
import { describe, expect, it } from 'vitest';
import type { EditorMode } from '../App';
import type { ProtocolClient } from '../protocol/client';
import { HierarchyPanel } from './HierarchyPanel';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

/** A scene of two roots, `a` and `b`. */
function engine() {
  const sent: Command[] = [];
  const entities = ['a', 'b'].map((name, index) => ({ entity: { index, generation: 0 }, components: { Name: name } }));
  const callFull = async (command: Command) => {
    sent.push(command);
    return { body: { kind: 'query_result', entities } as unknown as ResponseBody, frame: 0 };
  };
  const client = { callFull, call: async (command: Command) => (await callFull(command)).body };
  return { client: client as unknown as ProtocolClient, sent };
}

describe('HierarchyPanel', () => {
  it('cancels a row drag when the mode leaves Edit', async () => {
    const { client, sent } = engine();
    const host = document.body.appendChild(document.createElement('div'));
    const root = createRoot(host);
    const show = (mode: EditorMode) =>
      act(async () =>
        root.render(
          <HierarchyPanel client={client} mode={mode} selection={null} onSelect={() => {}} onEditGroup={() => {}} onEntityCount={() => {}} sceneName="s" />,
        ),
      );
    await show('edit');
    await act(() => new Promise<void>((resolve) => setTimeout(resolve, 400)));
    const row = (name: string) => [...host.querySelectorAll('button.tree-row')].find((b) => b.textContent === name)!;
    const pointer = (target: EventTarget, type: string, x: number) =>
      act(() => {
        target.dispatchEvent(new MouseEvent(type, { bubbles: true, button: 0, clientX: x }));
      });

    pointer(row('a'), 'pointerdown', 0);
    pointer(window, 'pointermove', 20);
    pointer(row('b'), 'pointerover', 20);
    expect(host.querySelector('.hierarchy.dragging')).not.toBeNull();

    await show('play');
    expect(host.querySelector('.hierarchy.dragging')).toBeNull();
    pointer(window, 'pointerup', 20);
    expect(sent.map((c) => c.method)).not.toContain('entity.reparent');
    act(() => root.unmount());
    host.remove();
  });
});
