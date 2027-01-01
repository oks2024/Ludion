import { describe, expect, it } from 'vitest'
import { saveState, type SaveStateInput } from './saveState.ts'

const scene: SaveStateInput['scene'] = {
  session: true,
  savePath: 'scenes/a.yaml',
  generator: { kind: 'none' },
  dirty: false,
  saving: false,
}
const text = (over: Partial<SaveStateInput['scene']>) =>
  saveState({ document: null, scene: { ...scene, ...over } })?.text

describe('saveState', () => {
  it('speaks of the scene', () => {
    expect(text({})).toBe('Saved')
    expect(text({ dirty: true })).toBe('Unsaved changes')
    expect(text({ dirty: true, saving: true })).toBe('Saving...')
    expect(text({ generator: { kind: 'generated', script: 'maps/a.map.yaml' } })).toBe(
      'Read only: made from maps/a.map.yaml',
    )
    expect(text({ session: false })).toBeUndefined()
    expect(text({ session: false, dirty: true })).toBe('Unsaved changes')
  })

  it('speaks of the document in front instead', () => {
    expect(saveState({ document: { unsaved: true, saving: false }, scene })?.text).toBe('Unsaved changes')
  })
})
