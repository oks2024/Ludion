import { describe, expect, it } from 'vitest';
import {
  SyncedFileSession,
  type FileIo,
  type SyncedFileOptions,
  type SyncedFileSnapshot,
  type Timers,
} from './syncedFile';
import { OpenFiles } from './openFiles';
import { UnsavedList } from '../../shell/unsaved';

/** An in-memory disk: text plus a monotonically increasing mtime, a write log, and an optional gate
 *  that holds `write` open until the test releases it. */
class FakeDisk implements FileIo {
  files = new Map<string, { text: string; mtimeMs: number }>();
  writes: { path: string; text: string }[] = [];
  private clock = 100;
  private gate: Promise<void> | null = null;
  private release: (() => void) | null = null;

  put(path: string, text: string): void {
    this.clock += 1;
    this.files.set(path, { text, mtimeMs: this.clock });
  }
  text(path: string): string | undefined {
    return this.files.get(path)?.text;
  }
  hold(): void {
    this.gate = new Promise((resolve) => {
      this.release = resolve;
    });
  }
  open(): void {
    this.release?.();
    this.gate = null;
  }
  async read(path: string): Promise<string> {
    const file = this.files.get(path);
    if (file === undefined) throw new Error(`no such file ${path}`);
    return file.text;
  }
  async stat(path: string): Promise<{ mtimeMs: number }> {
    const file = this.files.get(path);
    if (file === undefined) throw new Error(`no such file ${path}`);
    return { mtimeMs: file.mtimeMs };
  }
  async write(path: string, text: string): Promise<{ mtimeMs: number }> {
    if (this.gate !== null) await this.gate;
    this.put(path, text);
    this.writes.push({ path, text });
    return { mtimeMs: this.files.get(path)!.mtimeMs };
  }
}

/** Timers fired by hand; `now` advances only when the test says so. */
class ManualTimers implements Timers {
  time = 1000;
  private next = 1;
  pending = new Map<number, { fn: () => void; due: number }>();
  now(): number {
    return this.time;
  }
  set(fn: () => void, ms: number): number {
    const id = this.next++;
    this.pending.set(id, { fn, due: this.time + ms });
    return id;
  }
  clear(id: number): void {
    this.pending.delete(id);
  }
  fireAll(): void {
    const due = [...this.pending.values()];
    this.pending.clear();
    for (const entry of due) entry.fn();
  }
}

const options: SyncedFileOptions<string> = { parse: (text) => text, source: (doc) => doc };

function rig(path = 'a.yaml', text = 'a: 1', extra: Partial<SyncedFileOptions<string>> = {}) {
  const disk = new FakeDisk();
  disk.put(path, text);
  return { disk, ...session(disk, path, extra) };
}

function session(disk: FakeDisk, path: string, extra: Partial<SyncedFileOptions<string>>) {
  const timers = new ManualTimers();
  const changes: SyncedFileSnapshot<string>[] = [];
  const made = new SyncedFileSession(path, disk, timers, { ...options, ...extra }, (s) => changes.push(s));
  return { session: made, timers, changes };
}

/** Lets every pending microtask (an awaited stat, read, write) settle. */
async function settle(): Promise<void> {
  for (let i = 0; i < 20; i += 1) await Promise.resolve();
}

describe('SyncedFileSession', () => {
  it('holds a write behind a conflict when the disk moved since the last poll', async () => {
    const { disk, session: s } = rig();
    await s.load();
    disk.put('a.yaml', 'a: 2'); // the agent's terminal edit, before any poll
    s.edit('a: 9', 'commit');
    await settle();
    expect(disk.writes).toEqual([]);
    expect(s.snapshot().phase).toBe('conflict');
    expect(disk.text('a.yaml')).toBe('a: 2');

    s.keepMine();
    await settle();
    expect(disk.writes).toEqual([{ path: 'a.yaml', text: 'a: 9' }]);
    expect(s.snapshot().phase).toBe('clean');
  });

  it('reload under a conflict adopts the disk and writes nothing', async () => {
    const { disk, session: s } = rig();
    await s.load();
    disk.put('a.yaml', 'a: 2');
    s.edit('a: 9', 'commit');
    await settle();
    s.reload();
    await settle();
    expect(s.current()).toBe('a: 2');
    expect(disk.writes).toEqual([]);
    expect(s.snapshot().phase).toBe('clean');
  });

  it('a clean poll adopts the agent edit and the next edit writes on top of it', async () => {
    const { disk, session: s } = rig();
    await s.load();
    disk.put('a.yaml', 'a: 2');
    await s.poll();
    expect(s.current()).toBe('a: 2');
    s.edit('a: 2\nb: 3', 'commit');
    await settle();
    expect(disk.writes).toEqual([{ path: 'a.yaml', text: 'a: 2\nb: 3' }]);
  });

  it('throttles: one immediate write, then a trailing write with the latest text', async () => {
    const { disk, timers, session: s } = rig();
    await s.load();
    s.edit('a: 3', 'throttle');
    await settle();
    s.edit('a: 4', 'throttle');
    s.edit('a: 5', 'throttle');
    await settle();
    expect(disk.writes.map((w) => w.text)).toEqual(['a: 3']);
    expect(timers.pending.size).toBe(1);
    timers.time += 150;
    timers.fireAll();
    await settle();
    expect(disk.writes.map((w) => w.text)).toEqual(['a: 3', 'a: 5']);
  });

  it('dispose writes a pending trailing edit to its own path, never the next document', async () => {
    const disk = new FakeDisk();
    disk.put('a.yaml', 'a: 1');
    disk.put('b.yaml', 'b: 1');
    const a = session(disk, 'a.yaml', {});
    await a.session.load();
    a.session.edit('a: 3', 'throttle');
    await settle();
    a.session.edit('a: 4', 'throttle');
    expect(a.timers.pending.size).toBe(1);

    const b = session(disk, 'b.yaml', {});
    await a.session.dispose();
    await b.session.load();
    await settle();
    expect(disk.writes).toEqual([
      { path: 'a.yaml', text: 'a: 3' },
      { path: 'a.yaml', text: 'a: 4' },
    ]);
    expect(disk.text('b.yaml')).toBe('b: 1');
    expect(b.session.current()).toBe('b: 1');
    expect(a.timers.pending.size).toBe(0);
  });

  it('dispose under a conflict writes nothing', async () => {
    const { disk, session: s } = rig();
    await s.load();
    disk.put('a.yaml', 'a: 2');
    s.edit('a: 9', 'defer');
    await s.poll();
    expect(s.snapshot().phase).toBe('conflict');
    await s.dispose();
    expect(disk.writes).toEqual([]);
    expect(disk.text('a.yaml')).toBe('a: 2');
  });

  it('a disposed session ignores its late load and never calls onChange', async () => {
    const { session: s, changes } = rig();
    const loading = s.load();
    const disposing = s.dispose();
    await Promise.all([loading, disposing]);
    expect(changes).toEqual([]);
    expect(s.current()).toBeNull();
  });

  it('skips the poll while a write is in flight and while a trailing write is scheduled', async () => {
    const { disk, timers, session: s } = rig();
    await s.load();
    disk.hold();
    s.edit('a: 3', 'commit');
    await settle();
    disk.put('a.yaml', 'a: 7'); // the agent writes while ours is in flight
    await s.poll();
    expect(s.current()).toBe('a: 3');
    expect(s.snapshot().phase).toBe('dirty');
    disk.open();
    await settle();

    s.edit('a: 4', 'throttle');
    expect(timers.pending.size).toBe(1);
    disk.put('a.yaml', 'a: 8');
    await s.poll();
    expect(s.current()).toBe('a: 4');
    expect(s.snapshot().phase).toBe('dirty');
  });

  it('an edit that lands during a write is written next, not marked clean', async () => {
    const { disk, session: s } = rig();
    await s.load();
    disk.hold();
    s.edit('a: 3', 'commit');
    await settle();
    s.edit('a: 4', 'commit');
    disk.open();
    await settle();
    expect(disk.writes.map((w) => w.text)).toEqual(['a: 3', 'a: 4']);
    expect(s.snapshot().phase).toBe('clean');
  });

  it('runs afterWrite once per write with the path, and a throw leaves writeError null', async () => {
    const calls: string[] = [];
    const { disk, session: s } = rig('a.yaml', 'a: 1', {
      afterWrite: (path) => {
        calls.push(path);
        throw new Error('reload refused');
      },
    });
    await s.load();
    s.edit('a: 3', 'commit');
    await settle();
    expect(disk.writes).toHaveLength(1);
    expect(calls).toEqual(['a.yaml']);
    expect(s.snapshot().writeError).toBeNull();
  });

  it('a failed write sets writeError and keeps the document dirty', async () => {
    const { disk, session: s } = rig();
    await s.load();
    disk.write = async () => {
      throw new Error('disk full');
    };
    s.edit('a: 3', 'commit');
    await settle();
    expect(s.snapshot().writeError).toBe('could not write a.yaml: Error: disk full');
    expect(s.snapshot().phase).toBe('dirty');
  });

  it('onReplaced fires for an adopted disk change, not for a load', async () => {
    let replaced = 0;
    const { disk, session: s } = rig('a.yaml', 'a: 1', { onReplaced: () => (replaced += 1) });
    await s.load();
    expect(replaced).toBe(0);
    disk.put('a.yaml', 'a: 2');
    await s.poll();
    expect(replaced).toBe(1);
  });

  it('reads again when the file is written between its text and its stamp', async () => {
    const { disk, session: s } = rig();
    await s.load();
    disk.put('a.yaml', 'a: 2');
    const read = disk.read.bind(disk);
    let raced = false;
    disk.read = async (path) => {
      const text = await read(path);
      if (!raced) {
        raced = true;
        disk.put(path, 'a: 3');
      }
      return text;
    };
    await s.poll();
    expect(s.current()).toBe('a: 3');
  });

  it('adopts nothing from a file that never holds still', async () => {
    const { disk, session: s } = rig();
    await s.load();
    const read = disk.read.bind(disk);
    disk.read = async (path) => {
      const text = await read(path);
      disk.put(path, `${text}!`);
      return text;
    };
    disk.put('a.yaml', 'a: 2');
    await s.poll();
    expect(s.current()).toBe('a: 1');
    expect(s.snapshot().phase).toBe('clean');
  });

  describe('a disk text that does not parse', () => {
    const strict = { parse: (text: string) => { if (text.startsWith('!')) throw new Error('bad yaml'); return text; } };

    it('poll keeps the old doc, sets loadError once, refuses writes, then adopts a fixed file', async () => {
      const { disk, session: s, changes } = rig('a.yaml', 'a: 1', strict);
      await s.load();
      disk.put('a.yaml', '!broken');
      await s.poll();
      expect(s.current()).toBe('a: 1');
      expect(s.snapshot().loadError).toContain('bad yaml');
      const notified = changes.length;
      await s.poll(); // persistently broken: retried, no new notification
      expect(changes.length).toBe(notified);

      s.edit('a: 9', 'commit');
      await settle();
      expect(disk.writes).toEqual([]);
      expect(disk.text('a.yaml')).toBe('!broken');

      // The refused edit left the doc dirty, so the fixed file raises the banner; reload adopts it.
      disk.put('a.yaml', 'a: 2');
      await s.poll();
      expect(s.snapshot().phase).toBe('conflict');
      s.reload();
      expect(s.snapshot().loadError).toBeNull();
      expect(s.current()).toBe('a: 2');
      expect(disk.writes).toEqual([]);
    });

    it('a clean doc adopts the fixed file on the next poll and clears loadError', async () => {
      const { disk, session: s } = rig('a.yaml', 'a: 1', strict);
      await s.load();
      disk.put('a.yaml', '!broken');
      await s.poll();
      disk.put('a.yaml', 'a: 2');
      await s.poll();
      expect(s.snapshot().loadError).toBeNull();
      expect(s.current()).toBe('a: 2');
    });

    it('reload does not throw, keeps the conflict and the doc, and sets loadError', async () => {
      const { disk, session: s } = rig('a.yaml', 'a: 1', strict);
      await s.load();
      s.edit('a: 9', 'defer');
      disk.put('a.yaml', '!broken');
      await s.poll();
      expect(s.snapshot().phase).toBe('conflict');
      expect(() => s.reload()).not.toThrow();
      expect(s.current()).toBe('a: 9');
      expect(s.snapshot().phase).toBe('conflict');
      expect(s.snapshot().loadError).toContain('bad yaml');
      await s.dispose();
      expect(disk.writes).toEqual([]);
    });
  });
});

describe('SyncedFileSession, an edit that did not reach the disk', () => {
  function ledger() {
    const unsaved = new UnsavedList();
    let expire = () => {};
    const files = new OpenFiles(unsaved, () => new Promise((resolve) => (expire = resolve)));
    return { unsaved, files, expire: () => expire() };
  }
  type Ledger = ReturnType<typeof ledger>;
  const strict = {
    parse: (text: string) => {
      if (text.startsWith('!')) throw new Error('bad yaml');
      return text;
    },
  };

  function open(disk: FakeDisk, { files }: Ledger, extra: Partial<SyncedFileOptions<string>> = {}) {
    const timers = new ManualTimers();
    const made = new SyncedFileSession('a.yaml', disk, timers, { ...options, ...extra }, () => {}, files);
    return { session: made, timers };
  }

  async function rigged(extra: Partial<SyncedFileOptions<string>> = {}) {
    const disk = new FakeDisk();
    disk.put('a.yaml', 'a: 1');
    const book = ledger();
    const made = open(disk, book, extra);
    await made.session.load();
    return { disk, book, ...made };
  }

  const names = (book: Ledger) => book.unsaved.entries().map((entry) => entry.key);

  function breakWrites(disk: FakeDisk): () => void {
    const write = disk.write;
    disk.write = async () => {
      throw new Error('read-only');
    };
    return () => {
      disk.write = write;
    };
  }

  it('lists the file from a failed write until a write lands', async () => {
    const { disk, book, session: s } = await rigged();
    const mend = breakWrites(disk);
    s.edit('a: 3', 'commit');
    await settle();
    expect(names(book)).toEqual(['file:a.yaml']);
    mend();
    s.request('commit');
    await settle();
    expect(names(book)).toEqual([]);
  });

  it('lists an edit made while the disk text does not parse, until a reload', async () => {
    const { disk, book, session: s } = await rigged(strict);
    disk.put('a.yaml', '!broken');
    await s.poll();
    expect(names(book)).toEqual([]);
    s.edit('a: 9', 'commit');
    await settle();
    expect(names(book)).toEqual(['file:a.yaml']);
    disk.put('a.yaml', 'a: 2');
    await s.poll();
    s.reload();
    expect(names(book)).toEqual([]);
  });

  it('lists an open conflict until a reload, and a keepMine that fails stays listed', async () => {
    const { disk, book, session: s } = await rigged();
    disk.put('a.yaml', 'a: 2');
    s.edit('a: 9', 'commit');
    await settle();
    expect(s.snapshot().phase).toBe('conflict');
    expect(names(book)).toEqual(['file:a.yaml']);
    s.reload();
    expect(names(book)).toEqual([]);

    disk.put('a.yaml', 'a: 4');
    s.edit('a: 9', 'commit');
    await settle();
    s.keepMine();
    await settle();
    expect(names(book)).toEqual([]);
    breakWrites(disk);
    s.edit('a: 10', 'commit');
    await settle();
    disk.put('a.yaml', 'a: 3');
    await s.poll();
    expect(s.snapshot().phase).toBe('conflict');
    expect(names(book)).toEqual(['file:a.yaml']);
  });

  it('keeps the text a closed session could not write, and shows it again', async () => {
    const { disk, book, session: s } = await rigged();
    const mend = breakWrites(disk);
    s.edit('a: 3', 'commit');
    await settle();
    expect(await s.dispose()).toBe(false);
    expect(names(book)).toEqual(['file:a.yaml']);
    expect(book.files.kept().map((k) => k.path)).toEqual(['a.yaml']);

    mend();
    const { session: again } = open(disk, book);
    await again.load();
    await settle();
    expect(again.current()).toBe('a: 3');
    expect(again.snapshot().phase).toBe('dirty');
    expect(again.snapshot().writeError).toContain('read-only');
    expect(book.files.kept()).toEqual([]);
    expect(names(book)).toEqual(['file:a.yaml']);
    expect(disk.text('a.yaml')).toBe('a: 1');
    expect(await again.dispose()).toBe(true);
    expect(disk.text('a.yaml')).toBe('a: 3');
    expect(names(book)).toEqual([]);
  });

  it('raises the banner over a kept text when the disk moved', async () => {
    const { disk, book, session: s } = await rigged();
    const mend = breakWrites(disk);
    s.edit('a: 3', 'commit');
    await s.dispose();
    mend();
    disk.put('a.yaml', 'a: 2');
    const { session: again } = open(disk, book);
    await again.load();
    expect(again.current()).toBe('a: 3');
    expect(again.snapshot().phase).toBe('conflict');
    expect(names(book)).toEqual(['file:a.yaml']);
  });

  it('waits for the close of the same path before opening it', async () => {
    const { disk, book, session: s } = await rigged();
    let fail = () => {};
    disk.write = () => new Promise((_, reject) => (fail = () => reject(new Error('read-only'))));
    s.edit('a: 3', 'commit');
    await settle();
    const closing = s.dispose();
    const { session: again } = open(disk, book);
    const loading = again.load();
    await settle();
    fail();
    await settle();
    fail();
    await Promise.all([closing, loading]);
    expect(again.current()).toBe('a: 3');
  });

  it('writes a pending throttled edit on flushAll', async () => {
    const { disk, book, session: s } = await rigged();
    s.edit('a: 3', 'commit');
    await settle();
    s.edit('a: 4', 'throttle');
    await book.files.flushAll();
    expect(disk.text('a.yaml')).toBe('a: 4');
    expect(names(book)).toEqual([]);
  });

  it('lists a write that outlasts flushAll, until it lands', async () => {
    const { disk, book, session: s } = await rigged();
    disk.hold();
    s.edit('a: 3', 'commit');
    const flushed = book.files.flushAll();
    await settle();
    book.expire();
    await flushed;
    expect(names(book)).toEqual(['file:a.yaml']);
    disk.open();
    await settle();
    expect(names(book)).toEqual([]);
  });

  it('writes nothing once discarded, though the disk recovered', async () => {
    let discarded = 0;
    const { disk, book, session: s } = await rigged({ onDiscarded: () => (discarded += 1) });
    const mend = breakWrites(disk);
    s.edit('a: 3', 'commit');
    await settle();
    mend();
    await book.unsaved.entries()[0].discard();
    await book.files.flushAll();
    await s.dispose();
    expect(disk.text('a.yaml')).toBe('a: 1');
    expect(names(book)).toEqual([]);
    expect(book.files.kept()).toEqual([]);
    expect(discarded).toBe(1);
  });

  it('drops a kept text that is discarded', async () => {
    const { disk, book, session: s } = await rigged();
    const mend = breakWrites(disk);
    s.edit('a: 3', 'commit');
    await s.dispose();
    mend();
    await book.unsaved.entries()[0].discard();
    const { session: again } = open(disk, book);
    await again.load();
    expect(again.current()).toBe('a: 1');
    expect(names(book)).toEqual([]);
  });
});

describe('SyncedFileSession, leaving under a conflict', () => {
  async function conflicted() {
    const disk = new FakeDisk();
    disk.put('a.yaml', 'a: 1');
    const unsaved = new UnsavedList();
    const files = new OpenFiles(unsaved);
    const open = () => new SyncedFileSession('a.yaml', disk, new ManualTimers(), options, () => {}, files);
    const s = open();
    await s.load();
    disk.put('a.yaml', 'a: 2');
    s.edit('a: 9', 'defer');
    return { disk, unsaved, s, open };
  }

  it('keeps a conflict first met by the closing write, and shows it again', async () => {
    const { disk, unsaved, s, open } = await conflicted();
    expect(await s.dispose()).toBe(false);
    expect(unsaved.entries().map((entry) => entry.label)).toEqual(['a.yaml']);
    const again = open();
    await again.load();
    expect(again.current()).toBe('a: 9');
    expect(again.snapshot().phase).toBe('conflict');
    expect(again.snapshot().writeError).toBeNull();
    expect(disk.writes).toEqual([]);
  });

  it('a discard leaves the disk text alone', async () => {
    const { disk, unsaved, s } = await conflicted();
    await s.poll();
    await unsaved.entries()[0].discard();
    await s.dispose();
    expect(unsaved.entries()).toEqual([]);
    expect(disk.text('a.yaml')).toBe('a: 2');
    expect(disk.writes).toEqual([]);
  });
});

describe('SyncedFileSession, what flush answers', () => {
  it('lands, is held by a conflict or an unreadable disk text, or fails', async () => {
    const strict = {
      parse: (text: string) => {
        if (text.startsWith('!')) throw new Error('bad yaml');
        return text;
      },
    };
    const clean = rig();
    await clean.session.load();
    expect(await clean.session.flush()).toBe('landed');

    const conflict = rig();
    await conflict.session.load();
    conflict.disk.put('a.yaml', 'a: 2');
    conflict.session.edit('a: 9', 'defer');
    expect(await conflict.session.flush()).toBe('held');

    const broken = rig('a.yaml', 'a: 1', strict);
    await broken.session.load();
    broken.disk.put('a.yaml', '!broken');
    await broken.session.poll();
    broken.session.edit('a: 9', 'defer');
    expect(await broken.session.flush()).toBe('held');

    const refused = rig();
    await refused.session.load();
    refused.disk.write = async () => {
      throw new Error('read-only');
    };
    refused.session.edit('a: 9', 'defer');
    expect(await refused.session.flush()).toBe('failed');
  });

  it('writes an edit that arrived during its write before it answers', async () => {
    const { disk, session: s } = rig();
    await s.load();
    disk.hold();
    s.edit('a: 3', 'defer');
    const answer = s.flush();
    await settle();
    s.edit('a: 4', 'defer');
    disk.open();
    expect(await answer).toBe('landed');
    expect(disk.text('a.yaml')).toBe('a: 4');
  });
});

describe('SyncedFileSession, undo', () => {
  const text = '# bullets\nbullets:\n  - a\n  - b\n';

  it('takes back one gesture, byte for byte', async () => {
    const { disk, session: s } = rig('a.yaml', text);
    await s.load();
    s.edit('one', 'throttle');
    s.edit('two', 'commit');
    await settle();
    expect(s.snapshot().canUndo).toBe(true);
    expect(s.undo()).toBe(true);
    await s.flush();
    expect(disk.text('a.yaml')).toBe(text);
    expect(s.undo()).toBe(false);
  });

  it('keeps no step for a gesture that ended where it began', async () => {
    const { session: s } = rig();
    await s.load();
    s.edit('a: 2', 'throttle');
    s.edit('a: 1', 'throttle');
    s.request('commit');
    expect(s.snapshot().canUndo).toBe(false);
  });

  it('writes nothing during a conflict, and a reload clears it', async () => {
    const { disk, session: s } = rig();
    await s.load();
    disk.put('a.yaml', 'a: 2');
    s.edit('a: 9', 'commit');
    await settle();
    s.undo();
    await settle();
    expect(disk.writes).toEqual([]);
    s.reload();
    expect(s.snapshot().canUndo).toBe(false);
    expect(s.undo()).toBe(false);
  });
});
