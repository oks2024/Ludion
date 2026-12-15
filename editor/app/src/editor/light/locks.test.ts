import { describe, expect, it } from 'vitest';
import type { SceneBase } from '../scene-base';
import type { EntityId } from '../undo';
import { canHold, lighterLocks } from './locks';

const E = (index: number): EntityId => ({ index, generation: 0 });
const sb: SceneBase = {
  scene: 'scenes/variant.yaml',
  base: 'scene-base.yaml',
  layers: ['scenes/scene-base.yaml'],
  inherited: new Map([
    ['1:0', 0],
    ['2:0', 0],
  ]),
};
const none = { target: null, sun: null, selection: null };

describe('lighterLocks', () => {
  it('locks nothing without a base', () => {
    expect(lighterLocks(null, { target: E(1), sun: E(2), selection: E(3) })).toEqual(none);
  });

  it('locks the inherited target, sun and selection with their layer file', () => {
    const file = 'scenes/scene-base.yaml';
    expect(lighterLocks(sb, { target: E(1), sun: E(2), selection: E(1) })).toEqual({
      target: file,
      sun: file,
      selection: file,
    });
  });

  it('leaves own entities editable', () => {
    expect(lighterLocks(sb, { target: E(9), sun: E(2), selection: E(8) })).toEqual({
      target: null,
      sun: 'scenes/scene-base.yaml',
      selection: null,
    });
  });

  it('treats null entities as unlocked', () => {
    expect(lighterLocks(sb, { target: null, sun: null, selection: null })).toEqual(none);
  });
});

describe('canHold (A/B hold)', () => {
  it('refuses a hold on an inherited GI volume', () => {
    expect(canHold(lighterLocks(sb, { target: E(1), sun: null, selection: null }))).toBe(false);
  });

  it('allows a hold on an own volume, even with the sun locked', () => {
    expect(canHold(lighterLocks(sb, { target: E(9), sun: E(2), selection: null }))).toBe(true);
    expect(canHold(lighterLocks(null, { target: E(1), sun: null, selection: null }))).toBe(true);
  });
});
