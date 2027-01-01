import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore, type FormEvent } from 'react';
import type { ResponseBody, ServerHello } from '@ludion/protocol';
import { ProtocolClient } from './protocol/client';
import { schemaMismatch } from './protocol/schemaCheck';
import { SCHEMA_HASH } from './protocol/schemaHash';
import { createDialGate, dial } from './viewer/dial';
import { openSubscription } from './protocol/subscription';
import { Viewport, type PlaceResolver } from './viewer/Viewport';
import { NO_FRAMES, setFrameStatus } from './viewer/frameStatus';
import { Inspector } from './viewer/Inspector';
import type { MutationReport } from './viewer/useComponentCommit';
import { DiagnosticBanner } from './viewer/DiagnosticBanner';
import { logEventToDiagnostic, toDiagnostic, type DiagnosticView } from './viewer/diagnostic';
import { gateClient, gateFor } from './editor/editGate';
import { executeRedo, executeUndo, type UndoEntry } from './editor/undo';
import { createStepBanner, runUndoStep } from './editor/undoStep';
import { HistoryClearings } from './viewer/historyClearings';
import { mutationToEntries, mutationToEntry } from './editor/mutations';
import { PalettePanel } from './editor/PalettePanel';
import { HierarchyPanel } from './editor/HierarchyPanel';
import { PrefabBrowser } from './editor/PrefabBrowser';
import { placePrefab } from './editor/prefab-place';
import { duplicateEntity, destroyEntity, type EntityOpResult } from './editor/entity-ops';
import { addPiece } from './editor/object-add';
import { createEditLock } from './editor/edit-lock';
import { keysHeldBack, SCENE_VIEWS, useObjectKeys } from './editor/object-keys';
import { ObjectMenu } from './editor/ObjectMenu';
import type { Archetype } from './editor/palette';
import { PanelBoundary } from './ui/PanelBoundary';
import { isTextEditingTarget } from './viewer/keymap';
import { CONNECTED, DEFAULT_BACKOFF, reconnectStatus, reduce, type ReconnectEvent, type ReconnectPhase } from './viewer/reconnect';
import { Titlebar } from './shell/Titlebar';
import { ViewSwitcher } from './shell/ViewSwitcher';
import { SessionStrip } from './shell/SessionStrip';
import { StatusBar } from './shell/StatusBar';
import { TerminalDrawer } from './terminal/TerminalDrawer';
import { GameDesignerView } from './views/GameDesignerView';
import { VoxelArtistView } from './views/VoxelArtistView';
import { ModelsView } from './views/ModelsView';
import { GenerationView } from './views/GenerationView';
import { EffectsView } from './views/EffectsView';
import { ArtDirectorView } from './views/ArtDirectorView';
import { LighterView } from './views/LighterView';
import { PerformanceView } from './perf/PerformanceView';
import { isTauri } from './shell/tauri';
import { PROJECT_DIR_KEY, pickProjectDir, resolveProjectDir, toStoredProjectDir } from './shell/projectDir';
import { RECENT_PROJECTS_KEY, parseRecents, pushRecent } from './shell/recents';
import { switchProject } from './shell/projectSwitch';
import { createCloseHandler, createLeave, type Exit, type LeaveDeps } from './shell/leave';
import { createPlaySession, type PlaySession, type SaveTarget } from './shell/playSession';
import { INITIAL_SESSION, isDirty, noticeText, reduceSession, type SessionEvent } from './shell/session';
import { unsavedList } from './shell/unsaved';
import { settleWrites, type Settled } from './shell/settleWrites';
import { createContextWriter } from './terminal/contextWriter';
import { leaveField, notValid, rejectedField } from './viewer/rejectedFields';
import { documentVisible } from './viewer/usePolling';
import { DocumentGate } from './shell/documentGate';
import { openFiles, type KeptText } from './editor/systems/openFiles';
import { listSessions } from './terminal/sessions';
import { VIEWS } from './shell/views';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { GAME_SLOT, listEditorDir, onStageStatus, stageStart, stageStatus, stageStop, type StagePhase, type StageStatus } from './shell/host';
import { autoAttachUrl, dropsSession, gameCard, gameOpts, type ConnectionState, type GameAction } from './shell/gameSession';
import { sceneChangeOutcome } from './shell/sceneChange';
import { FRESH_WATCH, noteAnswer, parseRun, pressedWatch, runLabel, watchPoll } from './shell/runLabel';
import { StageSlotCard } from './editor/voxel/StageSlotCard';
import { join } from './editor/voxel/stage';
import { editorPaths, projectInfo, writeEditorContext, type ProjectInfo } from './terminal/pty';
import {
  type ContextArtDirector,
  type ContextCamera,
  type ContextLighter,
  type ContextSelection,
  type ContextVoxel,
} from './terminal/context';
import { docParts } from './shell/docpath';
import { canEditSelection, inheritedFrom, parseSceneBase, type SceneBase } from './editor/scene-base';
import { pickScene } from './shell/sceneList';
import { ask } from '@tauri-apps/plugin-dialog';
import { readEditorFile } from './terminal/pty';
import { CompareHolds } from './editor/compare';
import { clientChanged } from './shell/clientChange';
import { ChoiceDialog } from './shell/ChoiceDialog';
import { createChoiceBroker, type ChoiceRequest } from './shell/choice';
import { ensureTrusted, useTrust } from './shell/useTrust';
import { nextStart, type StartFrame } from './shell/playedWorld';
import { loadScene } from './shell/sceneLoad';
import { createSceneSaver, probePlayed, type SaveOptions, type SaveResult } from './shell/sceneSave';
import { generatorOf, saveGate, type GeneratorState } from './shell/sceneList';
import { saveFindings } from './shell/saveResult';
import { savedCopyNotice } from './shell/fullCopy';
import { selectPrimary, selectionStore, useSelection } from './workspace/store/selection';
import { undoStore, useUndo } from './workspace/store/undo';

/** The editor's play/edit toggle (Plan/phase-6-editing.md design decision #6). Edit mode pausing the
 *  sim is an editor convention enforced here, not by the engine -- a running world stays editable
 *  over the wire, it's just not what the editor's edit mode does. */
export type EditorMode = 'play' | 'edit';

/** An entity handle, matching the wire's `{ index, generation }` shape. Named here (rather than
 *  imported from the generated protocol types, which mint a fresh interface per response arm) since
 *  `App` is where selection is lifted to and every consumer just needs the two fields. */
export interface EntityId {
  readonly index: number;
  readonly generation: number;
}

const DEFAULT_URL = 'ws://127.0.0.1:9411';

/** The game slot's status before its first `stage_status` answer arrives. */
const GAME_STOPPED: StageStatus = {
  slot: GAME_SLOT,
  phase: 'stopped',
  url: null,
  scene: null,
  message: null,
  code: null,
  listener: null,
};

/** True when two ids name the same handle (index *and* generation) — used to repair selection after
 *  an undo/redo respawn remaps an id. */
function sameEntity(a: EntityId, b: EntityId): boolean {
  return a.index === b.index && a.generation === b.generation;
}

/** The old views select one object or none. */
function selectOne(id: EntityId | null): void {
  selectionStore.getState().select(id === null ? [] : [id]);
}

/** The parent of a `/`-or-`\`-separated relative path, or `''` when it names no directory (a
 *  `default_scene` with no subfolder) — `join`'s empty-segment fold then leaves the content root at
 *  the project directory itself. */
function dirname(relPath: string): string {
  const normalized = relPath.replace(/\\/g, '/');
  const idx = normalized.lastIndexOf('/');
  return idx === -1 ? '' : normalized.slice(0, idx);
}

/** The connect card. Per `Plan/editor-voxel-artist.md` this is a **per-view precondition**,
 *  not the app's root gate: the shell (titlebar, view switcher, terminal drawer, status bar) always
 *  renders, and a view that needs the game session shows this in its viewport slot. Views that own
 *  their own engine — the Voxel Artist's host-spawned stage — never show it at all.
 *
 *  The game card (`gameCard`) leads: the game runs itself, and Run/Attach/Replace is the path a
 *  human actually wants. **Attach to URL** below it is for a server started elsewhere (a plain
 *  `ludion serve`, another machine) — never how the open project's own game is meant to be reached.
 *  Outside Tauri there is no host to spawn a game with, so `game` is omitted and only the form shows. */
function ConnectPanel({
  url,
  state,
  error,
  onUrlChange,
  onSubmit,
  game,
  onRunGame,
  onAttachGame,
  onReplace,
}: {
  url: string;
  state: ConnectionState;
  error: string | null;
  onUrlChange: (url: string) => void;
  onSubmit: (event: FormEvent<HTMLFormElement>) => void;
  game?: { readonly slot: ReturnType<typeof gameCard>['slot']; readonly actions: readonly GameAction[] };
  onRunGame: () => void;
  onAttachGame: () => void;
  onReplace: () => void;
}) {
  return (
    <div className="connect-screen connect-slot">
      <div className="connect-card">
        <div className="connect-brand">
          <div className="brand-mark" />
          <span className="brand-name">LUDION</span>
        </div>

        {game !== undefined && (
          <StageSlotCard slot={game.slot}>
            <div className="connect-game-actions">
              {game.actions.includes('run') && (
                <button type="button" className="connect-submit" onClick={onRunGame}>
                  Run game
                </button>
              )}
              {game.actions.includes('attach') && (
                <button type="button" className="icon-btn" onClick={onAttachGame}>
                  Attach
                </button>
              )}
              {game.actions.includes('replace') && (
                <button type="button" className="icon-btn" onClick={onReplace}>
                  Replace
                </button>
              )}
            </div>
          </StageSlotCard>
        )}

        <h1 className="connect-title">Attach to URL</h1>
        <p className="connect-sub">The game runs itself above; this is for a server started elsewhere.</p>

        <form className="connect-form" onSubmit={onSubmit}>
          <label className="connect-field-label" htmlFor="ws-url">
            Server URL
          </label>
          <input
            id="ws-url"
            type="text"
            aria-label="Server URL"
            value={url}
            onChange={(event) => onUrlChange(event.target.value)}
            disabled={state === 'connecting'}
            spellCheck={false}
          />
          <button type="submit" className="connect-submit" disabled={state === 'connecting'}>
            {state === 'connecting' ? 'Connecting…' : 'Connect'}
          </button>
        </form>

        <div className="connect-status" aria-live="polite">
          <span className={`state state-${state}`}>{state}</span>
          {error !== null && <p className="connect-error">{error}</p>}
        </div>
      </div>
    </div>
  );
}

// The editor shell (Meridian v2). One screen: titlebar, view switcher, session strip, a three-column
// main row (hierarchy+inspector · viewport+kit shelf · terminal drawer), and a status bar. Everything
// in the main row talks to the engine through the single `ProtocolClient`, held as React state so the
// child panels' effects (frame subscription, entity poll) start on connect and tear down on disconnect.
//
// The game session is a per-view precondition, not an app-wide gate: with no server connected the
// shell still renders and the views that need one show `ConnectPanel` in their viewport slot.
//
// Edit-mode state (`mode`, `selection`, `dirty`, `savePath`) lives here too, per the app's
// props-and-local-state convention -- no context, no store. `SessionStrip` owns the mode-toggle and
// save *commands*; `App` receives the *outcome* (mode changed, save succeeded, command error) and
// updates state accordingly. The entity count is reported up by the hierarchy; the live frame status
// is reported by each frame surface straight into `viewer/frameStatus`, which the status bar reads —
// it moves four times a second and nothing else in the app is a function of it.
export default function App() {
  const [url, setUrl] = useState(DEFAULT_URL);
  const [state, setState] = useState<ConnectionState>('idle');
  const [hello, setHello] = useState<ServerHello | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [client, setClient] = useState<ProtocolClient | null>(null);
  const clientRef = useRef<ProtocolClient | null>(null);

  // Auto-reconnect (Plan decision 6): `ludion dev` restarts the game on every hot
  // reload — the socket drops for a 1–3 s "blink" and returns on the same port — so a lost connection
  // is recoverable, not terminal. The pure machine in `viewer/reconnect.ts` holds the policy (backoff,
  // give-up); this component runs its effects (timers + connect attempts).
  // `reconnectRef` is the driver's source of truth; `reconnectPhase` mirrors it for the render.
  const reconnectRef = useRef<ReconnectPhase>(CONNECTED);
  const [reconnectPhase, setReconnectPhase] = useState<ReconnectPhase>(CONNECTED);
  const reconnectTimerRef = useRef<number | null>(null);
  // The engine's announced schema hash against the one the editor's types were generated from, checked
  // at every connect and reconnect (`promoteClient`). A mismatch warns and never refuses: the banner
  // stays until the session is torn down.
  const [schemaDrift, setSchemaDrift] = useState<DiagnosticView | null>(null);
  // Late-bound so `attemptReconnect`'s socket callbacks and the backoff timer can dispatch without a
  // definition cycle; assigned to the live `dispatchReconnect` on every render.
  const dispatchRef = useRef<(event: ReconnectEvent) => void>(() => {});

  // The active editor view (Meridian view switcher). Level Designer and Game Designer are enabled; the
  // switcher swaps which main-row layout renders and which persona the terminal drawer boots.
  const [activeView, setActiveView] = useState('level-designer');

  const [mode, setMode] = useState<EditorMode>('play');
  // What a reply handler reads; written with the state, ahead of the render.
  const modeRef = useRef<EditorMode>(mode);
  const changeMode = useCallback((next: EditorMode): void => {
    modeRef.current = next;
    setMode(next);
  }, []);
  // What the engine does, as `shell/runLabel.ts` follows it.
  const labelWatchRef = useRef(FRESH_WATCH);
  const modePressesRef = useRef(0);
  // A transition of Play or Edit starts or ends: what is read at render has to be read again.
  const [, setTransitions] = useState(0);
  const handleModePress = useCallback((): void => {
    setTransitions((count) => count + 1);
    modePressesRef.current += 1;
    labelWatchRef.current = pressedWatch(labelWatchRef.current);
  }, []);
  const selection = useSelection(selectPrimary);
  // The human's placed 3D pointer (a virtual "here" marker, world coords) — an editor concept, not a
  // scene entity. The viewport places/refines it; App persists it for the status bar + context bridge.
  const [pointer, setPointer] = useState<readonly [number, number, number] | null>(null);
  // The unsaved mark and the save path (`shell/session.ts`). The ref is what async callbacks read;
  // the state is its mirror for the render.
  const workRef = useRef(INITIAL_SESSION);
  const [work, setWork] = useState(INITIAL_SESSION);
  // Play and Edit (`shell/playSession.ts`), created further down, where the scene load is.
  const playRef = useRef<PlaySession | null>(null);
  const dispatchWork = useCallback((event: SessionEvent): void => {
    workRef.current = reduceSession(workRef.current, event);
    setWork(workRef.current);
    if (event.type === 'edit') playRef.current?.on({ type: 'edit' });
  }, []);
  const dirty = isDirty(work);
  const savePath = work.savePath;
  // The newest sim frame the live client has delivered, to tell a new engine from the old one.
  const seenFrameRef = useRef<number | null>(null);
  // Late-bound: the question needs `saveScene`, defined further down.
  const leaveRef = useRef<(exit: Exit) => Promise<boolean>>(async () => false);
  const confirmLeave = useCallback((exit: Exit) => leaveRef.current(exit), []);
  const confirmDocument = useCallback(() => confirmLeave('view'), [confirmLeave]);
  const selectView = useCallback(
    async (id: string): Promise<void> => {
      if (id !== activeView && (await confirmLeave('view'))) {
        setActiveView(id);
      }
    },
    [activeView, confirmLeave],
  );
  // Texts a closed view could not write; dismissing hides the banner, never the text.
  const keptTexts = useSyncExternalStore(openFiles.subscribe, openFiles.kept);
  const [dismissedTexts, setDismissedTexts] = useState<ReadonlySet<KeptText>>(new Set());

  // The host's checkout root — the anchor a checkout-relative project dir resolves against. `null`
  // until `editor_paths` answers, and forever in the browser dev page, which has no host.
  const [repoRoot, setRepoRoot] = useState<string | null>(null);
  // The process's `--project` launch argument, if any (`scripts/editor.mjs`) — set alongside
  // `repoRoot` from the same `editor_paths` answer; a ref because only the one-shot boot probe
  // below reads it.
  const launchProjectRef = useRef<string | null>(null);
  useEffect(() => {
    if (!isTauri()) {
      return;
    }
    let cancelled = false;
    editorPaths()
      .then((paths) => {
        if (!cancelled) {
          launchProjectRef.current = paths.launchProject;
          setRepoRoot(paths.repoRoot);
        }
      })
      .catch((e: unknown) => console.warn(`editor_paths failed: ${String(e)}`));
    return () => {
      cancelled = true;
    };
  }, []);

  // The game-project directory the terminal drawer spawns persona instances in, and the source of
  // the `.ludion/editor-context.json` path. Persisted in its checkout-relative form
  // (`shell/projectDir.ts`) so it survives reconnects, restarts AND a checkout move; every consumer
  // sees the resolved absolute path.
  const [storedProjectDir, setStoredProjectDir] = useState<string>(() => {
    try {
      return localStorage.getItem(PROJECT_DIR_KEY) ?? '';
    } catch {
      return '';
    }
  });
  const projectDir = useMemo(() => resolveProjectDir(storedProjectDir, repoRoot ?? ''), [storedProjectDir, repoRoot]);
  // The switcher's recents list (up to 8), persisted alongside the project setting itself.
  const [recents, setRecents] = useState<string[]>(() => {
    try {
      return parseRecents(localStorage.getItem(RECENT_PROJECTS_KEY));
    } catch {
      return [];
    }
  });
  // Whether the titlebar's project switcher popover is open.
  const [switcherOpen, setSwitcherOpen] = useState(false);
  // Where every project choice lands, once `switchProjectDir` below has stopped every stage session
  // bound to the OLD project: persist the new one and push it onto the recents list.
  const commit = useCallback(
    (dir: string) => {
      const stored = toStoredProjectDir(dir, repoRoot ?? '');
      setStoredProjectDir(stored);
      try {
        localStorage.setItem(PROJECT_DIR_KEY, stored);
      } catch {
        // Private-mode / storage-disabled: keep it in memory for this session.
      }
      setRecents((prev) => {
        const next = pushRecent(prev, stored);
        try {
          localStorage.setItem(RECENT_PROJECTS_KEY, JSON.stringify(next));
        } catch {
          // Private-mode / storage-disabled: recents stay in memory for this session.
        }
        return next;
      });
    },
    [repoRoot],
  );
  // Late-bound the same way `dispatchRef` is: `dropSession` (defined below, once `teardown` exists)
  // needs to be in scope here, above its own declaration.
  const dropSessionRef = useRef<() => void>(() => {});
  // The editor's ONE project switch point (`shell/projectSwitch.ts`, decision 4): every
  // host-spawned, project-bound process is stopped here before the new project is committed. The
  // browser dev page has no stage host at all, so its deps report everything already stopped.
  const switchWith = useCallback(
    (dir: string, confirm: () => Promise<boolean>): Promise<void> =>
      switchProject(dir, projectDir, {
        confirmLeave: confirm,
        stageStatus: isTauri() ? stageStatus : async () => ({ phase: 'stopped' as StagePhase }),
        stageStop: isTauri() ? stageStop : async () => {},
        dropSession: () => dropSessionRef.current(),
        commit,
      }),
    [projectDir, commit],
  );
  const switchProjectDir = useCallback(
    (dir: string) => switchWith(dir, () => confirmLeave('switch')),
    [switchWith, confirmLeave],
  );
  // One boot-time pass, once the root is known: a `--project` launch argument wins over whatever is
  // stored, persisted the same way any project directory is (`pickProjectDir`); otherwise the
  // stored value stands as-is. Runs once, so a path the human types afterwards is never
  // second-guessed. No exists probe and no silent fallback for a bad stored path — `project_info`
  // below is the one source of truth for whether a project directory is valid. Routed through the
  // switch point too, so a launch project enters the recents like any other choice.
  const projectDirProbedRef = useRef(false);
  // Whether the boot probe above has settled — the game-start effect's gate: a `--project` launch
  // must not first start the STORED project's game before the probe has had a chance to switch onto
  // the launch project.
  const [bootProbed, setBootProbed] = useState(false);
  useEffect(() => {
    if (!isTauri() || repoRoot === null || projectDirProbedRef.current) {
      return;
    }
    projectDirProbedRef.current = true;
    const picked = pickProjectDir(storedProjectDir, launchProjectRef.current, repoRoot);
    if (picked !== storedProjectDir) {
      // Nothing was opened yet, so there is nothing to ask about.
      void switchWith(resolveProjectDir(picked, repoRoot), async () => true).finally(() => setBootProbed(true));
    } else {
      // No launch argument and nothing stored: there is no project, so a bare launch lands on the picker.
      if (picked === '') setSwitcherOpen(true);
      setBootProbed(true);
    }
  }, [repoRoot, storedProjectDir, switchWith]);

  // The current project, validated through `project_info` on every change — a switcher choice
  // included, so correcting a bad path re-validates rather than trusting the new string blindly.
  // `null` before the first answer (or in the browser dev page, which has no host). Kept as the
  // full `ProjectInfo` (not just its name): `dir`/`defaultScene` are what the game slot starts on.
  const [project, setProject] = useState<ProjectInfo | { error: string } | null>(null);
  useEffect(() => {
    if (!isTauri() || projectDir === '') {
      setProject(null);
      return;
    }
    let cancelled = false;
    projectInfo(projectDir)
      .then((info) => {
        if (!cancelled) setProject(info);
      })
      .catch((e: unknown) => {
        const message = String(e);
        console.warn(`project_info failed: ${message}`);
        if (!cancelled) setProject({ error: message });
      });
    return () => {
      cancelled = true;
    };
  }, [projectDir]);
  // The registry's component names, for the context file's selection snapshot; fetched once per
  // connection (reset with the client below).
  const contextComponentNamesRef = useRef<string[] | null>(null);

  // Status-bar readouts lifted from the child panels. The entity count is App state (it moves on a
  // scene change); the frame status is deliberately NOT — every frame surface reports one four times
  // a second, and holding it here re-rendered every mounted view for a number only the status bar
  // reads. `setFrameStatus` is the store's own setter, so it is stable by construction and the
  // reporting effects never re-fire.
  const [entityCount, setEntityCount] = useState(0);
  // A mode/save command failure surfaced by the session strip (the 42px strip has no room inline).
  const [sessionError, setSessionError] = useState<DiagnosticView | null>(null);
  // The served scene's `base:` provenance (`engine.describe` → `scene_base`); null for a plain scene.
  const [sceneBase, setSceneBase] = useState<SceneBase | null>(null);
  // The Voxel Artist view's contributions to the shell: its `voxel` context block (the persona's
  // file promises it exists) and its status-bar line. Both are view-owned, App-held, because the
  // context file and the status bar are.
  const [voxelContext, setVoxelContext] = useState<ContextVoxel | null>(null);
  const [artContext, setArtContext] = useState<ContextArtDirector | null>(null);
  const [lighterContext, setLighterContext] = useState<ContextLighter | null>(null);
  // Which camera the main session's viewport is showing, and where the view camera stands while it
  // is showing — host render state the viewport reports up so the context file can carry it. It is
  // never scene data: nothing here reaches `scene.save`.
  const [cameraContext, setCameraContext] = useState<ContextCamera | null>(null);
  const [statusNote, setStatusNote] = useState<string | null>(null);

  // Undo/redo history (Plan/phase-6-editing.md decision #2): a client-side stack fed by the inverse
  // data each mutation's response carries.
  const canUndo = useUndo((state) => state.canUndo);
  const canRedo = useUndo((state) => state.canRedo);
  // Moves with the history, so that `isCut`, which has no mirror, is read again below.
  useUndo((state) => state.undoLabel);
  const historyClearings = useCallback(() => undoStore.getState().history.clearings, []);
  const [undoError, setUndoError] = useState<DiagnosticView | null>(null);
  // The most recent warn/error the engine pushed on the `log` channel — chiefly a render failure
  // (e.g. a missing texture, L1101), which otherwise leaves the viewport silently stuck at "waiting
  // for frames…". Surfacing it as a banner makes the stall self-explaining. Latest-wins, dismissible.
  const [logDiagnostic, setLogDiagnostic] = useState<DiagnosticView | null>(null);
  // What `sceneSave.ts` needs from the session: where the world last equalled the file, a counter
  // that moves when the world or the connection is replaced, and the comparisons held on it.
  const startFrameRef = useRef<StartFrame>(null);
  const sceneEpochRef = useRef(0);
  const [compareHolds] = useState(() => new CompareHolds());
  const [saver] = useState(createSceneSaver);
  // The frame an exit's dialog probed, confirmed by its "Save anyway".
  const exitFrameRef = useRef<number | null>(null);
  // A refused save (the file changed on disk since this session loaded or saved it) waits here for
  // the human's choice; nothing was written.
  const [saveConflict, setSaveConflict] = useState(false);
  useEffect(() => setSaveConflict(false), [savePath]);
  const [question, setQuestion] = useState<ChoiceRequest | null>(null);
  const [choices] = useState(() => createChoiceBroker(setQuestion));
  const choose = choices.choose;
  // Nothing of a project runs before the human said yes to it (`shell/trust.ts`).
  const storedProjects = useMemo(() => [...recents, storedProjectDir], [recents, storedProjectDir]);
  useTrust({ choose, notify: setStatusNote, repoRoot, stored: storedProjects });
  // What an answer to the question is held against: the project may have changed under it.
  const projectDirRef = useRef(projectDir);
  projectDirRef.current = projectDir;

  // Gates every dial: Disconnect, a project switch and the unmount invalidate it, so a handshake
  // that finishes afterwards is closed, never promoted.
  const dialGateRef = useRef(createDialGate());

  const clearReconnectTimer = useCallback(() => {
    if (reconnectTimerRef.current !== null) {
      window.clearTimeout(reconnectTimerRef.current);
      reconnectTimerRef.current = null;
    }
  }, []);

  const teardown = useCallback(() => {
    playRef.current?.on({ type: 'drop' });
    dispatchWork({ type: 'detached', frame: seenFrameRef.current });
    dialGateRef.current.invalidate();
    clearReconnectTimer();
    reconnectRef.current = CONNECTED;
    setReconnectPhase(CONNECTED);
    setSchemaDrift(null);
    clientRef.current?.close();
    clientRef.current = null;
    setClient(null);
    setHello(null);
    // A fresh connection starts from a clean slate: play mode, nothing selected. The save path is
    // deliberately kept -- it's tied to a scene path on disk, not to the connection.
    changeMode('play');
    selectOne(null);
    setPointer(null);
    setUndoError(null);
    setLogDiagnostic(null);
    setSessionError(null);
    setFrameStatus(NO_FRAMES);
    setEntityCount(0);
    setSceneBase(null);
  }, [clearReconnectTimer, dispatchWork, changeMode]);

  // The project's own game, host-spawned at the game slot (decision 5, `Plan/editor-open-project.md`).
  // `validProject` narrows out the `{ error }` arm so callers never start a game on a project
  // that failed to validate.
  const validProject = project !== null && !('error' in project) ? project : null;
  // The content root the booted scene resolves paths against — the scene's own directory
  // (`builder.rs`'s `load_scene_file`), not a hardcoded `<project>/scenes`. `validProject.dir ===
  // projectDir` guards the same lag `gameStartedForRef` guards against: a switch's `project_info`
  // answer for the OLD directory must not compute a root under the NEW one. `''` (never rendered by
  // `ScenePicker`) until a validated project answers.
  const sceneRoot =
    validProject !== null && validProject.dir === projectDir
      ? join(validProject.dir, dirname(validProject.defaultScene))
      : '';
  // The loaded scene's generator, read from its file through the host (no protocol call): a scene
  // bearing `generated_from:` is never saved. Save stays off while the read is pending or failed
  // (`GeneratorState`); a new connection reads again. Off the host there is no file to read, so the
  // scene counts as hand-authored.
  const [generator, setGenerator] = useState<GeneratorState>({ kind: 'unknown' });
  useEffect(() => {
    if (!isTauri()) {
      setGenerator({ kind: 'none' });
      return;
    }
    setGenerator({ kind: 'unknown' });
    if (sceneRoot === '' || savePath.trim() === '') {
      return;
    }
    let cancelled = false;
    readEditorFile(`${sceneRoot}/${savePath}`)
      .then((text) => {
        if (!cancelled) {
          const script = generatorOf(text);
          setGenerator(script === null ? { kind: 'none' } : { kind: 'generated', script });
        }
      })
      .catch((err: unknown) => {
        if (!cancelled) {
          setGenerator({ kind: 'error', message: err instanceof Error ? err.message : String(err) });
        }
      });
    return () => {
      cancelled = true;
    };
  }, [sceneRoot, savePath, client]);
  const generatorRef = useRef(generator);
  generatorRef.current = generator;
  const sceneRootRef = useRef(sceneRoot);
  sceneRootRef.current = sceneRoot;
  const [gameStatus, setGameStatus] = useState<StageStatus>(GAME_STOPPED);
  // A `stageStart` rejection (missing manifest, no cargo) — the host never reports these as a status
  // event, same as the stages' own `stageError`.
  const [gameError, setGameError] = useState<string | null>(null);
  useEffect(() => {
    if (!isTauri()) {
      setGameStatus(GAME_STOPPED);
      return;
    }
    let cancelled = false;
    let unlisten: (() => void) | null = null;
    void onStageStatus(GAME_SLOT, (next) => {
      if (!cancelled) {
        setGameStatus(next);
      }
    }).then((off) => {
      if (cancelled) {
        off();
      } else {
        unlisten = off;
      }
    });
    void stageStatus(GAME_SLOT).then((current) => {
      if (!cancelled) {
        setGameStatus(current);
      }
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  const startGame = useCallback(
    async (replace: boolean): Promise<void> => {
      if (!isTauri() || validProject === null) {
        return;
      }
      try {
        const dir = validProject.dir;
        const trusted = await ensureTrusted(dir, 'build', () => projectDirRef.current === dir);
        if (!trusted.ok) {
          // For a project left meanwhile there is nothing to say.
          if (projectDirRef.current === dir) {
            setGameError(trusted.why);
          }
          return;
        }
        if (replace && !(await confirmLeave('restart'))) {
          return;
        }
        setGameError(null);
        setGameStatus(await stageStart(GAME_SLOT, gameOpts(validProject.dir, validProject.defaultScene), replace));
        if (replace) {
          playRef.current?.on({ type: 'drop' });
          dispatchWork({ type: 'forget' });
        }
      } catch (e: unknown) {
        setGameError(String(e));
      }
    },
    [validProject, confirmLeave, dispatchWork],
  );

  // Runs the game once per `projectDir`, the moment `project_info` validates it — never a second
  // time for the same directory (a remount, or `gameStatus` settling, must not re-trigger it). The
  // `validProject.dir === projectDir` guard matters because `project` lags a switch by one async
  // answer: without it, the OLD project's default scene would start under the NEW directory the
  // instant `projectDir` changes.
  const gameStartedForRef = useRef<string | null>(null);
  useEffect(() => {
    if (!isTauri() || !bootProbed || validProject === null || validProject.dir !== projectDir) {
      return;
    }
    if (gameStartedForRef.current === projectDir) {
      return;
    }
    gameStartedForRef.current = projectDir;
    void startGame(false);
  }, [validProject, projectDir, startGame, bootProbed]);

  // The switch point's `dropSession` hook (wired through `dropSessionRef` above): a real switch
  // drops the main session unconditionally, whatever it is attached to (decision 4).
  const dropSession = useCallback((): void => {
    // The switch was confirmed, and it stops the game that held any edits.
    dispatchWork({ type: 'forget' });
    compareHolds.clear();
    teardown();
    setState('idle');
  }, [teardown, dispatchWork, compareHolds]);
  useEffect(() => {
    dropSessionRef.current = dropSession;
  }, [dropSession]);

  // Our own load replaced the world the history describes; `scene.changed` may come later.
  const forgetHistory = useCallback((): void => undoStore.getState().clear(), []);

  // The undo stack is meaningless across a connection boundary: a new engine (or a reconnect) hands
  // out its own entity ids, so drop the history whenever the client changes or goes away. Runs on
  // connect too, where it clears an already-empty stack — harmless.
  useEffect(() => {
    undoStore.getState().clear();
    const next = clientChanged(
      { start: startFrameRef.current, epoch: sceneEpochRef.current },
      compareHolds,
      client,
      workRef.current.frame,
    );
    startFrameRef.current = next.start;
    sceneEpochRef.current = next.epoch;
    setSaveConflict(false);
    contextComponentNamesRef.current = null;
    undoStore.getState().history.setEntityRefs(null);
  }, [client, compareHolds]);

  // Context bridge (Plan/editor-views.md Slice #1, step 4): keep `<projectDir>/.ludion/editor-
  // context.json` current so a persona resolves "here/this" against the human's live selection. When
  // it is written is `terminal/contextWriter.ts`'s to say. Inside the Tauri host with a project dir
  // set; the plain-browser dev page skips it silently.
  //
  // Deliberately NOT gated on a game session: the Voxel Artist view owns its own engine and may be
  // the only one running, and its persona's file promises the `voxel` block is there. Without a
  // client there is simply no selection to enrich.
  const [contextWriter] = useState(() =>
    createContextWriter({
      read: async (selected): Promise<ContextSelection | null> => {
        const active = clientRef.current;
        if (active === null || selected === null) {
          return null;
        }
        if (contextComponentNamesRef.current === null) {
          const desc = await active.call({ method: 'engine.describe' });
          contextComponentNamesRef.current =
            desc.kind === 'engine_description' && typeof desc.description === 'object'
              ? Object.keys((desc.description as { components?: Record<string, unknown> }).components ?? {})
              : [];
        }
        const body = await active.call({
          method: 'query.entities',
          params: { filter: [], include: contextComponentNamesRef.current, entities: [{ ...selected }] },
        });
        const match =
          body.kind === 'query_result'
            ? body.entities.find(
                (e) => e.entity.index === selected.index && e.entity.generation === selected.generation,
              )
            : undefined;
        return { id: selected, components: match?.components ?? null };
      },
      write: writeEditorContext,
      tell: (message) => setStatusNote(message),
      visible: documentVisible,
    }),
  );
  useEffect(() => () => contextWriter.dispose(), [contextWriter]);
  useEffect(() => {
    if (!isTauri()) {
      return;
    }
    contextWriter.update({
      projectDir,
      mode,
      source: client,
      selection,
      fields: {
        view: activeView,
        scenePath: savePath,
        pointer: pointer === null ? null : { position: pointer },
        voxel: voxelContext,
        artDirector: artContext,
        lighter: lighterContext,
        camera: cameraContext,
      },
    });
  }, [
    contextWriter,
    client,
    mode,
    selection,
    savePath,
    projectDir,
    pointer,
    activeView,
    voxelContext,
    artContext,
    lighterContext,
    cameraContext,
  ]);

  // The selected entity's component names, for the Game Designer view's Systems match rule. A one-shot
  // fetch on selection/client change (reusing the registry-names ref the context bridge fills), gated
  // to the Game Designer view so the Level Designer path is untouched. The systems panel matches a
  // system's declared queries against this set.
  const [selectionComponents, setSelectionComponents] = useState<readonly string[] | null>(null);
  useEffect(() => {
    if (client === null || selection === null || activeView !== 'game-designer') {
      setSelectionComponents(null);
      return;
    }
    let cancelled = false;
    void (async () => {
      try {
        if (contextComponentNamesRef.current === null) {
          const desc = await client.call({ method: 'engine.describe' });
          contextComponentNamesRef.current =
            desc.kind === 'engine_description' && typeof desc.description === 'object'
              ? Object.keys((desc.description as { components?: Record<string, unknown> }).components ?? {})
              : [];
        }
        const body = await client.call({
          method: 'query.entities',
          params: { filter: [], include: contextComponentNamesRef.current, entities: [{ ...selection }] },
        });
        if (cancelled) {
          return;
        }
        const match =
          body.kind === 'query_result'
            ? body.entities.find(
                (e) => e.entity.index === selection.index && e.entity.generation === selection.generation,
              )
            : undefined;
        setSelectionComponents(match?.components ? Object.keys(match.components) : null);
      } catch {
        // Best effort: leave the last snapshot in place.
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [client, selection, activeView]);

  // `engine.describe` is heavy, so the provenance is read on connect and on each `scene.changed`,
  // never polled. A failure reads as "no base" without a banner.
  const refreshSceneBase = useCallback(async (active: ProtocolClient): Promise<ResponseBody | null> => {
    try {
      const body = await active.call({ method: 'engine.describe' });
      if (clientRef.current === active) {
        setSceneBase(parseSceneBase(body));
        playRef.current?.on({ type: 'described', body });
      }
      return body;
    } catch {
      if (clientRef.current === active) {
        setSceneBase(null);
      }
      return null;
    }
  }, []);

  // Takes the label from a describe just sent, unless the client or the mode changed or a button was
  // pressed before the answer.
  const takeRunLabel = useCallback(
    (active: ProtocolClient, reply: Promise<ResponseBody | null>): void => {
      const mode = modeRef.current;
      const presses = modePressesRef.current;
      void reply.then(
        (body) => {
          if (body !== null && clientRef.current === active) {
            labelWatchRef.current = noteAnswer(labelWatchRef.current, body);
            playRef.current?.on({ type: 'described', body });
          }
          const run = body === null ? null : parseRun(body);
          const stale =
            clientRef.current !== active ||
            modeRef.current !== mode ||
            modePressesRef.current !== presses ||
            playRef.current?.busy() === true;
          if (run !== null && !stale) changeMode(runLabel(run));
        },
        // No answer: the label stands.
        () => {},
      );
    },
    [changeMode],
  );

  const handlePollFrame = useCallback(
    (frame: number | null): void => {
      // Play and Edit change the label and the world themselves.
      if (playRef.current?.busy() === true) return;
      const { watch, ask } = watchPoll(labelWatchRef.current, modeRef.current, frame);
      labelWatchRef.current = watch;
      const active = clientRef.current;
      if (ask && active !== null) {
        takeRunLabel(active, active.call({ method: 'engine.describe' }));
      }
    },
    [takeRunLabel],
  );

  useEffect(() => {
    if (client !== null) {
      labelWatchRef.current = FRESH_WATCH;
      takeRunLabel(client, refreshSceneBase(client));
    }
  }, [client, refreshSceneBase, takeRunLabel]);

  // Tracks the served scene's dirty state via the `scene.changed` event channel (Plan/phase-6-editing):
  // any mutation clears once the engine confirms it landed, and a non-null `path` in the
  // event prefills the save-path input so a fresh session doesn't need the human to type it in.
  useEffect(() => {
    if (client === null) {
      return;
    }
    const offEvent = client.onEvent((event) => {
      if (event.event !== 'scene.changed') {
        return;
      }
      // Ignore events belonging to a subscription we've already torn down (or never owned).
      if (!sub.accepts(event.sub)) {
        return;
      }
      void refreshSceneBase(client);
      // Another client may reuse one of our request ids, so an own save matches by id and the path
      // it sent. See `sceneChangeOutcome`.
      const ownSaves = new Map([...workRef.current.sent].map(([id, save]) => [id, save.path]));
      const { savePath: heldPath, loads, restores } = workRef.current;
      const outcome = sceneChangeOutcome(event.data, ownSaves, heldPath, loads, restores);
      const held = playRef.current?.on({ type: 'changed', data: event.data, outcome });
      // Our own restore put the start frame back itself.
      if (outcome.ownRestoreId === undefined) {
        startFrameRef.current = nextStart(startFrameRef.current, {
          type: 'changed',
          kind: event.data.kind,
          frame: typeof event.frame === 'number' ? event.frame : null,
        });
      }
      if (outcome.resetEditState) {
        sceneEpochRef.current += 1;
        compareHolds.clear();
        setSaveConflict(false);
        undoStore.getState().clear();
        selectOne(null);
        // A replaced world may invalidate what the marker referenced; drop it with the selection.
        setPointer(null);
        setUndoError(null);
      }
      dispatchWork({ type: 'changed', outcome, held });
    });

    // A failed subscribe here just means dirty-tracking degrades to save-triggered clears only;
    // not worth a banner over.
    const sub = openSubscription(client, 'scene.changed');

    return () => {
      offEvent();
      sub.close();
    };
  }, [client, refreshSceneBase, compareHolds, dispatchWork]);

  // The one scene load: the picker, Open base and both Reload buttons.
  const loadMainScene = useCallback(
    async (path: string): Promise<void> => {
      const active = clientRef.current;
      if (active === null) {
        return;
      }
      await loadScene({
        load: async () => {
          let sentId: number | null = null;
          try {
            // Registered ahead of the send, so that its `scene.changed` is known for our own.
            await active.callFull({ method: 'scene.load', params: { path } }, (id) => {
              sentId = id;
              dispatchWork({ type: 'loadSent', id, path });
            });
          } catch (error) {
            if (sentId !== null) dispatchWork({ type: 'rejected', id: sentId });
            throw error;
          }
          setSessionError(null);
        },
        mode: () => modeRef.current,
        pause: () => active.call({ method: 'sim.pause' }),
        resume: () => active.call({ method: 'sim.resume' }),
        pauseFailed: (error) => {
          changeMode('play');
          setSessionError(toDiagnostic(error));
        },
      });
    },
    [changeMode, dispatchWork],
  );

  // A file that changed on disk during Play is reloaded again once Edit has restored the world.
  useEffect(() => {
    if (client === null) {
      return;
    }
    const offEvent = client.onEvent((event) => {
      if (event.event === 'asset.reloaded' && sub.accepts(event.sub)) {
        playRef.current?.on({ type: 'reloaded', path: event.data.path });
      }
    });
    const sub = openSubscription(client, 'asset.reloaded');
    return () => {
      offEvent();
      sub.close();
    };
  }, [client]);

  const [play] = useState(() =>
    createPlaySession({
      client: () => clientRef.current,
      root: () => sceneRootRef.current,
      label: () => modeRef.current,
      setLabel: changeMode,
      pressed: handleModePress,
      settleCompare: () => compareHolds.settle(),
      clearCompare: () => compareHolds.clear(),
      scene: () => sceneEpochRef.current,
      raiseScene: () => {
        sceneEpochRef.current += 1;
      },
      live: () => ({
        dirty: isDirty(workRef.current),
        savePath: workRef.current.savePath,
        generator: generatorRef.current,
        startFrame: startFrameRef.current,
        selection: selectPrimary(selectionStore.getState()),
        history: undoStore.getState().capture(),
      }),
      putBack: (state) => {
        if (state.history === null) {
          undoStore.getState().clear();
        } else {
          undoStore.getState().put(state.history);
        }
        selectOne(state.selection);
        startFrameRef.current = state.startFrame;
        setSaveConflict(false);
        setUndoError(null);
        dispatchWork({ type: 'playRestored', savePath: state.savePath, dirty: state.dirty });
      },
      restoreSent: (id) => dispatchWork({ type: 'restoreSent', id }),
      rejected: (id) => dispatchWork({ type: 'rejected', id }),
      markUnsaved: () => dispatchWork({ type: 'edit' }),
      forgetPath: () => dispatchWork({ type: 'playRestored', savePath: '', dirty: true }),
      lost: (scene) => dispatchWork({ type: 'heldLost', scene }),
      withdraw: (message) => setSessionError((shown) => (shown?.message === message ? null : shown)),
      choose,
      report: setSessionError,
      load: loadMainScene,
    }),
  );
  playRef.current = play;

  // Opens a base layer through the scene picker's own path.
  const handleOpenBase = useCallback(
    async (path: string): Promise<void> => {
      try {
        await pickScene(path, { confirm: () => confirmLeave('scene'), load: loadMainScene });
      } catch (err) {
        setSessionError(toDiagnostic(err));
      }
    },
    [confirmLeave, loadMainScene],
  );

  // Subscribe to the engine's `log` channel and surface warn/error entries as a banner. Its whole
  // reason to exist: the live loop reports a render failure (a missing texture, a bad extract) as an
  // error-level log and then emits no frame, so without this the viewport just sits at "waiting for
  // frames…" with no explanation. A fresh client starts with no log banner; the sub tears down with
  // the connection. Errors surfacing the log itself aren't worth a banner (nothing actionable).
  useEffect(() => {
    if (client === null) {
      return;
    }
    setLogDiagnostic(null);
    const offEvent = client.onEvent((event) => {
      if (event.event !== 'log') {
        return;
      }
      if (!sub.accepts(event.sub)) {
        return;
      }
      const diagnostic = logEventToDiagnostic(event.data);
      if (diagnostic !== null) {
        setLogDiagnostic(diagnostic);
      }
    });

    // A failed subscribe just means render failures stay silent as before — degraded, not broken.
    const sub = openSubscription(client, 'log');

    return () => {
      offEvent();
      sub.close();
    };
  }, [client]);

  // A write reported after an undo or redo may still name the ids that step replaced.
  const followRemaps = useCallback((): void => {
    const active = clientRef.current;
    for (const { from, to } of active === null ? [] : gateFor(active).remaps()) {
      undoStore.getState().remap(from, to);
    }
  }, []);

  // Every successful mutation the inspector reports becomes an undo entry (when its shape is one we
  // record) and marks the scene dirty. `mutationToEntry` returns null for anything unrecognized; the
  // scene still changed, so dirty is set regardless.
  const handleMutation = useCallback((report: MutationReport): void => {
    const entry = mutationToEntry(report);
    if (entry !== null) {
      undoStore.getState().push(entry);
      followRemaps();
    }
    dispatchWork({ type: 'edit' });
  }, [dispatchWork, followRemaps]);

  // A destroy records its cascaded subtree (one `entity.destroy` whose response lists the
  // descendants) as ONE undoable group, so a single Ctrl+Z restores the entire subtree.
  // Records that don't map to an entry are dropped; the scene still changed, so dirty is set regardless.
  const handleMutationGroup = useCallback((records: readonly MutationReport[]): void => {
    const entries: UndoEntry[] = [];
    for (const record of records) {
      entries.push(...mutationToEntries(record));
    }
    if (entries.length > 0) {
      undoStore.getState().pushGroup(entries);
      followRemaps();
    }
    dispatchWork({ type: 'edit' });
  }, [dispatchWork, followRemaps]);

  // Held from the first round trip of an add, a duplicate or a delete to the last.
  const [editLock] = useState(createEditLock);
  const editing = useSyncExternalStore(editLock.subscribe, editLock.busy);

  // Records the spawn as an undo entry, then either surfaces the failure or selects the fresh entity.
  const finishSpawn = useCallback(
    (result: EntityOpResult): void => {
      for (const record of result.records) {
        handleMutation(record);
      }
      if (result.error !== undefined) {
        setUndoError(toDiagnostic(result.error));
        return;
      }
      if (result.newEntity !== undefined) {
        selectOne(result.newEntity);
        setUndoError(null);
      }
    },
    [handleMutation],
  );

  const handleSpawn = useCallback(
    (archetype: Archetype): Promise<void> =>
      editLock.run(async () => {
        const active = clientRef.current;
        if (active === null) {
          return;
        }
        finishSpawn(await addPiece(archetype, cameraContext, (cmd) => active.call(cmd)));
      }),
    [cameraContext, finishSpawn, editLock],
  );

  // A field still being typed in is sent and answered first, so that a copy holds its value and a
  // delete does not cross it.
  const fieldLanded = useCallback(async (active: ProtocolClient): Promise<boolean> => {
    if (leaveField('scene') === 'none' && !gateFor(active).pending()) {
      return true;
    }
    const ended = await settleWrites(active, () => clientRef.current);
    if (ended === 'unanswered' || ended === 'replaced') {
      setUndoError({ code: null, message: 'Nothing was changed: the engine has not answered the last edit. Try again.', help: null });
      return false;
    }
    return true;
  }, []);

  const handleDuplicate = useCallback(
    (): Promise<void> =>
      editLock.run(async () => {
        const active = clientRef.current;
        const source = selectPrimary(selectionStore.getState());
        if (active === null || source === null || !canEditSelection(sceneBase, [source])) {
          return;
        }
        if (!(await fieldLanded(active))) {
          return;
        }
        const result = await duplicateEntity(source, (cmd) => active.call(cmd));
        // The whole copy is one undo step.
        if (result.records.length > 0) {
          handleMutationGroup(result.records);
        }
        if (result.newEntity !== undefined) {
          selectOne(result.newEntity);
        }
        if (result.error !== undefined) {
          setUndoError(toDiagnostic(result.error));
        } else {
          setUndoError(result.notes.length === 0 ? null : { code: null, message: result.notes.join(' '), help: null });
        }
      }),
    [sceneBase, handleMutationGroup, fieldLanded, editLock],
  );

  // Destroy reports its whole cascade through the group path. On success clear the selection (only if
  // it's still the entity we just destroyed); on a partial failure the records that landed are still
  // recorded as a group, and the error surfaces in the banner.
  const handleDestroy = useCallback(
    (): Promise<void> =>
      editLock.run(async () => {
        const active = clientRef.current;
        const victim = selectPrimary(selectionStore.getState());
        if (active === null || victim === null || !canEditSelection(sceneBase, [victim])) {
          return;
        }
        if (!(await fieldLanded(active))) {
          return;
        }
        const result = await destroyEntity(victim, (cmd) => active.call(cmd));
        if (result.records.length > 0) {
          handleMutationGroup(result.records);
        }
        if (result.error !== undefined) {
          setUndoError(toDiagnostic(result.error));
        } else {
          setUndoError(null);
          const current = selectPrimary(selectionStore.getState());
          if (current !== null && sameEntity(current, victim)) selectOne(null);
        }
      }),
    [sceneBase, handleMutationGroup, fieldLanded, editLock],
  );

  // A gizmo drag reports its ONE undo entry here (decision #7) — deliberately NOT through
  // `handleMutation`: the drag's throttled preview `component.set`s bypass the undo stack entirely, and
  // only this collapsed value-at-mousedown → value-at-release pair is recorded.
  const handleEditEntry = useCallback((entry: UndoEntry): void => {
    undoStore.getState().push(entry);
    followRemaps();
    dispatchWork({ type: 'edit' });
  }, [dispatchWork, followRemaps]);

  // A hierarchy reparent reports its whole undo group (reparent + exact local Transform) as ONE step.
  const handleEditGroup = useCallback((entries: UndoEntry[]): void => {
    undoStore.getState().pushGroup(entries);
    followRemaps();
    dispatchWork({ type: 'edit' });
  }, [dispatchWork, followRemaps]);

  // The first preview set of a drag marks the scene dirty on its own — a later cancel restores the
  // values but the engine did record real sets, so keeping dirty is the honest state.
  const handleDirty = useCallback((): void => dispatchWork({ type: 'edit' }), [dispatchWork]);

  // Undo/redo run the executor inside the client's edit gate. These deliberately do NOT flow through
  // `handleMutation` -- the executor's own inverse/redo commands must not be re-pushed as new edits.
  // The report is applied before the gate lets held writes go, so a held save counts after it.
  const [stepBanner] = useState(createStepBanner);
  const runStep = useCallback(
    async (step: typeof executeUndo): Promise<void> => {
      const active = clientRef.current;
      if (active === null || editLock.busy()) {
        return;
      }
      stepBanner.asked();
      let reported = false;
      try {
        await gateFor(active).step(async (raw) => {
          let report: Awaited<ReturnType<typeof runUndoStep>>;
          try {
            report = await runUndoStep(undoStore.getState().history, step, raw);
          } finally {
            // The step changes the history in place.
            undoStore.getState().sync();
          }
          reported = true;
          const banner = stepBanner.finished(report.stepped ? report.diagnostic : undefined);
          if (banner !== undefined) {
            setUndoError(banner);
          }
          if (report.stepped) {
            if (report.edited) {
              dispatchWork({ type: 'edit' });
            }
            compareHolds.remap(report.remaps, report.refs);
            // A group step can respawn several entities; follow the selection through each substitution.
            for (const { from, to } of report.remaps) {
              selectionStore.getState().remap(from, to);
            }
          }
          return report;
        });
      } finally {
        // A step the gate dropped, or one that threw, is finished too.
        if (!reported) {
          stepBanner.finished(undefined);
        }
      }
    },
    [dispatchWork, compareHolds, stepBanner, editLock],
  );

  const handleUndo = useCallback(() => runStep(executeUndo), [runStep]);
  const handleRedo = useCallback(() => runStep(executeRedo), [runStep]);

  // Place-by-drag: a prefab row dropped on the viewport spawns an instance at the AABB-or-ground point
  // under the cursor (`prefab.spawn`), recorded as one undo group. A drop that misses (off the canvas,
  // the sky) is a no-op; the hierarchy poll picks the instance up by itself.
  const placeResolverRef = useRef<PlaceResolver | null>(null);
  const handlePlacePrefab = useCallback(
    async (relPath: string, clientX: number, clientY: number): Promise<void> => {
      const active = clientRef.current;
      const resolve = placeResolverRef.current;
      if (mode !== 'edit' || active === null || resolve === null) {
        return;
      }
      try {
        const at = await resolve(clientX, clientY);
        if (at === null) {
          return;
        }
        const { entries, first } = await placePrefab(relPath, at, (cmd) => active.call(cmd));
        handleEditGroup(entries);
        selectOne(first);
        setUndoError(null);
      } catch (err) {
        setUndoError(toDiagnostic(err));
      }
    },
    [mode, handleEditGroup],
  );

  /** The refusal of a save beside a field whose text is not valid, said and gone to; null without one. */
  const refusedByField = useCallback((): SaveResult | null => {
    const rejected = rejectedField();
    if (rejected === null) return null;
    rejected.element.focus();
    const reason = notValid('Not saved', rejected.name);
    setSessionError({ code: null, message: reason, help: null });
    return { kind: 'refused', reason };
  }, []);

  // The one save, shared by every way of asking for it.
  // `target` is handed in by a way out that has just gone back from Play, before this render.
  const saveScene = useCallback(
    async (options: SaveOptions = {}, target?: SaveTarget): Promise<SaveResult> => {
      const active = clientRef.current;
      if (active === null) {
        return { kind: 'refused', reason: null };
      }
      // With a `target` the way out has just come back from Play, where no form was mounted.
      const refusal = target === undefined ? refusedByField() : null;
      if (refusal !== null) return refusal;
      const epoch = sceneEpochRef.current;
      let sentId: number | null = null;
      const path = target?.savePath ?? savePath;
      const result = await saver(
        {
          path,
          generator: target?.generator ?? generator,
          unsaved: play.lostByReload(workRef.current, path, target?.dirty ?? dirty),
          startFrame: () => startFrameRef.current,
          scene: () => sceneEpochRef.current,
          onPlayedConfirmed: (frame) => {
            startFrameRef.current = nextStart(startFrameRef.current, { type: 'confirmed', frame });
          },
          settleCompare: () => compareHolds.settle(),
          load: loadMainScene,
          call: (command, onRequestId) => active.callFull(command, onRequestId),
          choose,
          takenPaths: async () => {
            if (sceneRoot === '') {
              throw new Error('no scene folder to list');
            }
            return (await listEditorDir(sceneRoot, '.yaml')).map((entry) => entry.relPath);
          },
          // Registered before the send, so the resulting `scene.changed` is recognized as ours.
          onSaveStarted: (id, path) => {
            sentId = id;
            dispatchWork({ type: 'sent', id, path });
            return () => dispatchWork({ type: 'rejected', id });
          },
        },
        options,
      );
      switch (result.kind) {
        case 'saved':
          if (sceneEpochRef.current === epoch) {
            startFrameRef.current = nextStart(startFrameRef.current, { type: 'saved', frame: result.frame });
          }
          setSaveConflict(false);
          setSessionError(
            result.copyPath === undefined
              ? saveFindings(result.body)
              : savedCopyNotice(saveFindings(result.body), result.copyPath, result.copyKind),
          );
          if (sentId !== null) {
            dispatchWork({ type: 'saved', id: sentId });
          }
          play.on({ type: 'saved', path: result.copyPath ?? path });
          break;
        case 'conflict':
          setSessionError(null);
          setSaveConflict(true);
          break;
        case 'failed':
          setSessionError(toDiagnostic(result.error));
          break;
        case 'refused':
          if (result.reason !== null) {
            setSessionError({ code: null, message: result.reason, help: null });
          }
          break;
        case 'cancelled':
          break;
      }
      return result;
    },
    [saver, savePath, sceneRoot, generator, dirty, compareHolds, choose, dispatchWork, loadMainScene, play, refusedByField],
  );
  const saveSceneRef = useRef(saveScene);
  saveSceneRef.current = saveScene;

  const settle = useCallback(async (): Promise<Settled> => {
    await editLock.idle();
    const active = clientRef.current;
    return active === null ? 'unanswered' : settleWrites(active, () => clientRef.current);
  }, [editLock]);

  // The question every way out asks (`shell/leave.ts`), rebuilt each render so that it reads the
  // present scene, path and client.
  const leaveDeps: LeaveDeps = {
    flush: () => openFiles.flushAll(),
    session: () => play.view(workRef.current),
    entries: () => unsavedList.entries(),
    closes: openFiles.isOpen,
    terminals: () =>
      VIEWS.flatMap((view) => listSessions(view.id))
        .filter((terminal) => !terminal.exited)
        .map((terminal) => terminal.label),
    canSave: () => {
      const target = play.target() ?? { savePath, generator };
      return clientRef.current?.isConnected === true && saveGate(target.savePath, target.generator).canSave;
    },
    scene: () => sceneEpochRef.current,
    probePlayed: async () => {
      exitFrameRef.current = null;
      // A way out during Play writes the scene of before it.
      if (play.held()) {
        return false;
      }
      const active = clientRef.current;
      if (active === null) {
        return true;
      }
      const world = await probePlayed({
        call: (command) => active.callFull(command),
        startFrame: () => startFrameRef.current,
      });
      exitFrameRef.current = world.frame;
      return world.played;
    },
    inPlay: play.held,
    choose,
    save: async (playedAccepted) => {
      // Asked before a way back from Play too: a paused Play can hold a form with such a text.
      return refusedByField() ?? play.exitSave((target) =>
        saveSceneRef.current({ playedAccepted, playedFrame: exitFrameRef.current }, target),
      );
    },
    report: (message) => setSessionError({ code: null, message, help: null }),
    leaveField: () => leaveField('scene'),
    settle,
    refusals: () => (clientRef.current === null ? 0 : gateFor(clientRef.current).refusals()),
    pending: () => editLock.busy() || (clientRef.current !== null && gateFor(clientRef.current).pending()),
    rejectedField: () => {
      const rejected = rejectedField();
      if (rejected === null) return null;
      const { element, name } = rejected;
      return { element, name, text: (element as HTMLInputElement).value, focus: () => element.focus() };
    },
  };
  const leaveDepsRef = useRef(leaveDeps);
  leaveDepsRef.current = leaveDeps;
  // One for the app's life: it remembers whether a question is open.
  const [leave] = useState(() =>
    createLeave({
      flush: () => leaveDepsRef.current.flush(),
      session: () => leaveDepsRef.current.session(),
      entries: () => leaveDepsRef.current.entries(),
      closes: (entry) => leaveDepsRef.current.closes(entry),
      terminals: () => leaveDepsRef.current.terminals(),
      canSave: () => leaveDepsRef.current.canSave(),
      scene: () => leaveDepsRef.current.scene(),
      probePlayed: () => leaveDepsRef.current.probePlayed(),
      inPlay: () => leaveDepsRef.current.inPlay(),
      choose: (request) => leaveDepsRef.current.choose(request),
      save: (playedAccepted) => leaveDepsRef.current.save(playedAccepted),
      report: (message) => leaveDepsRef.current.report(message),
      leaveField: () => leaveDepsRef.current.leaveField(),
      settle: () => leaveDepsRef.current.settle(),
      refusals: () => leaveDepsRef.current.refusals(),
      pending: () => leaveDepsRef.current.pending(),
      rejectedField: () => leaveDepsRef.current.rejectedField(),
    }),
  );
  leaveRef.current = leave;

  // The window's close request: the title bar button, Alt+F4 and Cmd+Q all arrive here.
  useEffect(() => {
    if (!isTauri()) {
      return;
    }
    let cancelled = false;
    let unlisten: (() => void) | null = null;
    const handle = createCloseHandler({
      confirmLeave: () => leaveRef.current('close'),
      ask: (message) => ask(message, { title: 'Close the editor?', kind: 'warning' }),
    });
    getCurrentWindow()
      .onCloseRequested(async (event) => {
        // A listener on its way out must not let the window go: the live one decides.
        if (cancelled) {
          event.preventDefault();
          return;
        }
        await handle(event);
      })
      .then((off) => {
        if (cancelled) {
          off();
        } else {
          unlisten = off;
        }
      })
      // Without a listener the window closes without asking.
      .catch((e: unknown) => console.error(`onCloseRequested failed: ${String(e)}`));
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  const reloadScene = useCallback(async (): Promise<void> => {
    try {
      if (!(await play.confirmReload(workRef.current))) return;
      await loadMainScene(savePath);
      setSaveConflict(false);
    } catch (err) {
      setSessionError(toDiagnostic(err));
    }
  }, [savePath, loadMainScene, play]);

  // Ctrl+Z / Ctrl+Y / Ctrl+Shift+Z, edit mode only, and never when focus is in a text field (native
  // text-editing undo must keep working in the inspector's drafts).
  useEffect(() => {
    if (mode !== 'edit' || client === null) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent): void => {
      // A panel with an undo of its own takes the key first.
      if (event.defaultPrevented || !(event.ctrlKey || event.metaKey) || event.altKey) {
        return;
      }
      if (isTextEditingTarget(event.target)) {
        return;
      }
      const key = event.key.toLowerCase();
      const step = key === 'z' && !event.shiftKey ? handleUndo : key === 'y' || (key === 'z' && event.shiftKey) ? handleRedo : null;
      if (step !== null) {
        event.preventDefault();
        if (!keysHeldBack()) void step();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [mode, client, handleUndo, handleRedo]);

  useObjectKeys(
    mode === 'edit' && client !== null && question === null && SCENE_VIEWS.has(activeView),
    () => void handleDestroy(),
    () => void handleDuplicate(),
  );
  const [objectMenu, setObjectMenu] = useState<{ x: number; y: number } | null>(null);
  const closeObjectMenu = useCallback(() => setObjectMenu(null), []);

  // Installs a freshly-connected client as the live one. Swapping the `client` STATE is what makes
  // re-subscription complete by construction: every subscription lives in an effect keyed on `[client]`
  // (frames in `useFrameStream`, scene.changed + log here, the ~3 Hz overlay/inspector polls, the
  // undo-history clear), so promoting a new client tears the old subs down and opens fresh ones — new
  // sub ids, event `seq` back at 0, undo stack cleared — with no explicit re-subscribe list to keep in
  // step. Selection, edit mode, and the save path deliberately survive (the dev restore may keep entity
  // ids valid; the polls repair or clear a stale selection box on their own). The client's `onClose`
  // dispatches `lost` only while it is still the active client, so a superseded socket closing is inert.
  const promoteClient = useCallback((next: ProtocolClient, nextHello: ServerHello) => {
    clientRef.current = next;
    seenFrameRef.current = null;
    next.onFrame((frame) => {
      seenFrameRef.current = frame.header.frameIndex;
    });
    next.onEvent((event) => {
      if (typeof event.frame === 'number') {
        seenFrameRef.current = event.frame;
      }
    });
    next.onClose(() => {
      if (clientRef.current === next) {
        dispatchWork({ type: 'frame', frame: seenFrameRef.current });
        dispatchRef.current({ type: 'lost' });
      }
    });
    const target = next.url ?? '';
    dispatchWork({ type: 'attached', url: target });
    // Unsaved edits: ask the engine its frame, to know whether it is still the one that holds them.
    if (isDirty(workRef.current)) {
      next.callFull({ method: 'sim.hash' }).then(
        ({ frame }) => {
          if (frame !== null && clientRef.current === next) {
            dispatchWork({ type: 'probed', url: target, frame, held: play.held() });
          }
        },
        // Unknown is not lost: the mark stays.
        (e: unknown) => console.warn(`sim.hash failed: ${String(e)}`),
      );
    }
    setClient(next);
    setHello(nextHello);
    setSchemaDrift(schemaMismatch(SCHEMA_HASH, nextHello.schema_hash));
    play.on({ type: 'client' });
  }, [dispatchWork, play]);

  // One reconnect attempt (a `connect` effect): open a fresh socket, run the handshake, and classify
  // the outcome for the machine: a failure is an ordinary retry; success promotes the client. Kept
  // off `clientRef`/`reconnectRef` reads directly so the machine stays the single driver.
  const attemptReconnect = useCallback(async () => {
    const next = gateClient(new ProtocolClient(), () => sceneEpochRef.current, forgetHistory);
    const outcome = await dial(next, url, dialGateRef.current);
    if (outcome.kind === 'superseded') {
      return;
    }
    if (outcome.kind === 'failed') {
      dispatchRef.current({ type: 'failed' });
      return;
    }
    clientRef.current?.close(); // drop the dead client we're replacing (no-op if already closed)
    promoteClient(next, outcome.hello);
    dispatchRef.current({ type: 'succeeded' });
  }, [url, promoteClient, forgetHistory]);

  // The driver: fold an event through the pure machine, mirror the phase for the render, and run each
  // effect (arm the backoff timer / start a connect attempt). All timer + socket I/O lives here; the
  // transition logic is the injected-clock-testable `reduce`.
  const dispatchReconnect = useCallback(
    (event: ReconnectEvent) => {
      const { phase, effects } = reduce(reconnectRef.current, event, DEFAULT_BACKOFF, Date.now());
      reconnectRef.current = phase;
      setReconnectPhase(phase);
      if (phase.kind === 'failed') {
        dispatchWork({ type: 'retriesEnded' });
      }
      for (const effect of effects) {
        if (effect.type === 'schedule') {
          clearReconnectTimer();
          reconnectTimerRef.current = window.setTimeout(() => dispatchRef.current({ type: 'timer' }), effect.delayMs);
        } else {
          void attemptReconnect();
        }
      }
    },
    [attemptReconnect, clearReconnectTimer, dispatchWork],
  );
  // Keep the late-bound dispatch pointing at the live closure so async timer/socket callbacks use it.
  useEffect(() => {
    dispatchRef.current = dispatchReconnect;
  }, [dispatchReconnect]);

  const handleRetry = useCallback(() => dispatchRef.current({ type: 'retry' }), []);

  // Split from the form handler (`Plan/editor-open-project.md` decision 5) so the game card's Attach
  // button and the auto-attach effect below can dial a url that never passed through the form's
  // submit event.
  const connectTo = useCallback(
    (target: string) => {
      setUrl(target);
      setError(null);
      setState('connecting');
      clearReconnectTimer();
      reconnectRef.current = CONNECTED;
      setReconnectPhase(CONNECTED);

      const next = gateClient(new ProtocolClient(), () => sceneEpochRef.current, forgetHistory);
      void dial(next, target, dialGateRef.current).then((outcome) => {
        if (outcome.kind === 'superseded') {
          return;
        }
        if (outcome.kind === 'failed') {
          const err = outcome.error;
          setState('error');
          setError(err instanceof Error ? err.message : String(err));
          return;
        }
        promoteClient(next, outcome.hello);
        setState('connected');
      });
    },
    [clearReconnectTimer, promoteClient, forgetHistory],
  );

  const handleConnect = useCallback(
    (event: FormEvent<HTMLFormElement>) => {
      event.preventDefault();
      connectTo(url);
    },
    [url, connectTo],
  );

  const handleDisconnect = useCallback(async () => {
    try {
      if (!(await confirmLeave('disconnect'))) {
        return;
      }
    } catch (err) {
      setSessionError(toDiagnostic(err));
      return;
    }
    teardown();
    setState('idle');
  }, [confirmLeave, teardown]);

  // Clear any armed backoff timer if the whole app unmounts mid-reconnect.
  useEffect(
    () => () => {
      dialGateRef.current.invalidate();
      clearReconnectTimer();
    },
    [clearReconnectTimer],
  );

  // The game session's other half of `beforeStop`: once it is listening, attach to it as the main
  // session (unless one is already up or mid-connect); once it dies at the url we are attached to,
  // drop the session so the card — not a stuck "reconnecting…" banner — shows why.
  //
  // `lastAutoAttachedRef` is the exact `StageStatus` object last attached for: `state` settling to
  // `error` (a failed attach) or `idle` (a human Disconnect) both re-run this effect, and without the
  // ref an attach would retry forever on the same listening status — or undo the very Disconnect the
  // human just asked for. Set before `connectTo`, so a second run before it resolves is a no-op too.
  const lastAutoAttachedRef = useRef<StageStatus | null>(null);
  // A game that died took its unsaved edits with it. Keyed on the status alone, so a stale `exited`
  // cannot take the mark of whatever answers at that url later.
  useEffect(() => {
    if ((gameStatus.phase === 'exited' || gameStatus.phase === 'failed') && gameStatus.url !== null) {
      // Before the effect below tears the session down, and what Play holds with it.
      const held = playRef.current?.atStake(workRef.current);
      dispatchWork({ type: 'gameExited', url: gameStatus.url, held });
    }
  }, [gameStatus, dispatchWork]);
  useEffect(() => {
    if (!isTauri()) {
      return;
    }
    const attachUrl = autoAttachUrl(gameStatus, state, lastAutoAttachedRef.current);
    if (attachUrl !== null) {
      lastAutoAttachedRef.current = gameStatus;
      connectTo(attachUrl);
      return;
    }
    if (dropsSession(gameStatus, state === 'connected' ? url : null)) {
      teardown();
      setState('idle');
    }
  }, [gameStatus, state, url, connectTo, teardown]);

  // The tool layout stays mounted through a reconnect: the (now-dead) client is kept in state so the
  // last frame stays painted and selection/mode survive, while `connection` drives the banner + the
  // viewport's "reconnecting…" overlay so the human sees the blink rather than a silently dead viewport.
  const connection = reconnectStatus(reconnectPhase);

  // The one gate that used to wrap the whole app; now it only decides which main row renders.
  // Narrowed into an object because a boolean would not narrow `client`/`hello` for the JSX below.
  const session = state === 'connected' && client !== null && hello !== null ? { client, hello } : null;
  const sceneName = docParts(savePath).scene;
  const projectName = project !== null && 'name' in project ? project.name : null;
  const openProjectSwitcher = useCallback(() => setSwitcherOpen(true), []);
  const { canSave, title: saveTitle } = saveGate(savePath, generator);
  // The connect panel's run-game card. Outside Tauri there is no host to spawn a game with, so the
  // panel gets no `game` prop at all rather than a card with no working actions.
  const gameCardResult = gameCard({ projectName, status: gameStatus, error: gameError, connection: state });

  return (
    <DocumentGate.Provider value={confirmDocument}>
    <HistoryClearings.Provider value={historyClearings}>
      <div className="app">
        <Titlebar
          scenePath={savePath}
          project={project}
          projectDir={projectDir}
          repoRoot={repoRoot ?? ''}
          recents={recents}
          open={switcherOpen}
          onOpenChange={setSwitcherOpen}
          onSwitch={switchProjectDir}
        />
        <ViewSwitcher active={activeView} onSelect={(id) => void selectView(id)} />
        {/* The session strip is the live session's own controls (mode, save, undo, disconnect), so
            it has nothing to show — and nothing to act on — without one. */}
        {session !== null && (
          <SessionStrip
            hello={session.hello}
            url={url}
            sceneRoot={sceneRoot}
            onLoadScene={loadMainScene}
            onDisconnect={() => void handleDisconnect()}
            onLeaveScene={() => confirmLeave('scene')}
            mode={mode}
            pausedInPlay={mode === 'edit' && play.held() && !play.busy()}
            changing={play.busy()}
            onPlay={() => void editLock.idle().then(() => play.play())}
            onEdit={() => void play.edit()}
            dirty={dirty}
            savePath={savePath}
            canSave={canSave}
            saveTitle={saveTitle}
            conflict={saveConflict}
            onSave={(force) => void editLock.idle().then(() => saveSceneRef.current({ force }))}
            onSettle={settle}
            onReload={() => void reloadScene()}
            canUndo={!editing && canUndo}
            canRedo={!editing && canRedo}
            historyCut={undoStore.getState().history.isCut}
            onUndo={handleUndo}
            onRedo={handleRedo}
            onError={setSessionError}
          />
        )}
        {/* A dedicated strip (collapses when empty) so a visible banner never steals the main row's
            flex space. */}
        <div className="app-banner">
          <DiagnosticBanner diagnostic={schemaDrift} />
          {connection === 'reconnecting' && (
            <div className="reconnect-banner" role="status" aria-live="polite">
              <span className="reconnect-spinner" aria-hidden="true" />
              Reconnecting to the engine…
            </div>
          )}
          {connection === 'failed' && (
            <div className="reconnect-banner reconnect-failed" role="alert">
              <span>Lost the connection to the engine and gave up reconnecting.</span>
              <button type="button" className="reconnect-retry" onClick={handleRetry}>
                Retry
              </button>
            </div>
          )}
          <DiagnosticBanner diagnostic={sessionError} onDismiss={() => setSessionError(null)} />
          {work.notices.map((notice, index) => (
            <DiagnosticBanner
              key={`${notice.kind}:${notice.url}:${index}`}
              diagnostic={{ code: null, message: noticeText(notice), help: null }}
              onDismiss={() => dispatchWork({ type: 'dismiss', index })}
            />
          ))}
          {keptTexts
            .filter((kept) => !dismissedTexts.has(kept))
            .map((kept) => (
              <DiagnosticBanner
                key={kept.path}
                diagnostic={{
                  code: null,
                  message: `${kept.path} was not saved (${kept.error}). The editor keeps the text: open the file to see it.`,
                  help: null,
                }}
                onDismiss={() => setDismissedTexts((seen) => new Set(seen).add(kept))}
              />
            ))}
          <DiagnosticBanner diagnostic={undoError} onDismiss={() => setUndoError(null)} />
          <DiagnosticBanner diagnostic={logDiagnostic} onDismiss={() => setLogDiagnostic(null)} />
        </div>

        {activeView === 'voxel-artist' ? (
          /* The Voxel Artist owns its own engine (the host-spawned model stage), so it renders
             whether or not a game session exists — and never reads `session`. */
          <VoxelArtistView
            projectDir={projectDir}
            projectName={projectName}
            onOpenProjectSwitcher={openProjectSwitcher}
            viewId={activeView}
            onVoxelContext={setVoxelContext}
            onFrameStatus={setFrameStatus}
            onStatusNote={setStatusNote}
          />
        ) : activeView === 'models' ? (
          /* The Models view stands on the very same host-spawned model stage, so it too renders
             whether or not a game session exists — and never reads `session`. */
          <ModelsView
            projectDir={projectDir}
            projectName={projectName}
            onOpenProjectSwitcher={openProjectSwitcher}
            viewId={activeView}
            onFrameStatus={setFrameStatus}
            onStatusNote={setStatusNote}
          />
        ) : activeView === 'generation' ? (
          /* The Generation view drives `ludion gen` as a subprocess (the host spawns it, exactly as
             it spawns a stage engine), so it has no engine session at all — no `session`, no stage,
             no frame stream. */
          <GenerationView projectDir={projectDir} onStatusNote={setStatusNote} />
        ) : activeView === 'effects-artist' ? (
          /* The Effects view owns its own engine too (the host-spawned effects stage), so it renders
             whether or not a game session exists — and never reads `session`. */
          <EffectsView
            projectDir={projectDir}
            projectName={projectName}
            onOpenProjectSwitcher={openProjectSwitcher}
            viewId={activeView}
            onFrameStatus={setFrameStatus}
            onStatusNote={setStatusNote}
          />
        ) : session === null ? (
          /* No game session: the shell still stands. The connect card takes the viewport slot and
             the terminal drawer keeps its column, so a persona can be spawned (and can start the
             very server this card is waiting for) before anything is connected. */
          <div className="main-row">
            <div className="col-center">
              <ConnectPanel
                url={url}
                state={state}
                error={error}
                onUrlChange={setUrl}
                onSubmit={handleConnect}
                game={isTauri() ? gameCardResult : undefined}
                onRunGame={() => void startGame(false)}
                onAttachGame={() => connectTo(gameStatus.url ?? DEFAULT_URL)}
                onReplace={() => void startGame(true)}
              />
            </div>
            <div className="col col-term">
              <TerminalDrawer
                url={url}
                viewId={activeView}
                scenePath={sceneName ?? ''}
                projectDir={projectDir}
                projectName={projectName}
                onOpenProjectSwitcher={openProjectSwitcher}
              />
            </div>
          </div>
        ) : activeView === 'game-designer' ? (
          <GameDesignerView
            client={session.client}
            mode={mode}
            selection={selection}
            onSelect={selectOne}
            onMutation={handleMutation}
            onEntityCount={setEntityCount}
            onPollFrame={handlePollFrame}
            sceneName={sceneName}
            selectionComponents={selectionComponents}
            onEditEntry={handleEditEntry}
            onEditGroup={handleEditGroup}
            onDirty={handleDirty}
            connection={connection}
            onFrameStatus={setFrameStatus}
            onCamera={setCameraContext}
            pointer={pointer}
            onPointerChange={setPointer}
            url={url}
            viewId={activeView}
            projectDir={projectDir}
            projectName={projectName}
            onOpenProjectSwitcher={openProjectSwitcher}
          />
        ) : activeView === 'performance' ? (
          /* The Performance view is the `profile` channel, which arms the engine's profiler by being
             subscribed to, plus a small preview of the running game. No selection, no gizmo, no mutation
             path — so none of that is threaded through it; `mode` is, because the preview forwards input
             on the same play-mode gate every other frame surface uses. */
          <PanelBoundary name="performance view" resetKey={sceneName}>
            <PerformanceView
              client={session.client}
              mode={mode}
              url={url}
              sceneName={sceneName}
              projectDir={projectDir}
              onFrameStatus={setFrameStatus}
            />
          </PanelBoundary>
        ) : activeView === 'lighter' ? (
          <LighterView
            client={session.client}
            sceneEpoch={sceneEpochRef.current}
            mode={mode}
            selection={selection}
            onSelect={selectOne}
            onMutation={handleMutation}
            sceneName={sceneName}
            onLighterContext={setLighterContext}
            sceneBase={sceneBase}
            onOpenBase={(path) => void handleOpenBase(path)}
            onEditEntry={handleEditEntry}
            onDirty={handleDirty}
            holds={compareHolds}
            connection={connection}
            onFrameStatus={setFrameStatus}
            onCamera={setCameraContext}
            pointer={pointer}
            onPointerChange={setPointer}
            url={url}
            viewId={activeView}
            projectDir={projectDir}
            projectName={projectName}
            onOpenProjectSwitcher={openProjectSwitcher}
          />
        ) : activeView === 'art-director' ? (
          <ArtDirectorView
            client={session.client}
            sceneEpoch={sceneEpochRef.current}
            mode={mode}
            selection={selection}
            onSelect={selectOne}
            onMutation={handleMutation}
            sceneName={sceneName}
            onArtContext={setArtContext}
            onEditEntry={handleEditEntry}
            onDirty={handleDirty}
            holds={compareHolds}
            connection={connection}
            onFrameStatus={setFrameStatus}
            onCamera={setCameraContext}
            pointer={pointer}
            onPointerChange={setPointer}
            url={url}
            viewId={activeView}
            projectDir={projectDir}
            projectName={projectName}
            onOpenProjectSwitcher={openProjectSwitcher}
          />
        ) : (
          <div className="main-row">
            {/* Left column: hierarchy over inspector. */}
            <div className="col col-side col-side-level">
              <PanelBoundary name="object list" resetKey={sceneName}>
              <HierarchyPanel
                onObjectMenu={(x, y) => setObjectMenu({ x, y })}
                client={session.client}
                mode={mode}
                selection={selection}
                onSelect={selectOne}
                onEditGroup={handleEditGroup}
                onEntityCount={setEntityCount}
                onPollFrame={handlePollFrame}
                sceneName={sceneName}
                sceneBase={sceneBase}
                onOpenBase={(path) => void handleOpenBase(path)}
              />
              </PanelBoundary>
              <PanelBoundary name="prefab list" resetKey={sceneRoot}>
                <PrefabBrowser root={sceneRoot} mode={mode} onPlace={(rel, x, y) => void handlePlacePrefab(rel, x, y)} />
              </PanelBoundary>
              <PanelBoundary name="Inspector" resetKey={selection === null ? null : `${selection.index}:${selection.generation}`}>
              <Inspector
                client={session.client}
                selection={selection}
                onMutation={handleMutation}
                mode={mode}
                sceneBase={sceneBase}
                onOpenBase={(path) => void handleOpenBase(path)}
              />
              </PanelBoundary>
            </div>

            {/* Center column: viewport (+ relocated editor controls) over the kit shelf. */}
            <div className="col-center">
              <PanelBoundary name="viewport" resetKey={sceneName}>
              <Viewport
                client={session.client}
                mode={mode}
                selection={selection}
                onSelect={selectOne}
                onEditEntry={handleEditEntry}
                onDirty={handleDirty}
                connection={connection}
                scenePath={sceneName}
                onFrameStatus={setFrameStatus}
                onCamera={setCameraContext}
                pointer={pointer}
                onPointerChange={setPointer}
                placeResolverRef={placeResolverRef}
                selectionLocked={inheritedFrom(sceneBase, selection) !== null}
              />
              </PanelBoundary>
              <PanelBoundary name="kit library" resetKey={sceneName}>
                <PalettePanel
                  mode={mode}
                  selection={selection}
                  onSpawn={(archetype) => void handleSpawn(archetype)}
                  onDuplicate={() => void handleDuplicate()}
                  onDestroy={() => void handleDestroy()}
                  selectionLocked={selection !== null && !canEditSelection(sceneBase, [selection])}
                />
              </PanelBoundary>
            </div>

            {/* Right column: the persona terminal drawer (peer-client `claude` instances). */}
            <div className="col col-term">
              <PanelBoundary name="terminal" resetKey={projectDir}>
                <TerminalDrawer
                  url={url}
                  viewId="level-designer"
                  scenePath={sceneName ?? ''}
                  projectDir={projectDir}
                  projectName={projectName}
                  onOpenProjectSwitcher={openProjectSwitcher}
                />
              </PanelBoundary>
            </div>
          </div>
        )}

        <StatusBar
          mode={mode}
          dirty={dirty}
          entityCount={entityCount}
          pointer={pointer}
          note={statusNote}
        />
        {objectMenu !== null && mode === 'edit' && (
          <ObjectMenu
            at={objectMenu}
            locked={selection !== null && !canEditSelection(sceneBase, [selection]) ? 'Inherited from the base scene. Change it there.' : null}
            onDuplicate={() => void handleDuplicate()}
            onDelete={() => void handleDestroy()}
            onClose={closeObjectMenu}
          />
        )}
        {question !== null && <ChoiceDialog request={question} onAnswer={choices.answer} />}
      </div>
    </HistoryClearings.Provider>
    </DocumentGate.Provider>
  );
}
