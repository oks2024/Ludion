// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import type { Command, ResponseBody } from '@ludion/protocol';
import { describe, expect, it, vi } from 'vitest';
import type { EditorMode } from '../App';
import type { ProtocolClient } from '../protocol/client';
import type { EntityId } from '../App';
import { HierarchyPanel } from './HierarchyPanel';
import { buildTree } from './hierarchy';
import { ROW_HEIGHT } from './treeWindow';

vi.mock('./hierarchy', async (original) => {
  const actual = await original<typeof import('./hierarchy')>();
  return { ...actual, buildTree: vi.fn(actual.buildTree) };
});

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

/** Longer than the panel's poll interval. */
const nextPoll = () => act(() => new Promise<void>((resolve) => setTimeout(resolve, 400)));

/** A panel over 5,000 roots named `e0`, `e1`, …, in edit mode. */
async function large() {
  const names = Array.from({ length: 5000 }, (_, i) => `e${i}`);
  const sent: Command[] = [];
  const callFull = async (command: Command) => {
    sent.push(command);
    const entities = names.map((name, index) => ({ entity: { index, generation: 0 }, components: { Name: name } }));
    return { body: { kind: 'query_result', entities } as unknown as ResponseBody, frame: 0 };
  };
  const client = { callFull, call: async (command: Command) => (await callFull(command)).body } as unknown as ProtocolClient;
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  const show = (selection: EntityId | null) =>
    act(async () =>
      root.render(
        <HierarchyPanel client={client} mode="edit" selection={selection} onSelect={() => {}} onEditGroup={() => {}} onEntityCount={() => {}} sceneName="s" />,
      ),
    );
  await show(null);
  const scroller = host.querySelector<HTMLElement>('.tree-scroll')!;
  const mounted = () => [...host.querySelectorAll<HTMLButtonElement>('button.tree-row')].map((b) => b.textContent);
  const row = (name: string) => [...host.querySelectorAll<HTMLButtonElement>('button.tree-row')].find((b) => b.textContent === name);
  const scroll = (top: number) =>
    act(() => {
      scroller.scrollTop = top;
      scroller.dispatchEvent(new Event('scroll'));
    });
  const unmount = () => {
    act(() => root.unmount());
    host.remove();
  };
  return { names, sent, show, scroller, mounted, row, scroll, unmount };
}

// Each mounts 5,000 objects, which passes the default limit of 5 s on a busy machine.
describe('HierarchyPanel with many entities', { timeout: 60_000 }, () => {
  it('mounts only the rows in view, and those of the place scrolled to', async () => {
    const view = await large();
    expect(view.mounted().length).toBeGreaterThan(20);
    expect(view.mounted().length).toBeLessThan(200);
    await view.scroll(2500 * ROW_HEIGHT);
    expect(view.mounted().length).toBeLessThan(200);
    expect(view.mounted()).toContain('e2500');
    expect(view.mounted()).not.toContain('e0');
    view.unmount();
  });

  it('scrolls to a selection from outside once, and never on a later poll', async () => {
    const view = await large();
    await view.show({ index: 4000, generation: 0 });
    expect(view.row('e4000')).toBeDefined();
    expect(view.scroller.scrollTop).toBeGreaterThan(3900 * ROW_HEIGHT);
    await view.scroll(0);
    view.names[4000] = 'renamed';
    await nextPoll();
    expect(view.scroller.scrollTop).toBe(0);
    view.unmount();
  });

  it('keeps the focused row mounted when it is scrolled away, with its neighbours', async () => {
    const view = await large();
    const focused = view.row('e5')!;
    act(() => focused.focus());
    await view.scroll(2500 * ROW_HEIGHT);
    expect(document.activeElement).toBe(focused);
    const mounted = view.mounted();
    expect(mounted.slice(0, 3)).toEqual(['e4', 'e5', 'e6']);
    expect(mounted).toContain('e2500');
    view.unmount();
  });

  it('drops on no row after the hovered one is scrolled away', async () => {
    const view = await large();
    const pointer = (target: EventTarget, type: string, x: number) =>
      act(() => {
        target.dispatchEvent(new MouseEvent(type, { bubbles: true, button: 0, clientX: x }));
      });
    pointer(view.row('e1')!, 'pointerdown', 0);
    pointer(window, 'pointermove', 20);
    pointer(view.row('e2')!, 'pointerover', 20);
    await view.scroll(2500 * ROW_HEIGHT);
    pointer(window, 'pointerup', 20);
    expect(view.sent.map((c) => c.method)).not.toContain('entity.reparent');
    view.unmount();
  });

  it('builds the tree once for two equal polls', async () => {
    const view = await large();
    await nextPoll();
    const built = vi.mocked(buildTree).mock.calls.length;
    await nextPoll();
    expect(vi.mocked(buildTree).mock.calls.length).toBe(built);
    view.unmount();
  });
});
