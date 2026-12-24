import { describe, expect, it } from 'vitest';
import { nextStart, worldPlayed } from './playedWorld';

describe('worldPlayed', () => {
  it('is false on the start frame and true on any other', () => {
    expect(worldPlayed(40, 40)).toBe(false);
    expect(worldPlayed(40, 41)).toBe(true);
    expect(worldPlayed(40, 3)).toBe(true);
  });

  it('with no known start, is true above frame 0', () => {
    expect(worldPlayed(null, 1)).toBe(true);
    expect(worldPlayed(null, 0)).toBe(false);
  });
});

describe('nextStart', () => {
  it('takes the frame of a load and of our own save', () => {
    expect(nextStart(null, { type: 'changed', kind: 'load', frame: 12 })).toBe(12);
    expect(nextStart(12, { type: 'saved', frame: 30 })).toBe(30);
  });

  it('forgets the start on a load or save with no frame, a restore, a switch and a new connection', () => {
    expect(nextStart(12, { type: 'changed', kind: 'load', frame: null })).toBeNull();
    expect(nextStart(12, { type: 'saved', frame: null })).toBeNull();
    for (const kind of ['restore', 'switch', 'checkpoint_restore'] as const) {
      expect(nextStart(12, { type: 'changed', kind, frame: 30 })).toBeNull();
    }
    expect(nextStart(12, { type: 'connected' })).toBeNull();
  });

  it('keeps the start on a save event', () => {
    expect(nextStart(12, { type: 'changed', kind: 'save', frame: 30 })).toBe(12);
  });
});
