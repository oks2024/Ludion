// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import type { Command, ResponseBody } from '@ludion/protocol';
import { describe, expect, it } from 'vitest';
import type { ProtocolClient } from '../protocol/client';
import { Inspector } from './Inspector';
import type { EntityId } from '../App';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

/** A client whose engine has one component, `name`; `describe` delays its answer. */
function engine(name: string, describe: Promise<void> = Promise.resolve()) {
  const sent: Command[] = [];
  const call = async (command: Command): Promise<ResponseBody> => {
    sent.push(command);
    if (command.method !== 'engine.describe') {
      return { kind: 'query_result', entities: [] } as unknown as ResponseBody;
    }
    await describe;
    return { kind: 'engine_description', description: { components: { [name]: {} } } } as unknown as ResponseBody;
  };
  const queried = (): unknown[] =>
    sent.flatMap((c) => (c.method === 'query.entities' ? [(c.params as { include: string[] }).include] : []));
  const described = (): number => sent.filter((c) => c.method === 'engine.describe').length;
  return { client: { call } as unknown as ProtocolClient, queried, described };
}

/** Longer than the inspector's poll interval. */
const nextPoll = () => act(() => new Promise<void>((resolve) => setTimeout(resolve, 400)));

function mount() {
  const root = createRoot(document.createElement('div'));
  const show = (client: ProtocolClient) =>
    act(() => root.render(<Inspector client={client} selection={{ index: 0, generation: 0 }} onMutation={() => {}} mode="edit" />));
  return { show, unmount: () => act(() => root.unmount()) };
}

describe('Inspector', () => {
  it('asks a new client for its schemas', async () => {
    const first = engine('Old');
    const second = engine('New');
    const view = mount();
    view.show(first.client);
    await nextPoll();
    view.show(second.client);
    await nextPoll();
    expect(second.described()).toBe(1);
    expect(second.queried()[0]).toEqual(['New']);
    view.unmount();
  });

  it('drops the schemas an old client answers late', async () => {
    let answer = () => {};
    const first = engine('Old', new Promise<void>((resolve) => (answer = resolve)));
    const second = engine('New');
    const view = mount();
    view.show(first.client);
    view.show(second.client);
    await act(async () => answer());
    await nextPoll();
    expect(first.queried()).toEqual([]);
    expect(second.queried()[0]).toEqual(['New']);
    view.unmount();
  });
});

const id = (index: number): EntityId => ({ index, generation: 0 });

/** An engine of 5,000 entities, each named after its index. `hold` delays or fails one answer. */
function world(hold: (asked: number) => Promise<void> = () => Promise.resolve()) {
  const names = new Map(Array.from({ length: 5000 }, (_, i) => [i, `entity-${i}`]));
  const sent: Command[] = [];
  const call = async (command: Command): Promise<ResponseBody> => {
    sent.push(command);
    if (command.method !== 'query.entities') {
      return { kind: 'engine_description', description: { components: { Name: {} } } } as unknown as ResponseBody;
    }
    const asked = (command.params as { entities?: EntityId[] }).entities ?? [...names.keys()].map(id);
    await hold(asked[0]!.index);
    const entities = asked
      .filter((e) => names.has(e.index))
      .map((e) => ({ entity: e, components: { Name: names.get(e.index) } }));
    return { kind: 'query_result', entities } as unknown as ResponseBody;
  };
  const asked = () =>
    sent.flatMap((c) => (c.method === 'query.entities' ? [(c.params as { entities?: EntityId[] }).entities] : []));
  return { client: { call } as unknown as ProtocolClient, names, sent, asked };
}

function panel(client: ProtocolClient) {
  const host = document.createElement('div');
  const root = createRoot(host);
  const show = (selection: EntityId | null) =>
    act(async () => root.render(<Inspector client={client} selection={selection} onMutation={() => {}} mode="play" />));
  return { host, show, unmount: () => act(() => root.unmount()) };
}

describe('Inspector reads one entity', () => {
  it('names the selected entity in every query', async () => {
    const engine = world();
    const view = panel(engine.client);
    await view.show(id(4321));
    await nextPoll();
    expect(engine.asked().length).toBeGreaterThan(1);
    expect(engine.asked().every((e) => e?.length === 1 && e[0]!.index === 4321)).toBe(true);
    expect(view.host.textContent).toContain('entity-4321');
    view.unmount();
  });

  it('sends nothing without a selection', async () => {
    const engine = world();
    const view = panel(engine.client);
    await view.show(null);
    await nextPoll();
    expect(engine.sent).toEqual([]);
    view.unmount();
  });

  it('shows a new selection at once and never a late answer for the earlier one', async () => {
    let answer = () => {};
    const slow = new Promise<void>((resolve) => (answer = resolve));
    const engine = world((index) => (index === 1 ? slow : Promise.resolve()));
    const view = panel(engine.client);
    await view.show(id(1));
    await view.show(id(2));
    expect(view.host.textContent).toContain('entity-2');
    await act(async () => answer());
    expect(view.host.textContent).toContain('entity-2');
    expect(view.host.textContent).not.toContain('entity-1');
    view.unmount();
  });

  it('says that a selected entity is gone', async () => {
    const engine = world();
    const view = panel(engine.client);
    await view.show(id(7));
    engine.names.delete(7);
    await nextPoll();
    expect(view.host.textContent).toContain('Entity 7:0 is gone.');
    expect(view.host.textContent).not.toContain('entity-7');
    view.unmount();
  });

  it('keeps the last values of the same entity when a read fails', async () => {
    let failing = false;
    const engine = world(() => (failing ? Promise.reject(new Error('connection closed')) : Promise.resolve()));
    const view = panel(engine.client);
    await view.show(id(3));
    failing = true;
    await nextPoll();
    expect(view.host.textContent).toContain('connection closed');
    expect(view.host.textContent).toContain('entity-3');
    view.unmount();
  });
});
