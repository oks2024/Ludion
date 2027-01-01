// The game's start, from the first step to the running game or the error to fix: the panel, and
// under it the file an error was opened from.

import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { GAME_SLOT } from '../../shell/host';
import { readEditorFile, writeEditorFile } from '../../terminal/pty';
import { Button } from '../../workspace/ui';
import { CodePanel } from '../systems/CodePanel';
import { draftKey, drafts } from '../systems/drafts';
import { BuildPanel } from './BuildPanel';
import { FileNotice } from './FileNotice';
import {
  announcement,
  buildScreen,
  fileName,
  forProject,
  holdBar,
  projectDrafts,
  type HeldBar,
} from './model';
import { useBuildState } from './useBuildState';
import './BuildView.css';

const SAVE_FIRST = 'Save your code first: the build uses the saved files.';
const LOST = 'This file could not be read. It may have been moved or deleted. Your unsaved code is still here.';
const CHECK_FILE = 'Check that it is still there, then open it again.';
const CHECK_SAVE =
  "If the file is back, choose its name next to Unsaved. If not, check that the project's folder is still there, then try again.";

interface BuildViewProps {
  readonly projectDir: string;
  readonly projectName: string;
  readonly onStop: () => void;
  readonly onAgain: () => void;
}

interface OpenFile {
  readonly path: string;
  /** The line to show, 0 for none. */
  readonly line: number;
  /** The line asked for. It differs from `line` for one render, so that asking again moves again. */
  readonly wanted: number;
  /** `null` when there is nothing to edit: no read, and no unsaved code. */
  readonly text: string | null;
  /** Why the disk could not be read, or `null`. With a `text`, that is the unsaved code. */
  readonly reason: string | null;
}

interface Failure {
  readonly path: string;
  readonly reason: string;
}

const samePath = (a: string, b: string): boolean => draftKey(a) === draftKey(b);

export function BuildView({ projectDir, projectName, onStop, onAgain }: BuildViewProps) {
  const build = useBuildState(GAME_SLOT);
  const [now, setNow] = useState(() => Date.now());
  const [file, setFile] = useState<OpenFile | null>(null);
  /** Another file that could not be opened while the editor stayed. */
  const [other, setOther] = useState<Failure | null>(null);
  const [unsavable, setUnsavable] = useState<Failure | null>(null);
  /** A new number mounts the code panel anew, so that it reads the disk. */
  const [mount, setMount] = useState(0);
  const [maximized, setMaximized] = useState(false);
  const held = useRef<HeldBar | null>(null);
  const asked = useRef(0);
  const fileRef = useRef(file);
  fileRef.current = file;
  const unsaved = useSyncExternalStore(drafts.subscribe, drafts.list);

  const elapsed =
    build === null ? 0 : build.state.elapsedMs + Math.max(0, now - build.receivedAt);
  const screen =
    build === null || !forProject(build.state, projectDir)
      ? null
      : buildScreen(build.state, projectName, elapsed);

  const timed = screen?.timed ?? false;
  useEffect(() => {
    if (!timed) {
      return;
    }
    setNow(Date.now());
    const id = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [timed]);

  // Progress and errors must be seen.
  const run = build?.state.run;
  const failed = build?.state.phase === 'failed';
  useEffect(() => setMaximized(false), [run, failed]);

  const close = useCallback((): void => {
    asked.current += 1;
    setFile(null);
    setOther(null);
    setUnsavable(null);
    setMaximized(false);
  }, []);

  useEffect(() => close(), [projectDir, close]);

  const openFile = useCallback((path: string, line: number): void => {
    const turn = ++asked.current;
    const show = (text: string | null, reason: string | null): void => {
      setOther(null);
      setUnsavable(null);
      setFile((before) => {
        // An editor already on this file moves only when its line changes.
        const again = before !== null && before.text !== null && samePath(before.path, path);
        return { path, line: again ? 0 : line, wanted: line, text, reason };
      });
    };
    readEditorFile(path).then(
      (text) => {
        if (turn === asked.current) {
          show(text, null);
        }
      },
      (cause: unknown) => {
        if (turn !== asked.current) {
          return;
        }
        const reason = String(cause);
        const draft = drafts.get(path);
        const open = fileRef.current;
        if (
          draft === undefined &&
          open !== null &&
          !samePath(open.path, path) &&
          drafts.get(open.path) !== undefined
        ) {
          setOther({ path, reason });
          return;
        }
        show(draft?.text ?? null, reason);
      },
    );
  }, []);

  useEffect(() => {
    if (file !== null && file.line !== file.wanted) {
      setFile({ ...file, line: file.wanted });
    }
  }, [file]);

  // Once the draft of a file that came back is saved or reloaded over, the file is a healthy one.
  useEffect(() => {
    if (file === null || file.reason === null || file.text === null || drafts.get(file.path) !== undefined) {
      return;
    }
    setFile((before) => before && { ...before, reason: null });
    setUnsavable(null);
  }, [file, unsaved]);

  /** Writes the draft of a file that is gone. The code panel cannot: it reads the file first. */
  const saveAgain = (path: string): void => {
    let written: string | null = null;
    setUnsavable(null);
    drafts
      .save(path, () => {
        const draft = drafts.get(path);
        if (draft === undefined) {
          return Promise.resolve(null);
        }
        written = draft.text;
        // `createNew` refuses to replace a file that came back.
        return writeEditorFile(path, draft.text, { createNew: true });
      })
      .then(
        () => {
          const open = fileRef.current;
          if (written === null || open === null || !samePath(open.path, path)) {
            return;
          }
          setFile({ ...open, text: written, reason: null });
          setMount((n) => n + 1);
        },
        (cause: unknown) => setUnsavable({ path, reason: String(cause) }),
      );
  };

  const discard = (path: string): void => {
    drafts.discard(path);
    close();
  };

  // Mounted in every phase: a screen reader only reports changes to an element it already knows.
  const status = (
    <div className="build-announce" role="status">
      {announcement(screen)}
    </div>
  );

  if (build === null || screen === null) {
    return status;
  }

  const shown = holdBar(held.current, build.state.run, screen.bar);
  held.current = shown.held;

  const links = projectDrafts(
    unsaved.map((draft) => draft.path),
    projectDir,
  );
  const editing = file !== null && file.text !== null;
  const lost = editing && file.reason !== null && drafts.get(file.path) !== undefined;

  return (
    <>
      {status}
      <div
        className={`build-view${editing ? ' with-code' : file === null ? '' : ' with-notice'}${editing && maximized ? ' maximized' : ''}`}
      >
        <div className="build-view-panel">
          <BuildPanel
            screen={{ ...screen, bar: shown.bar }}
            onStop={onStop}
            onAgain={onAgain}
            onOpenFile={openFile}
            blocked={links.length > 0 ? SAVE_FIRST : null}
            unsaved={links}
          />
        </div>
        {file !== null && file.text === null && (
          <FileNotice title="This file could not be opened." advice={CHECK_FILE} reason={file.reason ?? undefined}>
            <Button onClick={close}>Close</Button>
          </FileNotice>
        )}
        {file !== null && file.text !== null && (
          <div className="build-view-code">
            {other !== null && (
              <FileNotice
                title={`${fileName(other.path)} could not be opened.`}
                advice={CHECK_FILE}
                reason={other.reason}
              />
            )}
            {lost && (
              <FileNotice title={LOST}>
                <Button onClick={() => saveAgain(file.path)}>Save it again</Button>
                <Button onClick={() => discard(file.path)}>Discard my code</Button>
              </FileNotice>
            )}
            {lost && unsavable !== null && samePath(unsavable.path, file.path) && (
              <FileNotice title="It could not be saved." advice={CHECK_SAVE} reason={unsavable.reason} />
            )}
            <div className="build-view-editor">
              <CodePanel
                key={mount}
                systemName={null}
                source={{ path: file.path, text: file.text, line: file.line }}
                status="ready"
                errorText={null}
                maximized={maximized}
                onToggleMaximize={() => setMaximized((on) => !on)}
                // No project here: this panel must not show the state of a `ludion dev` loop.
                projectDir=""
                onOpenPath={openFile}
                onClose={close}
                saveTitle="Save (Ctrl+S)"
                maximizeTitle="Show only the code"
                restoreTitle="Show the build again"
              />
            </div>
          </div>
        )}
      </div>
    </>
  );
}
