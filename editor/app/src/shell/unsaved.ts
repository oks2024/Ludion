// What the editor holds that is not on disk, listed where a question about losing it can read it.
// Each owner adds its entry and keeps it current; nothing here writes.

export interface UnsavedEntry {
  readonly key: string;
  /** What a question names: the file. */
  readonly label: string;
  /** Throws the edit away, never writes. */
  discard(): void | Promise<void>;
}

export class UnsavedList {
  private readonly byKey = new Map<string, UnsavedEntry>();
  private sorted: readonly UnsavedEntry[] = [];
  private readonly listeners = new Set<() => void>();

  /** Adds, or replaces the entry with the same key. */
  set(entry: UnsavedEntry): void {
    if (this.byKey.get(entry.key) !== entry) {
      this.byKey.set(entry.key, entry);
      this.changed();
    }
  }

  delete(key: string): void {
    if (this.byKey.delete(key)) {
      this.changed();
    }
  }

  /** By label, then key; the same array until a change. */
  entries(): readonly UnsavedEntry[] {
    return this.sorted;
  }

  subscribe(fn: () => void): () => void {
    this.listeners.add(fn);
    return () => {
      this.listeners.delete(fn);
    };
  }

  private changed(): void {
    this.sorted = [...this.byKey.values()].sort((a, b) => compare(a.label, b.label) || compare(a.key, b.key));
    for (const listener of this.listeners) {
      listener();
    }
  }
}

function compare(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0;
}

/** The app's one instance. */
export const unsavedList = new UnsavedList();
