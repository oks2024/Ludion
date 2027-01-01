import { describe, expect, it } from 'vitest';
import { boxSphere, modelSphere } from './orbit';
import { keepSphere } from './stableSphere';

describe('keepSphere', () => {
  it('keeps the object for a model read again at one size', () => {
    const first = modelSphere([4, 8, 4], 0.25);
    expect(keepSphere(first, modelSphere([4, 8, 4], 0.25))).toBe(first);
  });

  it('keeps the object for a part read again at one box', () => {
    const first = boxSphere([0, 0, 0], [1, 2, 3]);
    expect(keepSphere(first, boxSphere([0, 0, 0], [1, 2, 3]))).toBe(first);
  });

  it('hands over a sphere that differs, or none', () => {
    const first = modelSphere([4, 8, 4], 0.25);
    const bigger = modelSphere([4, 9, 4], 0.25);
    expect(keepSphere(first, bigger)).toBe(bigger);
    expect(keepSphere(first, null)).toBeNull();
    expect(keepSphere(null, first)).toBe(first);
  });
});
