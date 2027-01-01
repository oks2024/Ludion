import { describe, expect, it } from 'vitest';
import { pickScene } from './sceneList';
import { sceneChangeOutcome } from './sceneChange';

const none: ReadonlyMap<number, string> = new Map();

describe('sceneChangeOutcome', () => {
  it('switch with no path resets and clears the Save path', () => {
    expect(sceneChangeOutcome({ kind: 'switch' }, none, 'a.yaml')).toEqual({
      resetEditState: true,
      clearDirty: true,
      savePath: '',
      ownSaveId: null,
    });
  });

  it('switch with a path resets and adopts it', () => {
    expect(sceneChangeOutcome({ kind: 'switch', path: 'b.yaml' }, none, 'a.yaml')).toMatchObject({
      resetEditState: true,
      clearDirty: true,
      savePath: 'b.yaml',
    });
  });

  it('load with a path resets and adopts it', () => {
    expect(sceneChangeOutcome({ kind: 'load', path: 'b.yaml' }, none, 'a.yaml')).toMatchObject({
      resetEditState: true,
      clearDirty: true,
      savePath: 'b.yaml',
    });
  });

  it('a load with no path keeps the Save path', () => {
    expect(sceneChangeOutcome({ kind: 'load' }, none, 'a.yaml')).toMatchObject({ resetEditState: true, savePath: null });
  });

  it('a restore with no path clears the Save path', () => {
    expect(sceneChangeOutcome({ kind: 'restore', path: null }, none, 'a.yaml')).toMatchObject({
      resetEditState: true,
      clearDirty: true,
      savePath: '',
    });
  });

  it('a checkpoint restore with no path resets and clears the Save path', () => {
    expect(sceneChangeOutcome({ kind: 'checkpoint_restore', path: null }, none, 'a.yaml')).toEqual({
      resetEditState: true,
      clearDirty: true,
      savePath: '',
      ownSaveId: null,
    });
  });

  it('a load is a replaced world', () => {
    expect(sceneChangeOutcome({ kind: 'load', path: 'main.yaml' }, none, '')).toEqual({
      resetEditState: true,
      clearDirty: true,
      savePath: 'main.yaml',
      ownSaveId: null,
      replaced: 'gone',
    });
  });

  it('own save keeps edit state, clears dirty, adopts the path and names its id', () => {
    expect(sceneChangeOutcome({ kind: 'save', path: 'a.yaml', request_id: 7 }, new Map([[7, 'a.yaml']]), 'a.yaml')).toEqual({
      resetEditState: false,
      clearDirty: true,
      savePath: 'a.yaml',
      ownSaveId: 7,
    });
  });

  it('foreign save of the served path clears dirty and keeps edit state', () => {
    expect(sceneChangeOutcome({ kind: 'save', path: 'a.yaml', request_id: 9 }, new Map([[7, 'a.yaml']]), 'a.yaml')).toEqual({
      resetEditState: false,
      clearDirty: true,
      savePath: null,
      ownSaveId: null,
    });
  });

  it('foreign save with no Save path yet adopts the path, dirty untouched', () => {
    expect(sceneChangeOutcome({ kind: 'save', path: 'a.yaml' }, none, '')).toEqual({
      resetEditState: false,
      clearDirty: false,
      savePath: 'a.yaml',
      ownSaveId: null,
    });
  });

  it('foreign save to another path changes nothing', () => {
    expect(sceneChangeOutcome({ kind: 'save', path: 'other.yaml' }, none, 'a.yaml')).toEqual({
      resetEditState: false,
      clearDirty: false,
      savePath: null,
      ownSaveId: null,
    });
  });

  it('a foreign save with our id and another path changes nothing and leaves the id pending', () => {
    const pending = new Map([[5, 'a.yaml']]);
    expect(sceneChangeOutcome({ kind: 'save', path: 'other.yaml', request_id: 5 }, pending, 'a.yaml')).toEqual({
      resetEditState: false,
      clearDirty: false,
      savePath: null,
      ownSaveId: null,
    });
    expect(pending.has(5)).toBe(true);
    expect(sceneChangeOutcome({ kind: 'save', path: 'a.yaml', request_id: 5 }, pending, 'a.yaml')).toMatchObject({
      clearDirty: true,
      ownSaveId: 5,
    });
  });

  it('a foreign load with an own id pending resets and leaves the id; the real save then matches', () => {
    const pending = new Map([[5, 'b.yaml']]);
    const load = sceneChangeOutcome({ kind: 'load', path: 'b.yaml' }, pending, 'a.yaml');
    expect(load).toMatchObject({ resetEditState: true, ownSaveId: null });
    expect(pending.has(5)).toBe(true);
    expect(sceneChangeOutcome({ kind: 'save', path: 'b.yaml', request_id: 5 }, pending, 'b.yaml')).toMatchObject({
      resetEditState: false,
      clearDirty: true,
      ownSaveId: 5,
    });
  });

  it('a picker load carries no own id, so it resets', async () => {
    await pickScene('main.yaml', {
      confirm: () => Promise.resolve(true),
      load: () => Promise.resolve(undefined),
    });
    expect(sceneChangeOutcome({ kind: 'load', path: 'main.yaml' }, none, '')).toMatchObject({ resetEditState: true });
  });

  it('a load this session sent is its own', () => {
    const loads = new Map([[4, 'b.yaml']]);
    const own = sceneChangeOutcome({ kind: 'load', path: 'b.yaml', request_id: 4 }, none, 'a.yaml', loads);
    expect(own).toMatchObject({ ownLoadId: 4 });
    expect(own.replaced).toBeUndefined();
  });

  it.each([
    ['a load with our id and another path', { kind: 'load', path: 'c.yaml', request_id: 4 }],
    ['a load with another id', { kind: 'load', path: 'b.yaml', request_id: 9 }],
    ['a load no request asked for (a replay)', { kind: 'load' }],
  ] as const)('%s loses the edits', (_, data) => {
    const loads = new Map([[4, 'b.yaml']]);
    expect(sceneChangeOutcome(data, none, 'a.yaml', loads)).toMatchObject({ replaced: 'gone', clearDirty: true });
  });

  it.each([
    ['a restore', { kind: 'restore', request_id: 4 }],
    ['a checkpoint restore', { kind: 'checkpoint_restore', path: 'b.yaml', request_id: 9 }],
  ] as const)('%s may have kept the edits: the mark stays', (_, data) => {
    const loads = new Map([[4, 'b.yaml']]);
    expect(sceneChangeOutcome(data, none, 'a.yaml', loads)).toMatchObject({
      replaced: 'maybe',
      clearDirty: false,
      resetEditState: true,
    });
  });

  it.each([
    ['a switch by the game', { kind: 'switch', path: 'b.yaml' }],
    ['a change no request asked for', { kind: 'checkpoint_restore' }],
    ['a save', { kind: 'save', path: 'a.yaml', request_id: 9 }],
  ] as const)('%s is not a replacement', (_, data) => {
    expect(sceneChangeOutcome(data, none, 'a.yaml').replaced).toBeUndefined();
  });
});

describe('an own restore', () => {
  it('replaces nothing and is no foreign restore', () => {
    const outcome = sceneChangeOutcome({ kind: 'restore', request_id: 4 }, none, 'a.yaml', none, new Set([4]));
    expect(outcome).toEqual({ resetEditState: false, clearDirty: false, savePath: null, ownSaveId: null, ownRestoreId: 4 });
  });

  it('with another id is a foreign one', () => {
    const outcome = sceneChangeOutcome({ kind: 'restore', request_id: 5 }, none, 'a.yaml', none, new Set([4]));
    expect(outcome.replaced).toBe('maybe');
  });
});
