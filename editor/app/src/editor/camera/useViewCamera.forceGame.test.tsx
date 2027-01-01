// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import type { PointerEvent as ReactPointerEvent } from 'react';
import { describe, expect, it } from 'vitest';
import type { ProtocolClient } from '../../protocol/client';
import { parseStoredView, serializeStoredView, useViewCamera, viewCameraStorageKey, type ViewCamera } from './useViewCamera';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const POSE = { translation: [0, 2, 5] as const, rotation: [0, 0, 0] as const };
const KEY = viewCameraStorageKey('main', 'a.yaml');
const client = { call: async () => ({ kind: 'ack' }) } as unknown as ProtocolClient;

describe('useViewCamera forced to the game camera', () => {
  it('ends the gesture under way and keeps the stored view', async () => {
    const store = new Map([[KEY, serializeStoredView({ pose: POSE, mode: 'view' })]]);
    Object.defineProperty(window, 'localStorage', {
      configurable: true,
      value: { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => store.set(k, v) },
    });
    let camera!: ViewCamera;
    function Probe({ forceGame }: { forceGame: boolean }) {
      camera = useViewCamera({
        client,
        viewId: 'main',
        scenePath: 'a.yaml',
        viewport: { width: 800, height: 600 },
        plainLeftOrbits: false,
        forceGame,
      });
      return null;
    }
    const root = createRoot(document.createElement('div'));
    await act(async () => root.render(<Probe forceGame={false} />));

    let captured = false;
    const element = {
      setPointerCapture: () => (captured = true),
      hasPointerCapture: () => captured,
      releasePointerCapture: () => (captured = false),
    };
    const event = (x: number) =>
      ({ buttons: 1, altKey: true, pointerId: 1, clientX: x, clientY: 0, currentTarget: element, preventDefault: () => {} }) as unknown as ReactPointerEvent<HTMLElement>;
    let taken = false;
    act(() => {
      taken = camera.handlers.onPointerDown(event(0));
    });
    expect(taken).toBe(true);

    await act(async () => root.render(<Probe forceGame />));
    expect(captured).toBe(false);
    const pose = camera.pose;
    act(() => camera.handlers.onPointerMove(event(200)));
    expect(camera.pose).toEqual(pose);
    expect(parseStoredView(store.get(KEY)!)?.mode).toBe('view');
    act(() => root.unmount());
  });
});
