import { describe, expect, it, vi } from 'vitest';
import { DraftStore } from '../editor/systems/drafts';
import type { ChoiceRequest } from './choice';
import { createCloseHandler, createLeave, type Exit, type LeaveDeps, type RejectedText } from './leave';
import type { Settled } from './settleWrites';
import type { FieldLeft } from '../viewer/rejectedFields';
import { INITIAL_SESSION, reduceSession, type SessionEvent } from './session';
import { sceneChangeOutcome } from './sceneChange';
import { pickScene } from './sceneList';
import { createSceneSaver, type SaveResult } from './sceneSave';
import { SCENE_SAVE_UNLOADABLE_CODE } from './saveResult';
import { ProtocolError } from '../protocol/client';
import { UnsavedList, type UnsavedEntry } from './unsaved';

const EXITS: readonly Exit[] = ['close', 'switch', 'restart', 'scene', 'disconnect'];
const SAVED = { kind: 'saved', body: { kind: 'ok' }, frame: 1 } as unknown as SaveResult;

function rig(answers: (string | null)[] = []) {
  let state = INITIAL_SESSION;
  const dispatch = (event: SessionEvent) => {
    state = reduceSession(state, event);
  };
  dispatch({ type: 'attached', url: 'ws://a' });
  dispatch({ type: 'changed', outcome: { resetEditState: true, clearDirty: true, savePath: 'level.yaml', ownSaveId: null } });
  const unsaved = new UnsavedList();
  const drafts = new DraftStore(unsaved);
  const asked: ChoiceRequest[] = [];
  const reported: string[] = [];
  const deps = {
    flush: async (): Promise<void> => {},
    session: () => state,
    entries: () => unsaved.entries(),
    closes: (entry: UnsavedEntry) => entry.key.startsWith('file:open'),
    terminals: () => ['claude 1'],
    leaveField: (): FieldLeft => 'none',
    settle: vi.fn(async (): Promise<Settled> => 'settled'),
    refusals: (): number => 0,
    pending: (): boolean => false,
    rejectedField: (): RejectedText | null => null,
    canSave: (): boolean => true,
    scene: (): number => 0,
    probePlayed: async (): Promise<boolean> => false,
    inPlay: (): boolean => false,
    choose: async (request: ChoiceRequest): Promise<string | null> => {
      asked.push(request);
      return answers.shift() ?? 'cancel';
    },
    save: vi.fn(async (_playedAccepted: boolean): Promise<SaveResult> => {
      dispatch({ type: 'sent', id: 1, path: 'level.yaml' });
      dispatch({ type: 'saved', id: 1 });
      return SAVED;
    }),
    report: (message: string) => reported.push(message),
  } satisfies LeaveDeps;
  return { deps, asked, reported, dispatch, unsaved, drafts };
}

const ids = (request: ChoiceRequest) => request.buttons.map((b) => b.id);

describe('confirmLeave', () => {
  it('a clean session that has run asks nothing on any exit', async () => {
    const { deps, asked, dispatch } = rig();
    dispatch({ type: 'frame', frame: 900 });
    const leave = createLeave(deps);
    for (const exit of EXITS) {
      expect(await leave(exit)).toBe(true);
    }
    expect(asked).toEqual([]);
  });

  it('draft, switch, Discard, close: no second question', async () => {
    const { deps, asked, drafts } = rig(['discard']);
    drafts.edit('C:/game/src/lib.rs', 'x', null);
    const leave = createLeave(deps);
    expect(await leave('switch')).toBe(true);
    expect(await leave('close')).toBe(true);
    expect(asked).toHaveLength(1);
    expect(asked[0].message).toContain('C:/game/src/lib.rs');
  });

  it('Discard in the scene picker leaves a code draft alone and does not name it', async () => {
    const { deps, asked, dispatch, drafts } = rig(['discard']);
    drafts.edit('C:/game/src/lib.rs', 'x', null);
    dispatch({ type: 'edit' });
    const load = vi.fn(async () => {});
    const leave = createLeave(deps);
    expect(await pickScene('other.yaml', { confirm: () => leave('scene'), load })).toBe('loaded');
    expect(asked[0].message).not.toContain('lib.rs');
    expect(drafts.list()).toHaveLength(1);
  });

  it('asks after another client restored a snapshot over unsaved edits', async () => {
    const { deps, asked, dispatch } = rig(['cancel']);
    dispatch({ type: 'edit' });
    const restore = { kind: 'restore', request_id: 8 } as const;
    dispatch({ type: 'changed', outcome: sceneChangeOutcome(restore, new Map(), 'level.yaml') });
    expect(await createLeave(deps)('close')).toBe(false);
    expect(asked[0].message).toContain('Not saved to disk');
  });

  it('a played world: one dialog that says so, and Cancel saves nothing', async () => {
    const { deps, asked, dispatch } = rig(['cancel', 'save']);
    deps.probePlayed = async () => true;
    dispatch({ type: 'edit' });
    const leave = createLeave(deps);
    expect(await leave('close')).toBe(false);
    expect(deps.save).not.toHaveBeenCalled();
    expect(asked[0].message).toContain('has run');
    expect(asked[0].buttons.find((b) => b.id === 'save')?.label).toBe('Save anyway');
    expect(await leave('close')).toBe(true);
    expect(deps.save).toHaveBeenCalledWith(true);
    expect(asked).toHaveLength(2);
  });

  it('a save that does not land stays', async () => {
    for (const kind of ['failed', 'conflict', 'refused', 'cancelled'] as const) {
      const { deps, dispatch } = rig(['save']);
      deps.save = vi.fn(async () => ({ kind }) as SaveResult);
      dispatch({ type: 'edit' });
      expect(await createLeave(deps)('close')).toBe(false);
    }
  });

  it.each(['close', 'switch', 'scene'] as const)(
    'a refused save leaves Discard and Cancel of %s, and the question can be asked again',
    async (exit) => {
      const { deps, asked, dispatch } = rig(['save', 'cancel', 'discard']);
      deps.save = vi.fn(async () => ({ kind: 'refused', reason: 'Not saved: a field' }) as SaveResult);
      dispatch({ type: 'edit' });
      const leave = createLeave(deps);

      expect(await leave(exit)).toBe(false);
      expect(await leave(exit)).toBe(false);
      expect(await leave(exit)).toBe(true);

      expect(deps.save).toHaveBeenCalledTimes(1);
      expect(asked.map(ids)).toEqual(Array(3).fill(['save', 'discard', 'cancel']));
    },
  );

  it('an edit that lands during the save is asked about again', async () => {
    const { deps, asked, dispatch } = rig(['save', 'cancel']);
    deps.save = vi.fn(async () => {
      dispatch({ type: 'sent', id: 1, path: 'level.yaml' });
      dispatch({ type: 'edit' });
      dispatch({ type: 'saved', id: 1 });
      return SAVED;
    });
    dispatch({ type: 'edit' });
    expect(await createLeave(deps)('close')).toBe(false);
    expect(asked).toHaveLength(2);
  });

  it('offers Save only when the scene is the one unsaved thing and can be written', async () => {
    const generated = rig();
    generated.deps.canSave = () => false;
    generated.dispatch({ type: 'edit' });
    await createLeave(generated.deps)('close');
    expect(ids(generated.asked[0])).toEqual(['discard', 'cancel']);

    const both = rig();
    both.dispatch({ type: 'edit' });
    both.drafts.edit('a.rs', 'x', null);
    await createLeave(both.deps)('close');
    expect(ids(both.asked[0])).toEqual(['discard', 'cancel']);
  });

  it('names running terminals only when closing asks anyway', async () => {
    const { deps, asked, dispatch } = rig();
    dispatch({ type: 'edit' });
    const leave = createLeave(deps);
    await leave('close');
    await leave('switch');
    expect(asked[0].message).toContain('claude 1');
    expect(asked[1].message).not.toContain('claude 1');
  });

  it('disconnect and restart neither name nor discard an unwritten file', async () => {
    for (const exit of ['disconnect', 'restart'] as const) {
      const { deps, asked, dispatch, unsaved, drafts } = rig(['discard']);
      const discard = vi.fn(() => unsaved.delete('file:a'));
      unsaved.set({ key: 'file:a', label: 'a.yaml', discard });
      drafts.edit('b.rs', 'x', null);
      dispatch({ type: 'edit' });
      expect(await createLeave(deps)(exit)).toBe(true);
      expect(discard).not.toHaveBeenCalled();
      expect(unsaved.entries().map((e) => e.key)).toContain('file:a');
      expect(drafts.list()).toHaveLength(1);
      expect(asked).toHaveLength(1);
      expect(asked[0].message).not.toMatch(/a\.yaml|b\.rs/);
    }
  });

  it('disconnect says the game keeps the scene', async () => {
    const { deps, asked, dispatch } = rig(['discard']);
    dispatch({ type: 'edit' });
    await createLeave(deps)('disconnect');
    expect(asked[0].message).toContain('keeps');
    expect(asked[0].message).toContain('undo');
  });

  it('a Save answered after the scene was replaced saves nothing, stays and says so', async () => {
    for (const played of [true, false]) {
      const { deps, reported, dispatch } = rig();
      let epoch = 1;
      deps.scene = () => epoch;
      deps.probePlayed = async () => played;
      deps.choose = async () => {
        epoch = 2;
        return 'save';
      };
      dispatch({ type: 'edit' });
      expect(await createLeave(deps)('close')).toBe(false);
      expect(deps.save).not.toHaveBeenCalled();
      expect(reported[0]).toContain('Nothing was written');
    }
  });

  it('a change of view asks only about the documents it closes, and Cancel keeps them', async () => {
    const { deps, asked, unsaved, drafts, dispatch } = rig(['cancel', 'discard']);
    const discard = vi.fn(() => unsaved.delete('file:open'));
    unsaved.set({ key: 'file:open', label: 'open.yaml', discard });
    unsaved.set({ key: 'file:kept', label: 'kept.yaml', discard: () => {} });
    drafts.edit('b.rs', 'x', null);
    dispatch({ type: 'edit' });
    const leave = createLeave(deps);
    expect(await leave('view')).toBe(false);
    expect(discard).not.toHaveBeenCalled();
    expect(asked[0].message).toContain('open.yaml');
    expect(asked[0].message).not.toMatch(/kept\.yaml|b\.rs|level\.yaml/);
    expect(ids(asked[0])).toEqual(['discard', 'cancel']);
    expect(await leave('view')).toBe(true);
    expect(discard).toHaveBeenCalledOnce();
  });

  it('a change of view with nothing to lose leaves a close in progress standing', async () => {
    const { deps, dispatch } = rig(['save']);
    let finish!: () => void;
    deps.save = vi.fn(
      () =>
        new Promise<SaveResult>((resolve) => {
          finish = () => {
            dispatch({ type: 'sent', id: 1, path: 'level.yaml' });
            dispatch({ type: 'saved', id: 1 });
            resolve(SAVED);
          };
        }),
    );
    dispatch({ type: 'edit' });
    const leave = createLeave(deps);
    const closing = leave('close');
    await vi.waitFor(() => expect(deps.save).toHaveBeenCalled());
    expect(await leave('view')).toBe(true);
    finish();
    expect(await closing).toBe(true);
  });

  it('a kept mark still asks when closing or switching, and not on a scene change', async () => {
    const { deps, asked, dispatch } = rig();
    dispatch({ type: 'edit' });
    dispatch({ type: 'detached', frame: 4 });
    const leave = createLeave(deps);
    expect(await leave('scene')).toBe(true);
    expect(await leave('close')).toBe(false);
    expect(await leave('switch')).toBe(false);
    expect(asked).toHaveLength(2);
    expect(ids(asked[0])).toEqual(['discard', 'cancel']);
  });

  it('a discard that throws stays and says so', async () => {
    const { deps, reported, unsaved } = rig(['discard']);
    unsaved.set({
      key: 'draft:a',
      label: 'a.rs',
      discard: () => {
        throw new Error('locked');
      },
    });
    expect(await createLeave(deps)('close')).toBe(false);
    expect(reported[0]).toContain('a.rs');
  });

  it('flushes before it builds the list', async () => {
    const { deps, asked, unsaved } = rig();
    unsaved.set({ key: 'file:a', label: 'a.yaml', discard: () => {} });
    deps.flush = async () => unsaved.delete('file:a');
    expect(await createLeave(deps)('close')).toBe(true);
    expect(asked).toEqual([]);
  });

  it('ignores a second request while the question is open', async () => {
    const { deps, dispatch } = rig();
    let answer!: (id: string) => void;
    let asked = 0;
    deps.choose = () => {
      asked += 1;
      return new Promise<string>((resolve) => {
        answer = resolve;
      });
    };
    dispatch({ type: 'edit' });
    const leave = createLeave(deps);
    const first = leave('close');
    await vi.waitFor(() => expect(asked).toBe(1));
    expect(await leave('close')).toBe(false);
    expect(asked).toBe(1);
    answer('discard');
    expect(await first).toBe(true);
  });

  it('a save that never answers does not take the way out away', async () => {
    const { deps, dispatch } = rig(['save', 'discard']);
    deps.save = vi.fn(() => new Promise<SaveResult>(() => {}));
    dispatch({ type: 'edit' });
    const leave = createLeave(deps);
    void leave('close');
    await vi.waitFor(() => expect(deps.save).toHaveBeenCalled());
    expect(await leave('close')).toBe(true);
  });

  it('a probe that never answers counts as played', async () => {
    vi.useFakeTimers();
    const { deps, asked, dispatch } = rig();
    deps.probePlayed = () => new Promise<boolean>(() => {});
    dispatch({ type: 'edit' });
    const left = createLeave(deps)('close');
    await vi.runAllTimersAsync();
    expect(await left).toBe(false);
    expect(asked[0].message).toContain('has run');
    vi.useRealTimers();
  });
});

describe('the window close request', () => {
  const event = () => ({ preventDefault: vi.fn() });

  it('keeps the window only when the answer is to stay', async () => {
    const stay = event();
    await createCloseHandler({ confirmLeave: async () => false, ask: async () => true })(stay);
    expect(stay.preventDefault).toHaveBeenCalled();
    const go = event();
    await createCloseHandler({ confirmLeave: async () => true, ask: async () => false })(go);
    expect(go.preventDefault).not.toHaveBeenCalled();
  });

  it('a failing check shows the error and asks; if that fails too, the window closes', async () => {
    const boom = async (): Promise<boolean> => {
      throw new Error('boom');
    };
    const ask = vi.fn(async (_message: string) => false);
    const stay = event();
    await createCloseHandler({ confirmLeave: boom, ask })(stay);
    expect(ask.mock.calls[0][0]).toContain('boom');
    expect(stay.preventDefault).toHaveBeenCalled();

    const go = event();
    await expect(createCloseHandler({ confirmLeave: boom, ask: boom })(go)).resolves.toBeUndefined();
    expect(go.preventDefault).not.toHaveBeenCalled();
  });
});

describe('leaving a scene whose base is lost', () => {
  it.each([
    ['copy', true],
    ['cancel', false],
  ])('Save, then %s: the way out is taken %s', async (second, leaves) => {
    const { deps, asked, dispatch } = rig(['save', second]);
    const saved: unknown[] = [];
    let id = 0;
    const saver = createSceneSaver();
    deps.save.mockImplementation(async (playedAccepted) => {
      const result = await saver(
        {
          path: deps.session().savePath,
          generator: { kind: 'none' },
          unsaved: deps.session().savePath,
          startFrame: () => 40,
          scene: deps.scene,
          settleCompare: async () => {},
          load: async () => {},
          call: async (command, onRequestId) => {
            onRequestId?.(++id);
            if (command.method === 'scene.save') {
              saved.push(command.params);
              if ((command.params as { path: string }).path === 'level.yaml') {
                throw new ProtocolError({ code: 'L3060', message: 'the base record is gone' });
              }
            }
            const body =
              command.method === 'scene.check'
                ? { kind: 'scene_checked', valid: false, diagnostics: [{ code: 'L1015' }] }
                : { kind: 'ack' };
            return { body: body as never, frame: 40 };
          },
          choose: deps.choose,
          onSaveStarted: (requestId, path) => {
            dispatch({ type: 'sent', id: requestId, path });
            return () => dispatch({ type: 'rejected', id: requestId });
          },
          onPlayedConfirmed: () => {},
          takenPaths: async () => ['level.yaml'],
        },
        { playedAccepted },
      );
      if (result.kind === 'saved') dispatch({ type: 'saved', id });
      return result;
    });
    dispatch({ type: 'edit' });
    expect(await createLeave(deps)('close')).toBe(leaves);
    expect(asked.map((q) => q.title)).toEqual(['Close the editor?', 'Save a full copy?']);
    expect(saved).toHaveLength(leaves ? 2 : 1);
  });
});

describe('leaving a scene that would not open again', () => {
  /** A real saver over an engine that refuses the plain save of `level.yaml`. */
  function unloadable(
    answers: (string | null)[],
    over: { forced?: Error; listing?: () => Promise<string[]> } = {},
  ) {
    const made = rig(answers);
    const { deps, dispatch } = made;
    const saved: unknown[] = [];
    const reported: unknown[] = [];
    let id = 0;
    const saver = createSceneSaver();
    deps.save.mockImplementation(async (playedAccepted) => {
      const result = await saver(
        {
          path: deps.session().savePath,
          generator: { kind: 'none' },
          unsaved: deps.session().savePath,
          startFrame: () => 40,
          scene: deps.scene,
          settleCompare: async () => {},
          load: async () => {},
          call: async (command, onRequestId) => {
            onRequestId?.(++id);
            if (command.method === 'scene.save') {
              saved.push(command.params);
              if ((command.params as { force?: boolean }).force !== true) {
                throw new ProtocolError({ code: SCENE_SAVE_UNLOADABLE_CODE, message: 'will not load' });
              }
              if (over.forced !== undefined) throw over.forced;
            }
            const body =
              command.method === 'scene.check'
                ? { kind: 'scene_checked', valid: false, diagnostics: [{ code: 'L1015' }] }
                : { kind: 'ack' };
            return { body: body as never, frame: 40 };
          },
          choose: deps.choose,
          onSaveStarted: (requestId, path) => {
            dispatch({ type: 'sent', id: requestId, path });
            return () => dispatch({ type: 'rejected', id: requestId });
          },
          onPlayedConfirmed: () => {},
          takenPaths: over.listing ?? (async () => ['level.yaml']),
        },
        { playedAccepted },
      );
      if (result.kind === 'saved') dispatch({ type: 'saved', id });
      else reported.push(result);
      return result;
    });
    dispatch({ type: 'edit' });
    return { ...made, saved, reported };
  }

  it.each([
    ['copy', true, 2],
    ['replace', true, 3],
    ['cancel', false, 1],
  ])('Save, then %s: the way out is taken %s', async (second, leaves, sends) => {
    const { deps, asked, saved } = unloadable(['save', second]);
    expect(await createLeave(deps)('close')).toBe(leaves);
    expect(asked.map((q) => q.title)).toEqual(['Close the editor?', 'This scene would not open again']);
    expect(saved).toHaveLength(sends);
  });

  it('after Cancel, closing again asks again', async () => {
    const { deps, asked } = unloadable(['save', 'cancel', 'cancel']);
    const leave = createLeave(deps);
    expect(await leave('close')).toBe(false);
    expect(await leave('close')).toBe(false);
    expect(asked).toHaveLength(3);
  });

  it('stays and shows why when the name was taken meanwhile', async () => {
    let listed = 0;
    const { deps, reported } = unloadable(['save', 'copy'], {
      listing: async () => (++listed === 1 ? [] : ['level-copy.yaml']),
    });
    expect(await createLeave(deps)('close')).toBe(false);
    expect(reported).toMatchObject([{ kind: 'refused' }]);
  });

  it.each(['copy', 'replace'])('stays and shows the error when the %s fails', async (second) => {
    const forced = new Error('read-only');
    const { deps, reported } = unloadable(['save', second], { forced });
    expect(await createLeave(deps)('close')).toBe(false);
    expect(reported).toEqual([{ kind: 'failed', error: forced }]);
  });

  it('a second close while the question is open keeps the window, and the save still lands', async () => {
    const { deps, saved } = unloadable([]);
    let answerCopy: (id: string) => void = () => {};
    let open = false;
    let asked = 0;
    deps.choose = async (request) => {
      if (open) return null;
      asked += 1;
      if (request.title === 'Close the editor?') return asked === 1 ? 'save' : 'cancel';
      open = true;
      return new Promise<string>((resolve) => {
        answerCopy = (answer) => {
          open = false;
          resolve(answer);
        };
      });
    };
    const leave = createLeave(deps);
    const first = leave('close');
    await vi.waitFor(() => expect(open).toBe(true));
    expect(await leave('close')).toBe(false);
    answerCopy('copy');
    expect(await first).toBe(false);
    expect(saved).toHaveLength(2);
  });
});

describe('a way out during Play', () => {
  it('asks for a plain Save over the held view, and asks about later edits again', async () => {
    const { deps, asked, dispatch } = rig(['discard']);
    dispatch({ type: 'edit' });
    const held = () => ({ ...deps.session(), savePath: 'held.yaml' });
    const view = held();
    const leave = createLeave({
      ...deps,
      inPlay: () => true,
      session: () => ({ ...view, cleared: view.edits - 1 }),
    });
    expect(await leave('disconnect')).toBe(true);
    expect(asked).toHaveLength(1);
    expect(asked[0].message).toBe(
      'held.yaml has unsaved changes. Disconnecting during Play gives up the way back to them.',
    );
    expect(ids(asked[0])).toEqual(['save', 'discard', 'cancel']);
  });
});

const NOT_ANSWERED = 'Not saved: the engine has not answered the last edit.';
const REFUSED = 'Not saved: the engine refused the last edit.';

describe('a way out while a field is being edited', () => {
  const LEAVES = ['close', 'switch', 'restart', 'scene', 'disconnect'] as const;

  /** A rig with the focus in a field; leaving it sends its text, which `ends` so. */
  function typing(answers: string[], ends: Settled = 'settled') {
    const r = rig(answers);
    let refused = 0;
    let focused = true;
    r.deps.refusals = () => refused;
    r.deps.leaveField = () => {
      if (!focused) return 'none';
      focused = false;
      return 'left';
    };
    let sent = false;
    r.deps.settle = vi.fn(async (): Promise<Settled> => {
      if (sent) return 'settled';
      sent = true;
      if (ends === 'settled') r.dispatch({ type: 'edit' });
      if (ends === 'refused') refused += 1;
      return ends;
    });
    return { ...r, leave: createLeave(r.deps) };
  }

  it.each(LEAVES)('%s: asks once the edit is counted, and Discard leaves', async (exit) => {
    const { leave, asked, deps } = typing(['discard']);

    expect(await leave(exit)).toBe(true);

    expect(asked).toHaveLength(1);
    expect(asked[0].message).toContain('level.yaml');
    expect(deps.save).not.toHaveBeenCalled();
  });

  it('neither waits nor asks without such a field', async () => {
    const { deps, asked } = rig();

    expect(await createLeave(deps)('close')).toBe(true);

    expect(deps.settle).not.toHaveBeenCalled();
    expect(asked).toEqual([]);
  });

  describe('with an edit on its way and no field', () => {
    /** As after a press that took the focus: nothing to leave, and an edit not yet answered. */
    function sending(ends: Settled) {
      const r = typing([ 'discard' ], ends);
      r.deps.leaveField = () => 'none';
      let pending = true;
      r.deps.pending = () => pending;
      const settle = r.deps.settle;
      r.deps.settle = vi.fn(async () => ((pending = false), settle()));
      return r;
    }

    it('asks once the edit is counted', async () => {
      const { leave, asked, deps } = sending('settled');

      expect(await leave('disconnect')).toBe(true);

      expect(deps.settle).toHaveBeenCalledTimes(1);
      expect(asked).toHaveLength(1);
    });

    it('stays once when it is refused in a clean scene', async () => {
      const { leave, asked, reported } = sending('refused');

      expect(await leave('close')).toBe(false);
      expect(reported).toEqual(['The engine refused the last edit.']);
      expect(await leave('close')).toBe(true);

      expect(asked).toEqual([]);
    });

    it('a change of view does not wait', async () => {
      const { leave, deps } = sending('settled');

      expect(await leave('view')).toBe(true);

      expect(deps.settle).not.toHaveBeenCalled();
    });
  });

  it('does not wait for a text that is not valid', async () => {
    const { deps, dispatch } = rig(['discard']);
    deps.leaveField = () => 'marked';
    dispatch({ type: 'edit' });

    expect(await createLeave(deps)('close')).toBe(true);

    expect(deps.settle).not.toHaveBeenCalled();
  });

  it('asks about a clean scene when the edit was not answered, and does not wait for it again', async () => {
    const { leave, asked, deps, reported } = typing(['save'], 'unanswered');

    expect(await leave('close')).toBe(false);

    expect(asked).toHaveLength(1);
    expect(reported).toEqual([NOT_ANSWERED]);
    expect(deps.settle).toHaveBeenCalledTimes(1);
    expect(deps.save).not.toHaveBeenCalled();
  });

  it('is left by Discard when the edit was not answered, with no second wait or question', async () => {
    const { leave, asked, deps } = typing(['discard'], 'unanswered');

    expect(await leave('close')).toBe(true);

    expect(asked).toHaveLength(1);
    expect(deps.settle).toHaveBeenCalledTimes(1);
  });

  it('stays once on a refused edit in a clean scene, and then goes', async () => {
    const { leave, asked, reported } = typing([], 'refused');

    expect(await leave('close')).toBe(false);
    expect(reported).toEqual(['The engine refused the last edit.']);
    expect(await leave('close')).toBe(true);

    expect(asked).toEqual([]);
  });

  it('asks about an unsaved scene after a refused edit: Save stays, the next Save goes through', async () => {
    const { leave, asked, deps, reported, dispatch } = typing(['save', 'cancel', 'save'], 'refused');
    dispatch({ type: 'edit' });

    expect(await leave('close')).toBe(false);
    expect(reported).toEqual([REFUSED]);
    expect(deps.save).not.toHaveBeenCalled();
    expect(await leave('close')).toBe(false);
    expect(await leave('close')).toBe(true);

    expect(asked).toHaveLength(3);
    expect(deps.save).toHaveBeenCalledTimes(1);
  });

  it('is left by Discard after a refused edit', async () => {
    const { leave, dispatch } = typing(['discard'], 'refused');
    dispatch({ type: 'edit' });

    expect(await leave('close')).toBe(true);
  });

  it('does not save when a write is refused while the question is open', async () => {
    const { deps, dispatch, reported } = rig(['save']);
    let refused = 0;
    deps.refusals = () => refused;
    const choose = deps.choose;
    deps.choose = async (request) => ((refused = 1), choose(request));
    dispatch({ type: 'edit' });

    expect(await createLeave(deps)('close')).toBe(false);

    expect(reported).toEqual([REFUSED]);
    expect(deps.save).not.toHaveBeenCalled();
  });

  it('keeps the way out shut while the edit is waited for', async () => {
    const { deps, dispatch, asked } = rig(['cancel']);
    let answer = (_: Settled): void => {};
    deps.leaveField = () => 'left';
    deps.settle = vi.fn(() => new Promise<Settled>((resolve) => (answer = resolve)));
    const leave = createLeave(deps);

    const first = leave('close');
    deps.leaveField = () => 'none';
    expect(await leave('close')).toBe(false);
    dispatch({ type: 'edit' });
    answer('settled');

    expect(await first).toBe(false);
    expect(asked).toHaveLength(1);
  });

  it('a change of view leaves the field alone', async () => {
    const { leave, deps } = typing([]);

    expect(await leave('view')).toBe(true);

    expect(deps.settle).not.toHaveBeenCalled();
  });
});

describe('a way out of a clean scene beside a text that is not valid', () => {
  function marked() {
    const r = rig(['discard']);
    const field = { element: {}, name: 'intensity', text: '1,5', focus: vi.fn() };
    r.deps.rejectedField = () => field;
    return { ...r, field, leave: createLeave(r.deps) };
  }
  const WORDS = '`intensity` holds something that is not valid. Correct it, or try again to leave without it.';

  it('stays once, says which field and goes to it, then goes', async () => {
    const { leave, field, reported, asked } = marked();

    expect(await leave('close')).toBe(false);
    expect(reported).toEqual([WORDS]);
    expect(field.focus).toHaveBeenCalledTimes(1);
    expect(await leave('close')).toBe(true);

    expect(asked).toEqual([]);
    expect(await leave('close')).toBe(false);
  });

  it('stays again when the text has changed', async () => {
    const { leave, field } = marked();
    expect(await leave('close')).toBe(false);

    field.text = '1,6';

    expect(await leave('close')).toBe(false);
    expect(await leave('close')).toBe(true);
  });

  it('asks as always when the scene is unsaved, and Discard leaves', async () => {
    const { leave, dispatch, asked } = marked();
    dispatch({ type: 'edit' });

    expect(await leave('close')).toBe(true);

    expect(asked).toHaveLength(1);
  });
});
