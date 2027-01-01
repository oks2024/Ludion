import { describe, expect, it } from 'vitest';
import { createLeave, type LeaveDeps } from '../../shell/leave';
import { INITIAL_SESSION } from '../../shell/session';
import { UnsavedList } from '../../shell/unsaved';
import { OpenFiles } from './openFiles';
import { SyncedFileSession, type FileIo } from './syncedFile';

const readOnly: FileIo = {
  read: async () => 'a: 1',
  stat: async () => ({ mtimeMs: 1 }),
  write: async () => {
    throw new Error('read-only');
  },
};

describe('leaving a document whose write always fails', () => {
  it('asks on a change of view, keeps the text on Cancel, and names it later once closed', async () => {
    const unsaved = new UnsavedList();
    const files = new OpenFiles(unsaved);
    const timers = { now: () => 0, set: () => 0, clear: () => {} };
    const session = new SyncedFileSession<string>(
      'a.yaml',
      readOnly,
      timers,
      { parse: (text) => text, source: (doc) => doc },
      () => {},
      files,
    );
    await session.load();
    session.edit('a: 2', 'defer');

    const asked: string[] = [];
    const leave = createLeave({
      flush: () => files.flushAll(),
      session: () => INITIAL_SESSION,
      entries: () => unsaved.entries(),
      closes: files.isOpen,
      scene: () => 0,
      terminals: () => [],
      inPlay: () => false,
      choose: async (request) => {
        asked.push(request.message);
        return 'cancel';
      },
      leaveField: () => 'none',
      settle: async () => 'settled',
      refusals: () => 0,
      pending: () => false,
      rejectedField: () => null,
    } as Partial<LeaveDeps> as LeaveDeps);

    expect(await leave('view')).toBe(false);
    expect(asked[0]).toContain('a.yaml');
    expect(session.current()).toBe('a: 2');

    await session.dispose();
    expect(await leave('view')).toBe(true);
    expect(await leave('close')).toBe(false);
    expect(asked).toHaveLength(2);
  });
});
