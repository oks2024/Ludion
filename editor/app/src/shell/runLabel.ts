// Whether the Play/Edit label still tells what the engine does. Another client may pause or resume:
// the frames the editor polls show it, and `engine.describe`, too heavy for a timer, settles it. Pure.

import type { ResponseBody } from '@ludion/protocol';
import type { EditorMode } from '../App';

export interface EngineRun {
  readonly state: 'running' | 'paused' | 'stepping';
}

/** The `run` object of an `engine.describe` reply, or null from an engine that sends none. */
export function parseRun(body: ResponseBody): EngineRun | null {
  const reply = body as { kind?: unknown; description?: { run?: { state?: unknown } } };
  if (reply.kind !== 'engine_description') return null;
  const state = reply.description?.run?.state;
  return state === 'running' || state === 'paused' || state === 'stepping' ? { state } : null;
}

export function runLabel(run: EngineRun): EditorMode {
  return run.state === 'running' ? 'play' : 'edit';
}

/** Disagreeing polls in a row before the first question, and at most before a later one: a minute of
 *  300 ms polls. */
const FIRST_WAIT = 2;
const LONGEST_WAIT = 200;
/** Agreeing polls in a row after which the wait is the first one again. */
const SETTLED = 8;

export interface LabelWatch {
  /** The label the counts are about; null before the first poll. */
  readonly mode: EditorMode | null;
  readonly frame: number | null;
  readonly disagreeing: number;
  readonly agreeing: number;
  readonly wait: number;
  /** The engine answered without a run state, so there is nothing to ask it. */
  readonly deaf: boolean;
}

/** What a new client starts with. */
export const FRESH_WATCH: LabelWatch = {
  mode: null,
  frame: null,
  disagreeing: 0,
  agreeing: 0,
  wait: FIRST_WAIT,
  deaf: false,
};

/** What a pressed button goes back to: the same engine, so what it cannot say stands. */
export function pressedWatch(watch: LabelWatch): LabelWatch {
  return { ...FRESH_WATCH, deaf: watch.deaf };
}

/** Takes note of an `engine.describe` reply. A describe that failed gives none. */
export function noteAnswer(watch: LabelWatch, body: ResponseBody): LabelWatch {
  const reply = body as { kind?: unknown; description?: { run?: unknown } };
  return reply.kind === 'engine_description' && reply.description?.run === undefined ? { ...watch, deaf: true } : watch;
}

/**
 * One poll of the sim frame under the label `mode`; `ask` says to read the engine's run state. A poll
 * disagrees when the frame moved under Edit or stood still under Play. Each question for the same
 * label waits longer than the last: slow motion stands still for several polls. Enough agreeing polls
 * in a row end that, so that a later pause is not noticed late.
 */
export function watchPoll(
  watch: LabelWatch,
  mode: EditorMode,
  frame: number | null,
): { readonly watch: LabelWatch; readonly ask: boolean } {
  const seen = watch.mode === mode ? watch : { ...pressedWatch(watch), mode };
  if (frame === null) return { watch: seen, ask: false };
  if (seen.frame === null) return { watch: { ...seen, frame }, ask: false };
  const disagrees = (frame === seen.frame) === (mode === 'play');
  const disagreeing = disagrees ? seen.disagreeing + 1 : 0;
  const agreeing = disagrees ? 0 : seen.agreeing + 1;
  const wait = agreeing >= SETTLED ? FIRST_WAIT : seen.wait;
  const ask = !seen.deaf && disagreeing >= wait;
  return {
    watch: ask
      ? { ...seen, frame, disagreeing: 0, agreeing, wait: Math.min(wait * 2, LONGEST_WAIT) }
      : { ...seen, frame, disagreeing, agreeing, wait },
    ask,
  };
}
