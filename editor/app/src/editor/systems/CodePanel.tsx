// The Game Designer view's code pane: a CodeMirror 6 editor over a resolved system source, wired to
// the `ludion dev` edit loop. It wires the open file's session (codeSession.ts; unsaved text in
// drafts.ts) and the dev-status integration (devStatus.ts) around the pure editor (RustEditor.tsx). Editing, Ctrl+F search, Ctrl+S
// save, a dirty dot, and a Save button; a build chip and inline rustc diagnostics from `ludion dev`;
// a non-blocking conflict banner when the file changes on disk under unsaved edits. A maximize toggle
// collapses the viewport above to a thumbnail strip. Host-backed (Tauri only) — the plain browser dev
// page shows the source read-only-ish (no file watch/save, since there is no host to serve them).

import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import type { ResolvedSource } from './locate';
import { isAbsolutePath, joinPath } from './locate';
import { RustEditor, type EditorDiag, type RustEditorHandle } from './RustEditor';
import { CodeSession, LOADING, type CodeSnapshot } from './codeSession';
import { draftKey, drafts } from './drafts';
import type { FileIo } from './syncedFile';
import { diagnosticsForFile, isNewer, parseDevStatus, type DevStatus } from './devStatus';
import { readEditorFile, statEditorFile, writeEditorFile } from '../../terminal/pty';
import { isTauri } from '../../shell/tauri';

export type CodePanelStatus = 'idle' | 'loading' | 'ready' | 'error';

const HOST_FILES: FileIo = { read: readEditorFile, stat: statEditorFile, write: (path, text) => writeEditorFile(path, text) };

interface CodePanelProps {
  /** The selected system's name (panel header), or null when nothing is selected. */
  readonly systemName: string | null;
  /** The resolved source (path + text + target line), or null while idle/loading/errored. */
  readonly source: ResolvedSource | null;
  readonly status: CodePanelStatus;
  /** A human-readable reason shown in the error state. */
  readonly errorText: string | null;
  /** Something that failed without changing what the panel shows. */
  readonly notice?: string | null;
  readonly maximized: boolean;
  readonly onToggleMaximize: () => void;
  /** The game project dir (root of `.ludion/dev-status.json` and relative rustc paths). */
  readonly projectDir: string;
  /** Open an arbitrary file at a line (a diagnostics-list click for another file). */
  readonly onOpenPath: (path: string, line: number) => void;
  /** Shows a Close button. Unsaved text outlives it. */
  readonly onClose?: () => void;
  readonly saveTitle?: string;
  readonly maximizeTitle?: string;
  readonly restoreTitle?: string;
}

export function CodePanel({
  systemName,
  source,
  status,
  errorText,
  notice = null,
  maximized,
  onToggleMaximize,
  projectDir,
  onOpenPath,
  onClose,
  saveTitle = 'Save (Ctrl+S) — ludion dev rebuilds',
  maximizeTitle = 'Maximize the code panel',
  restoreTitle = 'Restore the viewport',
}: CodePanelProps) {
  const path = source?.path ?? null;
  const editorRef = useRef<RustEditorHandle>(null);

  // --- the open file (pure CodeSession; unsaved text lives in drafts.ts) ---
  const key = path === null ? null : draftKey(path);
  const sessionRef = useRef<CodeSession | null>(null);
  const [opened, setOpened] = useState<{ readonly key: string; readonly file: CodeSnapshot } | null>(null);
  // Read when a file is opened; a re-resolved source for the same file changes nothing.
  const sourceRef = useRef(source);
  sourceRef.current = source;

  useEffect(() => {
    const at = sourceRef.current;
    if (key === null || at === null) {
      return;
    }
    const session = new CodeSession(
      at.path,
      HOST_FILES,
      drafts,
      (text) => editorRef.current?.replaceDoc(text),
      (file) => setOpened({ key, file }),
    );
    sessionRef.current = session;
    if (!isTauri()) {
      setOpened({ key, file: { ...LOADING, loaded: true } });
      return;
    }
    void session.load(at.text);
    // Watch for external changes (~1s).
    const id = window.setInterval(() => void session.poll(), 1000);
    return () => {
      window.clearInterval(id);
      session.dispose();
      sessionRef.current = null;
      setOpened(null);
    };
  }, [key]);

  const file = opened !== null && opened.key === key ? opened.file : LOADING;
  const unsaved = useSyncExternalStore(drafts.subscribe, drafts.list);

  const save = useCallback(() => void sessionRef.current?.save(), []);
  const onEdit = useCallback((text: string) => sessionRef.current?.edit(text), []);

  // --- dev-status integration (parse and change test in devStatus.ts) ---
  const [devStatus, setDevStatus] = useState<DevStatus | null>(null);
  const lastStatusRef = useRef<DevStatus | null>(null);
  useEffect(() => {
    lastStatusRef.current = null;
    setDevStatus(null);
    if (!isTauri() || projectDir === '') {
      return;
    }
    const statusPath = `${projectDir.replace(/[/\\]+$/, '')}/.ludion/dev-status.json`;
    let cancelled = false;
    const poll = async () => {
      try {
        const text = await readEditorFile(statusPath);
        const parsed = parseDevStatus(text);
        if (!cancelled && parsed !== null && isNewer(lastStatusRef.current, parsed)) {
          lastStatusRef.current = parsed;
          setDevStatus(parsed);
        }
      } catch {
        // No dev running / no status file — show nothing.
      }
    };
    void poll();
    const id = window.setInterval(() => void poll(), 1000);
    return () => {
      cancelled = true;
      window.clearInterval(id);
    };
  }, [projectDir]);

  const failedDiags = devStatus?.state === 'failed' ? devStatus.diagnostics : [];

  // Diagnostics for the OPEN file → in-editor decorations (gutter + underline + hover).
  const fileDiags: EditorDiag[] = useMemo(() => {
    if (path === null) {
      return [];
    }
    return diagnosticsForFile(failedDiags, path)
      .filter((d) => d.line !== null)
      .map((d) => ({
        line: d.line as number,
        column: d.column,
        severity: d.level === 'warning' ? 'warning' : 'error',
        message: d.message,
      }));
  }, [failedDiags, path]);

  const dirty = file.phase !== 'clean';
  const ready = status === 'ready' && source !== null;

  return (
    <section className="codepanel">
      <div className="panel-head">
        <span className="code-title">
          {dirty && <span className="code-dirty" title="Unsaved changes" />}
          {systemName === null ? 'Code' : <span className="code-sysname">{systemName}</span>}
          {source !== null && <span className="code-path num">{source.path}</span>}
        </span>
        <div className="head-actions">
          {unsaved.length > 0 && <span className="code-path">Unsaved:</span>}
          {unsaved.map((draft) => (
            <button
              type="button"
              key={draft.path}
              className="icon-btn code-draft"
              onClick={() => onOpenPath(draft.path, 0)}
              title={draft.path}
            >
              {shortFile(draft.path)}
            </button>
          ))}
          {devStatus !== null && <BuildChip status={devStatus} />}
          <button
            type="button"
            className="icon-btn"
            onClick={save}
            disabled={!ready || !dirty || file.phase === 'conflict' || !isTauri()}
            title={saveTitle}
          >
            Save
          </button>
          <button
            type="button"
            className="icon-btn"
            onClick={onToggleMaximize}
            title={maximized ? restoreTitle : maximizeTitle}
          >
            {maximized ? 'Restore' : 'Maximize'}
          </button>
          {onClose !== undefined && (
            <button type="button" className="icon-btn" onClick={onClose}>
              Close
            </button>
          )}
        </div>
      </div>

      {file.phase === 'conflict' && (
        <div className="code-banner" role="alert">
          <span className="code-banner-text">This file changed on disk while you have unsaved edits.</span>
          <button type="button" className="icon-btn" onClick={() => sessionRef.current?.reload()}>
            Reload
          </button>
          <button type="button" className="icon-btn" onClick={() => sessionRef.current?.keepMine()}>
            Keep mine
          </button>
        </div>
      )}
      {notice !== null && (
        <div className="code-banner danger" role="alert">
          {notice}
        </div>
      )}
      {file.saveError !== null && <div className="code-banner danger">Save failed: {file.saveError}</div>}

      {ready ? (
        <>
          <div className="code-editor">
            {file.loaded && (
              <RustEditor
                key={key}
                initialDoc={sessionRef.current?.text() ?? source.text}
                targetLine={source.line}
                diagnostics={fileDiags}
                onChange={onEdit}
                onSave={save}
                handleRef={editorRef}
              />
            )}
          </div>
          {failedDiags.length > 0 && (
            <div className="code-diags">
              <div className="code-diags-head">
                <span className="num">{failedDiags.length}</span> build{' '}
                {failedDiags.length === 1 ? 'diagnostic' : 'diagnostics'}
              </div>
              <div className="code-diags-list">
                {failedDiags.map((d, i) => {
                  const isHere = d.file !== null && path !== null && diagnosticsForFile([d], path).length > 0;
                  const target = d.file === null ? null : isAbsolutePath(d.file) ? d.file : joinPath(projectDir, d.file);
                  return (
                    <button
                      type="button"
                      key={`${d.file ?? '?'}:${d.line ?? 0}:${i}`}
                      className={`code-diag-row${isHere ? ' here' : ''}`}
                      disabled={target === null}
                      onClick={() => target !== null && onOpenPath(target, d.line ?? 0)}
                      title={d.rendered ?? d.message}
                    >
                      <span className={`code-diag-sev ${d.level === 'warning' ? 'warning' : 'error'}`}>
                        {d.level === 'warning' ? 'warn' : 'error'}
                      </span>
                      <span className="code-diag-msg">{d.message}</span>
                      <span className="code-diag-loc num">
                        {d.file === null ? '' : `${shortFile(d.file)}${d.line !== null ? `:${d.line}` : ''}`}
                      </span>
                    </button>
                  );
                })}
              </div>
            </div>
          )}
        </>
      ) : (
        <div className="code-empty">
          {status === 'loading' && <span className="code-empty-sub">Resolving source…</span>}
          {status === 'idle' && (
            <span className="code-empty-sub">Select a system to read the Rust that drives it.</span>
          )}
          {status === 'error' && (
            <>
              <span className="code-empty-title">Source unavailable</span>
              <span className="code-empty-sub">{errorText ?? 'Could not locate the system source.'}</span>
            </>
          )}
        </div>
      )}
    </section>
  );
}

/** The last two path segments — a compact location for a diagnostics row. */
function shortFile(file: string): string {
  const parts = file.replace(/\\/g, '/').split('/').filter((s) => s.length > 0);
  return parts.slice(-2).join('/');
}

/** The `ludion dev` build state chip in the panel header. */
function BuildChip({ status }: { readonly status: DevStatus }) {
  const dur = status.durationMs !== null ? ` ${(status.durationMs / 1000).toFixed(1)}s` : '';
  switch (status.state) {
    case 'building':
      return (
        <span className="build-chip building" title="ludion dev is rebuilding">
          <span className="build-spinner" /> building
        </span>
      );
    case 'ok':
      return (
        <span className="build-chip ok" title="Last build succeeded">
          built{dur}
        </span>
      );
    case 'failed':
      return (
        <span className="build-chip failed" title="Last build failed">
          failed · <span className="num">{status.diagnostics.length}</span>
        </span>
      );
    case 'crashed':
      return (
        <span className="build-chip failed" title={status.message ?? 'The game crashed after reload'}>
          crashed
        </span>
      );
    case 'restore_failed':
      return (
        <span className="build-chip failed" title={status.message ?? 'The reload could not restore the world'}>
          not restored
        </span>
      );
  }
}
