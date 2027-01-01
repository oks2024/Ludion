// What talks to the engine, behind one interface: the shell installs it, tests fake it.

import type { UndoEntry } from '../editor/undo'
import type { ChoiceRequest } from '../shell/choice'
import type { Exit } from '../shell/leave'
import type { EditOutcome } from '../shell/playSession'
import type { SaveOptions, SaveResult } from '../shell/sceneSave'
import type { DiagnosticView } from '../viewer/diagnostic'

export interface EditorServices {
  play(): Promise<void>
  stop(): Promise<EditOutcome>
  undo(): Promise<void>
  redo(): Promise<void>
  saveScene(options?: SaveOptions): Promise<SaveResult>
  /** After `confirmLeave('scene')`. */
  loadScene(path: string): Promise<void>
  /** One user step: recorded for undo, ids followed, scene marked unsaved. */
  record(entries: UndoEntry[]): void
  markEdited(): void
  confirmLeave(exit: Exit): Promise<boolean>
  choose(request: ChoiceRequest): Promise<string | null>
  report(problem: DiagnosticView): void
}

let installed: EditorServices | null = null

/** Returns the undo, which puts back what was installed before. */
export function installServices(next: EditorServices): () => void {
  const previous = installed
  installed = next
  return () => {
    installed = previous
  }
}

export function services(): EditorServices {
  if (installed === null) {
    throw new Error('No editor services are installed: call installServices() first.')
  }
  return installed
}
