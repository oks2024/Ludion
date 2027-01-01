// Play is a trial: it takes a snapshot, and Edit goes back to it, with the unsaved mark, the save
// path, the selection and the undo history of that moment. When the world was edited during Play,
// Edit asks first, and every way out that saves goes back before it writes. Pure, deps injected.
// The engine sends a pass's events after its replies, so only the event of our own restore says that
// no older change is still on its way.

import type { ResponseBody, SceneChangedData } from '@ludion/protocol';
import type { EditorMode } from '../App';
import { gateFor, type GateClient } from '../editor/editGate';
import { parseSceneBase } from '../editor/scene-base';
import type { EntityId, HistoryCopy } from '../editor/undo';
import { ProtocolError } from '../protocol/client';
import { toDiagnostic, type DiagnosticView } from '../viewer/diagnostic';
import type { ChoiceRequest } from './choice';
import type { StartFrame } from './playedWorld';
import type { SceneChangeOutcome } from './sceneChange';
import type { GeneratorState } from './sceneList';
import type { SaveResult } from './sceneSave';
import { isDirty, type HeldFate, type SessionState } from './session';

/** What is copied from the editor when Play is pressed, and put back by Edit. */
export interface LiveState {
  readonly dirty: boolean;
  readonly savePath: string;
  readonly generator: GeneratorState;
  readonly startFrame: StartFrame;
  readonly selection: EntityId | null;
  readonly history: HistoryCopy;
}

export interface PutBack {
  /** Null when the engine was reconnected meanwhile: the history starts empty. */
  readonly history: HistoryCopy | null;
  readonly selection: EntityId | null;
  readonly startFrame: StartFrame;
  readonly savePath: string;
  readonly dirty: boolean;
}

/** What a save is told about the scene, when the editor's own values may be old. */
export type SaveTarget = Pick<LiveState, 'savePath' | 'generator' | 'dirty'>;

export interface PlayDeps {
  /** The live client, behind its edit gate; null when there is none. */
  readonly client: () => GateClient | null;
  /** The folder scene paths are relative to; `''` when unknown. */
  readonly root: () => string;
  readonly label: () => EditorMode;
  readonly setLabel: (label: EditorMode) => void;
  /** Called at the start and the end of a transition: answers about the run state are old. */
  readonly pressed: () => void;
  readonly settleCompare: () => Promise<void>;
  readonly clearCompare: () => void;
  /** A number that changes when the world is replaced or the connection is. */
  readonly scene: () => number;
  readonly raiseScene: () => void;
  readonly live: () => LiveState;
  readonly putBack: (state: PutBack) => void;
  readonly restoreSent: (requestId: number) => void;
  readonly rejected: (requestId: number) => void;
  readonly markUnsaved: () => void;
  /** Empties the live save path and marks the scene unsaved: which scene the engine holds is not
   *  known. */
  readonly forgetPath: () => void;
  /** The held scene was unsaved and there is no going back to it. */
  readonly lost: (scene: string) => void;
  /** Takes `message` away if the banner still shows it. */
  readonly withdraw: (message: string) => void;
  /** Resolves null when another question is already open. */
  readonly choose: (request: ChoiceRequest) => Promise<string | null>;
  readonly report: (diagnostic: DiagnosticView | null) => void;
  /** The editor's own scene load. */
  readonly load: (path: string) => Promise<unknown>;
  /** The game was paused in Play when Edit was pressed: Cancel leaves it so. */
  readonly paused?: () => boolean;
}

export type PlayEvent =
  | { readonly type: 'changed'; readonly data: SceneChangedData; readonly outcome: SceneChangeOutcome }
  | { readonly type: 'reloaded'; readonly path: string }
  /** An edit of this editor. */
  | { readonly type: 'edit' }
  /** An `engine.describe` reply from the live client. */
  | { readonly type: 'described'; readonly body: ResponseBody }
  /** A save of this editor that the engine answered. */
  | { readonly type: 'saved'; readonly path: string }
  /** The live client was replaced by a new connection to the same session. */
  | { readonly type: 'client' }
  /** Teardown, project switch or game restart: there is nothing to go back to. */
  | { readonly type: 'drop' };

export type EditOutcome =
  /** Nothing was held: the sim is paused. */
  | 'paused'
  /** The engine sent no event of our restore: what it holds is not sure. */
  | 'unconfirmed'
  | 'back'
  | 'kept'
  | 'cancelled'
  | 'failed'
  | 'replaced'
  | 'busy';

export interface PlaySession {
  readonly play: () => Promise<void>;
  readonly edit: () => Promise<EditOutcome>;
  /** For a `changed`: what it did to a held session, or undefined when none was held. */
  readonly on: (event: PlayEvent) => HeldFate | undefined;
  readonly held: () => boolean;
  readonly busy: () => boolean;
  /** The unsaved state as a way out has to see it. */
  readonly view: (state: SessionState) => SessionState;
  /** What a game that exits takes with it; undefined when nothing is held. */
  readonly atStake: (state: SessionState) => { readonly scene: string; readonly unsaved: boolean } | undefined;
  /** The scene whose unsaved edits a reload would throw away: the held one while a session is held,
   *  else the live one at `path` if `dirty`. */
  readonly lostByReload: (state: SessionState, path: string, dirty: boolean) => string | null;
  /** Asks before a reload that gives up a held session's unsaved edits; true to go on. */
  readonly confirmReload: (state: SessionState) => Promise<boolean>;
  /** Where a way out would save; null when nothing is held. */
  readonly target: () => SaveTarget | null;
  /** A way out's Save: goes back first, so that the authored scene is what gets written. */
  readonly exitSave: (save: (target?: SaveTarget) => Promise<SaveResult>) => Promise<SaveResult>;
}

interface Held {
  readonly snapshot: Record<string, unknown>;
  /** The engine's count of edits when the snapshot was taken. */
  readonly edits: number;
  seenEdits: boolean;
  readonly dirty: boolean;
  readonly savePath: string;
  readonly generator: GeneratorState;
  readonly startFrame: StartFrame;
  readonly selection: EntityId | null;
  history: HistoryCopy | null;
  /** The snapshot holds no own edit of its based scene. */
  readonly unedited: boolean;
  readonly based: boolean;
  /** The files of the `base:` chain, relative to the scene folder. */
  readonly baseFiles: readonly string[];
  savedInPlay: boolean;
  readonly reloaded: Set<string>;
  /** The connection was lost meanwhile, so Edit cannot know what changed and asks. */
  reconnected: boolean;
}

// Nothing on the wire tells a rebuilt process from the old one, and nobody reads the count of edits
// regularly during Play.
const RECONNECTED =
  'The connection to the game was lost during Play, as it is when the game is rebuilt. Changes made before that cannot be seen.';

/** `givenUp` is the held scene, when Keep gives up its unsaved edits for another scene's. */
const keepQuestion = (givenUp: string | null, reconnected: boolean, seen: boolean): ChoiceRequest => ({
  title: 'Keep the changes made during Play?',
  message: [
    reconnected ? RECONNECTED : null,
    seen ? 'Changes were made during Play.' : null,
    'Go back to the scene as it was, or keep the changes?',
    givenUp === null ? null : `The unsaved edits to ${givenUp} are given up if you keep the changes.`,
  ]
    .filter((sentence) => sentence !== null)
    .join(' '),
  buttons: [
    { id: 'back', label: 'Go back' },
    { id: 'keep', label: 'Keep the changes' },
    { id: 'cancel', label: 'Cancel' },
  ],
  cancel: 'cancel',
});

const reloadQuestion = (scene: string): ChoiceRequest => ({
  title: 'Reload the scene?',
  message: `Reload the scene? The unsaved edits to ${scene} are thrown away.`,
  buttons: [
    { id: 'reload', label: 'Reload scene' },
    { id: 'cancel', label: 'Cancel' },
  ],
  cancel: 'cancel',
});

/** The engine's count of applied edits, or null from an engine that reports no run state. */
function editsOf(body: ResponseBody): number | null {
  const reply = body as { kind?: unknown; description?: { run?: { edits?: unknown } } };
  const edits = reply.kind === 'engine_description' ? reply.description?.run?.edits : undefined;
  return typeof edits === 'number' ? edits : null;
}

const GONE = 'Another client replaced the scene: Edit will not go back to the scene of before Play.';

const NOT_HELD = 'The scene was replaced as Play started: Edit will not go back to it.';

const NO_WAY_BACK = 'Edit will not go back to this scene.';

const STILL = 'The engine has not answered yet: still going back.';

const LOADED = 'Another client loaded a scene as Edit went back. The scene of before Play is in place.';

const REPLACED = 'Another client replaced the scene as Edit went back. The scene of before Play is in place.';

// It may be an edit of this editor.
const EDITED = 'The world was edited as Edit went back. Those edits are gone.';

const LOST_PATH =
  'The connection was lost as Edit went back. Save is off until you press Edit again, because it is not known which scene the engine holds.';

const SAVE_OFF =
  'Save is off: another client put the world into another state. Press Edit to go back to the scene as it was.';

const savedMeanwhile = (scene: string): string =>
  `${scene} was saved by another client as Edit went back. Save to put the authored scene back.`;

const UNCONFIRMED = 'The engine did not confirm that it went back. Check the scene before you save.';

const UNKNOWN =
  'The engine did not confirm that it went back, and the scene was replaced meanwhile. Save is off, because it is not known which scene the engine holds.';

const LOADED_AFTER = 'Another client replaced the scene as Edit went back. Nothing was saved.';

const UNDER_WAY = 'Play or Edit is still under way. Try again.';

/** How long a reply may take before the human is told. A large scene takes long, and giving up would
 *  leave it open which world the engine holds, so the wait goes on. */
const SLOW_REPLY_MS = 10_000;

/** How long after the reply our restore's event may take: a failed subscription never sends it. */
const EVENT_MS = 2_000;

const NOWHERE =
  'The changes are kept, but this world no longer comes from a scene file, so it cannot be saved here. Another client can write it with scene.save.';

const slashed = (path: string): string => path.replace(/\\/g, '/');

/** Whether `path`, relative or absolute as a reload reports it, is one of `files` under `root`. An
 *  absolute one is matched by the folder's name: the host may have resolved links in what is above. */
function isOneOf(files: readonly string[], root: string, path: string): boolean {
  const folder = slashed(root).split('/').filter(Boolean).pop();
  const reported = slashed(path);
  return files.some((file) => reported === file || (folder !== undefined && reported.endsWith(`/${folder}/${file}`)));
}

/** What a restore's report says the rebuilt game could not take back, or null. */
function leftOut(body: ResponseBody | null): string | null {
  type Entry = { kind: string; component?: string; field?: string; removed?: readonly string[] };
  const entries = (body as { report?: { entries?: readonly Entry[] } } | null)?.report?.entries ?? [];
  const names = entries.flatMap(({ kind, component, field, removed }) => {
    if (kind === 'component_migrated') return (removed ?? []).map((lost) => `${component}.${lost}`);
    if (kind === 'engine_version_differs') return [];
    return [component ?? field ?? kind];
  });
  if (names.length === 0) return null;
  return `The game was rebuilt since Play was pressed. Going back left out: ${[...new Set(names)].join(', ')}.`;
}

/** A restore of ours that is on its way, and what other clients did meanwhile. */
interface Going {
  readonly held: Held;
  id: number | null;
  /** Another client loaded a scene. */
  loaded: boolean;
  /** Another client put the world into another state without loading one. */
  rewound: boolean;
  /** The world was replaced by anything but our restore. */
  replaced: boolean;
  /** Another client saved the held path. */
  saved: boolean;
  /** Set once the wait is over: put back on our event, without one, or the session was dropped. */
  end: 'back' | 'unconfirmed' | 'unknown' | 'dropped' | null;
  readonly ended: Promise<void>;
  readonly dropped: Promise<null>;
  readonly finish: (end: NonNullable<Going['end']>) => void;
}

const call = async (client: GateClient, command: Parameters<GateClient['callFull']>[0]): Promise<ResponseBody> =>
  (await client.callFull(command)).body;

const nextTask = (): Promise<void> => new Promise((done) => setTimeout(done, 0));

/** The scene whose unsaved edits go with a held session, or null: the held one if it is unsaved,
 *  else the live one, which may be another level. */
function atRisk(held: Held, live: Pick<LiveState, 'dirty' | 'savePath'>): string | null {
  if (held.dirty || held.savedInPlay) return held.savePath;
  return live.dirty ? live.savePath || held.savePath : null;
}

export function createPlaySession(deps: PlayDeps): PlaySession {
  let held: Held | null = null;
  let busy = false;
  /** Moves when what is being taken must not be held. */
  let drops = 0;
  let going: Going | null = null;
  /** A restore whose wait ended without its event, which may still come. */
  let late: Going | null = null;
  /** Another client replaced the world after the state was put back. */
  let replacedSince = false;

  const fail = (error: unknown): void => deps.report(toDiagnostic(error));
  const say = (message: string): void => deps.report({ code: null, message, help: null });
  /** The label is the torn-down session's no more. */
  const label = (client: GateClient, mode: EditorMode): void => {
    if (deps.client() === client) deps.setLabel(mode);
  };

  const resume = async (client: GateClient): Promise<void> => {
    try {
      await client.callFull({ method: 'sim.resume' });
      label(client, 'play');
    } catch (error) {
      fail(error);
      label(client, 'edit');
    }
  };

  /** Holds the session as it is now, behind every write sent before and ahead of every later one. */
  const take = async (client: GateClient): Promise<void> => {
    // The label first: it ends a held drag, whose last write the step then waits for.
    deps.setLabel('play');
    await nextTask();
    const at = drops;
    try {
      await deps.settleCompare();
      let replaced = false;
      const done = await gateFor(client).step(async (raw) => {
        const epoch = deps.scene();
        await raw({ method: 'sim.pause' });
        // Describe comes first: an edit in between then costs a question and is never missed.
        const described = await raw({ method: 'engine.describe' });
        const edits = editsOf(described);
        if (edits !== null) {
          const reply = await raw({ method: 'engine.snapshot' });
          if (reply.kind !== 'snapshot') throw new Error('The engine sent no snapshot.');
          replaced = deps.scene() !== epoch;
          if (drops === at && !replaced) {
            const base = parseSceneBase(described);
            const snapshot = reply.snapshot as Record<string, unknown>;
            held = {
              ...deps.live(),
              snapshot,
              edits,
              seenEdits: false,
              unedited: typeof snapshot.base_unedited === 'string',
              based: base !== null,
              baseFiles: base?.layers ?? [],
              savedInPlay: false,
              reloaded: new Set(),
              reconnected: false,
            };
          }
        }
        return { remaps: [], refs: new Map() };
      });
      if (drops === at && (done === null || replaced)) say(NOT_HELD);
    } catch (error) {
      const diagnostic = toDiagnostic(error);
      const why = diagnostic.message.replace(/\.?$/, '.');
      deps.report({ ...diagnostic, message: `${why} ${NO_WAY_BACK}` });
    }
  };

  /** Puts the editor's state of before Play back. Without `known`, the engine may hold any scene: no
   *  path is kept, so that nothing is written to a file it does not come from. */
  const putBack = (h: Held, known: boolean): void => {
    deps.raiseScene();
    deps.clearCompare();
    deps.putBack(
      known
        ? {
            history: h.history,
            selection: h.selection,
            startFrame: h.startFrame,
            savePath: h.savePath,
            dirty: h.dirty || h.savedInPlay,
          }
        : { history: null, selection: null, startFrame: null, savePath: '', dirty: true },
    );
    held = null;
    replacedSince = false;
  };

  const startGoing = (h: Held): Going => {
    let end = (): void => {};
    let drop = (): void => {};
    const g: Going = {
      held: h,
      id: null,
      loaded: false,
      rewound: false,
      replaced: false,
      saved: false,
      end: null,
      ended: new Promise((resolve) => (end = resolve)),
      dropped: new Promise((resolve) => (drop = () => resolve(null))),
      finish: (how) => {
        if (g.end !== null) return;
        g.end = how;
        if (how === 'dropped') drop();
        // Now, so that no later event lands between the confirmation and what it allows.
        else putBack(h, how !== 'unknown');
        if (how === 'unconfirmed' || how === 'unknown') late = g;
        end();
      },
    };
    return g;
  };

  interface Went {
    readonly going: Going;
    /** Null when the reply was not waited for. */
    readonly reply: ResponseBody | null;
    /** The engine's count just ahead of the restore. */
    readonly edits: number | null;
  }

  /** Restores the snapshot of `h` and puts the editor's state of that moment back, on the event of
   *  our own restore: an event that comes after the reply may still be older than the restore. */
  const restore = async (client: GateClient, h: Held): Promise<Went | 'ended' | 'lost' | 'unrun'> => {
    /** `ended`: the session is over and there was nothing to put back. `lost`: the connection
     *  failed, and which scene the engine holds is not known. */
    let result: Went | 'ended' | 'lost' = 'ended';
    const done = await gateFor(client).step(async (_raw, send) => {
      if (held === h) {
        const g = startGoing(h);
        going = g;
        let slow = false;
        const waiting = setTimeout(() => {
          slow = true;
          say(STILL);
        }, SLOW_REPLY_MS);
        /** Ends the wait for the reply, before anything else is said. */
        const answeredNow = (): void => {
          clearTimeout(waiting);
          if (slow) deps.report(null);
          slow = false;
        };
        let silent: ReturnType<typeof setTimeout> | undefined;
        try {
          // Both at once: what the engine counts here is all that the restore throws away.
          const counted = send({ method: 'engine.describe' }).then(
            (reply) => editsOf(reply.body),
            () => null,
          );
          const answered = send({ method: 'engine.restore', params: { snapshot: h.snapshot } }, (sent) => {
            g.id = sent;
            deps.restoreSent(sent);
          });
          const reply = await Promise.race([answered, g.dropped]);
          answeredNow();
          const edits = reply === null ? null : await counted;
          if (reply !== null && g.end === null) {
            silent = setTimeout(() => g.finish(g.replaced ? 'unknown' : 'unconfirmed'), EVENT_MS);
            await g.ended;
          }
          result = { going: g, reply: reply?.body ?? null, edits };
        } catch (error) {
          answeredNow();
          // Our event says that it worked, whatever became of the reply.
          if (g.end === 'back') result = { going: g, reply: null, edits: null };
          else {
            if (g.id !== null) deps.rejected(g.id);
            if (held !== h) throw error;
            // Only an error the engine sent says that our restore was not applied.
            if (!(error instanceof ProtocolError)) {
              if (!g.replaced) throw error;
              // The session stays held: Edit after the reconnect restores, which settles it all.
              deps.forgetPath();
              say(LOST_PATH);
              result = 'lost';
            } else {
              if (!g.loaded) throw error;
              held = null;
              say(GONE);
              if (h.dirty || h.savedInPlay) deps.lost(h.savePath);
              result = 'ended';
            }
          }
        } finally {
          clearTimeout(waiting);
          clearTimeout(silent);
          going = null;
        }
      }
      return { remaps: [], refs: new Map() };
    });
    return done === null ? 'unrun' : result;
  };

  /** What changed on disk during Play, which the restored world does not have. */
  const catchUp = async (client: GateClient, h: Held, words: string): Promise<void> => {
    /** A failure leaves what going back had to say on show. */
    const failed = (error: unknown): void => {
      const diagnostic = toDiagnostic(error);
      deps.report({ ...diagnostic, message: words === '' ? diagnostic.message : `${words} ${diagnostic.message}` });
    };
    for (const path of h.reloaded) {
      // Reloading a base file reloads the scene: the load below covers one that changed, and one
      // that was only touched needs nothing.
      if (path.endsWith('.wgsl') || isOneOf(h.baseFiles, deps.root(), path)) continue;
      try {
        await client.callFull({ method: 'asset.reload', params: { path } });
      } catch (error) {
        failed(error);
      }
    }
    // A restore over a changed base loses the base record. The file is newer, and loading it is
    // safe only when nothing unsaved is in the world.
    if (!h.based || !h.unedited || h.dirty || h.savedInPlay || h.savePath === '') return;
    try {
      const described = await call(client, { method: 'engine.describe' });
      if (parseSceneBase(described) === null && !replacedSince) await deps.load(h.savePath);
    } catch (error) {
      failed(error);
    }
  };

  const goBack = async (client: GateClient, h: Held): Promise<EditOutcome> => {
    /** The session was dropped while we waited: there is nothing left to go back to. */
    const dropped = (): EditOutcome => {
      label(client, 'edit');
      return 'replaced';
    };
    // Read before our own pause below.
    const wasPaused = deps.paused?.() ?? false;
    let paused = false;
    try {
      await client.callFull({ method: 'sim.pause' });
      paused = true;
      await deps.settleCompare();
      const edits = editsOf(await call(client, { method: 'engine.describe' }));
      if (held !== h) return dropped();
      const seen = h.seenEdits || edits !== h.edits;
      const asked = h.reconnected || seen;
      if (asked) {
        const elsewhere = (h.dirty || h.savedInPlay) && deps.live().savePath !== h.savePath;
        const answer = await deps.choose(keepQuestion(elsewhere ? h.savePath : null, h.reconnected, seen));
        if (held !== h) return dropped();
        if (answer === 'keep') {
          held = null;
          deps.markUnsaved();
          label(client, 'edit');
          return 'kept';
        }
        if (answer !== 'back') {
          label(client, 'edit');
          if (!wasPaused) await resume(client);
          return 'cancelled';
        }
      }
      const went = await restore(client, h);
      // Before a load, which pauses the sim again under an Edit label.
      label(client, 'edit');
      if (went === 'unrun') {
        say('The scene was replaced as Edit went back. Press Edit again.');
        return 'failed';
      }
      if (went === 'lost') return 'failed';
      if (went === 'ended' || went.going.end === 'dropped') return 'replaced';
      const { going: g, reply } = went;
      if (g.end !== 'back') {
        say(g.end === 'unknown' ? UNKNOWN : UNCONFIRMED);
        return 'unconfirmed';
      }
      const words = [
        g.loaded ? LOADED : g.rewound ? REPLACED : null,
        g.saved ? savedMeanwhile(h.savePath) : null,
        !asked && !g.replaced && went.edits !== null && went.edits !== edits ? EDITED : null,
        leftOut(reply),
      ]
        .filter((word) => word !== null)
        .join(' ');
      if (words !== '') say(words);
      await catchUp(client, h, words);
      return 'back';
    } catch (error) {
      fail(error);
      // The game stays paused where the pause landed.
      if (paused) label(client, 'edit');
      return 'failed';
    }
  };

  /** One transition at a time. */
  const transition = async <T>(other: T, run: (client: GateClient) => Promise<T>): Promise<T> => {
    const client = deps.client();
    if (busy || client === null) return other;
    busy = true;
    late = null;
    deps.pressed();
    deps.report(null);
    try {
      return await run(client);
    } finally {
      busy = false;
      deps.pressed();
    }
  };

  const play = (): Promise<void> =>
    transition(undefined, async (client) => {
      // Under a Play label somebody else may have resumed the game: a snapshot would hold a played
      // world, so none is taken.
      if (held === null && deps.label() === 'edit') await take(client);
      await resume(client);
    });

  const edit = (): Promise<EditOutcome> =>
    transition<EditOutcome>('busy', async (client) => {
      if (held !== null) return goBack(client, held);
      try {
        await client.callFull({ method: 'sim.pause' });
        label(client, 'edit');
        return 'paused';
      } catch (error) {
        fail(error);
        return 'failed';
      }
    });

  const saved = (path: string): void => {
    if (held !== null && path === held.savePath) held.savedInPlay = true;
  };

  /** Takes note of another change around our restore, for what is said about it. */
  const note = (g: Going, data: SceneChangedData, outcome: SceneChangeOutcome): void => {
    if (data.kind === 'save') {
      if (data.path !== g.held.savePath) return;
      g.held.savedInPlay = true;
      if (outcome.ownSaveId === null) g.saved = true;
    } else {
      g.replaced = true;
      if (data.request_id == null || outcome.ownLoadId !== undefined) return;
      if (data.kind === 'load') g.loaded = true;
      else if (data.kind !== 'switch') g.rewound = true;
    }
  };

  const isOurs = (g: Going, outcome: SceneChangeOutcome): boolean =>
    outcome.ownRestoreId !== undefined && outcome.ownRestoreId === g.id;

  /** Our event after all. Where the world was seen replaced, ours came last, so the path of the held
   *  scene is right again; the history is not, as something may have been edited since. */
  const arrivedLate = (g: Going): void => {
    const h = g.held;
    const words: string[] = [];
    if (g.replaced || g.end === 'unknown') {
      deps.raiseScene();
      deps.clearCompare();
      deps.putBack({ history: null, selection: null, startFrame: h.startFrame, savePath: h.savePath, dirty: true });
      words.push(g.loaded ? LOADED : REPLACED);
    } else {
      deps.withdraw(UNCONFIRMED);
      if (g.saved) deps.markUnsaved();
    }
    if (g.saved) words.push(savedMeanwhile(h.savePath));
    if (words.length > 0) say(words.join(' '));
  };

  const changed = (data: SceneChangedData, outcome: SceneChangeOutcome): HeldFate | undefined => {
    const kept: HeldFate = { kind: 'kept' };
    // Before our event, another change may be older than our restore, so it ends nothing: what the
    // editor takes from it is overwritten when the state is put back.
    if (going !== null && going.end === null && held === going.held) {
      if (isOurs(going, outcome)) going.finish('back');
      else note(going, data, outcome);
      return kept;
    }
    // Our event is still expected after the wait: a change is noted for it, and counts as any other.
    if (late !== null) {
      if (isOurs(late, outcome)) {
        const g = late;
        late = null;
        arrivedLate(g);
        return kept;
      }
      note(late, data, outcome);
    }
    if (held === null) {
      if (outcome.replaced !== undefined) replacedSince = true;
      return undefined;
    }
    if (data.kind === 'save') {
      if (data.path != null && data.path === held.savePath) {
        saved(data.path);
        if (outcome.ownSaveId === null) {
          say(`${data.path} was saved while the game was running. Press Edit, then Save, to put the authored scene back.`);
        }
      }
      return kept;
    }
    // Another client's restore or scrub took the path: say why Save is off, once for a scrub.
    if (data.kind !== 'load' && data.request_id != null && outcome.savePath === '' && deps.live().savePath !== '') {
      say(SAVE_OFF);
    }
    // Only a client's load ends the session. A change without a request id is the game's own: a
    // level switch, a replay, a changed base file. A client's restore keeps it, because a scrubbed
    // sequence sends the same event; a restore counts as an edit, so Edit asks.
    if (data.kind !== 'load' || data.request_id == null) return kept;
    const risked = atRisk(held, deps.live());
    if (outcome.ownLoadId === undefined) say(GONE);
    const scene = held.savePath;
    held = null;
    drops += 1;
    return { kind: 'dropped', scene: risked ?? scene, unsaved: risked !== null };
  };

  const reconnected = (h: Held): void => {
    // The history names entities of the old connection's world.
    h.history = null;
    h.reconnected = true;
  };

  const on = (event: PlayEvent): HeldFate | undefined => {
    switch (event.type) {
      case 'changed':
        return changed(event.data, event.outcome);
      case 'reloaded':
        held?.reloaded.add(event.path);
        break;
      case 'edit':
        if (held !== null) held.seenEdits = true;
        break;
      case 'described': {
        const edits = editsOf(event.body);
        if (held !== null && edits !== null && edits !== held.edits) held.seenEdits = true;
        break;
      }
      case 'saved':
        saved(event.path);
        break;
      case 'client':
        // The new connection never sends the old restore's event.
        late = null;
        if (held !== null) reconnected(held);
        break;
      case 'drop':
        held = null;
        drops += 1;
        going?.finish('dropped');
        late = null;
        break;
    }
  };

  const target = (): SaveTarget | null => {
    if (held === null) return null;
    const { savePath, generator, dirty, savedInPlay } = held;
    const live = deps.live();
    // Not read yet when Play was pressed.
    const known = generator.kind === 'unknown' && live.savePath === savePath ? live.generator : generator;
    return { savePath, generator: known, dirty: dirty || savedInPlay };
  };

  const lostByReload = (state: SessionState, path: string, dirty: boolean): string | null => {
    if (held === null) return dirty ? path : null;
    return atRisk(held, { dirty: isDirty(state), savePath: state.savePath });
  };

  return {
    play,
    edit,
    on,
    held: () => held !== null,
    lostByReload,
    confirmReload: async (state) => {
      const scene = held === null ? null : lostByReload(state, '', false);
      return scene === null || (await deps.choose(reloadQuestion(scene))) === 'reload';
    },
    atStake: (state) => {
      if (held === null) return undefined;
      const risked = lostByReload(state, state.savePath, isDirty(state));
      return { scene: risked ?? held.savePath, unsaved: risked !== null };
    },
    busy: () => busy,
    // `leave.ts` reads `edits` to know what an answer covered, so that number stays.
    view: (state) => {
      if (held === null) return state;
      const unsaved = isDirty(state) || held.dirty || held.savedInPlay;
      return { ...state, savePath: held.savePath, cleared: unsaved ? state.edits - 1 : state.edits };
    },
    target,
    exitSave: async (save) => {
      if (busy) {
        say(UNDER_WAY);
        return { kind: 'cancelled' };
      }
      const back = target();
      if (back === null) return save();
      const outcome = await edit();
      if (outcome === 'back') {
        if (!replacedSince) return save(back);
        say(LOADED_AFTER);
      }
      if (outcome === 'kept') {
        const { savePath, generator, dirty } = deps.live();
        if (savePath !== '') return save({ savePath, generator, dirty });
        say(NOWHERE);
      }
      return { kind: 'cancelled' };
    },
  };
}
