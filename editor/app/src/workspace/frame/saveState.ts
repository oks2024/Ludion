// What the title row says of the work in front: saved or not.

import { saveGate, type GeneratorState } from '../../shell/sceneList'

export interface SaveStateInput {
  /** The document in front, when it is not the scene. */
  readonly document: { readonly unsaved: boolean; readonly saving: boolean } | null
  readonly scene: {
    readonly session: boolean
    readonly savePath: string
    readonly generator: GeneratorState
    readonly dirty: boolean
    readonly saving: boolean
  }
}

export interface SaveState {
  readonly text: string
  readonly tone: 'quiet' | 'warn'
  readonly tooltip?: string
}

const plain = (unsaved: boolean, saving: boolean): SaveState => {
  if (saving) return { text: 'Saving...', tone: 'quiet' }
  return unsaved ? { text: 'Unsaved changes', tone: 'warn' } : { text: 'Saved', tone: 'quiet' }
}

export function saveState({ document, scene }: SaveStateInput): SaveState | null {
  if (document !== null) return plain(document.unsaved, document.saving)
  // Edits kept after the connection was lost are still unsaved.
  if (!scene.session && !scene.dirty) return null
  if (scene.generator.kind === 'generated' && !scene.saving) {
    return {
      text: `Read only: made from ${scene.generator.script}`,
      tone: 'quiet',
      tooltip: saveGate(scene.savePath, scene.generator).title,
    }
  }
  return plain(scene.dirty, scene.saving)
}
