// The synced documents as a whole: the sessions still able to write, which an exit flushes, and the
// texts that never reached the disk after their view was gone. Both are listed in `unsavedList`.

import { unsavedList, type UnsavedEntry, type UnsavedList } from '../../shell/unsaved';
import { draftKey } from './drafts';

/** How long an exit waits for the writes before it asks about what is left. */
const FLUSH_LIMIT_MS = 3000;

export interface OpenSession {
  flush(): Promise<unknown>;
  /** The flush did not finish in time. */
  stalled(): void;
  /** Whether `entry` is the one this session lists while still open. */
  lists(entry: UnsavedEntry): boolean;
}

/** A text no session holds any more. */
export interface KeptText {
  readonly path: string;
  readonly text: string;
  /** The disk stamp the text was edited on top of. */
  readonly baseMtime: number | null;
  /** Why it never reached the disk. */
  readonly error: string;
}

export class OpenFiles {
  private readonly sessions = new Set<OpenSession>();
  private readonly closes = new Map<string, Promise<unknown>>();
  private readonly texts = new Map<string, KeptText>();
  private readonly listeners = new Set<() => void>();
  private keptList: readonly KeptText[] = [];

  readonly unsaved: UnsavedList;
  private readonly sleep: (ms: number) => Promise<void>;

  constructor(
    unsaved: UnsavedList,
    sleep: (ms: number) => Promise<void> = (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
  ) {
    this.unsaved = unsaved;
    this.sleep = sleep;
  }

  add(session: OpenSession): void {
    this.sessions.add(session);
  }

  /** Forgets the session once `closed` settles; until then a flush still waits for it, and so does
   *  whoever opens the same path. */
  close(session: OpenSession, path: string, closed: Promise<unknown>): void {
    const key = draftKey(path);
    const settled: Promise<void> = closed
      .then(
        () => undefined,
        () => undefined,
      )
      .then(() => {
        this.sessions.delete(session);
        if (this.closes.get(key) === settled) {
          this.closes.delete(key);
        }
      });
    this.closes.set(key, settled);
  }

  /** The close of this path still under way, if any. */
  closing(path: string): Promise<unknown> | undefined {
    return this.closes.get(draftKey(path));
  }

  /** Whether the entry is a document some view has open, as opposed to a kept text. */
  isOpen = (entry: UnsavedEntry): boolean => [...this.sessions].some((session) => session.lists(entry));

  /** Writes what every session still owes the disk; resolves within `limitMs`, landed or not. */
  async flushAll(limitMs: number = FLUSH_LIMIT_MS): Promise<void> {
    const waiting = new Set(this.sessions);
    const flushes = [...waiting].map((session) =>
      session
        .flush()
        .catch(() => undefined)
        .then(() => {
          waiting.delete(session);
        }),
    );
    await Promise.race([Promise.all(flushes), this.sleep(limitMs)]);
    for (const session of waiting) {
      session.stalled();
    }
  }

  keep(kept: KeptText): void {
    const key = draftKey(kept.path);
    this.texts.set(key, kept);
    const entry: UnsavedEntry = {
      key: `file:${key}`,
      label: kept.path,
      discard: () => this.forget(kept),
    };
    this.unsaved.set(entry);
    this.changed();
  }

  keptFor(path: string): KeptText | undefined {
    return this.texts.get(draftKey(path));
  }

  /** Drops `kept`, unless a later text took its place. */
  forget(kept: KeptText): void {
    if (this.release(kept)) {
      this.unsaved.delete(`file:${draftKey(kept.path)}`);
    }
  }

  /** Hands `kept` to a session, which lists it from now on. */
  release(kept: KeptText): boolean {
    const key = draftKey(kept.path);
    if (this.texts.get(key) !== kept) {
      return false;
    }
    this.texts.delete(key);
    this.changed();
    return true;
  }

  /** The kept texts, by path; the same array until a change. */
  kept = (): readonly KeptText[] => this.keptList;

  subscribe = (fn: () => void): (() => void) => {
    this.listeners.add(fn);
    return () => {
      this.listeners.delete(fn);
    };
  };

  private changed(): void {
    this.keptList = [...this.texts.values()].sort((a, b) => a.path.localeCompare(b.path));
    for (const listener of this.listeners) {
      listener();
    }
  }
}

/** The app's one instance. */
export const openFiles = new OpenFiles(unsavedList);
