// The smallest viewer that edits a file: a text file in a tab.

import { useSyncExternalStore } from 'react'
import type { DraftStore } from '../../editor/systems/drafts'
import type { FileIo } from '../../editor/systems/syncedFile'
import type { DocumentKind, DocumentModule } from '../documents/contract.ts'
import { createFileModel, type FileModel } from '../documents/fileModel.ts'
import { projectStore } from '../store/project.ts'

export interface NoteModel extends FileModel<string> {
  undo(): void
  redo(): void
}

function NoteMain({ model }: { model: NoteModel }) {
  const { doc, phase, loadError, saveError, restored, deleted } = useSyncExternalStore(
    model.watch,
    model.getSnapshot,
  )
  return (
    <div>
      {loadError && <p role="alert">{loadError}</p>}
      {saveError && <p role="alert">The file could not be written: {saveError}</p>}
      {restored && <p>These edits were never saved.</p>}
      {deleted && (
        <p role="alert">
          This file was deleted. Save it again?
          <button type="button" onClick={model.keepMine}>Keep mine</button>
        </p>
      )}
      {phase === 'conflict' && !deleted && (
        <p role="alert">
          The file was changed outside the editor.
          <button type="button" onClick={model.reload}>Reload</button>
          <button type="button" onClick={model.keepMine}>Keep mine</button>
        </p>
      )}
      {phase !== 'clean' && <p>Unsaved changes</p>}
      <button type="button" onClick={model.undo}>Undo</button>
      <button type="button" onClick={model.redo}>Redo</button>
      <textarea
        aria-label="Note"
        value={doc ?? ''}
        disabled={doc === null || loadError !== null}
        onChange={(event) => model.edit(event.target.value)}
      />
    </div>
  )
}

export interface NoteFiles {
  /** Where the host's files are by default. */
  readonly io?: FileIo
  readonly drafts?: DraftStore
}

function noteModule({ io, drafts }: NoteFiles): DocumentModule<NoteModel> {
  return {
    createModel: (asset, host) => {
      // The history lives in the model, so that it outlives the viewer.
      const past: string[] = []
      const future: string[] = []
      const tell = () =>
        host.setHistory({
          undo: past.length > 0 ? 'Typing' : null,
          redo: future.length > 0 ? 'Typing' : null,
        })
      const file = createFileModel<string>({
        path: `${projectStore.getState().projectDir()}/${asset.file}`,
        host,
        parse: (text) => text,
        source: (text) => text,
        io,
        drafts,
        // The history was made over another text: undoing into it would drop the new one.
        onReplaced: () => {
          past.length = 0
          future.length = 0
          tell()
        },
      })
      /** Whether the file took the change: it refuses one over a text it cannot read. */
      const change = (next: string): string | null => {
        const before = file.getSnapshot().doc
        file.edit(next)
        return file.getSnapshot().doc === next ? before : null
      }
      const move = (from: string[], to: string[]) => {
        const next = from.at(-1)
        const before = next === undefined ? null : change(next)
        if (before === null) return
        from.pop()
        to.push(before)
        tell()
      }
      return {
        ...file,
        edit: (next) => {
          const before = change(next)
          if (before === null) return
          past.push(before)
          future.length = 0
          tell()
        },
        undo: () => move(past, future),
        redo: () => move(future, past),
      }
    },
    Main: NoteMain,
  }
}

export function createNoteKind(files: NoteFiles = {}): DocumentKind {
  return {
    id: 'note',
    label: 'Note',
    icon: 'code',
    opens: { kinds: ['note'] },
    load: async () => noteModule(files),
  }
}
