// Adding, duplicating and deleting take several round trips, and the selection and the undo entry
// come at their end. One runs at a time; what would cross it (another of them, undo, save, Play)
// is dropped or waits.

export interface EditLock {
  readonly busy: () => boolean;
  readonly subscribe: (listener: () => void) => () => void;
  /** Runs `work` alone; does nothing while another edit runs. */
  readonly run: (work: () => Promise<void>) => Promise<void>;
  /** Resolves once no edit runs. */
  readonly idle: () => Promise<void>;
}

export function createEditLock(): EditLock {
  let busy = false;
  let waiting: (() => void)[] = [];
  const listeners = new Set<() => void>();
  const set = (next: boolean): void => {
    busy = next;
    for (const listener of listeners) listener();
  };
  return {
    busy: () => busy,
    subscribe: (listener) => {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },
    run: async (work) => {
      if (busy) return;
      set(true);
      try {
        await work();
      } finally {
        set(false);
        const done = waiting;
        waiting = [];
        // A task later, so that what the edit changed has been rendered.
        setTimeout(() => done.forEach((resolve) => resolve()), 0);
      }
    },
    idle: () => (busy ? new Promise((resolve) => waiting.push(resolve)) : Promise.resolve()),
  };
}
