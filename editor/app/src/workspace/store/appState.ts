// Every store at once, for code outside React that decides on more than one of them.

import { documentsStore, type DocumentsStore } from './documents.ts'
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

export function watchAppState(fn: () => void): () => void {
  const undos = [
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
