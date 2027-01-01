// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { EffectsView } from './EffectsView';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

vi.mock('../terminal/TerminalDrawer', () => ({ TerminalDrawer: () => null }));
vi.mock('../viewer/StageViewport', () => ({ StageViewport: () => null }));

const mounted: (() => void)[] = [];

afterEach(() => {
  for (const unmount of mounted.splice(0)) unmount();
});

describe('the Effects view', () => {
  it('says that its fields edit an engine of its own, so that saving the scene leaves them', async () => {
    const host = document.body.appendChild(document.createElement('div'));
    const root = createRoot(host);
    mounted.push(() => {
      act(() => root.unmount());
      host.remove();
    });

    await act(async () =>
      root.render(
        <EffectsView
          projectDir=""
          projectName=""
          onOpenProjectSwitcher={() => {}}
          viewId="effects-artist"
          onFrameStatus={() => {}}
          onStatusNote={() => {}}
        />,
      ),
    );

    expect(host.querySelector('.main-row')!.hasAttribute('data-own-engine')).toBe(true);
  });
});
