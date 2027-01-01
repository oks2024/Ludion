import { describe, expect, it } from 'vitest';
import { changeColor, openColor, type Rgb } from './colorGesture';

const decode = (hex: string): Rgb | null =>
  /^#[0-9a-f]{6}$/i.test(hex)
    ? [1, 3, 5].map((at) => Number.parseInt(hex.slice(at, at + 2), 16) / 255) as unknown as Rgb
    : null;

const open = () => openColor(null, '#102030', [0.1, 0.2, 0.3]);

describe('a colour gesture', () => {
  it('has nothing to write until the box changes', () => {
    expect(open().patch).toBeNull();
    expect(changeColor(open(), 'nonsense', decode).patch).toBeNull();
  });

  it('writes only the channels whose hex differs from the opening one', () => {
    expect(changeColor(open(), '#112030', decode).patch).toEqual([17 / 255, null, null]);
    expect(changeColor(open(), '#102030', decode).patch).toEqual([null, null, null]);
  });

  it('gives a channel moved back its opening number again', () => {
    const moved = changeColor(open(), '#112030', decode);
    expect(changeColor(moved, '#102030', decode).patch).toEqual([0.1, null, null]);
  });

  it('keeps its opening when opened again', () => {
    const moved = changeColor(open(), '#112030', decode);
    expect(openColor(moved, '#112030', [9, 9, 9])).toBe(moved);
  });
});
