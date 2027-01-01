import { describe, expect, it } from 'vitest';
import { formatSnapSetting, parseSnapSetting } from './snapSetting';

const OFF = { translateStep: 0, rotateStepDeg: 0, scaleStep: 0 };

describe('the remembered snap setting', () => {
  it('comes back as it was stored', () => {
    const snap = { translateStep: 0.5, rotateStepDeg: 15, scaleStep: 0.1 };
    expect(parseSnapSetting(formatSnapSetting(snap))).toEqual(snap);
  });

  it('is all off for nothing or garbage', () => {
    for (const text of [null, '', 'nonsense', '7', 'null']) {
      expect(parseSnapSetting(text)).toEqual(OFF);
    }
    expect(parseSnapSetting('{"translateStep":-1,"rotateStepDeg":"9","scaleStep":2}')).toEqual({ ...OFF, scaleStep: 2 });
  });
});
