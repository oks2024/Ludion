// What a command acts on.

import type { AppState } from '../store/appState.ts'
import type { DocumentTab } from '../store/documents.ts'

export function activeTab(s: AppState): DocumentTab | undefined {
  return s.documents.tabs.find((tab) => tab.id === s.documents.activeId)
}

/** No tab, or the scene's: the one that takes the place of its predecessor. */
export function sceneInFront(s: AppState): boolean {
  const tab = activeTab(s)
  return tab === undefined || tab.kind.single === true
}
