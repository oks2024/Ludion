// The one way the main session's scene is written. A generated scene is refused before any call; a
// held comparison is restored first, so the authored value is what gets saved; a world that has run
// is saved only when the human says so; and a scene that lost its base can be saved as a copy.

import type { Command, ResponseBody } from '@ludion/protocol';
import type { ChoiceRequest } from './choice';
import { freeCopyPath, fullCopyQuestion, isTaken } from './fullCopy';
import { worldPlayed, type StartFrame } from './playedWorld';
import { saveGate, type GeneratorState } from './sceneList';
import { isBaseLost, isSaveConflict } from './saveResult';
import { toDiagnostic } from '../viewer/diagnostic';

export type SaveResult =
  | {
      readonly kind: 'saved';
      readonly body: ResponseBody;
      readonly frame: number | null;
      /** Set when the world went to a new file instead of `path`. */
      readonly copyPath?: string;
    }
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
  /** The files already under the scene root, relative to it. */
  readonly takenPaths: () => Promise<readonly string[]>;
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

/** `scene.save` to `path`, registered as our own; a rejection undoes the registration. */
async function send(deps: SceneSaveDeps, path: string, force: boolean): Promise<Reply> {
  let cancel = (): void => {};
  try {
    return await deps.call({ method: 'scene.save', params: { path, ...(force ? { force: true } : {}) } }, (id) => {
      cancel = deps.onSaveStarted(id, path);
    });
  } catch (error) {
    cancel();
    throw error;
  }
}

/** Names to try before giving up on finding a free one. */
const COPY_TRIES = 20;

/** Whether the engine sees no file at `path`: its content root need not be the folder `takenPaths`
 *  lists. Only a lone `L1015` says so. */
async function engineSeesNoFile(deps: SceneSaveDeps, path: string): Promise<boolean> {
  const { body } = await deps.call({ method: 'scene.check', params: { path } });
  if (body.kind !== 'scene_checked' || body.valid) {
    return false;
  }
  const diagnostics = body.diagnostics ?? [];
  return diagnostics.length === 1 && diagnostics[0]?.code === 'L1015';
}

/** A name free both in the listing and for the engine; null when none of the tries was. */
async function pickCopyPath(deps: SceneSaveDeps, taken: readonly string[]): Promise<string | null> {
  const used = [...taken];
  for (let tries = 0; tries < COPY_TRIES; tries += 1) {
    const copy = freeCopyPath(deps.path, used);
    if (await engineSeesNoFile(deps, copy)) {
      return copy;
    }
    used.push(copy);
  }
  return null;
}

/** Offers a full copy after `refusal`. Only the copy is forced: the engine refuses any unforced
 *  save that drops a base, and `force` on `deps.path` would flatten the scene itself. */
async function saveFullCopy(deps: SceneSaveDeps, scene: number, refusal: unknown): Promise<SaveResult> {
  let listed: readonly string[];
  try {
    listed = await deps.takenPaths();
  } catch {
    return { kind: 'failed', error: refusal };
  }
  let copy: string | null;
  try {
    copy = await pickCopyPath(deps, listed);
  } catch (error) {
    return { kind: 'failed', error };
  }
  if (copy === null) {
    return { kind: 'refused', reason: `Found no free name for a copy of ${deps.path}. Nothing was written.` };
  }
  if ((await deps.choose(fullCopyQuestion(deps.path, copy))) !== 'copy') {
    return { kind: 'cancelled' };
  }
  let taken: readonly string[];
  try {
    taken = await deps.takenPaths();
  } catch {
    return { kind: 'failed', error: refusal };
  }
  if (isTaken(copy, taken)) {
    return { kind: 'refused', reason: `${copy} was created while the question was open. Nothing was written; save again.` };
  }
  let free: boolean;
  try {
    free = await engineSeesNoFile(deps, copy);
  } catch (error) {
    return { kind: 'failed', error };
  }
  // After the last wait: nothing may be written from a replaced world.
  if (deps.scene() !== scene) {
    return { kind: 'refused', reason: REPLACED };
  }
  if (!free) {
    return { kind: 'refused', reason: `${copy} is already taken. Nothing was written.` };
  }
  try {
    const reply = await send(deps, copy, true);
    return { kind: 'saved', body: reply.body, frame: reply.frame, copyPath: copy };
  } catch (error) {
    return { kind: 'failed', error };
  }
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
  try {
    const reply = await send(deps, deps.path, options.force === true);
    return { kind: 'saved', body: reply.body, frame: reply.frame };
  } catch (error) {
    const view = toDiagnostic(error);
    if (isBaseLost(view)) {
      return saveFullCopy(deps, scene, error);
    }
    return isSaveConflict(view) ? { kind: 'conflict' } : { kind: 'failed', error };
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
