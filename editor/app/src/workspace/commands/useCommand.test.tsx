// @vitest-environment jsdom
import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { describe, expect, it } from 'vitest'
import type { ProtocolClient } from '../../protocol/client'
import { sceneControlsChanged, setSceneControls, type SceneControls, type SceneTool } from '../frame/sceneControls.ts'
import { clipboardStore } from '../store/clipboard.ts'
import { editLock } from '../store/editLock.ts'
import { sceneStore } from '../store/scene.ts'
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

  it('follows the clipboard, the lock and the tool of the picture', async () => {
    const shown: Record<string, CommandView> = {}
    function Probe() {
      shown.paste = useCommand('object.paste')
      shown.rotate = useCommand('tool.rotate')
      return null
    }
    sessionStore.getState().set({ client: {} as ProtocolClient, connection: 'connected' })
    sessionStore.getState().setMode('edit')
    let tool: SceneTool = 'move'
    setSceneControls({ tool: () => tool } as unknown as SceneControls)
    const root = createRoot(document.createElement('div'))
    act(() => root.render(<Probe />))
    expect(shown.paste!.reason).toBe('Copy an object first.')

    const epoch = sceneStore.getState().epoch
    act(() => clipboardStore.setState({ copied: { epoch, ids: [{ index: 1, generation: 0 }] } }))
    expect(shown.paste!.enabled).toBe(true)

    let done = () => {}
    let held!: Promise<void>
    act(() => {
      held = editLock.run(() => new Promise<void>((resolve) => (done = resolve)))
    })
    expect(shown.paste!.reason).toBe('Wait for the last change to finish.')
    await act(async () => {
      done()
      await held
    })
    expect(shown.paste!.enabled).toBe(true)

    expect(shown.rotate!.checked).toBe(false)
    act(() => {
      tool = 'rotate'
      sceneControlsChanged()
    })
    expect(shown.rotate!.checked).toBe(true)

    act(() => root.unmount())
    setSceneControls(null)
    clipboardStore.setState({ copied: null })
    sessionStore.getState().set({ client: null, connection: 'idle' })
  })
})
