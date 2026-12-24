// The one way the main session's scene is written. A generated scene is refused before any call; a
// held comparison is restored first, so the authored value is what gets saved; and a world that has
// run is saved only when the human says so.

import type { Command, ResponseBody } from '@ludion/protocol';
import type { ChoiceRequest } from './choice';
import { worldPlayed, type StartFrame } from './playedWorld';
import { saveGate, type GeneratorState } from './sceneList';
import { isSaveConflict } from './saveResult';
import { toDiagnostic } from '../viewer/diagnostic';

export type SaveResult =
  | { readonly kind: 'saved'; readonly body: ResponseBody; readonly frame: number | null }
  | { readonly kind: 'conflict' }
  | { readonly kind: 'failed'; readonly error: unknown }
  | { readonly kind: 'cancelled' }
  /** Nothing was attempted; `reason` is null when there is nothing to tell the human. */
  | { readonly kind: 'refused'; readonly reason: string | null };

interface Reply {
  readonly body: ResponseBody;
  readonly frame: number | null;
}

export interface SceneSaveDeps {
  readonly path: string;
  readonly generator: GeneratorState;
  readonly dirty: boolean;
  readonly startFrame: () => StartFrame;
  /** A number that changes when the world is replaced or the connection is. */
  readonly scene: () => number;
  readonly settleCompare: () => Promise<void>;
  /** Loads the scene the human chose to reload over the played world (`sceneLoad.ts`). */
  readonly load: (path: string) => Promise<unknown>;
  readonly call: (command: Command, onRequestId?: (id: number) => void) => Promise<Reply>;
  /** Resolves null when another question is already open. */
  readonly choose: (request: ChoiceRequest) => Promise<string | null>;
  /** Registers our request id before it is sent; returns the undo for a rejected save. */
  readonly onSaveStarted: (requestId: number, path: string) => () => void;
  /** The human accepted writing the played world probed on `frame`, so the question is not repeated
   *  until the world advances past it, whether or not this save lands. */
  readonly onPlayedConfirmed: (frame: number) => void;
}

export interface SaveOptions {
  readonly force?: boolean;
  /** The caller already asked about the played world. */
  readonly playedAccepted?: boolean;
  /** With `playedAccepted`: the frame the caller probed for its question, `null` when unread. */
  readonly playedFrame?: number | null;
}

const PLAYED = 'The game has run since this scene was loaded. Saving also writes everything it moved.';
const REPLACED = 'The scene changed while it was being saved. Nothing was written.';

/** Whether the world has run, and the frame that says so. A frame that cannot be read counts as
 *  run, never as clean. */
export async function probePlayed(
  deps: Pick<SceneSaveDeps, 'call' | 'startFrame'>,
): Promise<{ readonly played: boolean; readonly frame: number | null }> {
  try {
    const { frame } = await deps.call({ method: 'sim.hash' });
    return { played: frame === null || worldPlayed(deps.startFrame(), frame), frame };
  } catch {
    return { played: true, frame: null };
  }
}

function playedQuestion(dirty: boolean): ChoiceRequest {
  return {
    title: 'Save a played world?',
    message: dirty ? `${PLAYED} Reload scene throws away your unsaved edits.` : PLAYED,
    buttons: [
      { id: 'save', label: 'Save anyway' },
      { id: 'reload', label: 'Reload scene' },
      { id: 'cancel', label: 'Cancel' },
    ],
    cancel: 'cancel',
  };
}

async function guardedSave(deps: SceneSaveDeps, options: SaveOptions): Promise<SaveResult> {
  if (!saveGate(deps.path, deps.generator).canSave) {
    return { kind: 'refused', reason: null };
  }
  const scene = deps.scene();
  let confirmed = options.playedAccepted === true ? (options.playedFrame ?? null) : null;
  try {
    await deps.settleCompare();
    if (options.playedAccepted !== true) {
      const world = await probePlayed(deps);
      if (world.played) {
        const answer = await deps.choose(playedQuestion(deps.dirty));
        if (answer === 'reload' && deps.scene() === scene) {
          await deps.load(deps.path);
        }
        if (answer !== 'save') {
          return { kind: 'cancelled' };
        }
        confirmed = world.frame;
      }
    }
  } catch (error) {
    return { kind: 'failed', error };
  }
  // `path` would otherwise receive a world that no longer comes from it.
  if (deps.scene() !== scene) {
    return { kind: 'refused', reason: REPLACED };
  }
  if (confirmed !== null) {
    deps.onPlayedConfirmed(confirmed);
  }
  let cancel = (): void => {};
  try {
    const reply = await deps.call(
      { method: 'scene.save', params: { path: deps.path, ...(options.force ? { force: true } : {}) } },
      (id) => {
        cancel = deps.onSaveStarted(id, deps.path);
      },
    );
    return { kind: 'saved', body: reply.body, frame: reply.frame };
  } catch (error) {
    cancel();
    return isSaveConflict(toDiagnostic(error)) ? { kind: 'conflict' } : { kind: 'failed', error };
  }
}

/** One saver per app: a call while another is running starts nothing. */
export function createSceneSaver() {
  let running = false;
  return async function save(deps: SceneSaveDeps, options: SaveOptions = {}): Promise<SaveResult> {
    if (running) {
      return { kind: 'refused', reason: null };
    }
    running = true;
    try {
      return await guardedSave(deps, options);
    } finally {
      running = false;
    }
  };
}
