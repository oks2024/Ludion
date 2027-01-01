import { describe, expect, it, vi } from 'vitest';
import { SyncedFileSession, type FileIo } from '../systems/syncedFile';
import { requireSaved } from './savedGate';

const timers = { now: () => 0, set: () => 1, clear: () => {} };
const parse = (text: string) => {
  if (text.startsWith('!')) throw new Error('bad yaml');
  return text;
};

/** An open recipe with an edit that `spoil` keeps off the disk, then a verb run. */
type Disk = { text: string; mtimeMs: number };
type Spoil = (disk: Disk, io: FileIo, session: SyncedFileSession<string>) => unknown;

async function runAfter(spoil: Spoil) {
  const disk = { text: 'a: 1', mtimeMs: 1 };
  const io: FileIo = {
    read: async () => disk.text,
    stat: async () => ({ mtimeMs: disk.mtimeMs }),
    write: async (_path, text) => {
      disk.text = text;
      return { mtimeMs: ++disk.mtimeMs };
    },
  };
  const session = new SyncedFileSession('a.yaml', io, timers, { parse, source: (doc: string) => doc }, () => {});
  await session.load();
  await spoil(disk, io, session);
  session.edit('a: 9', 'defer');
  const verb = vi.fn();
  const run = session.flush().then((result) => {
    requireSaved(result);
    verb();
  });
  return { run, verb };
}

describe('requireSaved', () => {
  it('lets the verb run once the text is on disk', async () => {
    const { run, verb } = await runAfter(() => {});
    await run;
    expect(verb).toHaveBeenCalledOnce();
  });

  it.each([
    ['a conflict', (disk: Disk) => {
      disk.mtimeMs += 1;
      disk.text = 'a: 2';
    }],
    ['a refused write', (_disk: Disk, io: FileIo) => {
      io.write = async () => {
        throw new Error('read-only');
      };
    }],
  ])('does not call the verb with %s', async (_name, spoil) => {
    const { run, verb } = await runAfter(spoil);
    await expect(run).rejects.toThrow('Not started');
    expect(verb).not.toHaveBeenCalled();
  });

  it('does not call the verb while the edit is held by a file that does not parse', async () => {
    const { run, verb } = await runAfter(async (disk, _io, session) => {
      disk.mtimeMs += 1;
      disk.text = '!broken';
      await session.poll();
    });
    await expect(run).rejects.toThrow('Not started');
    expect(verb).not.toHaveBeenCalled();
  });
});
