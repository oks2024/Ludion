// Adding, duplicating and deleting take several round trips, and the selection and the undo entry
// come at their end. One edit runs at a time; what would cross it is dropped or waits.

export interface EditLock {
  /** From the first to the last edit in the queue. */
  readonly busy: () => boolean;
  readonly subscribe: (listener: () => void) => () => void;
  /** Runs `work` alone; does nothing while another edit runs or waits. */
  readonly run: (work: () => Promise<void>) => Promise<void>;
  /**
   * Runs `work` alone once those asked for before it have ended, and answers as it does. `work` must
   * end on its own, whatever the engine does, and must not wait for this lock.
   */
  readonly turn: <T>(work: () => Promise<T>) => Promise<T>;
  /** Resolves once no edit runs or waits. */
  readonly idle: () => Promise<void>;
}

export function createEditLock(): EditLock {
  let pending = 0;
  let last: Promise<unknown> = Promise.resolve();
  let waiting: (() => void)[] = [];
  const listeners = new Set<() => void>();
  const tell = (): void => {
    for (const listener of listeners) listener();
  };
  const ended = (): void => {
    pending -= 1;
    if (pending > 0) return;
    tell();
    const done = waiting;
    waiting = [];
    // A task later, so that what the edit changed has been rendered.
    setTimeout(() => done.forEach((resolve) => resolve()), 0);
  };
  const turn = <T>(work: () => Promise<T>): Promise<T> => {
    const alone = pending === 0;
    pending += 1;
    if (alone) tell();
    // With nothing ahead, `work` starts at once.
    const result = alone ? (async () => work())() : last.then(work);
    // The first to hear of the end, so that the caller finds the lock free; a failure ends here.
    last = result.then(ended, ended);
    return result;
  };
  return {
    busy: () => pending > 0,
    subscribe: (listener) => {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },
    run: async (work) => {
      if (pending === 0) await turn(work);
    },
    turn,
    idle: () => (pending > 0 ? new Promise((resolve) => waiting.push(resolve)) : Promise.resolve()),
  };
}
