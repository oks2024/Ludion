// The synced-file session: one open document bound to one path, from the disk read to the disk write —
// pure (no React, no DOM, no Tauri), so the whole policy is unit-tested (syncedFile.test.ts) and
// `useSyncedFile.ts` only wires a timer, an interval and the host's file calls to it.
//
// It drives the settled save/watch reducer (`fileSync.ts`) and the write throttle (`voxel/save.ts`)
// for the four editors that own a parsed document (voxel, sculpt, recipe, pattern); the code panel's
// document lives in CodeMirror and keeps using the reducer on its own.
//
// THE RULES, the first four of which were once bugs in a hand-copied hook:
//
//   1. THE PATH IS BOUND AT CONSTRUCTION. A document switch disposes this session and builds another,
//      so a pending write can only ever reach the file it was edited for.
//   2. DISPOSE FLUSHES. A view switch or a document switch writes a pending dirty edit instead of
//      stranding it on a timer that is about to be cleared. An exit runs no cleanup, so it flushes
//      every session first (`openFiles.ts`). Only `abandon` ends a session without writing.
//   3. A WRITE STATS FIRST. The poll runs once a second; a human can nudge a field in between an
//      agent's terminal edit and the next poll. When the disk's mtime is not the acknowledged baseline
//      the write is not made: the disk text is read and fed to the reducer as an external change,
//      which raises the conflict banner while the local edits are dirty.
//   4. A CONFLICT HOLDS THE WRITE, and a dispose under a conflict writes nothing. Auto-writing through
//      the banner would silently drop one side's edit, the one outcome the reducer exists to prevent;
//      `keepMine` (adopt the incoming mtime, keep the local text) then writes, `reload` discards.
//      So does a disk text that fails to parse (`loadError`). Accepted edge: a conflict first
//      detected by the dispose flush is dropped silently, as the session is already disposed and
//      has no one to notify.
//   5. A FAILED WRITE IS NEVER DROPPED. Unsaved text with a write or load error is listed in
//      `unsavedList` until it lands, is reloaded over or is discarded. A session that ends in that
//      state leaves the text with `openFiles`, and the next session of the path opens with it. A
//      conflict with no such error is not listed. A host write slower than an exit's flush limit can
//      still land after its text was discarded.
//
// Writes are serialised: a flush waits for the one in flight, then re-checks the phase. An edit that
// lands while a write is in flight keeps the document dirty once the write's `save` is applied.

import { initialSyncState, reduce, type SyncEvent, type SyncPhase, type SyncState } from './fileSync';
import { writeAction } from '../voxel/save';
import type { UnsavedEntry } from '../../shell/unsaved';
import { draftKey } from './drafts';
import type { KeptText, OpenFiles } from './openFiles';

/** How a caller wants its edit to reach the disk. See `voxel/save.ts` for why the painter and the
 *  sliders answer this differently. */
export type WriteMode =
  /** Update the working document only — the caller commits later (a stroke in progress). */
  | 'defer'
  /** Write if the throttle allows, otherwise schedule a trailing write (a slider or palette drag). */
  | 'throttle'
  /** Write now: a pointer release, an undo, a single click. */
  | 'commit';

export interface FileIo {
  read(path: string): Promise<string>;
  stat(path: string): Promise<{ readonly mtimeMs: number }>;
  /** Resolves with the written file's mtime — adopted as the new baseline, never stat-ed after. */
  write(path: string, text: string): Promise<{ readonly mtimeMs: number }>;
}

export interface Stamped {
  readonly text: string;
  readonly mtimeMs: number;
}

const STAMP_ATTEMPTS = 3;

/** The text with the time stamp it was written at: read between two equal stamps, so a write that
 *  lands mid-read cannot pair old text with a new stamp. Rejects for a file that will not hold still. */
export async function readStamped(io: Pick<FileIo, 'read' | 'stat'>, path: string): Promise<Stamped> {
  let before = (await io.stat(path)).mtimeMs;
  for (let attempt = 0; attempt < STAMP_ATTEMPTS; attempt += 1) {
    const text = await io.read(path);
    const after = (await io.stat(path)).mtimeMs;
    if (after === before) {
      return { text, mtimeMs: after };
    }
    before = after;
  }
  throw new Error(`${path} kept changing while it was read`);
}

/** The clock and timers, injected so the session never touches `window` or `performance`. */
export interface Timers {
  now(): number;
  set(fn: () => void, ms: number): number;
  clear(id: number): void;
}

export interface SyncedFileOptions<D> {
  /** May throw: a throw means the text is not adoptable. The session then keeps its document and
   *  baseline, sets `loadError`, and refuses writes until a parsable disk state is adopted. */
  parse(text: string): D;
  /** The document as the file text. */
  source(doc: D): string;
  /** Runs after each successful write, awaited by `flush`; a throw is the caller's to report and
   *  never marks the write failed. */
  afterWrite?(path: string): Promise<void> | void;
  /** The working document was replaced from the disk (a load is not one): the caller's undo history
   *  and gesture state no longer describe it. */
  onReplaced?(): void;
  /** The edit was discarded and this session is over: the owner opens the file afresh. */
  onDiscarded?(): void;
}

export interface SyncedFileSnapshot<D> {
  readonly doc: D | null;
  readonly phase: SyncPhase;
  readonly loadError: string | null;
  readonly writeError: string | null;
  /** Bumped whenever the DISK content changed (a load, an adopted external change, our own save). */
  readonly savedRevision: number;
}

export const EMPTY_SNAPSHOT: SyncedFileSnapshot<never> = {
  doc: null,
  phase: 'clean',
  loadError: null,
  writeError: null,
  savedRevision: 0,
};

export class SyncedFileSession<D> {
  private doc: D | null = null;
  private sync: SyncState = initialSyncState;
  private loadError: string | null = null;
  private writeError: string | null = null;
  private savedRevision = 0;
  private lastWrite: number | null = null;
  private trailing: number | null = null;
  private writing = 0;
  private tail: Promise<void> = Promise.resolve();
  private editRevision = 0;
  private disposed = false;
  private abandoned = false;
  private listed = false;
  /** The text this session left with `files` when it ended. */
  private left: KeptText | null = null;
  private readonly entry: UnsavedEntry;
  private readonly files: OpenFiles | null;

  private readonly path: string;
  private readonly io: FileIo;
  private readonly timers: Timers;
  private readonly options: SyncedFileOptions<D>;
  private readonly onChange: (snapshot: SyncedFileSnapshot<D>) => void;

  constructor(
    path: string,
    io: FileIo,
    timers: Timers,
    options: SyncedFileOptions<D>,
    onChange: (snapshot: SyncedFileSnapshot<D>) => void,
    files: OpenFiles | null = null,
  ) {
    this.path = path;
    this.io = io;
    this.timers = timers;
    this.options = options;
    this.onChange = onChange;
    this.files = files;
    this.entry = {
      key: `file:${draftKey(path)}`,
      label: path,
      discard: () => {
        this.abandon();
        this.options.onDiscarded?.();
      },
    };
    files?.add(this);
  }

  /** The working document, synchronously — several pointer events can arrive before a re-render, and
   *  each edit must build on the last. */
  current(): D | null {
    return this.doc;
  }

  snapshot(): SyncedFileSnapshot<D> {
    return {
      doc: this.doc,
      phase: this.sync.phase,
      loadError: this.loadError,
      writeError: this.writeError,
      savedRevision: this.savedRevision,
    };
  }

  /** Reads the file and adopts its mtime as the baseline, or opens the text kept for this path. */
  async load(): Promise<void> {
    await this.files?.closing(this.path);
    if (this.disposed) {
      return;
    }
    const kept = this.files?.keptFor(this.path);
    if (kept !== undefined) {
      await this.reopen(kept);
      return;
    }
    try {
      const { text, mtimeMs } = await readStamped(this.io, this.path);
      if (this.disposed) {
        return;
      }
      this.doc = this.options.parse(text);
      this.apply({ type: 'loaded', mtime: mtimeMs });
      this.savedRevision += 1;
    } catch (err) {
      if (this.disposed) {
        return;
      }
      this.loadError = String(err);
    }
    this.notify();
  }

  /** The working document becomes `next`; the disk follows per `mode`. */
  edit(next: D, mode: WriteMode): void {
    if (this.disposed || this.doc === null) {
      return;
    }
    this.doc = next;
    this.editRevision += 1;
    this.apply({ type: 'edit' });
    this.schedule(mode);
    this.notify();
  }

  /** An edit that changed nothing: a `commit` still flushes, because the gesture it ends may have
   *  deferred earlier changes. */
  request(mode: WriteMode): void {
    if (!this.disposed) {
      this.schedule(mode);
    }
  }

  /** Writes the working text now and resolves once it has landed (or been held or refused). */
  flush(): Promise<void> {
    this.cancelTrailing();
    this.writing += 1;
    const run = this.tail.then(() => this.writeOnce()).finally(() => {
      this.writing -= 1;
    });
    this.tail = run.catch(() => undefined);
    return run;
  }

  /** One change-poll tick: an external mtime is read and handed to the reducer. Skipped while a write
   *  is in flight or scheduled — reading mid-write would hand the reducer an mtime we are about to
   *  supersede, and the working text is already ahead of the disk by construction. */
  async poll(): Promise<void> {
    if (!this.pollable()) {
      return;
    }
    try {
      const stat = await this.io.stat(this.path);
      if (stat.mtimeMs === this.sync.baselineMtime) {
        return;
      }
      const disk = await readStamped(this.io, this.path);
      if (!this.pollable()) {
        return;
      }
      if (this.apply({ type: 'externalChange', mtime: disk.mtimeMs, content: disk.text })) {
        this.notify();
      }
    } catch {
      // A file that vanished mid-edit is the readout's story to tell, not the poll's.
    }
  }

  /** Banner "Reload": discard local edits, take the disk. */
  reload(): void {
    this.apply({ type: 'reload' });
    this.notify();
  }

  /** Banner "Keep mine": keep local edits and write them (last-writer-wins, the settled policy). The
   *  explicit overwrite also clears a parse failure of the disk text it replaces. */
  keepMine(): void {
    this.loadError = null;
    this.apply({ type: 'keepMine' });
    this.schedule('commit');
    this.notify();
  }

  /** Ends the session: no further `onChange`, late results ignored — but a pending dirty edit is
   *  still written, to this session's own path. Resolves to whether the last text reached the disk;
   *  one that failed to is kept. */
  dispose(): Promise<boolean> {
    this.disposed = true;
    const closed = this.flush().then(() => {
      if (this.abandoned) {
        return true;
      }
      this.keepUnsettled();
      return this.sync.phase === 'clean';
    });
    this.files?.close(this, this.path, closed);
    return closed;
  }

  /** Ends the session without writing, and forgets its edit. */
  abandon(): void {
    this.abandoned = true;
    this.disposed = true;
    this.cancelTrailing();
    this.unlist();
    if (this.left !== null) {
      this.files?.forget(this.left);
    }
  }

  /** An exit stopped waiting for this write: until it lands, the edit counts as not written. */
  stalled(): void {
    if (this.sync.phase !== 'clean' && this.writeError === null) {
      this.writeError = `could not write ${this.path}: the write did not finish`;
      this.notify();
    }
  }

  lists(entry: UnsavedEntry): boolean {
    return !this.disposed && entry === this.entry;
  }

  private async reopen(kept: KeptText): Promise<void> {
    let disk: Stamped | null = null;
    try {
      disk = await readStamped(this.io, this.path);
    } catch {
      // The kept text is shown either way; a later poll compares the disk.
    }
    if (this.disposed) {
      return;
    }
    try {
      this.doc = this.options.parse(kept.text);
    } catch (err) {
      this.loadError = `could not parse the unsaved text of ${this.path}: ${String(err)}`;
      this.notify();
      return;
    }
    this.sync = { phase: 'dirty', baselineMtime: kept.baseMtime, incoming: null };
    this.writeError = kept.error;
    this.savedRevision += 1;
    if (disk !== null) {
      this.apply({ type: 'externalChange', mtime: disk.mtimeMs, content: disk.text });
    }
    // Listed by this session before the kept record goes, so the file never drops off the list.
    this.files?.release(kept);
    this.notify();
  }

  private unsettled(): boolean {
    return this.sync.phase !== 'clean' && (this.writeError !== null || this.loadError !== null);
  }

  private publish(): void {
    if (this.abandoned || this.files === null) {
      return;
    }
    if (this.unsettled()) {
      this.listed = true;
      this.files.unsaved.set(this.entry);
    } else {
      this.unlist();
    }
  }

  /** Only an entry this session set: another of the same path may be listed by someone else. */
  private unlist(): void {
    if (this.listed) {
      this.listed = false;
      this.files?.unsaved.delete(this.entry.key);
    }
  }

  private keepUnsettled(): void {
    if (this.files === null || this.doc === null || !this.unsettled()) {
      this.unlist();
      return;
    }
    this.left = {
      path: this.path,
      text: this.options.source(this.doc),
      baseMtime: this.sync.baselineMtime,
      error: this.writeError ?? this.loadError ?? '',
    };
    this.listed = false;
    this.files.keep(this.left);
  }

  private pollable(): boolean {
    return !this.disposed && this.doc !== null && this.writing === 0 && this.trailing === null;
  }

  /** Feeds the reducer. A disk text that does not parse is not adopted: the baseline, phase and
   *  document stay as they were and `loadError` is set. Returns whether anything observable changed
   *  (a repeat of the same parse failure is not a change). */
  private apply(event: SyncEvent): boolean {
    const { state, effect } = reduce(this.sync, event);
    if (effect.type === 'setContent') {
      let parsed: D;
      try {
        parsed = this.options.parse(effect.content);
      } catch (err) {
        const message = `could not parse ${this.path}: ${String(err)}`;
        const changed = this.loadError !== message;
        this.loadError = message;
        return changed;
      }
      this.sync = state;
      this.doc = parsed;
      this.loadError = null;
      this.writeError = null;
      this.savedRevision += 1;
      this.options.onReplaced?.();
      return true;
    }
    this.sync = state;
    return true;
  }

  private cancelTrailing(): void {
    if (this.trailing !== null) {
      this.timers.clear(this.trailing);
      this.trailing = null;
    }
  }

  private schedule(mode: WriteMode): void {
    if (mode === 'defer') {
      return;
    }
    const action = writeAction(this.lastWrite, this.timers.now(), mode === 'commit');
    if (action.kind === 'write') {
      void this.flush();
      return;
    }
    if (this.trailing === null) {
      this.trailing = this.timers.set(() => {
        this.trailing = null;
        void this.flush();
      }, action.afterMs);
    }
  }

  private notify(): void {
    this.publish();
    if (!this.disposed) {
      this.onChange(this.snapshot());
    }
  }

  private async writeOnce(): Promise<void> {
    if (this.abandoned || this.doc === null || this.sync.phase !== 'dirty' || this.loadError !== null) {
      return;
    }
    const path = this.path;
    try {
      const disk = await this.io.stat(path);
      if (disk.mtimeMs !== this.sync.baselineMtime) {
        // Somebody wrote the file since we last saw it: hold the write behind the banner.
        const moved = await readStamped(this.io, path);
        this.apply({ type: 'externalChange', mtime: moved.mtimeMs, content: moved.text });
        this.notify();
        return;
      }
      // Re-read after the awaits: an edit may have landed while the stat was in flight.
      const doc = this.doc;
      if (this.abandoned || doc === null || this.sync.phase !== 'dirty') {
        return;
      }
      const revision = this.editRevision;
      this.lastWrite = this.timers.now();
      const written = await this.io.write(path, this.options.source(doc));
      this.apply({ type: 'save', mtime: written.mtimeMs, changedSince: this.editRevision !== revision });
      this.savedRevision += 1;
      this.writeError = null;
    } catch (err) {
      this.writeError = `could not write ${path}: ${String(err)}`;
      this.notify();
      return;
    }
    this.notify();
    try {
      await this.options.afterWrite?.(path);
    } catch {
      // The caller reports its own follow-up's failure; the write itself landed.
    }
  }
}
