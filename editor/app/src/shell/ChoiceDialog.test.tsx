// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ChoiceDialog } from './ChoiceDialog';
import type { ChoiceRequest } from './choice';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const REQUEST: ChoiceRequest = {
  title: 't',
  message: 'm',
  buttons: [
    { id: 'copy', label: 'Save a copy' },
    { id: 'replace', label: 'Replace anyway' },
    { id: 'cancel', label: 'Cancel' },
  ],
  cancel: 'cancel',
};

describe('ChoiceDialog', () => {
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

  const open = (request: ChoiceRequest) => {
    const onAnswer = vi.fn();
    act(() => root.render(<ChoiceDialog request={request} onAnswer={onAnswer} />));
    return onAnswer;
  };
  const focused = () => document.activeElement?.textContent;
  const press = (key: string) =>
    act(() => {
      document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true }));
    });

  it('opens focused on Cancel without an initial button', () => {
    open(REQUEST);
    expect(focused()).toBe('Cancel');
  });

  it('opens focused on the initial button, and pressing it never replaces', () => {
    const onAnswer = open({ ...REQUEST, initial: 'copy' });
    expect(focused()).toBe('Save a copy');
    act(() => (document.activeElement as HTMLButtonElement).click());
    expect(onAnswer.mock.calls).toEqual([['copy']]);
  });

  it('Escape answers cancel, whatever has the focus', () => {
    const onAnswer = open({ ...REQUEST, initial: 'copy' });
    press('Escape');
    expect(onAnswer.mock.calls).toEqual([['cancel']]);
  });

  it('Tab reaches every button', () => {
    open({ ...REQUEST, initial: 'copy' });
    const seen = [focused()];
    press('Tab');
    seen.push(focused());
    press('Tab');
    seen.push(focused());
    expect(seen).toEqual(['Save a copy', 'Replace anyway', 'Cancel']);
  });
});
