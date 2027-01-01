// What every concern of the stand-in host is built on.

import type { Engine } from '../harness/engine.ts';

export type Args = Record<string, unknown>;
export type Commands = Record<string, (args: Args) => unknown>;

export interface HostContext {
  /** The walk's own copy of its fixture; nothing outside it is written. */
  readonly projectDir: string;
  readonly repoRoot: string;
  /** Delivers a Tauri event to the page's listeners. */
  emit(event: string, payload: unknown): Promise<void>;
  /** Takes note of an engine, so that it is stopped and its output shown on a failure. */
  engine(engine: Engine): Engine;
  /** Fails the walk: for what the editor must never ask of its host. */
  fail(message: string): void;
}
