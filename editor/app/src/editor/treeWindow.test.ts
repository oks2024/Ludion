import { describe, expect, it } from 'vitest';
import { ROW_HEIGHT, rowsInView, scrollFor } from './treeWindow';

describe('rowsInView', () => {
  it('mounts the rows in view and an overscan on each side', () => {
    const { start, end } = rowsInView(5000, 1000 * ROW_HEIGHT, 10 * ROW_HEIGHT);
    expect(start).toBeLessThan(1000);
    expect(1000 - start).toBe(end - 1010);
    expect(end - start).toBeLessThan(50);
  });

  it('stays inside the list, also when the list became shorter than the scroll position', () => {
    expect(rowsInView(5000, -30, 220).start).toBe(0);
    expect(rowsInView(20, 1000 * ROW_HEIGHT, 10 * ROW_HEIGHT)).toEqual({ start: 0, end: 20 });
    expect(rowsInView(0, 500, 220)).toEqual({ start: 0, end: 0 });
  });

  it('counts a height of 0 as 600', () => {
    expect(rowsInView(5000, 0, 0)).toEqual(rowsInView(5000, 0, 600));
  });
});

describe('scrollFor', () => {
  const height = 10 * ROW_HEIGHT;

  it('is null for a row in view', () => {
    expect(scrollFor(0, 0, height)).toBeNull();
    expect(scrollFor(9, 0, height)).toBeNull();
  });

  it('brings a row below to the bottom edge and a row above to the top edge', () => {
    expect(scrollFor(10, 0, height)).toBe(ROW_HEIGHT);
    expect(scrollFor(3, 5 * ROW_HEIGHT, height)).toBe(3 * ROW_HEIGHT);
    expect(scrollFor(100, 0, 0)).toBe(101 * ROW_HEIGHT - 600);
  });
});
