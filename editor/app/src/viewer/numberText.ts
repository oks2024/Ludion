// The text a number field shows. The wire carries an f32 widened to a double, so `0.3` arrives as
// `0.30000001192092896`. This is display only: a field writes nothing until its text is changed.

import { shortestFloat } from '../editor/effects/yamlDoc';

export function numberText(value: unknown): string {
  if (value === undefined || value === null) {
    return '';
  }
  // Only a fraction that an f32 holds exactly is shortened: whole numbers and true doubles would
  // change value.
  if (typeof value === 'number' && !Number.isInteger(value) && Math.fround(value) === value) {
    return String(shortestFloat(value));
  }
  return String(value);
}
