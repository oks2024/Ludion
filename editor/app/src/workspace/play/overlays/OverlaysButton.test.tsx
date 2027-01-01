// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { getAppState as appState } from '../../store/appState.ts'
import { sessionStore } from '../../store/session.ts'
import { find, mount, settle } from '../../ui/testDom.ts'
import { OVERLAY_COMMANDS } from './commands.ts'
import { overlayStore } from './overlayStore.ts'
import { installOverlaySync, type OverlaySync } from './overlaySync.ts'
import { OverlaysButton } from './OverlaysButton.tsx'
import { DEFAULT_CHOICE } from './overlays.ts'

describe('OverlaysButton', () => {
  let view: ReturnType<typeof mount>
  let uninstall: () => void
  const chosen = vi.fn()
  const refresh = vi.fn()

  beforeEach(() => {
    localStorage.clear()
    uninstall = installOverlaySync({ chosen, refresh } as unknown as OverlaySync)
    sessionStore.getState().set({ connection: 'connected' })
    overlayStore.setState({
      wanted: DEFAULT_CHOICE,
      pending: {},
      enabled: null,
      known: null,
      drawn: null,
    })
    view = mount(<OverlaysButton />)
  })
  afterEach(() => {
    view.unmount()
    uninstall()
    sessionStore.getState().set({ connection: 'idle' })
  })

  const trigger = () => find<HTMLButtonElement>('button')
  const items = () => [...document.querySelectorAll<HTMLElement>('[role="menuitemcheckbox"]')]
  const open = async () => {
    act(() => trigger().click())
    await settle()
  }

  it('is off without a connection, and says why', () => {
    act(() => sessionStore.getState().set({ connection: 'idle' }))
    expect(trigger().getAttribute('aria-description')).toBe('Connect to the game first.')
  })

  it('lists the overlays, with those the engine lacks disabled', async () => {
    await open()
    expect(document.body.textContent).toContain('Show in the picture')
    expect(items().map((i) => i.textContent)).toEqual([
      'IconsLights, cameras, sounds',
      'CollidersWhat blocks movement',
      'PathsPatrols and routes',
      'AI sightWhat characters can see',
      'NavigationWhere characters can walk',
      'ZonesTriggers, sound, camera',
    ])
    const icons = items()[0]!
    expect(icons.getAttribute('aria-disabled')).toBe('true')
    expect(icons.getAttribute('aria-checked')).toBe('true')
    expect(icons.getAttribute('aria-description')).toBe(
      'This version of the engine cannot show this.',
    )
    expect(refresh).toHaveBeenCalled()
  })

  it('switches one on, stays open and counts it', async () => {
    expect(trigger().getAttribute('aria-label')).toBe('Overlays')
    await open()
    act(() => items()[1]!.click())
    await settle()
    expect(chosen).toHaveBeenCalledTimes(1)
    expect(items()).toHaveLength(6)
    expect(items()[1]!.getAttribute('aria-checked')).toBe('true')
    expect(trigger().getAttribute('aria-label')).toBe('Overlays, 1 switched on')
    expect(trigger().textContent).toBe('Overlays1')
  })

  it('says when the scene has nothing to show', async () => {
    overlayStore.setState({ wanted: { ...DEFAULT_CHOICE, colliders: true }, drawn: [] })
    await open()
    expect(items()[1]!.textContent).toBe('CollidersNothing to show in this scene.')
  })

  it('ticks what the engine has, and says when only a part is shown', async () => {
    overlayStore.setState({
      wanted: { ...DEFAULT_CHOICE, colliders: true },
      enabled: ['perception', 'nav:grid'],
    })
    await open()
    expect(items().map((i) => i.getAttribute('aria-checked'))).toEqual([
      'true',
      'false',
      'false',
      'true',
      'false',
      'false',
    ])
    expect(items()[4]!.textContent).toBe('NavigationPartly shown by another program.')
  })

  it('offers a palette command for each', () => {
    const command = OVERLAY_COMMANDS.find((c) => c.id === 'overlay.colliders')!
    const title = () => (typeof command.title === 'function' ? command.title(appState()) : '')
    expect(title()).toBe('Show colliders')
    expect(command.when(appState())).toBe(true)
    void command.run(appState())
    expect(title()).toBe('Hide colliders')
    const icons = OVERLAY_COMMANDS.find((c) => c.id === 'overlay.icons')!
    expect(icons.when(appState())).toBe(false)
    expect(icons.reason!(appState())).toBe('This version of the engine cannot show this.')
  })
})
