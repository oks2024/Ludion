// What a stage's start is doing, as the host sends it (`src-tauri/src/build_report.rs`). Apart from
// `stage://status` because progress comes several times a second.

import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type { StageSlot } from '../../shell/host';

export type BuildPhase =
  | 'idle'
  | 'engine'
  | 'assets'
  | 'building'
  | 'starting'
  | 'running'
  | 'failed'
  | 'stopped';

export type BuildFailureKind =
  | 'rustMissing'
  | 'rustTooOld'
  | 'linkerMissing'
  | 'engineLink'
  | 'engineMissing'
  | 'offline'
  | 'diskFull'
  | 'programInUse'
  | 'compile'
  | 'assets'
  | 'gameStopped'
  | 'editorBroken'
  | 'other';

export interface CompileError {
  readonly title: string;
  readonly code: string | null;
  /** Absolute; can be opened when `origin` is `project`. */
  readonly file: string | null;
  /** The short form to show: relative to the project, `/` separators. */
  readonly shown: string | null;
  readonly line: number | null;
  readonly column: number | null;
  readonly origin: 'project' | 'engine' | 'library' | null;
  /** The compiler's own text. */
  readonly rendered: string;
}

export interface BuildFailure {
  readonly kind: BuildFailureKind;
  /** One plain sentence. */
  readonly title: string;
  /** What to do next. */
  readonly advice: string;
  /** Technical text. */
  readonly details: string;
  /** The project's own errors first. */
  readonly errors: readonly CompileError[];
  /** Errors left out of `errors`. */
  readonly hidden: number;
}

export interface BuildState {
  readonly slot: StageSlot;
  /** The start this belongs to; a new number is a new start. */
  readonly run: number;
  readonly project: string | null;
  readonly phase: BuildPhase;
  /** Parts finished and parts in all. A `null` total means only the time can be shown. */
  readonly done: number | null;
  readonly total: number | null;
  /** One part being built now. */
  readonly current: string | null;
  /** Another build holds the lock. */
  readonly waiting: boolean;
  /** Since this start, at the moment of sending. */
  readonly elapsedMs: number;
  /** Running, and its source changed since it was built. */
  readonly stale: boolean;
  /** The stage runs, but some models could not be prepared. */
  readonly warning: BuildFailure | null;
  /** Only with `failed`. */
  readonly failure: BuildFailure | null;
}

export function stageBuildState(slot: StageSlot): Promise<BuildState> {
  return invoke('stage_build_state', { slot });
}

/** Subscribe to `slot`'s build states. The host emits one event stream for every slot. */
export function onBuildState(slot: StageSlot, handler: (state: BuildState) => void): Promise<UnlistenFn> {
  return listen<BuildState>('stage://build', (event) => {
    if (event.payload.slot === slot) {
      handler(event.payload);
    }
  });
}
