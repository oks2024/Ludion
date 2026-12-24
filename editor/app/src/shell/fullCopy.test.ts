import { describe, expect, it } from 'vitest';
import { freeCopyPath, fullCopyQuestion, isTaken, savedCopyNotice } from './fullCopy';

describe('freeCopyPath', () => {
  it('adds -full in the same folder, then counts up', () => {
    expect(freeCopyPath('levels/a.yaml', [])).toBe('levels/a-full.yaml');
    expect(freeCopyPath('levels/a.yaml', ['levels/a-full.yaml'])).toBe('levels/a-full-2.yaml');
    expect(freeCopyPath('a.yaml', ['a-full.yaml', 'a-full-2.yaml'])).toBe('a-full-3.yaml');
    expect(freeCopyPath('a.yaml', ['levels/a-full.yaml'])).toBe('a-full.yaml');
  });

  it('counts on from a copy instead of stacking the suffix, and never returns the original', () => {
    expect(freeCopyPath('levels/a-full.yaml', ['levels/a-full.yaml'])).toBe('levels/a-full-2.yaml');
    expect(freeCopyPath('a-full-2.yaml', ['a-full.yaml', 'a-full-2.yaml'])).toBe('a-full-3.yaml');
    expect(freeCopyPath('a-full.yaml', [])).toBe('a-full-2.yaml');
    expect(freeCopyPath('levels/-full.yaml', [])).toBe('levels/-full-full.yaml');
  });

  it('compares without regard to letter case or the separator', () => {
    expect(freeCopyPath('Levels\\A.yaml', ['levels/a-FULL.yaml'])).toBe('Levels\\A-full-2.yaml');
    expect(isTaken('levels/a-full.yaml', ['LEVELS\\A-full.YAML'])).toBe(true);
  });

  it('ends in .yaml whatever the name ended in', () => {
    expect(freeCopyPath('a', [])).toBe('a-full.yaml');
    expect(freeCopyPath('a.YML', [])).toBe('a-full.yaml');
    expect(freeCopyPath('v1.2/a.b', [])).toBe('v1.2/a.b-full.yaml');
  });
});

describe('the full copy question and notice', () => {
  it('names both files, and Cancel is the default', () => {
    const request = fullCopyQuestion('a.yaml', 'a-full.yaml');
    expect(request.title).toBe('Save a full copy?');
    expect(request.message).toContain('a-full.yaml');
    expect(request.message).toContain('a.yaml stays as it is');
    expect(request.message).toContain('will not write over a.yaml');
    // The open file may be an earlier copy, which has no base to lose.
    expect(request.message).not.toContain('its link');
    expect(request.buttons.map((b) => b.id)).toEqual(['copy', 'cancel']);
    expect(request.cancel).toBe('cancel');
  });

  it('says where the copy went and keeps the findings of the save', () => {
    expect(savedCopyNotice(null, 'a-full.yaml')).toMatchObject({ code: null, message: expect.stringContaining('a-full.yaml') });
    const notice = savedCopyNotice({ code: 'L1234', message: 'A finding.', help: 'Do this.' }, 'a-full.yaml');
    expect(notice).toMatchObject({ code: 'L1234', help: 'Do this.' });
    expect(notice.message).toContain('A finding.');
    expect(notice.message).toContain('a-full.yaml');
  });
});
