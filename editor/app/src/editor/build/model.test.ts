import { describe, expect, it } from 'vitest';
import type { BuildFailure, BuildPhase, BuildState, CompileError } from './host';
import {
  announcement,
  buildScreen,
  forProject,
  holdBar,
  projectDrafts,
  rebuildHint,
  stopwatch,
} from './model';

const state = (phase: BuildPhase, more: Partial<BuildState> = {}): BuildState => ({
  slot: 'game',
  run: 1,
  project: 'C:/games/moth',
  phase,
  done: null,
  total: null,
  current: null,
  waiting: false,
  elapsedMs: 0,
  stale: false,
  warning: null,
  failure: null,
  ...more,
});

const error = (more: Partial<CompileError> = {}): CompileError => ({
  title: 'cannot find value `speed`',
  code: 'E0425',
  file: 'C:/games/moth/src/movement.rs',
  shown: 'src/movement.rs',
  line: 42,
  column: 5,
  origin: 'project',
  rendered: 'error[E0425]',
  ...more,
});

const failed = (more: Partial<BuildFailure> = {}): BuildState =>
  state('failed', {
    failure: {
      kind: 'compile',
      title: "The game's code has an error.",
      advice: 'Open the first one, fix it, then build again.',
      details: 'text',
      errors: [error()],
      hidden: 0,
      ...more,
    },
  });

const screen = (s: BuildState, elapsed = 0) => buildScreen(s, 'Moth', elapsed)!;

describe('buildScreen', () => {
  it('says what each phase does', () => {
    expect(screen(state('engine'), 65_000)).toMatchObject({
      title: "Getting the editor's engine ready",
      detail: 'Only after the engine changed. 1:05',
      bar: 'busy',
      actions: ['stop'],
    });
    expect(screen(state('assets'), 5_000)).toMatchObject({ title: 'Getting the models ready', detail: '0:05' });
    expect(screen(state('building'), 12_000)).toMatchObject({
      title: 'Building Moth',
      detail: 'The first build can take several minutes. You can look at assets meanwhile. 0:12',
      bar: 'busy',
    });
    const counted = state('building', { done: 120, total: 345, current: 'ludion-renderer' });
    expect(screen(counted, 151_000)).toMatchObject({
      title: 'Building Moth',
      detail: '120 of 345 parts, now ludion-renderer. 2:31',
      bar: 120 / 345,
    });
    expect(screen(state('building', { waiting: true, done: 1, total: 2 }), 40_000)).toMatchObject({
      title: 'Waiting for another build to finish',
      detail: 'This one goes on by itself. 0:40',
      bar: 'busy',
    });
    expect(screen(state('starting'), 9_000)).toMatchObject({ title: 'Starting Moth', detail: '', timed: false });
    expect(screen(state('stopped'))).toMatchObject({
      title: 'The build was stopped',
      detail: 'Build it to play and edit the game. Your assets work without it.',
      bar: null,
      actions: ['again'],
      againLabel: 'Build again',
    });
  });

  it('shows nothing when idle or running', () => {
    expect(buildScreen(state('idle'), 'Moth', 0)).toBeNull();
    expect(buildScreen(state('running'), 'Moth', 0)).toBeNull();
  });

  it('counts one part without a plural', () => {
    expect(screen(state('building', { done: 0, total: 1 })).detail).toBe('0 of 1 part. 0:00');
  });

  it('shows one error with its place and what Open opens', () => {
    const s = screen(failed());
    expect(s).toMatchObject({
      tone: 'error',
      title: "The game's code has an error.",
      detail: 'Open the first one, fix it, then build again.',
      more: null,
      againLabel: 'Build again',
    });
    expect(s.errors).toEqual([
      {
        title: 'cannot find value `speed`',
        place: 'src/movement.rs, line 42',
        open: { path: 'C:/games/moth/src/movement.rs', line: 42 },
        rendered: 'error[E0425]',
      },
    ]);
  });

  it('keeps the order of many errors and says how many are left out', () => {
    const errors = [error({ title: 'b' }), error({ title: 'a' })];
    const s = screen(failed({ errors, hidden: 12 }));
    expect(s.errors.map((e) => e.title)).toEqual(['b', 'a']);
    expect(s.more).toBe('And 12 more.');
    expect(screen(failed({ hidden: 1 })).more).toBe('And 1 more.');
  });

  it('opens nothing outside the game, or without a file', () => {
    for (const origin of ['engine', 'library'] as const) {
      expect(screen(failed({ errors: [error({ origin })] })).errors[0]).toMatchObject({
        place: 'In the engine, not in your game',
        open: null,
      });
    }
    const bare = error({ file: null, shown: null, line: null, origin: null });
    expect(screen(failed({ errors: [bare] })).errors[0]).toMatchObject({ place: '', open: null });
  });

  it('offers to try again for what is not the code', () => {
    for (const kind of ['offline', 'engineMissing'] as const) {
      expect(screen(failed({ kind, errors: [] })).againLabel).toBe('Try again');
    }
  });
});

describe('the bar', () => {
  it('never moves back within one run', () => {
    const first = holdBar(null, 1, 0.5);
    const back = holdBar(first.held, 1, 0.4);
    expect(back.bar).toBe(0.5);
    const waiting = holdBar(back.held, 1, 'busy');
    expect(waiting.bar).toBe('busy');
    expect(holdBar(waiting.held, 1, 0.1).bar).toBe(0.5);
    expect(holdBar(waiting.held, 2, 0.1).bar).toBe(0.1);
  });
});

it('writes a stopwatch', () => {
  expect([5_900, 760_000, 3_723_000].map(stopwatch)).toEqual(['0:05', '12:40', '1:02:03']);
});

it('hints at a rebuild only for a running game with changed code', () => {
  expect(rebuildHint(state('running', { stale: true }))).toBe(true);
  expect(rebuildHint(state('running'))).toBe(false);
  expect(rebuildHint(state('stopped', { stale: true }))).toBe(false);
});

describe('whose state it is', () => {
  it('takes the same project however it is written, and no project at all', () => {
    for (const project of [null, 'C:/games/moth', 'C:\\games\\moth', 'c:/Games/Moth/']) {
      expect(forProject(state('running', { project }), 'C:\\games\\moth')).toBe(true);
    }
    expect(forProject(state('running', { project: 'C:/games/other' }), 'C:/games/moth')).toBe(false);
  });

  it('lists the drafts of the project, with the folder when names repeat', () => {
    const paths = ['C:/games/moth/a/mod.rs', 'C:/games/moth/b/mod.rs', 'C:/games/moth2/c.rs'];
    expect(projectDrafts(paths, 'c:\\games\\moth').map((d) => d.name)).toEqual(['a/mod.rs', 'b/mod.rs']);
  });

  it('reads out no number and no time', () => {
    expect(announcement(null)).toBe('');
    const screen = buildScreen(state('building', { done: 1, total: 2 }), 'Moth', 5000);
    expect(announcement(screen)).toBe('Building Moth');
  });
});
