// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import type { Command, ResponseBody } from '@ludion/protocol';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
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

const mounted: (() => void)[] = [];

beforeEach(() => void vi.useFakeTimers());
// Here, so that a test that fails leaves no panel behind to poll through the next one.
afterEach(() => {
  for (const unmount of mounted.splice(0)) unmount();
  vi.useRealTimers();
});

/** A place in the page for a panel, gone after the test. */
function page() {
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  mounted.push(() => {
    act(() => root.unmount());
    host.remove();
  });
  return { host, root };
}

/** Longer than the panel's poll interval. */
const nextPoll = () => act(() => vi.advanceTimersByTimeAsync(400));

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
    const { host, root } = page();
    const show = (mode: EditorMode) =>
      act(async () =>
        root.render(
          <HierarchyPanel client={client} mode={mode} selection={null} onSelect={() => {}} onEditGroup={() => {}} onEntityCount={() => {}} sceneName="s" />,
        ),
      );
    await show('edit');
    await nextPoll();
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
  });
});

/** A panel over `count` roots named `e0`, `e1`, …, in edit mode. */
async function large(count = 400) {
  const names = Array.from({ length: count }, (_, i) => `e${i}`);
  const sent: Command[] = [];
  const callFull = async (command: Command) => {
    sent.push(command);
    const entities = names.map((name, index) => ({ entity: { index, generation: 0 }, components: { Name: name } }));
    return { body: { kind: 'query_result', entities } as unknown as ResponseBody, frame: 0 };
  };
  const client = { callFull, call: async (command: Command) => (await callFull(command)).body } as unknown as ProtocolClient;
  const { host, root } = page();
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
  return { host, names, sent, show, scroller, mounted, row, scroll };
}

describe('HierarchyPanel with many entities', () => {
  it('mounts only the rows in view, and those of the place scrolled to', async () => {
    const view = await large();
    expect(view.mounted().length).toBeGreaterThan(20);
    expect(view.mounted().length).toBeLessThan(200);
    await view.scroll(200 * ROW_HEIGHT);
    expect(view.mounted().length).toBeLessThan(200);
    expect(view.mounted()).toContain('e200');
    expect(view.mounted()).not.toContain('e0');
  });

  it('scrolls to a selection from outside once, and never on a later poll', async () => {
    const view = await large();
    await view.show({ index: 300, generation: 0 });
    expect(view.row('e300')).toBeDefined();
    expect(view.scroller.scrollTop).toBeGreaterThan(200 * ROW_HEIGHT);
    await view.scroll(0);
    view.names[300] = 'renamed';
    await nextPoll();
    expect(view.scroller.scrollTop).toBe(0);
  });

  it('keeps the focused row mounted when it is scrolled away, with its neighbours', async () => {
    const view = await large();
    const focused = view.row('e5')!;
    act(() => focused.focus());
    await view.scroll(200 * ROW_HEIGHT);
    expect(document.activeElement).toBe(focused);
    const rows = view.mounted();
    expect(rows.slice(0, 3)).toEqual(['e4', 'e5', 'e6']);
    expect(rows).toContain('e200');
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
    await view.scroll(200 * ROW_HEIGHT);
    pointer(window, 'pointerup', 20);
    expect(view.sent.map((c) => c.method)).not.toContain('entity.reparent');
  });

  it('builds the tree once for two equal polls', async () => {
    const view = await large();
    // The mount has read and built: only what the later polls do is counted.
    const polls = view.sent.length;
    vi.mocked(buildTree).mockClear();
    await nextPoll();
    await nextPoll();
    expect(view.sent.length).toBeGreaterThan(polls + 1);
    expect(buildTree).not.toHaveBeenCalled();
  });
});

/** `large` with `e5` selected, and the parent picker's parts. */
async function picking(count = 400) {
  const view = await large(count);
  await view.show({ index: 5, generation: 0 });
  const button = () => view.host.querySelector<HTMLButtonElement>('.parent-picker > button')!;
  const search = () => view.host.querySelector<HTMLInputElement>('input[role="combobox"]');
  const options = () => [...view.host.querySelectorAll<HTMLElement>('[role="option"]')];
  const open = () => act(async () => button().click());
  const type = (text: string) =>
    act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(search(), text);
      search()!.dispatchEvent(new Event('input', { bubbles: true }));
    });
  const key = (name: string) =>
    act(async () => void search()!.dispatchEvent(new KeyboardEvent('keydown', { key: name, bubbles: true })));
  const reparents = () => view.sent.filter((c) => c.method === 'entity.reparent');
  return { ...view, button, search, options, open, type, key, reparents };
}

describe('the parent picker', () => {
  it('names the present parent, and mounts at most 51 of 5,000 entities, only while open', async () => {
    const view = await picking(5000);
    expect(view.button().textContent).toBe('(none)');
    expect(view.options()).toHaveLength(0);
    await view.open();
    expect(view.options()).toHaveLength(51);
    expect(view.options()[0]!.textContent).toBe('(none)');
    expect(view.host.querySelector('.parent-more')!.textContent).toContain('4949');
    expect(view.host.querySelector('[role="listbox"]')).not.toBeNull();
  });

  it('finds an entity by name and by id, and Enter sends one reparent', async () => {
    const view = await picking(5000);
    await view.open();
    await view.type('E4999');
    expect(view.options().map((o) => o.textContent)).toEqual(['(none)', 'e49994999:0']);
    await view.type('4998:0');
    expect(view.options().map((o) => o.textContent)).toEqual(['(none)', 'e49984998:0']);
    await view.key('Enter');
    expect(view.reparents()).toHaveLength(1);
    expect(view.reparents()[0]!.params).toMatchObject({ entity: { index: 5 }, parent: { index: 4998 } });
    expect(view.search()).toBeNull();
    expect(document.activeElement).toBe(view.button());
  });

  it('moves with the arrows, takes a click, and sends nothing on Escape', async () => {
    const view = await picking();
    await view.open();
    expect(document.activeElement).toBe(view.search());
    await view.key('ArrowDown');
    await view.key('ArrowDown');
    await view.key('Escape');
    expect(view.search()).toBeNull();
    expect(document.activeElement).toBe(view.button());
    expect(view.reparents()).toHaveLength(0);

    await view.open();
    await view.key('ArrowDown');
    await view.key('ArrowDown');
    await view.key('ArrowDown');
    await view.key('ArrowUp');
    const marked = view.options().find((o) => o.getAttribute('aria-selected') === 'true')!;
    expect(view.search()!.getAttribute('aria-activedescendant')).toBe(marked.id);
    expect(marked.textContent).toBe('e11:0');
    await view.key('Enter');
    expect(view.reparents()[0]!.params).toMatchObject({ parent: { index: 1 } });

    await view.open();
    await act(async () => view.options()[3]!.click());
    expect(view.reparents()).toHaveLength(2);
    expect(view.reparents()[1]!.params).toMatchObject({ parent: { index: 2 } });
  });

  it('sends nothing on Enter before anything is typed or picked, and closes when the focus leaves', async () => {
    const view = await picking();
    await view.open();
    await view.key('Enter');
    expect(view.reparents()).toHaveLength(0);
    await view.open();
    await act(async () => view.row('e6')!.focus());
    expect(view.search()).toBeNull();
    expect(document.activeElement).toBe(view.row('e6'));
  });
});
