// The right-column terminal drawer: xterm.js tabs over the Tauri PTY host, each tab a persona
// instance — `claude`, or `opencode` against a local llama.cpp server — driving the same live
// engine session as a peer client. Thin on purpose — the PTY/xterm lifecycle lives in the
// module-level registry (`sessions.ts`, survives remount) and all derivations are pure
// (`status.ts`, `cache.ts`, `spawnConfig.ts`, `opencode.ts`); this component wires them to the DOM
// and the mockup's chrome.

import { useCallback, useEffect, useReducer, useRef, useState, useSyncExternalStore } from 'react';
import { isTauri } from '../shell/tauri';
import {
  editorPaths,
  engineTools,
  opencodeVersion,
  readEditorFile,
  writeEditorFile,
  type EditorPaths,
  type PtySpawnOpts,
} from './pty';
import {
  disposeSession,
  fitSession,
  listSessions,
  nextTermId,
  spawnSession,
  type TermSession,
} from './sessions';
import { buildSpawnConfig, toolsNotices } from './spawnConfig';
import {
  drawerView,
  shownError,
  spawnForView,
  subscribeDrawer,
  updateDrawerView,
  type DrawerView,
} from './drawerState';
import {
  buildOpencodeSpawnConfig,
  opencodePersonaText,
  opencodeVersionNotices,
  DEFAULT_LLAMACPP,
  opencodePersonaPath,
  resolveLlamaSettings,
  validateLlamaSettings,
  type LlamaCppSettings,
} from './opencode';
import { isTrustRefusal } from '../shell/trust';
import { ensureTrusted } from '../shell/useTrust';
import { modelKind, modelLabel, resolveModelId, TERMINAL_MODELS } from './models';
import { isConfinementRefusal } from '../shell/hostRefusal';
import { statusSinkPath } from './context';
import { parseStatusText } from './cache';
import { terminalStatus } from './status';
import {
  cacheCountdownMs,
  contextFraction,
  formatContextTokens,
  formatCountdown,
  updateCacheState,
} from './cache';

const BUILDING = 'Building the engine tools…';

/** Last-used model, so the picker opens on the human's previous choice. */
const MODEL_KEY = 'ludion.editor.terminalModel';

/** Last-used llama.cpp server settings, for the opencode spawn path. */
const LLAMA_URL_KEY = 'ludion.editor.opencodeBaseUrl';
const LLAMA_MODEL_KEY = 'ludion.editor.opencodeModel';
const LLAMA_CONTEXT_KEY = 'ludion.editor.opencodeContext';

/** The stored llama.cpp settings — the panel seeds its drafts from these, and the spawn re-reads
 *  them, so a restart adopts whatever the last spawn saved. Storage-disabled falls to defaults. */
function storedLlamaSettings(): LlamaCppSettings {
  try {
    return resolveLlamaSettings({
      baseUrl: localStorage.getItem(LLAMA_URL_KEY),
      modelId: localStorage.getItem(LLAMA_MODEL_KEY),
      contextTokens: localStorage.getItem(LLAMA_CONTEXT_KEY),
    });
  } catch {
    return resolveLlamaSettings({ baseUrl: null, modelId: null, contextTokens: null });
  }
}

interface TerminalDrawerProps {
  /** The connected engine url (peer clients dial exactly this). */
  readonly url: string;
  /** Active view id — selects the tab set (only `level-designer` today). */
  readonly viewId: string;
  /** Named in the spawned instance's appended system prompt. */
  readonly scenePath: string;
  /** The game project dir (cwd for spawned instances); '' until the human sets it. */
  readonly projectDir: string;
  /** The current project's name, validated through `project_info`; `null` before it resolves. */
  readonly projectName: string | null;
  /** Opens the titlebar's project switcher (the only way to change the project now). */
  readonly onOpenProjectSwitcher: () => void;
}

export function TerminalDrawer(props: TerminalDrawerProps) {
  if (!isTauri()) {
    return (
      <div className="terminal">
        <div className="term-tabs">
          <div className="term-tab active">
            <div className="tt-top">
              <span className="tt-name">Terminal</span>
            </div>
          </div>
        </div>
        <div className="term-drawer-empty">
          <span className="term-empty-title">Terminals need the desktop editor</span>
          <span className="term-empty-sub">
            The persona terminals run over the Tauri host&apos;s PTY. Open the editor in the desktop
            shell (not the browser dev page) to spawn one.
          </span>
        </div>
      </div>
    );
  }
  return <TauriDrawer {...props} />;
}

function TauriDrawer({ url, viewId, scenePath, projectDir, projectName, onOpenProjectSwitcher }: TerminalDrawerProps) {
  const [paths, setPaths] = useState<EditorPaths | null>(null);
  const [pathsError, setPathsError] = useState<string | null>(null);
  const state = useSyncExternalStore(subscribeDrawer, () => drawerView(viewId));
  const { activeId, pending, building } = state;
  const error = pathsError ?? shownError(state, projectDir);
  const setActiveId = useCallback((id: string | null) => updateDrawerView(viewId, { activeId: id }), [viewId]);
  const setPending = (next: DrawerView['pending']) => updateDrawerView(viewId, { pending: next });
  // Forces a re-render to refresh status chips / context bars off the mutated registry sessions.
  const [, tick] = useReducer((n: number) => n + 1, 0);
  const projectDirRef = useRef(projectDir);
  projectDirRef.current = projectDir;
  const bodyRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    editorPaths().then(setPaths).catch((e: unknown) => setPathsError(String(e)));
  }, []);

  const sessions = listSessions(viewId);

  // Keep `activeId` valid as tabs come and go: default to the last tab, clear when empty.
  useEffect(() => {
    if (sessions.length === 0) {
      if (activeId !== null) setActiveId(null);
      return;
    }
    if (activeId === null || !sessions.some((s) => s.id === activeId)) {
      setActiveId(sessions[sessions.length - 1].id);
    }
  }, [sessions, activeId, setActiveId]);

  // Re-parent the active tab's xterm element into the body container (moving it out of any prior
  // container) and fit it. `replaceChildren` detaches the previously-shown host back to the registry.
  // `pending` is a dep because it replaces the body element: without it, dismissing the chooser
  // would leave a fresh, empty container behind.
  useEffect(() => {
    const container = bodyRef.current;
    const active = sessions.find((s) => s.id === activeId);
    if (container === null || active === undefined) {
      return;
    }
    container.replaceChildren(active.host);
    fitSession(active);
  }, [activeId, sessions, pending]);

  // Refit the active terminal when the column resizes.
  useEffect(() => {
    const container = bodyRef.current;
    if (container === null) {
      return;
    }
    const observer = new ResizeObserver(() => {
      const active = listSessions(viewId).find((s) => s.id === activeId);
      if (active !== undefined) {
        fitSession(active);
      }
    });
    observer.observe(container);
    return () => observer.disconnect();
  }, [viewId, activeId]);

  // Tail each live session's statusline sink (~1 Hz): parse the latest payload and fold it into the
  // per-session cache-countdown state, then re-render the chips/bars. Cheap host file reads only.
  // Each session's sink lives under ITS OWN spawning project — after a switch, an old tab's sink is
  // still in that project, never the current one.
  useEffect(() => {
    const poll = async (): Promise<void> => {
      for (const session of listSessions(viewId)) {
        if (session.exited) {
          continue;
        }
        // The sink is the claude statusline relay's channel; opencode has no statusline hook, so
        // an opencode tab never has one to read.
        if (modelKind(session.modelId) !== 'claude') {
          continue;
        }
        try {
          const payload = parseStatusText(await readEditorFile(statusSinkPath(session.projectDir, session.id)));
          if (payload !== null) {
            session.status = payload;
            session.cache = updateCacheState(session.cache, payload, Date.now());
          }
        } catch (err) {
          // No sink yet (before the first assistant message) — leave the "—" readouts. A
          // confinement refusal is not "no sink yet": show it.
          if (isConfinementRefusal(err)) {
            const message = String(err);
            const openDir = projectDirRef.current;
            if (shownError(drawerView(viewId), openDir) !== message) {
              updateDrawerView(viewId, { error: { text: message, openDir, folder: session.projectDir } });
            }
          }
        }
      }
      tick();
    };
    const timer = window.setInterval(() => void poll(), 1000);
    return () => window.clearInterval(timer);
  }, [viewId]);

  const spawn = useCallback(
    async (
      modelId: string,
      replaceId?: string,
      target?: { readonly projectDir: string; readonly projectName: string | null },
    ): Promise<void> => {
      const { projectDir: targetDir, projectName: targetName } = target ?? { projectDir, projectName };
      if (paths === null || targetDir === '') {
        return;
      }
      // The question comes before anything is built or written, for the folder of this tab. A new
      // tab is dropped when another project was opened meanwhile; a restart keeps its own.
      const wanted = target === undefined ? () => projectDirRef.current === targetDir : undefined;
      if (drawerView(viewId).building) {
        return;
      }
      const trusted = await ensureTrusted(targetDir, 'agent', wanted).catch((e: unknown) => ({
        ok: false as const,
        why: `spawn failed: ${String(e)}`,
      }));
      if (!trusted.ok) {
        const openDir = projectDirRef.current;
        updateDrawerView(viewId, { error: { text: trusted.why, openDir, folder: targetDir } });
        return;
      }
      // `projectDir` is the project open at the click, whatever is open when the build ends.
      await spawnForView(viewId, { openDir: projectDir, folder: targetDir }, async () => {
        // Built before anything is written, at every spawn, so the programs match the checkout.
        const tools = await engineTools();
        // The persona is read per spawn so edits to the versioned file take effect on the next one.
        // The claude path composes it into one prompt flag rather than passing the path, because that
        // CLI refuses the by-path and by-text system-prompt flags together and the editor-session
        // section must ride along.
        let personaText: string;
        try {
          personaText = await readEditorFile(`${paths.personasDir}/${viewId}.md`);
        } catch (e) {
          throw new Error(`persona read failed: ${String(e)}`, { cause: e });
        }
        const id = nextTermId(viewId);
        let opts: PtySpawnOpts;
        let notices = toolsNotices(tools, modelKind(modelId));
        if (modelKind(modelId) === 'opencode') {
          // opencode takes no system-prompt flag, so the persona rides a file its config lists under
          // `instructions`. One file per view, rewritten on every spawn — a restart therefore picks
          // up persona edits, the same freshness rule as the claude path's per-spawn read; the llama
          // settings are re-read here for the same reason.
          const personaPath = opencodePersonaPath(targetDir, viewId);
          try {
            await writeEditorFile(
              personaPath,
              opencodePersonaText({ personaText, view: viewId, projectDir: targetDir, scenePath, url, tools }),
            );
          } catch (e) {
            throw new Error(`persona write failed: ${String(e)}`, { cause: e });
          }
          const version = await opencodeVersion(tools.binDir, targetDir).catch(() => null);
          notices = [...notices, ...opencodeVersionNotices(version)];
          opts = buildOpencodeSpawnConfig({
            version,
            termId: id,
            url,
            projectDir: targetDir,
            tools,
            personaPath,
            llama: storedLlamaSettings(),
            windows: navigator.userAgent.includes('Windows'),
            cols: 80,
            rows: 24,
          });
        } else {
          opts = buildSpawnConfig({
            termId: id,
            url,
            projectDir: targetDir,
            personaText,
            modelId,
            view: viewId,
            scenePath,
            relayScript: paths.relayScript,
            tools,
            sinkPath: statusSinkPath(targetDir, id),
            cols: 80,
            rows: 24,
          });
        }
        // Read again: tabs can have closed during the build.
        const tabs = listSessions(viewId);
        const replaced = tabs.findIndex((s) => s.id === replaceId);
        const ordinal = replaced >= 0 ? replaced + 1 : tabs.length + 1;
        const start = (): Promise<unknown> =>
          spawnSession({
            viewId,
            label: `${modelLabel(modelId)} · ${ordinal}`,
            modelId,
            opts,
            projectDir: targetDir,
            projectName: targetName,
            toolsNotices: notices,
            replaceId,
          });
        try {
          await start().catch(async (e: unknown) => {
            // The files changed during the build: the host's refusal leads to the question, once.
            if (!isTrustRefusal(e) || !(await ensureTrusted(targetDir, 'agent', wanted)).ok) {
              throw e;
            }
            await start();
          });
        } catch (e) {
          throw new Error(`spawn failed: ${String(e)}`, { cause: e });
        }
        return id;
      });
    },
    [paths, projectDir, projectName, url, viewId, scenePath],
  );

  // Restart respawns in the TAB'S recorded project, never the current one — the tab label must stay
  // true even after the human has switched projects underneath it. The model is kept too.
  const restart = useCallback(
    (session: TermSession) => {
      void spawn(session.modelId, session.id, { projectDir: session.projectDir, projectName: session.projectName });
    },
    [spawn],
  );

  const now = Date.now();
  const activeSession = sessions.find((s) => s.id === activeId);

  if (paths === null && error === null) {
    return (
      <div className="terminal">
        <div className="term-drawer-empty">
          <span className="term-empty-sub">Resolving editor paths…</span>
        </div>
      </div>
    );
  }

  return (
    <div className="terminal">
      <div className="term-tabs">
        {sessions.map((session) => (
          <TermTab
            key={session.id}
            session={session}
            now={now}
            active={session.id === activeId}
            onSelect={() => setActiveId(session.id)}
            onClose={() => {
              disposeSession(session.id);
              tick();
            }}
          />
        ))}
        <button
          type="button"
          className="term-newtab"
          title={projectDir === '' ? 'Set a project directory first' : 'New terminal'}
          disabled={projectDir === '' || paths === null}
          onClick={() => setPending({})}
        >
          +
        </button>
      </div>

      {pending !== null || sessions.length === 0 ? (
        <NewTerminalPanel
          viewId={viewId}
          projectDir={projectDir}
          projectName={projectName}
          error={error}
          building={building}
          onOpenProjectSwitcher={onOpenProjectSwitcher}
          onStart={(modelId) => void spawn(modelId, pending?.replaceId)}
          onCancel={sessions.length > 0 ? () => setPending(null) : null}
        />
      ) : (
        <>
          <div className="term-body" ref={bodyRef} />
          <div className="term-footer">
            <button type="button" className="term-projline" onClick={onOpenProjectSwitcher} title={projectDir}>
              project: <span className="num">{projectName ?? projectDir}</span>
            </button>
            {activeSession !== undefined && (
              <button
                type="button"
                className="term-restart"
                onClick={() => restart(activeSession)}
                title={`Restart this terminal fresh (${modelLabel(activeSession.modelId)})`}
              >
                Restart
              </button>
            )}
          </div>
          {building && <div className="term-note">{BUILDING}</div>}
          {activeSession?.toolsNotices.map((notice) => (
            <details key={notice.line} className="term-note">
              <summary>{notice.line}</summary>
              <pre className="term-error">{notice.report}</pre>
            </details>
          ))}
          {error !== null && <div className="term-error term-error-bar">{error}</div>}
        </>
      )}
    </div>
  );
}

/** The spawn screen — also the drawer's empty state, so the first spawn is one screen, not two.
 *  Every spawn goes through it, so the model is never inherited silently from a previous tab. */
function NewTerminalPanel({
  viewId,
  projectDir,
  projectName,
  error,
  building,
  onOpenProjectSwitcher,
  onStart,
  onCancel,
}: {
  readonly viewId: string;
  readonly projectDir: string;
  readonly projectName: string | null;
  readonly error: string | null;
  readonly building: boolean;
  readonly onOpenProjectSwitcher: () => void;
  readonly onStart: (modelId: string) => void;
  readonly onCancel: (() => void) | null;
}) {
  const [modelId, setModelId] = useState(() => {
    try {
      return resolveModelId(localStorage.getItem(MODEL_KEY));
    } catch {
      return resolveModelId(null);
    }
  });
  // Seeded once: flipping between model cards keeps whatever the human typed here.
  const [llamaDraft, setLlamaDraft] = useState(() => {
    const stored = storedLlamaSettings();
    return {
      baseUrl: stored.baseUrl,
      modelId: stored.modelId,
      contextTokens: String(stored.contextTokens),
    };
  });
  const isOpencode = modelKind(modelId) === 'opencode';
  const llama: LlamaCppSettings = {
    baseUrl: llamaDraft.baseUrl,
    modelId: llamaDraft.modelId,
    contextTokens: Number(llamaDraft.contextTokens),
  };
  const llamaError = isOpencode ? validateLlamaSettings(llama) : null;
  const start = (): void => {
    try {
      localStorage.setItem(MODEL_KEY, modelId);
      if (isOpencode) {
        localStorage.setItem(LLAMA_URL_KEY, llama.baseUrl);
        localStorage.setItem(LLAMA_MODEL_KEY, llama.modelId);
        localStorage.setItem(LLAMA_CONTEXT_KEY, llamaDraft.contextTokens);
      }
    } catch {
      // Private-mode / storage-disabled: the model choice still applies to this spawn, but the
      // spawn reads the llama settings back from storage, so those fall to their defaults.
    }
    onStart(modelId);
  };
  return (
    <div className="term-drawer-empty">
      <span className="term-empty-title">Spawn a terminal</span>
      <span className="term-empty-sub">
        A {viewId} persona instance on the model you pick — it drives this live session as a peer
        client.
      </span>
      <div className="term-models">
        {TERMINAL_MODELS.map((model) => (
          <button
            key={model.id}
            type="button"
            className={`term-model${model.id === modelId ? ' active' : ''}`}
            onClick={() => setModelId(model.id)}
          >
            <span className="tm-label">{model.label}</span>
            <span className="tm-sub">{model.sub}</span>
          </button>
        ))}
      </div>
      {isOpencode && (
        <div className="term-llama-fields">
          <label>
            <span>server</span>
            <input
              className="term-proj-input num"
              type="text"
              spellCheck={false}
              value={llamaDraft.baseUrl}
              placeholder={DEFAULT_LLAMACPP.baseUrl}
              onChange={(e) => setLlamaDraft({ ...llamaDraft, baseUrl: e.target.value })}
            />
          </label>
          <label>
            <span>model id</span>
            <input
              className="term-proj-input num"
              type="text"
              spellCheck={false}
              value={llamaDraft.modelId}
              placeholder={DEFAULT_LLAMACPP.modelId}
              onChange={(e) => setLlamaDraft({ ...llamaDraft, modelId: e.target.value })}
            />
          </label>
          <label>
            <span>context</span>
            <input
              className="term-proj-input num"
              type="text"
              inputMode="numeric"
              spellCheck={false}
              value={llamaDraft.contextTokens}
              placeholder={String(DEFAULT_LLAMACPP.contextTokens)}
              onChange={(e) => setLlamaDraft({ ...llamaDraft, contextTokens: e.target.value })}
            />
          </label>
        </div>
      )}
      <button type="button" className="term-projline" onClick={onOpenProjectSwitcher} title={projectDir}>
        {projectDir === '' ? (
          'no project — choose one'
        ) : (
          <>
            project: <span className="num">{projectName ?? projectDir}</span>
          </>
        )}
      </button>
      {building && <span className="term-empty-sub">{BUILDING}</span>}
      {error !== null && <span className="term-error">{error}</span>}
      {llamaError !== null && <span className="term-error">{llamaError}</span>}
      <div className="term-proj-actions">
        <button
          type="button"
          className="term-spawn-btn"
          disabled={building || llamaError !== null || projectDir === ''}
          onClick={start}
        >
          Spawn terminal
        </button>
        {onCancel !== null && (
          <button type="button" className="term-projline" onClick={onCancel}>
            cancel
          </button>
        )}
      </div>
    </div>
  );
}

/** One tab head: name + status chip on top, and — for the models that report telemetry — a
 *  context-usage bar + token count + cache countdown below. */
function TermTab({
  session,
  now,
  active,
  onSelect,
  onClose,
}: {
  readonly session: TermSession;
  readonly now: number;
  readonly active: boolean;
  readonly onSelect: () => void;
  readonly onClose: () => void;
}) {
  const status = terminalStatus({ lastOutputAt: session.lastOutputAt, exited: session.exited, now });
  // Only the claude path feeds the statusline sink, so only its tabs have context/cache readouts.
  const hasTelemetry = modelKind(session.modelId) === 'claude';
  const fraction = contextFraction(session.status);
  // The close button stands beside the tab's, not in it: a button holds no other control.
  return (
    <div className="term-tab-slot">
      <button type="button" className={`term-tab${active ? ' active' : ''}`} onClick={onSelect}>
        <div className="tt-top">
          <span className="tt-name">{session.label}</span>
          <span className="tt-proj" title={session.projectDir}>
            {session.projectName ?? session.projectDir.split('/').pop()}
          </span>
          <span className={`status-chip ${status}`}>
            <span className="sdot" />
            {status}
          </span>
        </div>
        {hasTelemetry && (
          <div className="tt-bot">
            <span className="ctx-track">
              <span className="ctx-fill" style={{ width: `${(fraction ?? 0) * 100}%` }} />
            </span>
            <span className="ctx-num">{formatContextTokens(session.status)}</span>
            <span className="cache-cd">
              cache <span className="num">{formatCountdown(cacheCountdownMs(session.cache, now))}</span>
            </span>
          </div>
        )}
      </button>
      <button
        type="button"
        className="tt-close"
        title="Close terminal"
        aria-label={`Close terminal ${session.label}`}
        onClick={onClose}
      >
        ×
      </button>
    </div>
  );
}
