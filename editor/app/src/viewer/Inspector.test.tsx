// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import type { Command, ResponseBody } from '@ludion/protocol';
import { describe, expect, it } from 'vitest';
import { ProtocolError, type ProtocolClient } from '../protocol/client';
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

describe('a rejected draft and another entity', () => {
  it('is gone with the entity it was typed on, and is never sent', async () => {
    const sent: Command[] = [];
    const schema = { type: 'object', properties: { amount: { type: 'number' } } };
    const call = async (command: Command): Promise<ResponseBody> => {
      sent.push(command);
      if (command.method === 'engine.describe') {
        return { kind: 'engine_description', description: { components: { Gauge: schema } } } as unknown as ResponseBody;
      }
      const entities = (command.params as { entities: EntityId[] }).entities.map((entity) => ({
        entity,
        components: { Gauge: { amount: 4 } },
      }));
      return { kind: 'query_result', entities } as unknown as ResponseBody;
    };
    const client = { call } as unknown as ProtocolClient;
    const host = document.body.appendChild(document.createElement('div'));
    const root = createRoot(host);
    const show = (index: number) =>
      act(async () => root.render(<Inspector client={client} selection={id(index)} onMutation={() => {}} mode="edit" />));
    const box = () => host.querySelector<HTMLInputElement>('input.field-input')!;
    await show(0);
    await nextPoll();
    await act(async () => {
      box().focus();
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(box(), '1,5');
      box().dispatchEvent(new Event('input', { bubbles: true }));
    });
    await act(async () => box().blur());
    expect(box().getAttribute('aria-invalid')).toBe('true');

    await show(1);
    await nextPoll();

    expect(box().value).toBe('4');
    expect(box().hasAttribute('aria-invalid')).toBe(false);
    await act(async () => box().focus());
    await act(async () => box().blur());
    expect(sent.map((c) => c.method)).not.toContain('component.set');
    act(() => root.unmount());
    host.remove();
  });
});

describe('an edit the engine refused', () => {
  /** An entity with one number, whose write is refused while `refuse` holds. */
  function box() {
    const engine = { refuse: true, x: 1, polls: 0 };
    const call = async (command: Command): Promise<ResponseBody> => {
      if (command.method === 'engine.describe') {
        const schema = { type: 'object', properties: { x: { type: 'number' } } };
        return { kind: 'engine_description', description: { components: { Box: schema } } } as unknown as ResponseBody;
      }
      if (command.method === 'component.set') {
        if (engine.refuse) throw new ProtocolError({ code: 'L0001', message: 'too large', related: [] });
        engine.x = (command.params as unknown as { value: { x: number } }).value.x;
        return { kind: 'component_set' } as unknown as ResponseBody;
      }
      engine.polls += 1;
      const asked = (command.params as { entities: EntityId[] }).entities;
      const entities = asked.map((entity) => ({ entity, components: { Box: { x: engine.x } } }));
      return { kind: 'query_result', entities } as unknown as ResponseBody;
    };
    return { client: { call } as unknown as ProtocolClient, engine };
  }

  async function edited() {
    const { client, engine } = box();
    const host = document.body.appendChild(document.createElement('div'));
    const root = createRoot(host);
    const show = (selection: EntityId) =>
      act(async () => root.render(<Inspector client={client} selection={selection} onMutation={() => {}} mode="edit" />));
    const type = (text: string) =>
      act(async () => {
        const input = host.querySelector<HTMLInputElement>('input.field-input')!;
        input.focus();
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, text);
        input.dispatchEvent(new Event('input', { bubbles: true }));
        input.blur();
      });
    const banner = () => host.querySelector('.diagnostic')?.textContent ?? '';
    await show(id(1));
    await nextPoll();
    await type('5');
    expect(banner()).toContain('too large');
    const done = () => {
      act(() => root.unmount());
      host.remove();
    };
    return { engine, show, type, banner, done };
  }

  it('stays said after a good poll, until the next edit succeeds', async () => {
    const view = await edited();
    const polls = view.engine.polls;
    await nextPoll();
    expect(view.engine.polls).toBeGreaterThan(polls);
    expect(view.banner()).toContain('too large');

    view.engine.refuse = false;
    await view.type('2');

    expect(view.banner()).toBe('');
    view.done();
  });

  it('goes with the selection', async () => {
    const view = await edited();

    await view.show(id(2));

    expect(view.banner()).toBe('');
    view.done();
  });
});
