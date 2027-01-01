// What the window asks of its host and of the engine connection beyond `EditorServices`, behind one
// interface: the shell installs it, tests fake it.

import type { SceneEntry } from '../shell/sceneList'
import type { AssetRef } from './assets.ts'

export interface WindowServices {
  /** Asks about unsaved work; answers for a folder that is no project. */
  openProject(dir: string): Promise<void>
  /** Back to the start screen; asks itself. */
  showStart(): Promise<void>
  /** The host's list, the latest first. */
  recentProjects(): Promise<readonly { path: string; name: string }[]>
  pickProjectFolder(): Promise<string | null>
  listScenes(): Promise<readonly SceneEntry[]>
  listAssets(): Promise<readonly AssetRef[]>
  runGame(): Promise<void>
  /** Asks itself: another engine holds another world. */
  connect(url: string): Promise<void>
  /** Asks itself. */
  disconnect(): Promise<void>
  retryConnection(): void
  /** The file changed on disk; asks itself. */
  reloadScene(): Promise<void>
}

let installed: WindowServices | null = null

/** Returns the undo, which puts back what was installed before. */
export function installWindowServices(next: WindowServices): () => void {
  const previous = installed
  installed = next
  return () => {
    installed = previous
  }
}

export function windowServices(): WindowServices {
  if (installed === null) {
    throw new Error('No window services are installed: call installWindowServices() first.')
  }
  return installed
}
