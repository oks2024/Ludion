import { describe, expect, it } from 'vitest';
import { UnsavedList } from '../../shell/unsaved';
import { DraftStore } from './drafts';

function rig() {
  const unsaved = new UnsavedList();
  return { unsaved, drafts: new DraftStore(unsaved) };
}

const keys = (unsaved: UnsavedList) => unsaved.entries().map((e) => e.key);

describe('DraftStore', () => {
  it('holds one draft per file, whatever the spelling of a drive path', () => {
    const { unsaved, drafts } = rig();
    drafts.edit('C:\\Game\\src\\a.rs', 'one', 1);
    drafts.edit('c:/game/src/A.rs', 'two', 1);
    expect(drafts.list()).toHaveLength(1);
    expect(drafts.get('C:/Game/src/a.rs')?.text).toBe('two');
    expect(keys(unsaved)).toEqual(['draft:c:/game/src/a.rs']);
  });

  it('keeps POSIX paths apart by case', () => {
    const { drafts } = rig();
    drafts.edit('/g/a.rs', 'one', 1);
    drafts.edit('/g/A.rs', 'two', 1);
    expect(drafts.list()).toHaveLength(2);
  });

  it('discards only the named draft', async () => {
    const { unsaved, drafts } = rig();
    drafts.edit('/g/a.rs', 'one', 1);
    drafts.edit('/g/b.rs', 'two', 1);
    await unsaved.entries()[0].discard();
    expect(drafts.get('/g/a.rs')).toBeUndefined();
    expect(keys(unsaved)).toEqual(['draft:/g/b.rs']);
  });

  it('leaves a later draft alone when an earlier entry is discarded', async () => {
    const { unsaved, drafts } = rig();
    drafts.edit('/g/a.rs', 'one', 1);
    const [earlier] = unsaved.entries();
    drafts.drop('/g/a.rs');
    drafts.edit('/g/a.rs', 'two', 1);
    await earlier.discard();
    expect(drafts.get('/g/a.rs')?.text).toBe('two');
  });

  it('a save settles the text it wrote and keeps a later one on the new stamp', async () => {
    const { drafts } = rig();
    drafts.edit('/g/a.rs', 'one', 1);
    const first = drafts.save('/g/a.rs', async () => ({ mtimeMs: 2 }));
    drafts.edit('/g/a.rs', 'two', 1);
    await first;
    expect(drafts.get('/g/a.rs')).toMatchObject({ text: 'two', baseMtime: 2 });
    await drafts.save('/g/a.rs', async () => ({ mtimeMs: 3 }));
    expect(drafts.list()).toEqual([]);
  });

  it('keeps the draft of a failed write and lets the next one run', async () => {
    const { unsaved, drafts } = rig();
    drafts.edit('/g/a.rs', 'one', 1);
    await expect(
      drafts.save('/g/a.rs', async () => {
        throw new Error('locked');
      }),
    ).rejects.toThrow('locked');
    expect(keys(unsaved)).toHaveLength(1);
    await drafts.idle('/g/a.rs');
    expect(drafts.writing('/g/a.rs')).toBe(false);
    await drafts.save('/g/a.rs', async () => ({ mtimeMs: 2 }));
    expect(keys(unsaved)).toEqual([]);
  });
});
