// @vitest-environment jsdom
import { act, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PanelBoundary } from './PanelBoundary';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let broken = true;
let renders = 0;

function Fragile() {
  renders += 1;
  if (broken) throw new Error('boom at field x');
  return <p>panel content</p>;
}

function Draft() {
  const [text] = useState('unsaved words');
  return <input readOnly value={text} />;
}

describe('PanelBoundary', () => {
  let host: HTMLDivElement;
  let root: Root;
  let logged: ReturnType<typeof vi.spyOn>;

  beforeEach(() => {
    broken = true;
    renders = 0;
    logged = vi.spyOn(console, 'error').mockImplementation(() => {});
    host = document.body.appendChild(document.createElement('div'));
    root = createRoot(host);
  });

  afterEach(() => {
    act(() => root.unmount());
    host.remove();
    logged.mockRestore();
  });

  const show = (resetKey?: string) =>
    act(() =>
      root.render(
        <>
          <Draft />
          <PanelBoundary name="Inspector" resetKey={resetKey}>
            <Fragile />
          </PanelBoundary>
        </>,
      ),
    );
  const button = (label: string) => [...host.querySelectorAll('button')].find((b) => b.textContent === label)!;

  it('says in that panel what broke, and leaves the rest alone', () => {
    show();
    expect(host.textContent).toContain('The Inspector stopped working. Your scene is not affected.');
    expect(host.querySelector('input')?.value).toBe('unsaved words');
    expect(host.querySelector('details')?.open).toBe(false);
    expect(host.querySelector('pre')?.textContent).toContain('boom at field x');
  });

  it('logs the error', () => {
    show();
    expect(logged.mock.calls.flat().map(String).join('\n')).toContain('boom at field x');
  });

  it('shows the panel again on the button', () => {
    show();
    broken = false;
    act(() => button('Show it again').click());
    expect(host.textContent).toContain('panel content');
  });

  it('tries again for a new resetKey only, so a crash does not spin', () => {
    show('a');
    const after = renders;
    show('a');
    expect(renders).toBe(after);
    show('b');
    expect(host.textContent).toContain('stopped working');
    broken = false;
    show('c');
    expect(host.textContent).toContain('panel content');
  });

  it('copies the technical text', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal('navigator', { clipboard: { writeText } });
    show();
    await act(async () => button('Copy').click());
    expect(writeText.mock.calls[0][0]).toContain('boom at field x');
    expect(host.textContent).toContain('Copied.');
    vi.unstubAllGlobals();
  });

  it('says what to do when copying fails', async () => {
    vi.stubGlobal('navigator', {});
    show();
    await act(async () => button('Copy').click());
    expect(host.textContent).toContain('Select the text');
    vi.unstubAllGlobals();
  });
});
