// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import type { Command, ResponseBody } from '@ludion/protocol';
import { afterEach, describe, expect, it } from 'vitest';
import type { ProtocolClient } from '../../protocol/client';
import { EmitterEditor } from './EmitterEditor';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const mounted: (() => void)[] = [];

afterEach(() => {
  for (const unmount of mounted.splice(0)) unmount();
});

/** A paused stage, at ×0.5 unless told, whose `engine.describe` answers when `describe` resolves. */
async function mount(describe: Promise<void> = Promise.resolve(), engineSpeed = 0.5) {
  const call = async (command: Command): Promise<ResponseBody> => {
    if (command.method === 'query.entities') {
      return { kind: 'query_result', entities: [] } as unknown as ResponseBody;
    }
    if (command.method === 'engine.describe') {
      await describe;
      return { kind: 'engine_description', description: { run: { state: 'paused', speed: engineSpeed } } } as unknown as ResponseBody;
    }
    return { kind: 'ok' } as unknown as ResponseBody;
  };
  const host = document.createElement('div');
  const root = createRoot(host);
  mounted.push(() => act(() => root.unmount()));
  const client = { call } as unknown as ProtocolClient;
  await act(async () => root.render(<EmitterEditor client={client} projectDir="" onStatusNote={() => {}} />));
  const button = (label: string) => [...host.querySelectorAll('button')].find((b) => b.textContent === label);
  const speed = () => host.querySelector<HTMLSelectElement>('select.fx-select')!;
  return { button, speed };
}

describe('the Effects time strip', () => {
  it('starts from what the engine does', async () => {
    const view = await mount();
    expect(view.button('Resume')).toBeDefined();
    expect(view.speed().value).toBe('0.5');
  });

  it('keeps a press made before the engine answered, and takes the rest from the answer', async () => {
    let answer = () => {};
    const view = await mount(new Promise<void>((resolve) => (answer = resolve)));
    await act(async () => {
      view.speed().value = '2';
      view.speed().dispatchEvent(new Event('change', { bubbles: true }));
    });
    await act(async () => answer());
    expect(view.speed().value).toBe('2');
    expect(view.button('Resume')).toBeDefined();
  });

  it('shows a speed the strip does not offer', async () => {
    const view = await mount(Promise.resolve(), 3);
    expect(view.speed().value).toBe('3');
    expect([...view.speed().options].map((o) => o.value)).toEqual(['0.25', '0.5', '1', '2', '3']);
  });
});
