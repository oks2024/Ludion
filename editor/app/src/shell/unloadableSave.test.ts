import { describe, expect, it } from 'vitest';
import { savedCopyNotice } from './fullCopy';
import { SCENE_SAVE_BASE_LOST_CODE, SCENE_SAVE_CONFLICT_CODE, SCENE_SAVE_UNLOADABLE_CODE } from './saveResult';
import { unloadableQuestion } from './unloadableSave';

const view = (...related: string[]) => ({
  code: SCENE_SAVE_UNLOADABLE_CODE,
  message: '`main.yaml` was not saved: the new text will not load. Entity `arm`: no such bone',
  help: null,
  related: related.map((code) => ({ code, message: code, help: null })),
});

const CHANGED = 'overwrites that change too';
const BASE = 'drops its link to the base scene';

describe('unloadableQuestion', () => {
  it('says where nothing was written, why, and what each choice does', () => {
    const request = unloadableQuestion('main.yaml', 'main-copy.yaml', view());
    expect(request.title).toBe('This scene would not open again');
    expect(request.message).toContain('Nothing was written to main.yaml.');
    expect(request.message).toContain('Entity `arm`: no such bone.');
    expect(request.message).toContain('writes everything to main-copy.yaml');
    expect(request.message).toContain('Replace anyway writes over main.yaml.');
    expect(request.message).not.toContain(CHANGED);
    expect(request.message).not.toContain(BASE);
    expect(request.buttons.map((b) => b.id)).toEqual(['copy', 'replace', 'cancel']);
    expect(request.initial).toBe('copy');
  });

  it.each([
    [SCENE_SAVE_CONFLICT_CODE, CHANGED],
    [SCENE_SAVE_BASE_LOST_CODE, BASE],
  ])('adds what %s costs', (code, said) => {
    expect(unloadableQuestion('main.yaml', 'main-copy.yaml', view(code)).message).toContain(said);
  });

  it('without a name for a copy offers none and says why', () => {
    const request = unloadableQuestion('main.yaml', null, view());
    expect(request.buttons.map((b) => b.id)).toEqual(['replace', 'cancel']);
    expect(request.initial).toBe('cancel');
    expect(request.message).toContain('A copy is not offered');
  });

  it.each(['main-copy.yaml', null])('never opens on replace (copy: %s)', (copy) => {
    for (const related of [[], [SCENE_SAVE_CONFLICT_CODE], [SCENE_SAVE_BASE_LOST_CODE]]) {
      const request = unloadableQuestion('main.yaml', copy, view(...related));
      expect(request.initial).not.toBe('replace');
      expect(request.cancel).toBe('cancel');
    }
  });

  it('the notice of the copy says it will not open yet', () => {
    expect(savedCopyNotice(null, 'main-copy.yaml', 'unloadable').message).toBe(
      'Saved a copy to main-copy.yaml. It will not open until this is repaired; Save now writes that file.',
    );
  });
});
