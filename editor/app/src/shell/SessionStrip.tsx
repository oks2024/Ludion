// The session strip (Meridian): the edit/play toggle, save, the scene picker, undo/redo, and the
// connection chip. It replaces the old SessionPanel's visual layout while keeping its behavior —
// every control is a public protocol command (the parity pillar), state updates only on success, and
// failures surface as a diagnostic (routed up to App's banner row via `onError`, since the 42px strip
// has no room inline).
//
// Edit mode pauses the sim (sim.pause) and play resumes it (sim.resume) — an editor convention, not an
// engine one (Plan/phase-6-editing.md decision #6). Save writes the served scene to `savePath` (the
// path the `scene.changed` event prefilled; disabled for a `generated_from:` scene, naming its
// generator) through App's one guarded save (`sceneSave.ts`); it also binds Ctrl+S. The run controls (step/speed/hash)
// the old panel exposed have no home in this design and were retired — the Edit/Play toggle preserves
// the pause/resume semantics that mattered for editing.

import { useCallback, useEffect } from 'react';
import type { ServerHello } from '@ludion/protocol';
import type { ProtocolClient } from '../protocol/client';
import type { EditorMode } from '../App';
import { toDiagnostic, type DiagnosticView } from '../viewer/diagnostic';
import { isTextEditingTarget } from '../viewer/keymap';
import { ScenePicker } from './ScenePicker';

interface SessionStripProps {
  readonly client: ProtocolClient;
  readonly hello: ServerHello;
  readonly url: string;
  /** The booted scene's directory — the root `scene.load` resolves paths against. `''` before a
   *  validated project answers. */
  readonly sceneRoot: string;
  /** The scene picker's `scene.load`. */
  readonly onLoadScene: (path: string) => Promise<unknown>;
  readonly onDisconnect: () => void;
  readonly onLeaveScene: () => Promise<boolean>;
  readonly mode: EditorMode;
  readonly onModeChange: (mode: EditorMode) => void;
  /** A mode button was pressed, ahead of the engine's answer. */
  readonly onModePress: () => void;
  readonly dirty: boolean;
  readonly savePath: string;
  /** `saveGate`'s answer for the served scene. */
  readonly canSave: boolean;
  readonly saveTitle: string | undefined;
  /** The last save was refused because the file changed on disk. */
  readonly conflict: boolean;
  /** `force` overwrites a file that changed on disk. */
  readonly onSave: (force: boolean) => void;
  readonly onReload: () => void;
  readonly canUndo: boolean;
  readonly canRedo: boolean;
  readonly onUndo: () => void;
  readonly onRedo: () => void;
  /** Surfaces a mode command failure in App's banner row (latest-wins; null clears). */
  readonly onError: (diagnostic: DiagnosticView | null) => void;
}

export function SessionStrip({
  client,
  hello,
  url,
  sceneRoot,
  onLoadScene,
  onDisconnect,
  onLeaveScene,
  mode,
  onModeChange,
  onModePress,
  dirty,
  savePath,
  canSave,
  saveTitle,
  conflict,
  onSave,
  onReload,
  canUndo,
  canRedo,
  onUndo,
  onRedo,
  onError,
}: SessionStripProps) {
  const handleModeChange = useCallback(
    async (next: EditorMode): Promise<void> => {
      onModePress();
      try {
        await client.call({ method: next === 'edit' ? 'sim.pause' : 'sim.resume' });
        onError(null);
        onModeChange(next);
      } catch (err) {
        onError(toDiagnostic(err));
      }
    },
    [client, onModePress, onModeChange, onError],
  );

  // Ctrl+S saves (any mode, whenever a path is known) — never while a text field is focused, so the
  // browser's own save-page shortcut is only overridden when the editor is the intended target.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent): void => {
      if (!(event.ctrlKey || event.metaKey) || event.altKey || event.key.toLowerCase() !== 's') {
        return;
      }
      if (isTextEditingTarget(event.target)) {
        return;
      }
      event.preventDefault();
      onSave(false);
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [onSave]);

  const schemaShort = hello.schema_hash.slice(0, 7);

  // A fragment: the banner is a sibling row of the 42px bar in `.app`'s column, not inside it.
  return (
    <>
      <div className="sessionbar">
        <div className="segmented" role="group" aria-label="Editor mode">
          <button
            type="button"
            className={mode === 'edit' ? 'active' : undefined}
            onClick={() => void handleModeChange('edit')}
          >
            Edit
          </button>
          <button
            type="button"
            className={mode === 'play' ? 'active' : undefined}
            onClick={() => void handleModeChange('play')}
          >
            Play
          </button>
        </div>

        <button
          type="button"
          className="btn"
          disabled={!canSave}
          title={saveTitle}
          onClick={() => onSave(false)}
        >
          {dirty && <span className="dirty-dot" title="unsaved changes" />}
          <span className="label">Save</span>
          <span className="kc">Ctrl+S</span>
        </button>

        <ScenePicker
          load={onLoadScene}
          sceneRoot={sceneRoot}
          savePath={savePath}
          confirmLeave={onLeaveScene}
          onError={onError}
        />

        <div className="btn-group" role="group" aria-label="History">
          <button type="button" className="btn" title="Undo" disabled={mode !== 'edit' || !canUndo} onClick={onUndo}>
            <span className="label">Undo</span>
            <span className="kc">Ctrl+Z</span>
          </button>
          <button type="button" className="btn" title="Redo" disabled={mode !== 'edit' || !canRedo} onClick={onRedo}>
            <span className="label">Redo</span>
            <span className="kc">Ctrl+Y</span>
          </button>
        </div>

        <button type="button" className="conn-chip" title="Disconnect from the engine" onClick={onDisconnect}>
          <span className="conn-dot" />
          <span className="num">{url}</span>
          <span className="sep">·</span>schema <span className="num">{schemaShort}</span>
          <span className="sep">·</span>connected
        </button>
      </div>
      {conflict && (
        <div className="code-banner" role="alert">
          <span className="code-banner-text">
            This scene changed on disk since this session loaded or saved it. Nothing was written. Choose.
          </span>
          <button type="button" className="icon-btn" onClick={onReload}>
            Reload
          </button>
          <button type="button" className="icon-btn" onClick={() => onSave(true)}>
            Keep mine
          </button>
        </div>
      )}
    </>
  );
}
