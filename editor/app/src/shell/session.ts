// The main session's unsaved mark and save path, and what each way out does to them. Pure.
//
// The edits live in the engine, so leaving an engine does not lose them: the mark is kept, bound to
// the address, until that game is gone or the scene is loaded or saved.

import type { SceneChangeOutcome } from './sceneChange';

export interface KeptMark {
  readonly url: string;
  readonly scene: string;
  /** The last sim frame seen from the engine, or `null` when none was. */
  readonly frame: number | null;
}

/** Something to tell the human until dismissed: the edits are `lost`, or the game may still hold
 *  them (`held`). */
export interface SessionNotice {
  readonly kind: 'lost' | 'held';
  readonly scene: string;
  readonly url: string;
}

export interface SessionState {
  readonly url: string | null;
  readonly savePath: string;
  /** Edits made, and how many of them are on disk or gone. */
  readonly edits: number;
  readonly cleared: number;
  readonly frame: number | null;
  /** Saves in flight: request id to the path and the edit count when it was sent. */
  readonly sent: ReadonlyMap<number, { readonly path: string; readonly upTo: number }>;
  readonly kept: readonly KeptMark[];
  readonly notices: readonly SessionNotice[];
}

export type SessionEvent =
  | { readonly type: 'edit' }
  | { readonly type: 'sent'; readonly id: number; readonly path: string }
  | { readonly type: 'rejected'; readonly id: number }
  | { readonly type: 'saved'; readonly id: number }
  | { readonly type: 'changed'; readonly outcome: SceneChangeOutcome }
  | { readonly type: 'frame'; readonly frame: number | null }
  | { readonly type: 'attached'; readonly url: string }
  | { readonly type: 'probed'; readonly url: string; readonly frame: number }
  | { readonly type: 'detached'; readonly frame: number | null }
  | { readonly type: 'retriesEnded' }
  | { readonly type: 'gameExited'; readonly url: string }
  /** The human accepted losing the scene edits. */
  | { readonly type: 'forget' }
  | { readonly type: 'dismiss'; readonly index: number };

export const INITIAL_SESSION: SessionState = {
  url: null,
  savePath: '',
  edits: 0,
  cleared: 0,
  frame: null,
  sent: new Map(),
  kept: [],
  notices: [],
};

export function isDirty(state: SessionState): boolean {
  return state.edits > state.cleared;
}

export function noticeText({ kind, scene }: SessionNotice): string {
  const name = scene === '' ? 'the scene' : scene;
  return kind === 'lost'
    ? `The unsaved edits to ${name} are lost: the game that held them is gone.`
    : `Lost the connection to the game. It may still hold the unsaved edits to ${name}.`;
}

/** A frame behind the last one seen is a new engine. */
export function isNewEngine(lastFrame: number | null, frame: number): boolean {
  return lastFrame !== null && frame < lastFrame;
}

function without<K, V>(map: ReadonlyMap<K, V>, key: K): ReadonlyMap<K, V> {
  const next = new Map(map);
  next.delete(key);
  return next;
}

function clearUpTo(state: SessionState, upTo: number): number {
  return Math.max(state.cleared, upTo);
}

/** Keeps the current mark against its address, leaving the current session clean. */
function detach(state: SessionState): SessionState {
  if (state.url === null || !isDirty(state)) {
    return { ...state, url: null };
  }
  const mark: KeptMark = { url: state.url, scene: state.savePath, frame: state.frame };
  return { ...state, url: null, cleared: state.edits, kept: [...state.kept.filter((k) => k.url !== state.url), mark] };
}

function lose(state: SessionState, url: string): SessionState {
  const current = state.url === url && isDirty(state);
  const kept = state.kept.find((k) => k.url === url);
  if (!current && kept === undefined) {
    return state;
  }
  const notice: SessionNotice = { kind: 'lost', scene: current ? state.savePath : (kept?.scene ?? ''), url };
  return {
    ...state,
    cleared: current ? state.edits : state.cleared,
    kept: state.kept.filter((k) => k.url !== url),
    notices: [...state.notices.filter((n) => !(n.kind === 'held' && n.url === url)), notice],
  };
}

export function reduceSession(state: SessionState, event: SessionEvent): SessionState {
  switch (event.type) {
    case 'edit':
      return { ...state, edits: state.edits + 1 };
    case 'sent':
      return { ...state, sent: new Map(state.sent).set(event.id, { path: event.path, upTo: state.edits }) };
    case 'rejected':
      return { ...state, sent: without(state.sent, event.id) };
    case 'saved': {
      // The entry stays for the `scene.changed` that may still be on its way.
      const save = state.sent.get(event.id);
      return save === undefined ? state : { ...state, cleared: clearUpTo(state, save.upTo) };
    }
    case 'changed': {
      const { outcome } = event;
      const own = outcome.ownSaveId === null ? undefined : state.sent.get(outcome.ownSaveId);
      return {
        ...state,
        savePath: outcome.savePath ?? state.savePath,
        cleared: outcome.clearDirty ? clearUpTo(state, own?.upTo ?? state.edits) : state.cleared,
        sent: outcome.ownSaveId === null ? state.sent : without(state.sent, outcome.ownSaveId),
      };
    }
    case 'frame':
      return event.frame === null ? state : { ...state, frame: event.frame };
    case 'attached': {
      const left = state.url === null || state.url === event.url ? state : detach(state);
      const mark = left.kept.find((k) => k.url === event.url);
      return {
        ...left,
        url: event.url,
        sent: new Map(),
        savePath: mark?.scene ?? left.savePath,
        frame: mark === undefined ? left.frame : mark.frame,
        edits: mark === undefined ? left.edits : left.edits + 1,
        kept: left.kept.filter((k) => k.url !== event.url),
        notices: left.notices.filter((n) => !(n.kind === 'held' && n.url === event.url)),
      };
    }
    case 'probed': {
      if (state.url !== event.url) {
        return state;
      }
      // With a new engine, the one with the edits is gone.
      const next = isNewEngine(state.frame, event.frame) ? lose(state, event.url) : state;
      return { ...next, frame: event.frame };
    }
    case 'detached':
      return detach(event.frame === null ? state : { ...state, frame: event.frame });
    case 'retriesEnded':
      if (state.url === null || !isDirty(state)) {
        return state;
      }
      return {
        ...state,
        notices: [
          ...state.notices.filter((n) => !(n.kind === 'held' && n.url === state.url)),
          { kind: 'held', scene: state.savePath, url: state.url },
        ],
      };
    case 'gameExited':
      return lose(state, event.url);
    case 'forget':
      return { ...state, cleared: state.edits, kept: [] };
    case 'dismiss':
      return { ...state, notices: state.notices.filter((_, i) => i !== event.index) };
  }
}
