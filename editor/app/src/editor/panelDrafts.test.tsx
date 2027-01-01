// @vitest-environment jsdom
// What is typed in a box of the Art Director's or the Lighter's panel belongs to one entity of one
// world, and must never reach another.
import { act, type ReactElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { EntityId } from '../App';
import type { ProtocolClient } from '../protocol/client';
import { ChainPanel } from './art/ChainPanel';
import { LighterPanel } from './light/LighterPanel';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const nothing = (): void => {};
const number = (name: string) => ({ type: 'object', properties: { [name]: { type: 'number' } } });
const sent = vi.fn();
const client = { call: async (command: unknown) => (sent(command), { kind: 'component_set' }) } as unknown as ProtocolClient;

type Show = (entity: EntityId, sceneEpoch: number, value: number) => ReactElement;

const chain: Show = (entity, sceneEpoch, value) => (
  <ChainPanel
    schema={number('contrast')}
    effects={[]}
    disagreements={[]}
    buckets={{ byEffect: {} as never, other: ['contrast'], missing: [] }}
    values={{ contrast: value }}
    authoredFields={new Set()}
    target={{ entity, reason: 'environment' } as never}
    sceneEpoch={sceneEpoch}
    authored
    open="other"
    onOpen={nothing}
    holding={null}
    onHoldStart={nothing}
    onHoldEnd={nothing}
    onCommit={(_, next) => sent(next)}
    error={null}
    onDismissError={nothing}
  />
);

const lighter = (light: 'sun' | 'point' | 'spot' | 'gi'): Show => (entity, sceneEpoch, value) => (
  <LighterPanel
    client={client}
    schemas={{
      GiVolume: number('sky_visibility'),
      DirectionalLight: number('intensity'),
      PointLight: number('intensity'),
      SpotLight: number('intensity'),
    }}
    target={{ entity, reason: 'environment' } as never}
    sceneEpoch={sceneEpoch}
    authored
    gi={light === 'gi' ? { sky_visibility: value } : null}
    onEnableGi={nothing}
    onCommit={(_, next) => sent(next)}
    rebakeMode="auto"
    onRebakeMode={nothing}
    onRebakeNow={nothing}
    giStale={false}
    holding={null}
    onHoldStart={nothing}
    onHoldEnd={nothing}
    sun={light === 'sun' ? entity : null}
    sunValue={light === 'sun' ? { intensity: value } : null}
    lights={[]}
    selection={light === 'point' || light === 'spot' ? entity : null}
    onSelect={nothing}
    pointLight={light === 'point' ? { intensity: value } : null}
    spotLight={light === 'spot' ? { intensity: value } : null}
    selectionDynamic={false}
    onToggleDynamic={nothing}
    onReport={nothing}
    onError={nothing}
    error={null}
    onDismissError={nothing}
  />
);

describe.each([
  ['a row of the chain', chain, 'contrast'],
  ['a GI row', lighter('gi'), 'sky_visibility'],
  ['the sun', lighter('sun'), 'intensity'],
  ['the selected point light', lighter('point'), 'intensity'],
  ['the selected spot light', lighter('spot'), 'intensity'],
])('%s', (_, panel, name) => {
  let host: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    host = document.body.appendChild(document.createElement('div'));
    root = createRoot(host);
    sent.mockClear();
  });

  afterEach(() => {
    act(() => root.unmount());
    host.remove();
  });

  const show = (index: number, epoch: number, value: number): void =>
    act(() => root.render(panel({ index, generation: 0 }, epoch, value)));
  const box = (): HTMLInputElement => host.querySelector<HTMLInputElement>(`input[data-field="${name}"]`)!;
  const type = (text: string): void =>
    act(() => {
      box().focus();
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(box(), text);
      box().dispatchEvent(new Event('input', { bubbles: true }));
    });

  it.each([
    ['another entity', 2, 0],
    ['the same id in another world', 1, 1],
  ])('drops a rejected text for %s', (_, index, epoch) => {
    show(1, 0, 4);
    type('1,5');
    act(() => box().blur());

    show(index, epoch, 7);

    expect(box().value).toBe('7');
    expect(box().getAttribute('aria-invalid')).toBeNull();
  });

  it('sends nothing of a half typed text when the world is replaced', () => {
    show(1, 0, 4);
    type('9');

    show(1, 1, 7);
    act(() => box().blur());

    expect(sent).not.toHaveBeenCalled();
    expect(box().value).toBe('7');
  });
});
