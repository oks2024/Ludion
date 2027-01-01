// The one question every way out asks: close, project switch, game restart, scene change,
// disconnect, and a change of view or of document. It asks only when something would be lost. Pure,
// deps injected.

import type { ChoiceButton, ChoiceRequest } from './choice';
import { isDirty, type KeptMark, type SessionState } from './session';
import type { SaveResult } from './sceneSave';
import type { UnsavedEntry } from './unsaved';

/** `view` is another view, or another document in this one. */
export type Exit = 'close' | 'switch' | 'restart' | 'scene' | 'disconnect' | 'view';

export interface LeaveDeps {
  /** Writes out the open documents, so that only what cannot be written is listed. */
  readonly flush: () => Promise<void>;
  readonly session: () => SessionState;
  readonly entries: () => readonly UnsavedEntry[];
  /** Whether the entry belongs to a document that a change of view closes. */
  readonly closes: (entry: UnsavedEntry) => boolean;
  /** The running terminals, which closing ends. */
  readonly terminals: () => readonly string[];
  /** Whether the scene can be written now: connected, and not generated. */
  readonly canSave: () => boolean;
  /** A number that changes when the world is replaced or the connection is. */
  readonly scene: () => number;
  readonly probePlayed: () => Promise<boolean>;
  /** Whether a Play session holds the scene: disconnecting then gives up the way back to it. */
  readonly inPlay: () => boolean;
  /** Resolves null when another question is already open. */
  readonly choose: (request: ChoiceRequest) => Promise<string | null>;
  readonly save: (playedAccepted: boolean) => Promise<SaveResult>;
  readonly report: (message: string) => void;
}

/** A frozen engine never answers; the question must still come. */
const PROBE_TIMEOUT_MS = 2000;

const TITLES: Record<Exit, string> = {
  close: 'Close the editor?',
  switch: 'Switch project?',
  restart: 'Restart the game?',
  scene: 'Load another scene?',
  disconnect: 'Disconnect?',
  view: 'Close this document?',
};

const REPLACED = 'The scene changed while the question was open. Nothing was written.';

/** A code draft outlives all but a close and a switch. A file does not end with the game session. */
function loses(exit: Exit, entry: UnsavedEntry, closes: LeaveDeps['closes']): boolean {
  switch (exit) {
    case 'close':
    case 'switch':
      return true;
    case 'view':
      return closes(entry);
    case 'disconnect':
    case 'restart':
    case 'scene':
      return false;
  }
}

/** A mark kept for another engine ends with the game, not with a scene load or a disconnect. */
function stopsGame(exit: Exit): boolean {
  return exit === 'close' || exit === 'switch' || exit === 'restart';
}

const sceneName = (path: string): string => (path === '' ? 'the scene' : path);

function question(
  exit: Exit,
  scene: string | null,
  kept: readonly KeptMark[],
  entries: readonly UnsavedEntry[],
  offer: { readonly save: boolean; readonly played: boolean; readonly inPlay: boolean },
  terminals: readonly string[],
): ChoiceRequest {
  const lines: string[] = [];
  if (exit === 'disconnect') {
    // Only the scene can be at stake here (`loses`, `stopsGame`).
    const fate = offer.inPlay
      ? 'Disconnecting during Play gives up the way back to them.'
      : 'The game keeps them until it stops; undo history is lost.';
    lines.push(`${scene} has unsaved changes. ${fate}`);
  } else {
    const names = [...(scene === null ? [] : [scene]), ...kept.map((k) => sceneName(k.scene)), ...entries.map((e) => e.label)];
    lines.push(`Not saved to disk: ${names.join(', ')}.`);
  }
  if (offer.played) {
    lines.push('The game has run since this scene was loaded. Saving also writes everything it moved.');
  }
  if (terminals.length > 0) {
    lines.push(`Running terminals will be closed: ${terminals.join(', ')}.`);
  }
  const buttons: ChoiceButton[] = [
    ...(offer.save ? [{ id: 'save', label: offer.played ? 'Save anyway' : 'Save' }] : []),
    { id: 'discard', label: exit === 'disconnect' ? 'Disconnect' : 'Discard' },
    { id: 'cancel', label: 'Cancel' },
  ];
  return { title: TITLES[exit], message: lines.join(' '), buttons, cancel: 'cancel' };
}

function playedWithin(probe: Promise<boolean>): Promise<boolean> {
  return new Promise((resolve) => {
    const timer = setTimeout(() => resolve(true), PROBE_TIMEOUT_MS);
    const settle = (played: boolean): void => {
      clearTimeout(timer);
      resolve(played);
    };
    probe.then(settle, () => settle(true));
  });
}

/** Resolves true when the way out may be taken. */
export function createLeave(deps: LeaveDeps): (exit: Exit) => Promise<boolean> {
  let latest = 0;
  let asking = false;

  return async function confirmLeave(exit) {
    if (asking) {
      return false;
    }
    // A request made while nothing is being asked replaces one stuck on a save that never answers.
    // A change of view with nothing at stake must not replace a way out still in progress.
    if (exit === 'view') {
      await deps.flush();
      if (!deps.entries().some((e) => loses(exit, e, deps.closes))) {
        return true;
      }
    }
    const run = ++latest;
    await deps.flush();

    // What an answer has covered; anything newer is asked about again.
    let edits = -1;
    const entriesDone = new Set<UnsavedEntry>();
    const keptDone = new Set<KeptMark>();
    for (;;) {
      if (run !== latest) {
        return false;
      }
      const state = deps.session();
      // The scene stays loaded behind a change of view.
      const scene = exit !== 'view' && isDirty(state) && state.edits > edits ? sceneName(state.savePath) : null;
      const kept = stopsGame(exit) ? state.kept.filter((k) => !keptDone.has(k)) : [];
      const entries = deps.entries().filter((e) => loses(exit, e, deps.closes) && !entriesDone.has(e));
      if (scene === null && kept.length === 0 && entries.length === 0) {
        return true;
      }
      const save = scene !== null && kept.length === 0 && entries.length === 0 && deps.canSave();
      // The answer is about this scene only.
      const epoch = deps.scene();
      const played = save && (await playedWithin(deps.probePlayed()));
      if (run !== latest || asking) {
        return false;
      }
      const asked = deps.session().edits;
      const offer = { save, played, inPlay: deps.inPlay() };
      const request = question(exit, scene, kept, entries, offer, exit === 'close' ? deps.terminals() : []);
      asking = true;
      let answer: string | null;
      try {
        answer = await deps.choose(request);
      } finally {
        asking = false;
      }
      if (answer === 'save') {
        if (deps.scene() !== epoch) {
          deps.report(REPLACED);
          return false;
        }
        const result = await deps.save(played);
        if (result.kind !== 'saved') {
          return false;
        }
        continue;
      }
      if (answer !== 'discard') {
        return false;
      }
      for (const entry of entries) {
        try {
          await entry.discard();
        } catch (error) {
          deps.report(`Could not discard ${entry.label}: ${error instanceof Error ? error.message : String(error)}`);
          return false;
        }
        entriesDone.add(entry);
      }
      kept.forEach((mark) => keptDone.add(mark));
      edits = asked;
    }
  };
}

export interface CloseDeps {
  readonly confirmLeave: () => Promise<boolean>;
  /** One plain yes/no question, outside the app's own dialog. */
  readonly ask: (message: string) => Promise<boolean>;
}

/** The window's close request. It never throws: a handler that throws leaves a window that cannot
 *  close. */
export function createCloseHandler(deps: CloseDeps): (event: { preventDefault(): void }) => Promise<void> {
  let asking = false;
  return async (event) => {
    if (asking) {
      event.preventDefault();
      return;
    }
    try {
      if (!(await deps.confirmLeave())) {
        event.preventDefault();
      }
    } catch (error) {
      console.error(error);
      const message = error instanceof Error ? error.message : String(error);
      asking = true;
      try {
        if (!(await deps.ask(`The editor could not check for unsaved work: ${message}\n\nClose anyway?`))) {
          event.preventDefault();
        }
      } catch (askError) {
        console.error(askError);
      } finally {
        asking = false;
      }
    }
  };
}
