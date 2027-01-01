// What the designer reads while the game builds: the host's `BuildState` turned into words.

import { draftKey } from '../systems/drafts';
import type { BuildState, CompileError } from './host';

export interface ScreenError {
  readonly title: string;
  /** Where it is, or `''` when no place is known. */
  readonly place: string;
  /** What the Open button opens, or `null` for a place outside the game's own code. */
  readonly open: { readonly path: string; readonly line: number } | null;
  /** The compiler's own text. */
  readonly rendered: string;
}

export interface Screen {
  readonly tone: 'busy' | 'error' | 'stopped';
  readonly title: string;
  readonly detail: string;
  /** A share of the parts from 0 to 1, `busy` when there is no share to show, `null` for no bar. */
  readonly bar: number | 'busy' | null;
  /** Whether `detail` counts time, so that the window has to run a clock. */
  readonly timed: boolean;
  readonly errors: readonly ScreenError[];
  readonly more: string | null;
  readonly details: string;
  readonly actions: readonly ('stop' | 'again')[];
  readonly againLabel: 'Try again' | 'Build again';
}

export function stopwatch(ms: number): string {
  const all = Math.max(0, Math.floor(ms / 1000));
  const hours = Math.floor(all / 3600);
  const minutes = Math.floor(all / 60) % 60;
  const seconds = String(all % 60).padStart(2, '0');
  return hours > 0 ? `${hours}:${String(minutes).padStart(2, '0')}:${seconds}` : `${minutes}:${seconds}`;
}

const EMPTY = {
  bar: null,
  timed: false,
  errors: [],
  more: null,
  details: '',
  againLabel: 'Build again',
} as const;

function busy(title: string, detail: string, time: string | null, bar: number | 'busy' = 'busy'): Screen {
  return {
    ...EMPTY,
    tone: 'busy',
    title,
    detail: time === null ? detail : detail === '' ? time : `${detail} ${time}`,
    bar,
    timed: time !== null,
    actions: ['stop'],
  };
}

function screenError(error: CompileError): ScreenError {
  if (error.origin === 'engine' || error.origin === 'library') {
    return { title: error.title, place: 'In the engine, not in your game', open: null, rendered: error.rendered };
  }
  const name = error.shown ?? error.file;
  const place = name === null ? '' : error.line === null ? name : `${name}, line ${error.line}`;
  const open =
    error.origin === 'project' && error.file !== null ? { path: error.file, line: error.line ?? 0 } : null;
  return { title: error.title, place, open, rendered: error.rendered };
}

/** `null` when there is nothing to show. */
export function buildScreen(state: BuildState, projectName: string, elapsedMs: number): Screen | null {
  const time = stopwatch(elapsedMs);
  switch (state.phase) {
    case 'idle':
    case 'running':
      return null;
    case 'engine':
      return busy("Getting the editor's engine ready", 'Only after the engine changed.', time);
    case 'assets':
      return busy('Getting the models ready', '', time);
    case 'starting':
      return busy(`Starting ${projectName}`, '', null);
    case 'building': {
      if (state.waiting) {
        return busy('Waiting for another build to finish', 'This one goes on by itself.', time);
      }
      const title = `Building ${projectName}`;
      const { done, total, current } = state;
      if (done === null || total === null || total <= 0) {
        return busy(
          title,
          'The first build can take several minutes. You can look at assets meanwhile.',
          time,
        );
      }
      const parts = `${done} of ${total} ${total === 1 ? 'part' : 'parts'}`;
      const now = current === null ? '' : `, now ${current}`;
      return busy(title, `${parts}${now}.`, time, Math.min(1, done / total));
    }
    case 'stopped':
      return {
        ...EMPTY,
        tone: 'stopped',
        title: 'The build was stopped',
        detail: 'Build it to play and edit the game. Your assets work without it.',
        actions: ['again'],
      };
    case 'failed': {
      const failure = state.failure;
      const hidden = failure?.hidden ?? 0;
      return {
        ...EMPTY,
        tone: 'error',
        title: failure?.title ?? 'The game could not be built.',
        detail: failure?.advice ?? 'Try again.',
        errors: failure?.errors.map(screenError) ?? [],
        more: hidden > 0 ? `And ${hidden} more.` : null,
        details: failure?.details ?? '',
        actions: ['again'],
        againLabel: failure?.kind === 'compile' ? 'Build again' : 'Try again',
      };
    }
  }
}

export interface HeldBar {
  readonly run: number;
  readonly value: number;
}

/** A state that names no project is taken as this one's. */
export function forProject(state: BuildState, projectDir: string): boolean {
  return state.project === null || draftKey(state.project) === draftKey(projectDir);
}

/** The words for a screen reader: they change with the phase, never with a number or the time. */
export function announcement(screen: Screen | null): string {
  if (screen === null) {
    return '';
  }
  return screen.tone === 'error' ? `${screen.title} ${screen.detail}` : screen.title;
}

export interface DraftLink {
  readonly path: string;
  /** The file's name, or its place in the project when another draft has the same name. */
  readonly name: string;
}

export function fileName(path: string): string {
  return path.slice(Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\')) + 1);
}

/** The drafts among `paths` (separators already folded) that belong to the project. */
export function projectDrafts(paths: readonly string[], projectDir: string): DraftLink[] {
  const root = `${draftKey(projectDir)}/`;
  const own = paths.filter((path) => draftKey(path).startsWith(root));
  const names = own.map((path) => fileName(path).toLowerCase());
  return own.map((path, i) => {
    const twice = names.indexOf(names[i]) !== names.lastIndexOf(names[i]);
    return { path, name: twice ? path.slice(root.length) : fileName(path) };
  });
}

/** Keeps the bar from moving back within one run: the count of parts can grow while building. */
export function holdBar(
  held: HeldBar | null,
  run: number,
  bar: Screen['bar'],
): { readonly held: HeldBar | null; readonly bar: Screen['bar'] } {
  const before = held !== null && held.run === run ? held : null;
  if (typeof bar !== 'number') {
    return { held: before, bar };
  }
  const value = before === null ? bar : Math.max(before.value, bar);
  return { held: { run, value }, bar: value };
}

/** Whether to say that the running game is older than its code. */
export function rebuildHint(state: BuildState): boolean {
  return state.phase === 'running' && state.stale;
}
