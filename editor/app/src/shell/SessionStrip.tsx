// The session strip (Meridian): the edit/play toggle, save, the scene picker, undo/redo, and the
// connection chip. It replaces the old SessionPanel's visual layout while keeping its behavior —
// every control is a public protocol command (the parity pillar), state updates only on success, and
// failures surface as a diagnostic (routed up to App's banner row via `onError`, since the 42px strip
// has no room inline).
//
// Play is a trial and Edit goes back from it (Plan/phase-6-editing.md decision #6); both buttons only
// ask App's play session (`playSession.ts`). Save writes the served scene to `savePath` (the
// path the `scene.changed` event prefilled; disabled for a `generated_from:` scene, naming its
// generator) through App's one guarded save (`sceneSave.ts`); it also binds Ctrl+S. Every save, and
// Play, first commits a focused field that commits when left, and stops at a text that is not valid. The run controls (step/speed/hash)
// the old panel exposed have no home in this design and were retired — the Edit/Play toggle preserves
// the pause/resume semantics that mattered for editing.

import { useEffect, useRef, type MouseEvent } from 'react';
import { flushSync } from 'react-dom';
import type { ServerHello } from '@ludion/protocol';
import type { EditorMode } from '../App';
import { HISTORY_CUT } from '../editor/undo';
import type { DiagnosticView } from '../viewer/diagnostic';
import { isTextEditingTarget } from '../viewer/keymap';
import { leaveField, notValid, rejectedField } from '../viewer/rejectedFields';
import { ScenePicker } from './ScenePicker';
import type { Settled } from './settleWrites';

interface SessionStripProps {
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
  /** The label is Edit, but Play's scene is still held: Edit has yet to go back to it. */
  readonly pausedInPlay: boolean;
  /** A change between Play and Edit is under way, during which a press is ignored. */
  readonly changing: boolean;
  readonly onPlay: () => void;
  readonly onEdit: () => void;
  readonly dirty: boolean;
  readonly savePath: string;
  /** `saveGate`'s answer for the served scene. */
  readonly canSave: boolean;
  readonly saveTitle: string | undefined;
  /** The last save was refused because the file changed on disk. */
  readonly conflict: boolean;
  /** `force` overwrites a file that changed on disk. */
  readonly onSave: (force: boolean) => void;
  /** Whether the edits sent so far are answered, so that a save now holds them. */
  readonly onSettle: () => Promise<Settled>;
  readonly onReload: () => void;
  readonly canUndo: boolean;
  readonly canRedo: boolean;
  /** The history has dropped its oldest steps. */
  readonly historyCut: boolean;
  readonly onUndo: () => void;
  readonly onRedo: () => void;
  /** Surfaces a scene picker failure in App's banner row (latest-wins; null clears). */
  readonly onError: (diagnostic: DiagnosticView | null) => void;
}

const notSaved = (why: string): DiagnosticView => ({ code: null, message: `Not saved: ${why}`, help: null });

const UNSAVED_BECAUSE: Record<Exclude<Settled, 'settled'>, string> = {
  refused: 'the engine refused the last edit.',
  unanswered: 'the engine has not answered the last edit.',
  replaced: 'the scene was replaced meanwhile.',
};

export function SessionStrip({
  hello,
  url,
  sceneRoot,
  onLoadScene,
  onDisconnect,
  onLeaveScene,
  mode,
  pausedInPlay,
  changing,
  onPlay,
  onEdit,
  dirty,
  savePath,
  canSave,
  saveTitle,
  conflict,
  onSave,
  onSettle,
  onReload,
  canUndo,
  canRedo,
  historyCut,
  onUndo,
  onRedo,
  onError,
}: SessionStripProps) {
  // The save after a wait is the one of the latest render: the scene it saves is the present one.
  const latest = useRef({ onSave, onSettle, onError });
  latest.current = { onSave, onSettle, onError };
  /** Counts the presses of Save, so that only the latest one saves. */
  const presses = useRef(0);
  const waiting = useRef(false);

  /** Whether a field holds text that is not valid; if one does, says so and goes to it. */
  const blocked = (refused: 'Not saved' | 'Not played'): boolean => {
    const rejected = rejectedField();
    if (rejected === null) return false;
    // A field that cannot take the focus is found by its name in the words.
    rejected.element.focus();
    latest.current.onError({ code: null, message: notValid(refused, rejected.name), help: null });
    return true;
  };
  const save = async (force: boolean): Promise<void> => {
    leaveField();
    const press = ++presses.current;
    waiting.current = false;
    if (blocked('Not saved')) return;
    waiting.current = true;
    const settled = await latest.current.onSettle();
    if (press !== presses.current) return;
    waiting.current = false;
    if (settled === 'settled') latest.current.onSave(force);
    else latest.current.onError(notSaved(UNSAVED_BECAUSE[settled]));
  };
  const saveRef = useRef(save);
  saveRef.current = save;
  const play = (): void => {
    if (changing) return;
    leaveField();
    if (!blocked('Not played')) onPlay();
  };
  // A press would take the focus out of the field before the click, and the answer to its write
  // could come in between.
  const keepFocus = (event: MouseEvent): void => {
    const field = document.activeElement;
    if (field instanceof HTMLElement && field.dataset.commitsOnBlur !== undefined) event.preventDefault();
  };

  // Ctrl+S saves (any mode, whenever a path is known). In a field that commits when left, it commits
  // and then saves; in any other text field it is left alone, for the terminals and code editors.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent): void => {
      if (!(event.ctrlKey || event.metaKey) || event.altKey || event.key.toLowerCase() !== 's') {
        return;
      }
      const target = event.target;
      if (target instanceof HTMLElement && target.dataset.commitsOnBlur !== undefined) {
        event.preventDefault();
        // A view with an engine of its own: applying the field is all there is to save.
        if (target.closest('[data-own-engine]') !== null) flushSync(() => target.blur());
        else void saveRef.current(false);
        return;
      }
      if (isTextEditingTarget(target)) {
        return;
      }
      event.preventDefault();
      // The save being waited for covers this press.
      if (!waiting.current) void saveRef.current(false);
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, []);

  const schemaShort = hello.schema_hash.slice(0, 7);

  // A fragment: the banner is a sibling row of the 42px bar in `.app`'s column, not inside it.
  return (
    <>
      <div className="sessionbar">
        <div className="segmented" role="group" aria-label="Editor mode">
          <button
            type="button"
            className={mode === 'edit' && !pausedInPlay ? 'active' : undefined}
            // Not `disabled`, which would drop the keyboard's focus.
            aria-disabled={changing || undefined}
            onClick={() => {
              if (!changing) onEdit();
            }}
          >
            Edit
          </button>
          <button
            type="button"
            className={mode === 'play' ? 'active' : undefined}
            aria-disabled={changing || undefined}
            onMouseDown={keepFocus}
            onClick={play}
          >
            Play
          </button>
        </div>

        <button
          type="button"
          className="btn"
          disabled={!canSave}
          title={saveTitle}
          onMouseDown={keepFocus}
          onClick={() => void save(false)}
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
          <button type="button" className="btn" title={historyCut && !canUndo ? HISTORY_CUT : 'Undo'} disabled={mode !== 'edit' || !canUndo} onClick={onUndo}>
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
      {pausedInPlay && (
        <div className="code-banner" role="status">
          <span className="code-banner-text">Paused during Play. Press Edit to go back to the scene as it was.</span>
        </div>
      )}
      {conflict && (
        <div className="code-banner" role="alert">
          <span className="code-banner-text">
            This scene changed on disk since this session loaded or saved it. Nothing was written. Choose.
          </span>
          <button type="button" className="icon-btn" onClick={onReload}>
            Reload
          </button>
          <button type="button" className="icon-btn" onMouseDown={keepFocus} onClick={() => void save(true)}>
            Keep mine
          </button>
        </div>
      )}
    </>
  );
}
