// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import type { ServerHello } from '@ludion/protocol';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import type { EditorMode } from '../App';
import { SessionStrip } from './SessionStrip';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const PAUSED = 'Paused during Play. Press Edit to go back to the scene as it was.';
const nothing = (): void => {};

describe('SessionStrip', () => {
  let host: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    host = document.body.appendChild(document.createElement('div'));
    root = createRoot(host);
  });

  afterEach(() => {
    act(() => root.unmount());
    host.remove();
  });

  const show = (mode: EditorMode, pausedInPlay: boolean): void => {
    act(() =>
      root.render(
        <SessionStrip
          hello={{ schema_hash: 'abcdef0123' } as ServerHello}
          url="ws://a"
          sceneRoot=""
          onLoadScene={async () => {}}
          onDisconnect={nothing}
          onLeaveScene={async () => true}
          mode={mode}
          pausedInPlay={pausedInPlay}
          onPlay={nothing}
          onEdit={nothing}
          dirty={false}
          savePath="level.yaml"
          canSave
          saveTitle={undefined}
          conflict={false}
          onSave={nothing}
          onReload={nothing}
          canUndo={false}
          canRedo={false}
          onUndo={nothing}
          onRedo={nothing}
          onError={nothing}
        />,
      ),
    );
  };
  const edit = (): HTMLButtonElement =>
    [...host.querySelectorAll('button')].find((button) => button.textContent === 'Edit')!;

  it('says that a paused game is still in Play, and does not show Edit pressed', () => {
    show('edit', true);
    expect(host.textContent).toContain(PAUSED);
    expect(edit().className).not.toContain('active');
  });

  it('shows Edit pressed and says nothing otherwise', () => {
    show('edit', false);
    expect(host.textContent).not.toContain(PAUSED);
    expect(edit().className).toContain('active');
    show('play', false);
    expect(host.textContent).not.toContain(PAUSED);
  });
});
