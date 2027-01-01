// Keeps `<projectDir>/.ludion/editor-context.json` as a picture of what the editor shows now, so that
// an agent never takes an older selection for the present one. It writes on a change of what it is
// given, and looks again while there is a selection, for what changed in the engine.
//
// Its timers are the global ones.

import type { EditorMode } from '../App';
import { stringifyWire } from '../protocol/wireJson';
import { buildEditorContext, contextText, type ContextSelection } from './context';

const DEBOUNCE_MS = 200;
const READ_LIMIT_MS = 1000;
const LOOK_EVERY_MS = 1000;

const NO_LONGER_OPEN = 'This project is no longer open in the editor.';

export interface ContextInputs {
  /** Empty when there is no project to write to. */
  readonly projectDir: string;
  readonly mode: EditorMode;
  /** What `read` reads from: an answer of an earlier one is thrown away. */
  readonly source: unknown;
  readonly selection: ContextSelection['id'] | null;
  readonly fields: Omit<Parameters<typeof buildEditorContext>[0], 'selection' | 'error'>;
}

export interface ContextWriterDeps {
  readonly read: (selection: ContextSelection['id'] | null) => Promise<ContextSelection | null>;
  readonly write: (projectDir: string, text: string) => Promise<void>;
  readonly tell: (message: string) => void;
  readonly visible: () => boolean;
}

export interface ContextWriter {
  /** The inputs have changed. */
  readonly update: (inputs: ContextInputs) => void;
  /** Stops the timers and drops the looks that are out; a later `update` starts again. */
  readonly dispose: () => void;
}

/** What was last handed to be written. */
interface Last {
  readonly projectDir: string;
  readonly text: string;
  readonly selected: string;
  readonly gone: boolean;
  readonly error: string | null;
}

interface Job {
  readonly projectDir: string;
  readonly text: string;
  /** A failure is not worth a word. */
  readonly quiet: boolean;
}

const keyOf = (id: ContextSelection['id'] | null): string => (id === null ? '' : `${id.index}:${id.generation}`);

export function createContextWriter(deps: ContextWriterDeps): ContextWriter {
  let inputs: ContextInputs | null = null;
  let debounce: ReturnType<typeof setTimeout> | undefined;
  let looking: ReturnType<typeof setInterval> | undefined;
  let last: Last | null = null;
  let failed = false;
  let told = false;
  let started = 0;
  let accepted = 0;
  /** Reads of each source that have not ended, the limit or not. */
  const unended = new Map<unknown, number>();
  const waiting: Job[] = [];
  let writing = false;

  const drain = async (): Promise<void> => {
    if (writing) return;
    writing = true;
    for (let job = waiting.shift(); job !== undefined; job = waiting.shift()) {
      try {
        await deps.write(job.projectDir, job.text);
        failed = false;
        told = false;
      } catch (err) {
        if (job.quiet) continue;
        failed = true;
        if (told) continue;
        told = true;
        deps.tell(`The terminals' context file could not be written: ${err instanceof Error ? err.message : String(err)}`);
      }
    }
    writing = false;
  };
  const queue = (job: Job): void => {
    const older = waiting.findIndex((j) => j.projectDir === job.projectDir);
    if (older !== -1) waiting.splice(older, 1);
    waiting.push(job);
    void drain();
  };

  /** Reads and writes. A look of its own accord (`changed` false) writes only what is news. */
  const look = async (changed: boolean): Promise<void> => {
    const asked = inputs!;
    const mine = ++started;
    const selected = keyOf(asked.selection);
    let gone = false;
    let error: string | null = null;
    const text = await contextText({ ...asked.fields, selection: null }, async () => {
      let limit: ReturnType<typeof setTimeout> | undefined;
      try {
        const read = deps.read(asked.selection);
        const count = (by: number): void => void unended.set(asked.source, (unended.get(asked.source) ?? 0) + by);
        const ended = (): void => count(-1);
        count(1);
        void read.then(ended, ended);
        const selection = await Promise.race([
          read,
          new Promise<never>((_, reject) => {
            limit = setTimeout(() => reject(new Error('the engine has not answered.')), READ_LIMIT_MS);
          }),
        ]);
        gone = selection !== null && selection.components === null;
        return selection;
      } catch (err) {
        error = err instanceof Error ? err.message : String(err);
        throw err;
      } finally {
        clearTimeout(limit);
      }
    });
    const now = inputs;
    if (
      now === null ||
      mine < accepted ||
      now.projectDir !== asked.projectDir ||
      now.source !== asked.source ||
      keyOf(now.selection) !== selected
    ) {
      return;
    }
    accepted = mine;
    if (!changed && !failed && last !== null && last.projectDir === asked.projectDir) {
      if (text === last.text) return;
      // The values change all the time while the game runs.
      if (now.mode === 'play' && selected === last.selected && gone === last.gone && error === last.error) return;
    }
    last = { projectDir: asked.projectDir, text, selected, gone, error };
    queue({ projectDir: asked.projectDir, text, quiet: false });
  };

  const lookAgain = (): void => {
    if (inputs === null || inputs.projectDir === '' || inputs.selection === null) return;
    // A hung engine is not asked again until it answers.
    if (!unended.get(inputs.source) && deps.visible()) void look(false);
  };

  return {
    update(next) {
      const before = inputs?.projectDir ?? '';
      if (before !== '' && before !== next.projectDir) {
        const { view } = inputs!.fields;
        const text = stringifyWire(
          buildEditorContext({ view, scenePath: null, selection: null, error: NO_LONGER_OPEN }),
          2,
        );
        queue({ projectDir: before, text, quiet: true });
        told = false;
        failed = false;
      }
      inputs = next;
      clearTimeout(debounce);
      if (next.projectDir === '') return;
      looking ??= setInterval(lookAgain, LOOK_EVERY_MS);
      debounce = setTimeout(() => void look(true), DEBOUNCE_MS);
    },
    dispose() {
      clearTimeout(debounce);
      clearInterval(looking);
      looking = undefined;
      inputs = null;
    },
  };
}
