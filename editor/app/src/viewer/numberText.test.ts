import { describe, expect, it } from 'vitest';
import { numberText } from './numberText';

describe('numberText', () => {
  it('shows the shortest decimal of the f32 the wire carries', () => {
    expect(numberText(0.30000001192092896)).toBe('0.3');
    expect(numberText(Math.fround(-9.81))).toBe('-9.81');
    expect(numberText(Math.fround(1 / 3))).toBe('0.33333334');
  });

  it('gives back the same f32 for what it shows', () => {
    for (const v of [0.1, 1e-5, 123456.78, -0.007, 16777216.5, 3.4028234e38]) {
      const wire = Math.fround(v);
      expect(Math.fround(Number(numberText(wire)))).toBe(wire);
    }
  });

  it('writes no exponent in the usual range', () => {
    for (const v of [1e-6, 0.000012, 150000, 1e9]) {
      expect(numberText(Math.fround(v))).not.toContain('e');
    }
  });

  it('leaves alone what is not an f32: whole numbers, doubles and big integers', () => {
    expect(numberText(16777217)).toBe('16777217');
    expect(numberText(0.1234567891234)).toBe('0.1234567891234');
    expect(numberText(18446744073709551615n)).toBe('18446744073709551615');
  });

  it('is empty for an unset value and plain for anything else', () => {
    expect(numberText(undefined)).toBe('');
    expect(numberText(null)).toBe('');
    expect(numberText('auto')).toBe('auto');
  });
});
