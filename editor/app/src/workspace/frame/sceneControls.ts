// The handle of the picture that is showing the scene, outside React, for commands to act on.

export type Vec3 = [number, number, number]

export type SceneTool = 'move' | 'rotate' | 'scale'

export interface SceneControls {
  frameSelection(): void
  goHome(): void
  toggleCamera(): void
  setTool(tool: SceneTool): void
  tool(): SceneTool
  /** Where a new object goes: in front of the view; null when the picture cannot tell. */
  pointInFront(): Promise<Vec3 | null>
}

let current: SceneControls | null = null

const watchers = new Set<() => void>()

export function watchSceneControls(fn: () => void): () => void {
  watchers.add(fn)
  return () => void watchers.delete(fn)
}

/** For the picture to call when an answer of its controls changes, as the tool does. */
export function sceneControlsChanged(): void {
  watchers.forEach((fn) => fn())
}

export function setSceneControls(controls: SceneControls | null): void {
  current = controls
  sceneControlsChanged()
}

export function sceneControls(): SceneControls | null {
  return current
}
