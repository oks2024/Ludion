// A question with any number of named buttons, one open at a time. `ChoiceDialog` draws it.

export interface ChoiceButton {
  readonly id: string;
  readonly label: string;
}

export interface ChoiceRequest {
  readonly title: string;
  readonly message: string;
  readonly buttons: readonly ChoiceButton[];
  /** The button Escape presses, and the one the dialog opens focused on without `initial`. */
  readonly cancel: string;
  /** The button the dialog opens focused on, which is what Enter presses. */
  readonly initial?: string;
}

export interface ChoiceBroker {
  /** The answer's button id, or null when another question is already open. */
  readonly choose: (request: ChoiceRequest) => Promise<string | null>;
  readonly answer: (id: string) => void;
}

export function createChoiceBroker(show: (open: ChoiceRequest | null) => void): ChoiceBroker {
  let pending: ((id: string) => void) | null = null;
  return {
    choose(request) {
      if (pending !== null) {
        return Promise.resolve(null);
      }
      return new Promise((resolve) => {
        pending = resolve;
        show(request);
      });
    },
    answer(id) {
      const resolve = pending;
      if (resolve === null) {
        return;
      }
      pending = null;
      show(null);
      resolve(id);
    },
  };
}

/** Where Tab moves focus among `count` buttons; `index` is -1 when focus is outside them. */
export function trapIndex(index: number, count: number, backwards: boolean): number {
  if (index < 0) {
    return backwards ? count - 1 : 0;
  }
  return (index + (backwards ? count - 1 : 1)) % count;
}
