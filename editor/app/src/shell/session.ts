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

/** Something to tell the human until dismissed: the edits are `lost`, the game may still hold them
 *  (`held`), the scene was loaded again over them (`replaced`), or another client put the world back
 *  to another state (`rewound`). */
export interface SessionNotice {
  readonly kind: 'lost' | 'held' | 'replaced' | 'rewound';
  readonly scene: string;
  readonly url: string;
  /** `rewound` only: the restore cleared the Save path. */
  readonly saveOff?: boolean;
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
  /** Loads in flight: request id to the path sent. */
  readonly loads: ReadonlyMap<number, string>;
  readonly kept: readonly KeptMark[];
  readonly notices: readonly SessionNotice[];
}

export type SessionEvent =
  | { readonly type: 'edit' }
  | { readonly type: 'sent'; readonly id: number; readonly path: string }
  | { readonly type: 'loadSent'; readonly id: number; readonly path: string }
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
  loads: new Map(),
  kept: [],
  notices: [],
};

export function isDirty(state: SessionState): boolean {
  return state.edits > state.cleared;
}

export function noticeText({ kind, scene, saveOff }: SessionNotice): string {
  const name = scene === '' ? 'the scene' : scene;
  if (kind === 'replaced') {
    return `The scene was loaded again. The unsaved edits to ${name} are gone.`;
  }
  if (kind === 'rewound') {
    const gone = `Another client put the world back to another state. The unsaved edits to ${name} may be gone`;
    return saveOff
      ? `${gone}. Save is off, because this world no longer comes from a scene file; another client can write it with \`scene.save\`.`
      : `${gone}: check before you save.`;
  }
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

/** The notices after another client replaced a world that held unsaved edits. */
function noticeReplaced(state: SessionState, outcome: SceneChangeOutcome): readonly SessionNotice[] {
  const url = state.url ?? '';
  const scene = state.savePath;
  if (outcome.replaced === 'gone') {
    return [...state.notices, { kind: 'replaced', scene, url }];
  }
  const saveOff = outcome.savePath === '';
  // One per address: a client that scrubs a sequence restores many times a second.
  const shown = state.notices.find((n) => n.kind === 'rewound' && n.url === url);
  if (shown === undefined) {
    return [...state.notices, { kind: 'rewound', scene, url, ...(saveOff && { saveOff }) }];
  }
  return saveOff && !shown.saveOff ? state.notices.map((n) => (n === shown ? { ...n, saveOff } : n)) : state.notices;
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
    case 'loadSent':
      return { ...state, loads: new Map(state.loads).set(event.id, event.path) };
    case 'rejected':
      return { ...state, sent: without(state.sent, event.id), loads: without(state.loads, event.id) };
    case 'saved': {
      // The entry stays for the `scene.changed` that may still be on its way.
      const save = state.sent.get(event.id);
      return save === undefined ? state : { ...state, cleared: clearUpTo(state, save.upTo) };
    }
    case 'changed': {
      const { outcome } = event;
      const own = outcome.ownSaveId === null ? undefined : state.sent.get(outcome.ownSaveId);
      const notices = outcome.replaced !== undefined && isDirty(state) ? noticeReplaced(state, outcome) : state.notices;
      return {
        ...state,
        notices,
        loads: outcome.ownLoadId === undefined ? state.loads : without(state.loads, outcome.ownLoadId),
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
        loads: new Map(),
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
