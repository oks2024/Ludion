import { describe, expect, it } from 'vitest';
import { createChoiceBroker, trapIndex, type ChoiceRequest } from './choice';

const REQUEST: ChoiceRequest = {
  title: 't',
  message: 'm',
  buttons: [
    { id: 'save', label: 'Save' },
    { id: 'cancel', label: 'Cancel' },
  ],
  cancel: 'cancel',
};

describe('choice broker', () => {
  it('shows one question and resolves it with the answer', async () => {
    const shown: (ChoiceRequest | null)[] = [];
    const broker = createChoiceBroker((open) => shown.push(open));
    const answer = broker.choose(REQUEST);
    broker.answer('save');
    await expect(answer).resolves.toBe('save');
    expect(shown).toEqual([REQUEST, null]);
  });

  it('refuses a second question while one is open, and takes one after', async () => {
    const broker = createChoiceBroker(() => {});
    const first = broker.choose(REQUEST);
    await expect(broker.choose(REQUEST)).resolves.toBeNull();
    broker.answer('cancel');
    await expect(first).resolves.toBe('cancel');
    const third = broker.choose(REQUEST);
    broker.answer('save');
    await expect(third).resolves.toBe('save');
  });
});

describe('trapIndex', () => {
  it('wraps both ways and starts at an end when focus is outside', () => {
    expect(trapIndex(2, 3, false)).toBe(0);
    expect(trapIndex(0, 3, true)).toBe(2);
    expect(trapIndex(-1, 3, false)).toBe(0);
    expect(trapIndex(-1, 3, true)).toBe(2);
  });
});
