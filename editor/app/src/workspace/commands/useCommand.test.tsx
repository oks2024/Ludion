// @vitest-environment jsdom
import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { describe, expect, it } from 'vitest'
import { selectionStore } from '../store/selection.ts'
import { sessionStore } from '../store/session.ts'
import { useCommand, type CommandView } from './useCommand.ts'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

describe('useCommand', () => {
  it('re-renders only when what it shows changes', () => {
    let view!: CommandView
    let renders = 0
    function Probe() {
      renders += 1
      view = useCommand('selection.clear')
      return null
    }
    const root = createRoot(document.createElement('div'))
    act(() => root.render(<Probe />))
    expect(view).toMatchObject({ title: 'Deselect all', enabled: false, reason: 'Nothing is selected.', shortcut: 'Esc' })

    act(() => sessionStore.getState().set({ playBusy: true }))
    expect(renders).toBe(1)
    act(() => selectionStore.getState().select([{ index: 1, generation: 0 }]))
    expect(renders).toBe(2)
    expect(view.enabled).toBe(true)
    act(() => view.run())
    expect(selectionStore.getState().ids).toEqual([])
    act(() => root.unmount())
  })
})
