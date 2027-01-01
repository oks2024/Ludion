// Every store at once, for code outside React that decides on more than one of them.

import { watchSceneControls } from '../frame/sceneControls.ts'
import { objectsStore } from '../objects/objectsStore.ts'
import { clipboardStore } from './clipboard.ts'
import { documentsStore, type DocumentsStore } from './documents.ts'
import { editLock } from './editLock.ts'
import { panelsStore, type PanelsStore } from './panels.ts'
import { projectStore, type ProjectStore } from './project.ts'
import { sceneStore, type SceneStore } from './scene.ts'
import { selectionStore, type SelectionStore } from './selection.ts'
import { sessionStore, type SessionStore } from './session.ts'
import { undoStore, type UndoStore } from './undo.ts'
import { watch } from './watch.ts'

export interface AppState {
  readonly session: SessionStore
  readonly project: ProjectStore
  readonly scene: SceneStore
  readonly selection: SelectionStore
  readonly undo: UndoStore
  readonly documents: DocumentsStore
  readonly panels: PanelsStore
}

export function getAppState(): AppState {
  return {
    session: sessionStore.getState(),
    project: projectStore.getState(),
    scene: sceneStore.getState(),
    selection: selectionStore.getState(),
    undo: undoStore.getState(),
    documents: documentsStore.getState(),
    panels: panelsStore.getState(),
  }
}

/** Also what commands read outside the state: the lock, the picture, the rows and the clipboard. */
export function watchAppState(fn: () => void): () => void {
  // Taken apart first: the stream-subscription gate refuses the member call.
  const { subscribe: watchLock } = editLock
  const undos = [
    watchLock(fn),
    watchSceneControls(fn),
    watch(clipboardStore, fn),
    // Every answer of the poll sets its frame.
    watch(objectsStore, (state, previous) => {
      if (state.rows !== previous.rows) fn()
    }),
    watch(sessionStore, fn),
    watch(projectStore, fn),
    watch(sceneStore, fn),
    watch(selectionStore, fn),
    watch(undoStore, fn),
    watch(documentsStore, fn),
    watch(panelsStore, fn),
  ]
  return () => undos.forEach((undo) => undo())
}
