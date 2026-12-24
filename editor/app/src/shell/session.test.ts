import { describe, expect, it } from 'vitest';
import { INITIAL_SESSION, isDirty, reduceSession, type SessionEvent, type SessionState } from './session';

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
