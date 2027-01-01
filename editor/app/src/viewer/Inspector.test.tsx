// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import type { Command, ResponseBody } from '@ludion/protocol';
import { describe, expect, it } from 'vitest';
import type { ProtocolClient } from '../protocol/client';
import { Inspector } from './Inspector';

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
    act(() => root.render(<Inspector client={client} selection={null} onMutation={() => {}} mode="edit" />));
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
