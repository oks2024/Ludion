import { describe, expect, it } from 'vitest';
import { UnsavedList, type UnsavedEntry } from './unsaved';

const entry = (key: string, label: string): UnsavedEntry => ({ key, label, discard: () => {} });

describe('UnsavedList', () => {
  it('orders by label, then key', () => {
    const list = new UnsavedList();
    list.set(entry('z', 'b.rs'));
    list.set(entry('y', 'a.rs'));
    list.set(entry('x', 'b.rs'));
    expect(list.entries().map((e) => e.key)).toEqual(['y', 'x', 'z']);
  });

  it('adds or replaces by key', () => {
    const list = new UnsavedList();
    list.set(entry('k', 'a.rs'));
    list.set(entry('k', 'b.rs'));
    expect(list.entries().map((e) => e.label)).toEqual(['b.rs']);
  });

  it('keeps the same array until a change', () => {
    const list = new UnsavedList();
    const a = entry('a', 'a.rs');
    list.set(a);
    const before = list.entries();
    list.set(a);
    list.delete('missing');
    expect(list.entries()).toBe(before);
    list.delete('a');
    expect(list.entries()).not.toBe(before);
    expect(list.entries()).toEqual([]);
  });

  it('tells subscribers of each change until they unsubscribe', () => {
    const list = new UnsavedList();
    let calls = 0;
    const off = list.subscribe(() => (calls += 1));
    list.set(entry('a', 'a.rs'));
    list.delete('a');
    list.delete('a');
    off();
    list.set(entry('b', 'b.rs'));
    expect(calls).toBe(2);
  });
});
