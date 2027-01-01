// The one way the main session's scene is written. A generated scene is refused before any call; a
// held comparison is restored first, so the authored value is what gets saved; a world that has run
// is saved only when the human says so; and a scene that lost its base, or that would not open
// again, can be saved as a copy.

import type { Command, ResponseBody } from '@ludion/protocol';
import type { ChoiceRequest } from './choice';
import { freeCopyPath, fullCopyQuestion, isTaken, type CopyKind, type CopySuffix } from './fullCopy';
import { worldPlayed, type StartFrame } from './playedWorld';
import { saveGate, type GeneratorState } from './sceneList';
import { alsoChanged, isBaseLost, isSaveConflict, isUnloadable, isUnloadableConflict } from './saveResult';
import { unloadableQuestion } from './unloadableSave';
import { toDiagnostic, type DiagnosticView } from '../viewer/diagnostic';

export type SaveResult =
  | {
      readonly kind: 'saved';
      readonly body: ResponseBody;
      readonly frame: number | null;
      /** Set when the world went to a new file instead of `path`. */
      readonly copyPath?: string;
      /** Set with `copyPath`. */
      readonly copyKind?: CopyKind;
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
  /** The scene whose unsaved edits a reload would throw away; null when there are none. */
  readonly unsaved: string | null;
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

function playedQuestion(unsaved: string | null): ChoiceRequest {
  return {
    title: 'Save a played world?',
    message: unsaved === null ? PLAYED : `${PLAYED} Reload scene throws away the unsaved edits to ${unsaved}.`,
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
async function pickCopyPath(
  deps: SceneSaveDeps,
  taken: readonly string[],
  suffix: CopySuffix,
): Promise<string | null> {
  const used = [...taken];
  for (let tries = 0; tries < COPY_TRIES; tries += 1) {
    const copy = freeCopyPath(deps.path, used, suffix);
    if (await engineSeesNoFile(deps, copy)) {
      return copy;
    }
    used.push(copy);
  }
  return null;
}

/** `force` on `deps.path`, only once the human has read what it overwrites. */
async function overwrite(deps: SceneSaveDeps, scene: number): Promise<SaveResult> {
  if (deps.scene() !== scene) {
    return { kind: 'refused', reason: REPLACED };
  }
  try {
    const reply = await send(deps, deps.path, true);
    return { kind: 'saved', body: reply.body, frame: reply.frame };
  } catch (error) {
    return { kind: 'failed', error };
  }
}

/** "Replace anyway". The file may have changed while the question was open, so unless the question
 *  already said that it had, the engine is asked again before anything is forced. */
async function replaceUnloadable(deps: SceneSaveDeps, scene: number, asked: DiagnosticView): Promise<SaveResult> {
  if (alsoChanged(asked)) {
    return overwrite(deps, scene);
  }
  if (deps.scene() !== scene) {
    return { kind: 'refused', reason: REPLACED };
  }
  try {
    const reply = await send(deps, deps.path, false);
    return { kind: 'saved', body: reply.body, frame: reply.frame };
  } catch (error) {
    const view = toDiagnostic(error);
    if (isUnloadable(view) && !alsoChanged(view)) {
      return overwrite(deps, scene);
    }
    if (isUnloadable(view) || isSaveConflict(view)) {
      const reason = `${deps.path} changed on disk while the question was open. Nothing was written; save again.`;
      return { kind: 'refused', reason };
    }
    return { kind: 'failed', error };
  }
}

interface CopyOffer {
  readonly kind: CopyKind;
  readonly suffix: CopySuffix;
  readonly question: (copy: string | null) => ChoiceRequest;
  /** What the answer `replace` does. Without it, nothing is asked when there is no name to copy to. */
  readonly replace?: () => Promise<SaveResult>;
}

/** Offers a copy after `refusal`. Only the copy is forced here: `force` on `deps.path` would
 *  flatten a based scene, or write one that does not open. */
async function offerCopy(
  deps: SceneSaveDeps,
  scene: number,
  refusal: unknown,
  offer: CopyOffer,
): Promise<SaveResult> {
  let copy: string | null = null;
  let without: SaveResult | null = null;
  let listed: readonly string[] | null = null;
  try {
    listed = await deps.takenPaths();
  } catch {
    without = { kind: 'failed', error: refusal };
  }
  if (listed !== null) {
    try {
      copy = await pickCopyPath(deps, listed, offer.suffix);
    } catch (error) {
      return { kind: 'failed', error };
    }
    if (copy === null) {
      without = { kind: 'refused', reason: `Found no free name for a copy of ${deps.path}. Nothing was written.` };
    }
  }
  if (without !== null && offer.replace === undefined) {
    return without;
  }
  const answer = await deps.choose(offer.question(copy));
  if (answer === 'replace' && offer.replace !== undefined) {
    return offer.replace();
  }
  if (answer !== 'copy' || copy === null) {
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
    return { kind: 'saved', body: reply.body, frame: reply.frame, copyPath: copy, copyKind: offer.kind };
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
        const answer = await deps.choose(playedQuestion(deps.unsaved));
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
  // Unforced even for "Keep mine": `force` would also write a scene that does not open, unasked.
  try {
    const reply = await send(deps, deps.path, false);
    return { kind: 'saved', body: reply.body, frame: reply.frame };
  } catch (error) {
    const view = toDiagnostic(error);
    if (isUnloadable(view)) {
      return offerCopy(deps, scene, error, unloadable(deps, scene, view));
    }
    if (isBaseLost(view)) {
      return offerCopy(deps, scene, error, fullCopy(deps));
    }
    if (!isSaveConflict(view)) {
      return { kind: 'failed', error };
    }
    if (options.force !== true) {
      return { kind: 'conflict' };
    }
    if (isUnloadableConflict(view)) {
      return offerCopy(deps, scene, error, unloadable(deps, scene, view));
    }
    return overwrite(deps, scene);
  }
}

function fullCopy(deps: SceneSaveDeps): CopyOffer {
  return {
    kind: 'full',
    suffix: 'full',
    question: (copy) => fullCopyQuestion(deps.path, copy ?? ''),
  };
}

function unloadable(deps: SceneSaveDeps, scene: number, view: DiagnosticView): CopyOffer {
  return {
    kind: 'unloadable',
    suffix: 'copy',
    question: (copy) => unloadableQuestion(deps.path, copy, view),
    replace: () => replaceUnloadable(deps, scene, view),
  };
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
