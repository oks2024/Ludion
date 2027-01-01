import type { ResponseBody } from '@ludion/protocol';
import { describe, expect, it } from 'vitest';
import type { EditorMode } from '../App';
import { FRESH_WATCH, noteAnswer, parseRun, pressedWatch, runLabel, watchPoll } from './runLabel';

/** Feeds `frames` under `mode`; returns the indices of the polls that say "ask". */
function asks(mode: EditorMode, frames: readonly (number | null)[]): number[] {
  let watch = FRESH_WATCH;
  return frames.flatMap((frame, i) => {
    const step = watchPoll(watch, mode, frame);
    watch = step.watch;
    return step.ask ? [i] : [];
  });
}

const still = (n: number): number[] => Array<number>(n).fill(5);
const moving = (n: number): number[] => Array.from({ length: n }, (_, i) => i);

describe('parseRun and runLabel', () => {
  const describing = (run: unknown): ResponseBody =>
    ({ kind: 'engine_description', description: { run } }) as unknown as ResponseBody;

  it.each([
    ['running', 'play'],
    ['paused', 'edit'],
    ['stepping', 'edit'],
  ])('a %s engine is %s', (state, label) => {
    const run = parseRun(describing({ state, speed: 1, playback: null, panic: false, edits: 0 }));
    expect(run).not.toBeNull();
    expect(runLabel(run!)).toBe(label);
  });

  it('is null for an engine that reports none', () => {
    expect(parseRun(describing(undefined))).toBeNull();
    expect(parseRun(describing({ state: 'asleep' }))).toBeNull();
    expect(parseRun({ kind: 'ack' } as ResponseBody)).toBeNull();
  });
});

describe('watchPoll', () => {
  it.each<[string, EditorMode, (number | null)[], number[]]>([
    ['the engine runs under Play', 'play', moving(20), []],
    ['the engine is paused under Edit', 'edit', still(20), []],
    ['the frame moves under Edit', 'edit', moving(3), [2]],
    ['the frame stands under Play', 'play', still(3), [2]],
    ['one disagreeing poll is nothing', 'play', [1, 1, 2, 3, 3, 4], []],
    ['an agent takes one step under Edit', 'edit', [5, 5, 6, 6, 6], []],
    ['slow motion keeps Play', 'play', [1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3], [2]],
    ['a poll with no frame counts for nothing', 'play', [5, null, 5, null, 5], [4]],
  ])('%s', (_, mode, frames, expected) => {
    expect(asks(mode, frames)).toEqual(expected);
  });

  it('doubles the wait after each answer that keeps the label, up to a minute of polls', () => {
    expect(asks('play', still(655))).toEqual([2, 6, 14, 30, 62, 126, 254, 454, 654]);
  });

  it.each([
    ['8 agreeing polls in a row bring the wait back to 2', 8, [2, 6, 16]],
    ['7 leave it', 7, [2, 6]],
  ])('%s', (_, agreeing, expected) => {
    const running = Array.from({ length: agreeing }, (_, i) => 6 + i);
    const last = running[running.length - 1]!;
    expect(asks('play', [...still(7), ...running, last, last])).toEqual(expected);
  });

  const describing = (description: object): ResponseBody =>
    ({ kind: 'engine_description', description }) as unknown as ResponseBody;

  /** The polls that ask, out of 20 standing ones under Play. */
  const standing = (from: typeof FRESH_WATCH): number => {
    let watch = from;
    return still(20).filter((frame) => {
      const step = watchPoll(watch, 'play', frame);
      watch = step.watch;
      return step.ask;
    }).length;
  };

  it('never asks an engine again that answered without a run state, a button press aside', () => {
    const deaf = noteAnswer(FRESH_WATCH, describing({}));
    expect(standing(deaf)).toBe(0);
    expect(standing(pressedWatch(deaf))).toBe(0);
    expect(standing(watchPoll(deaf, 'edit', 1).watch)).toBe(0);
  });

  it.each([
    ['one with a run state', describing({ run: { state: 'running' } })],
    ['a reply of another kind', { kind: 'ack' } as ResponseBody],
  ])('keeps asking after %s', (_, body) => {
    expect(standing(noteAnswer(FRESH_WATCH, body))).toBeGreaterThan(0);
  });

  it('starts over when the label changes', () => {
    let watch = FRESH_WATCH;
    for (const frame of still(7)) watch = watchPoll(watch, 'play', frame).watch;
    const moved = [8, 9, 10].map((frame) => {
      const step = watchPoll(watch, 'edit', frame);
      watch = step.watch;
      return step.ask;
    });
    expect(moved).toEqual([false, false, true]);
  });
});
