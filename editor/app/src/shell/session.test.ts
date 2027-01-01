import { describe, expect, it } from 'vitest';
import { sceneChangeOutcome } from './sceneChange';
import { INITIAL_SESSION, isDirty, noticeText, reduceSession, type SessionEvent, type SessionState } from './session';

const URL_A = 'ws://a';

function run(events: readonly SessionEvent[], from: SessionState = INITIAL_SESSION): SessionState {
  return events.reduce(reduceSession, from);
}

const loaded: SessionEvent = {
  type: 'changed',
  outcome: { resetEditState: true, clearDirty: true, savePath: 'level.yaml', ownSaveId: null },
};
const open = run([{ type: 'attached', url: URL_A }, loaded]);
const ownSave = (id: number): SessionEvent => ({
  type: 'changed',
  outcome: { resetEditState: false, clearDirty: true, savePath: 'level.yaml', ownSaveId: id },
});

describe('the unsaved mark', () => {
  it('a save clears only the edits made before it was sent', () => {
    const sent = run([{ type: 'edit' }, { type: 'sent', id: 7, path: 'level.yaml' }, { type: 'edit' }], open);
    expect(isDirty(run([{ type: 'saved', id: 7 }, ownSave(7)], sent))).toBe(true);
    expect(isDirty(run([ownSave(7), { type: 'saved', id: 7 }], sent))).toBe(true);
  });

  it('a save with no later edit clears it', () => {
    const state = run([{ type: 'edit' }, { type: 'sent', id: 7, path: 'level.yaml' }, { type: 'saved', id: 7 }], open);
    expect(isDirty(state)).toBe(false);
  });

  it('disconnect then reconnect to the same engine is still unsaved', () => {
    const gone = run([{ type: 'edit' }, { type: 'detached', frame: 40 }], open);
    expect(gone.kept.map((k) => k.scene)).toEqual(['level.yaml']);
    const back = run([{ type: 'attached', url: URL_A }, { type: 'probed', url: URL_A, frame: 40 }], gone);
    expect(isDirty(back)).toBe(true);
    expect(back.kept).toEqual([]);
    expect(back.notices).toEqual([]);
  });

  it('another address is clean while the first engine keeps its mark', () => {
    const other = run([{ type: 'edit' }, { type: 'detached', frame: 40 }, { type: 'attached', url: 'ws://b' }], open);
    expect(isDirty(other)).toBe(false);
    expect(other.kept).toHaveLength(1);
  });

  it('a game that exits under a dirty scene leaves a message naming it', () => {
    const state = run([{ type: 'edit' }, { type: 'gameExited', url: URL_A }, { type: 'detached', frame: 40 }], open);
    expect(state.notices).toEqual([{ kind: 'lost', scene: 'level.yaml', url: URL_A }]);
    expect(isDirty(state)).toBe(false);
    expect(state.kept).toEqual([]);
    expect(run([{ type: 'dismiss', index: 0 }], state).notices).toEqual([]);
  });

  it('a game that exits after Disconnect loses the kept mark, with the message', () => {
    const state = run([{ type: 'edit' }, { type: 'detached', frame: 40 }, { type: 'gameExited', url: URL_A }], open);
    expect(state.kept).toEqual([]);
    expect(state.notices.map((n) => n.kind)).toEqual(['lost']);
  });

  it('a new engine answering the reconnect loses the edits', () => {
    const state = run(
      [{ type: 'edit' }, { type: 'frame', frame: 90 }, { type: 'attached', url: URL_A }, { type: 'probed', url: URL_A, frame: 3 }],
      open,
    );
    expect(state.notices.map((n) => n.kind)).toEqual(['lost']);
    expect(isDirty(state)).toBe(false);
  });

  it('retries that end say the game may still hold the edits, and keep the mark', () => {
    const state = run([{ type: 'edit' }, { type: 'retriesEnded' }], open);
    expect(state.notices.map((n) => n.kind)).toEqual(['held']);
    expect(isDirty(state)).toBe(true);
    expect(run([{ type: 'attached', url: URL_A }], state).notices).toEqual([]);
  });

  it('a clean session that ran says nothing when its game exits', () => {
    const state = run([{ type: 'frame', frame: 500 }, { type: 'gameExited', url: URL_A }], open);
    expect(state.notices).toEqual([]);
  });
});

describe('a scene replaced over unsaved edits', () => {
  /** What the app dispatches for a `scene.changed` load answering request `id`. */
  const load = (state: SessionState, id: number): SessionEvent => {
    const own = new Map([...state.loads]);
    const data = { kind: 'load', path: 'other.yaml', request_id: id } as const;
    return { type: 'changed', outcome: sceneChangeOutcome(data, new Map(), state.savePath, own) };
  };
  const sent: SessionEvent = { type: 'loadSent', id: 3, path: 'other.yaml' };

  it('says nothing about a load of our own', () => {
    const state = run([{ type: 'edit' }, sent], open);
    const after = run([load(state, 3)], state);
    expect(after.notices).toEqual([]);
    expect(after.loads.size).toBe(0);
  });

  it('forgets a refused load, so its id is another client’s', () => {
    const state = run([{ type: 'edit' }, sent, { type: 'rejected', id: 3 }], open);
    expect(run([load(state, 3)], state).notices).toHaveLength(1);
  });

  it('names the scene whose edits another client’s load dropped', () => {
    const state = run([{ type: 'edit' }], open);
    const after = run([load(state, 8)], state);
    expect(after.notices).toEqual([{ kind: 'replaced', scene: 'level.yaml', url: URL_A }]);
    expect(noticeText(after.notices[0]!)).toBe(
      'The scene was loaded again. The unsaved edits to level.yaml are gone.',
    );
    expect(isDirty(after)).toBe(false);
  });

  /** A restore; with a `path` the world still comes from that file. */
  const restore = (state: SessionState, id: number, path?: string): SessionEvent => {
    const data = { kind: 'restore', request_id: id, path } as const;
    return { type: 'changed', outcome: sceneChangeOutcome(data, new Map(), state.savePath) };
  };

  it('keeps the mark when another client restores, and says the edits may be gone', () => {
    const state = run([{ type: 'edit' }], open);
    const after = run([restore(state, 8, 'level.yaml')], state);
    expect(after.notices).toEqual([{ kind: 'rewound', scene: 'level.yaml', url: URL_A }]);
    expect(noticeText(after.notices[0]!)).toBe(
      'Another client put the world back to another state. The unsaved edits to level.yaml may be gone: check before you save.',
    );
    expect(isDirty(after)).toBe(true);
  });

  const SAVE_OFF =
    'Another client put the world back to another state. The unsaved edits to level.yaml may be gone. Save is off, because this world no longer comes from a scene file; another client can write it with `scene.save`.';

  it('says that Save is off after a restore that cleared the path', () => {
    const state = run([{ type: 'edit' }], open);
    const after = run([restore(state, 8)], state);
    expect(after.savePath).toBe('');
    expect(after.notices.map(noticeText)).toEqual([SAVE_OFF]);
  });

  it('turns "check before you save" into "Save is off" when a later restore clears the path, once', () => {
    const state = run([{ type: 'edit' }], open);
    const kept = run([restore(state, 8, 'level.yaml')], state);
    const cleared = run([restore(kept, 9)], kept);
    expect(cleared.notices.map(noticeText)).toEqual([SAVE_OFF]);
    const repeated = run([restore(cleared, 10)], cleared);
    expect(repeated.notices).toEqual(cleared.notices);
    expect(run([restore(repeated, 11, 'level.yaml')], repeated).notices).toEqual(cleared.notices);
  });

  it('tells every load over unsaved edits, with its scene', () => {
    const load = (path: string, id: number): SessionEvent => ({
      type: 'changed',
      outcome: sceneChangeOutcome({ kind: 'load', path, request_id: id }, new Map(), 'level.yaml'),
    });
    const after = run(
      [load('a.yaml', 1), { type: 'edit' }, load('b.yaml', 2), { type: 'edit' }, load('c.yaml', 3)],
      open,
    );
    expect(after.notices).toEqual([
      { kind: 'replaced', scene: 'a.yaml', url: URL_A },
      { kind: 'replaced', scene: 'b.yaml', url: URL_A },
    ]);
  });

  it('adds no second restore notice while one is shown', () => {
    const state = run([{ type: 'edit' }], open);
    const scrubbed = run([restore(state, 8), restore(state, 9), restore(state, 10)], state);
    expect(scrubbed.notices).toHaveLength(1);
    const dismissed = run([{ type: 'dismiss', index: 0 }, restore(scrubbed, 11)], scrubbed);
    expect(dismissed.notices).toHaveLength(1);
  });

  it('says nothing when there was nothing unsaved', () => {
    expect(run([load(open, 8)], open).notices).toEqual([]);
  });
});
