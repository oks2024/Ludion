// The code panel's open file, from the disk read to the disk write — pure, one session per file. A
// session that was disposed touches neither the editor nor the panel again, so a late check or save
// cannot reach the file opened after it.

import { draftKey, type DraftStore } from './drafts';
import { initialSyncState, reduce, type SyncEvent, type SyncPhase, type SyncState } from './fileSync';
import { readStamped, type FileIo, type Stamped } from './syncedFile';

export interface CodeSnapshot {
  readonly loaded: boolean;
  readonly phase: SyncPhase;
  readonly saveError: string | null;
}

export const LOADING: CodeSnapshot = { loaded: false, phase: 'clean', saveError: null };

type Eol = '\n' | '\r\n';

/** The line end most of the file uses. */
function eolOf(text: string): Eol {
  const crlf = text.split('\r\n').length - 1;
  return crlf * 2 > text.split('\n').length - 1 ? '\r\n' : '\n';
}

const toEditor = (text: string): string => text.replace(/\r\n?/g, '\n');

export class CodeSession {
  private sync: SyncState = initialSyncState;
  private doc: string | null = null;
  private eol: Eol = '\n';
  private saveError: string | null = null;
  private saves = 0;
  private disposed = false;
  private unlisten: () => void = () => {};

  private readonly path: string;
  private readonly io: FileIo;
  private readonly drafts: DraftStore;
  /** Replaces the editor's text with the disk's, not as a user edit. */
  private readonly replaceDoc: (text: string) => void;
  private readonly onChange: (snapshot: CodeSnapshot) => void;

  constructor(
    path: string,
    io: FileIo,
    drafts: DraftStore,
    replaceDoc: (text: string) => void,
    onChange: (snapshot: CodeSnapshot) => void,
  ) {
    this.path = path;
    this.io = io;
    this.drafts = drafts;
    this.replaceDoc = replaceDoc;
    this.onChange = onChange;
  }

  /** The editor's text, or `null` until loaded. */
  text(): string | null {
    return this.doc;
  }

  /** Opens the draft if there is one, else the disk. `fallback` is shown when the disk cannot be
   *  read; with no baseline, a later poll adopts the file. */
  async load(fallback: string): Promise<void> {
    this.unlisten = this.drafts.onDiscard((key) => {
      if (key === draftKey(this.path)) {
        void this.revert();
      }
    });
    await this.drafts.idle(this.path);
    let disk: Stamped | null = null;
    try {
      disk = await readStamped(this.io, this.path);
    } catch {
      // A failed read adopts nothing.
    }
    if (this.disposed) {
      return;
    }
    this.eol = eolOf(disk?.text ?? fallback);
    const draft = this.drafts.get(this.path);
    if (draft === undefined) {
      this.doc = toEditor(disk?.text ?? fallback);
      if (disk !== null) {
        this.apply({ type: 'loaded', mtime: disk.mtimeMs });
      }
    } else {
      this.doc = draft.text;
      this.sync = { phase: 'dirty', baselineMtime: draft.baseMtime, incoming: null };
      if (disk !== null) {
        this.apply({ type: 'externalChange', mtime: disk.mtimeMs, content: disk.text });
      }
    }
    this.notify();
  }

  edit(text: string): void {
    if (this.disposed) {
      return;
    }
    this.doc = text;
    this.drafts.edit(this.path, text, this.sync.baselineMtime);
    const before = this.sync;
    this.apply({ type: 'edit' });
    if (before !== this.sync) {
      this.notify();
    }
  }

  /** Writes nothing over a disk that moved, or under the conflict banner: only "Keep mine" clears
   *  the way. */
  async save(): Promise<void> {
    if (this.disposed || this.doc === null || this.sync.phase === 'clean' || this.sync.phase === 'conflict') {
      return;
    }
    const text = this.eol === '\n' ? this.doc : this.doc.replace(/\n/g, this.eol);
    const revision = this.drafts.get(this.path)?.revision;
    this.saves += 1;
    try {
      await this.drafts.save(this.path, () => this.write(text, revision));
    } catch (e) {
      this.saveError = String(e);
    } finally {
      this.saves += 1;
    }
    this.notify();
  }

  /** The write itself, run after the earlier writes of this file: `null` when held back. */
  private async write(text: string, revision: number | undefined): Promise<{ readonly mtimeMs: number } | null> {
    if (this.sync.phase === 'conflict') {
      return null;
    }
    const stat = await this.io.stat(this.path);
    if (stat.mtimeMs !== this.sync.baselineMtime) {
      const disk = await readStamped(this.io, this.path);
      this.saveError = null;
      // A panel that has moved on leaves the draft to raise the banner when it is opened again.
      if (!this.disposed) {
        this.apply({ type: 'externalChange', mtime: disk.mtimeMs, content: disk.text });
      }
      return null;
    }
    const written = await this.io.write(this.path, text);
    this.saveError = null;
    // Adopted here, so that a queued save compares against this write's stamp.
    const draft = this.drafts.get(this.path);
    this.apply({
      type: 'save',
      mtime: written.mtimeMs,
      changedSince: draft !== undefined && draft.revision !== revision,
    });
    return written;
  }

  /** One change-poll tick. */
  async poll(): Promise<void> {
    if (this.disposed || this.doc === null || this.drafts.writing(this.path)) {
      return;
    }
    const saves = this.saves;
    try {
      const stat = await this.io.stat(this.path);
      if (stat.mtimeMs === this.sync.baselineMtime) {
        return;
      }
      const disk = await readStamped(this.io, this.path);
      // A read that straddled a save may carry the text the save replaced.
      if (this.disposed || saves !== this.saves) {
        return;
      }
      this.apply({ type: 'externalChange', mtime: disk.mtimeMs, content: disk.text });
      this.notify();
    } catch {
      // A file that vanished or is locked — a later poll recovers.
    }
  }

  /** Banner "Reload". Refused during a write, which would land over the reloaded text. */
  reload(): void {
    if (!this.drafts.writing(this.path)) {
      this.apply({ type: 'reload' });
      this.notify();
    }
  }

  /** Banner "Keep mine". */
  keepMine(): void {
    if (this.sync.incoming !== null) {
      this.eol = eolOf(this.sync.incoming.content);
    }
    this.apply({ type: 'keepMine' });
    this.drafts.rebase(this.path, this.sync.baselineMtime);
    this.notify();
  }

  dispose(): void {
    this.disposed = true;
    this.unlisten();
  }

  /** The draft was discarded: show the disk. Clean at once, so no save can write the dropped text. */
  private async revert(): Promise<void> {
    this.saveError = null;
    this.sync = initialSyncState;
    this.notify();
    await this.drafts.idle(this.path);
    this.sync = initialSyncState;
    await this.poll();
  }

  private apply(event: SyncEvent): void {
    const { state, effect } = reduce(this.sync, event);
    this.sync = state;
    if (effect.type === 'setContent') {
      this.eol = eolOf(effect.content);
      this.doc = toEditor(effect.content);
      this.saveError = null;
      this.drafts.drop(this.path);
      this.replaceDoc(this.doc);
    }
  }

  private notify(): void {
    if (!this.disposed) {
      this.onChange({ loaded: this.doc !== null, phase: this.sync.phase, saveError: this.saveError });
    }
  }
}
