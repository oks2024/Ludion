// For tests: stores outlive a mount of the app, so each case puts them back first.

import { clipboardStore } from './clipboard.ts'
import { commandsStore } from './commands.ts'
import { documentsStore } from './documents.ts'
import { panelsStore } from './panels.ts'
import { projectStore } from './project.ts'
import { localProjectStorage } from './projectStorage.ts'
import { sceneStore } from './scene.ts'
import { selectionStore } from './selection.ts'
import { sessionStore } from './session.ts'
import { undoStore } from './undo.ts'

/** Call after the case has written its storage: the project folder is read from it again. */
export function resetStores(): void {
  const { history } = undoStore.getState()
  history.clear()
  history.setEntityRefs(null)
  undoStore.setState(undoStore.getInitialState(), true)
  clipboardStore.setState(clipboardStore.getInitialState(), true)
  commandsStore.setState(commandsStore.getInitialState(), true)
  documentsStore.setState(documentsStore.getInitialState(), true)
  panelsStore.setState(panelsStore.getInitialState(), true)
  sceneStore.setState(sceneStore.getInitialState(), true)
  selectionStore.setState(selectionStore.getInitialState(), true)
  sessionStore.setState(sessionStore.getInitialState(), true)
  // The recent list is also held by the storage behind the store, which only forgets one at a time.
  const { recents, forgetRecent } = projectStore.getState()
  for (const { path } of recents) void forgetRecent(path)
  projectStore.setState(
    { ...projectStore.getInitialState(), storedDir: localProjectStorage().readDir() },
    true,
  )
}
