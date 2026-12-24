// The code panel's unsaved text, per file, held outside React so that no click, view change or
// disconnect drops it. A draft ends by being written, reloaded over, or discarded.

import { normalizePath } from '../../shell/projectDir';
import { unsavedList, type UnsavedEntry, type UnsavedList } from '../../shell/unsaved';

export interface Draft {
  readonly path: string;
  /** With `\n` line ends, as the editor holds it. */
  readonly text: string;
  /** The disk time stamp the text was edited on top of, or `null` when none was read. */
  readonly baseMtime: number | null;
  /** Changes with every edit, never reused: a save settles only the text it wrote. */
  readonly revision: number;
}

/** One key per file: separators folded, and case too for a drive-letter path. */
export function draftKey(path: string): string {
  const out = normalizePath(path);
  return /^[A-Za-z]:/.test(out) ? out.toLowerCase() : out;
}

export class DraftStore {
  private readonly drafts = new Map<string, { draft: Draft; readonly entry: UnsavedEntry }>();
  private readonly writes = new Map<string, Promise<void>>();
  private readonly listeners = new Set<() => void>();
  private readonly discardListeners = new Set<(key: string) => void>();
  private listed: readonly Draft[] = [];
  private revision = 0;
  private readonly unsaved: UnsavedList;

  constructor(unsaved: UnsavedList) {
    this.unsaved = unsaved;
  }

  get(path: string): Draft | undefined {
    return this.drafts.get(draftKey(path))?.draft;
  }

  /** By path; the same array until a change. */
  list = (): readonly Draft[] => this.listed;

  subscribe = (fn: () => void): (() => void) => {
    this.listeners.add(fn);
    return () => {
      this.listeners.delete(fn);
    };
  };

  onDiscard(fn: (key: string) => void): () => void {
    this.discardListeners.add(fn);
    return () => {
      this.discardListeners.delete(fn);
    };
  }

  edit(path: string, text: string, baseMtime: number | null): void {
    const key = draftKey(path);
    this.revision += 1;
    const draft: Draft = { path: normalizePath(path), text, baseMtime, revision: this.revision };
    const held = this.drafts.get(key);
    if (held !== undefined) {
      held.draft = draft;
      this.changed();
      return;
    }
    // A question that named an earlier draft of this file must not discard a later one.
    const entry: UnsavedEntry = {
      key: `draft:${key}`,
      label: draft.path,
      discard: () => {
        if (this.drafts.get(key)?.entry === entry) {
          this.discard(path);
        }
      },
    };
    this.drafts.set(key, { draft, entry });
    this.unsaved.set(entry);
    this.changed();
  }

  /** The draft now stands on the disk state stamped `baseMtime`. */
  rebase(path: string, baseMtime: number | null): void {
    const held = this.drafts.get(draftKey(path));
    if (held !== undefined) {
      held.draft = { ...held.draft, baseMtime };
      this.changed();
    }
  }

  drop(path: string): void {
    const key = draftKey(path);
    if (this.drafts.delete(key)) {
      this.unsaved.delete(`draft:${key}`);
      this.changed();
    }
  }

  discard(path: string): void {
    this.drop(path);
    for (const listener of this.discardListeners) {
      listener(draftKey(path));
    }
  }

  /** Runs `write`, which puts the draft's present text on disk, after the writes of this file already
   *  under way. The draft is settled whoever is still looking; a write that fails, or resolves `null`
   *  for held back, leaves it as it was. */
  save(path: string, write: () => Promise<{ readonly mtimeMs: number } | null>): Promise<void> {
    const key = draftKey(path);
    const revision = this.get(path)?.revision;
    const run = this.idle(path).then(async () => {
      const written = await write();
      if (written === null) {
        return;
      }
      if (this.get(path)?.revision === revision) {
        this.drop(path);
      } else {
        this.rebase(path, written.mtimeMs);
      }
    });
    const settled: Promise<void> = run
      .then(
        () => undefined,
        () => undefined,
      )
      .then(() => {
        if (this.writes.get(key) === settled) {
          this.writes.delete(key);
        }
      });
    this.writes.set(key, settled);
    return run;
  }

  writing(path: string): boolean {
    return this.writes.has(draftKey(path));
  }

  /** Resolves once no write of this file is under way. */
  idle(path: string): Promise<void> {
    return this.writes.get(draftKey(path)) ?? Promise.resolve();
  }

  private changed(): void {
    this.listed = [...this.drafts.values()].map((held) => held.draft).sort((a, b) => a.path.localeCompare(b.path));
    for (const listener of this.listeners) {
      listener();
    }
  }
}

/** The app's one instance. */
export const drafts = new DraftStore(unsavedList);
