// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { sessionStore } from '../store/session.ts'
import { find, mount, settle } from '../ui/testDom.ts'
import { installTransport } from './control.ts'
import { PlayPill } from './PlayPill.tsx'
import { playStore } from './playStore.ts'
import { Transport } from './Transport.tsx'
import type { Transport as Controls } from './transport.ts'

describe('Transport', () => {
  let view: ReturnType<typeof mount>
  let uninstall: () => void
  const speedChosen = vi.fn()

  const show = (mode: 'edit' | 'play', paused = false, held = true) =>
    act(() => {
      sessionStore.getState().setMode(mode)
      sessionStore.getState().set({ playHeld: held && mode === 'play' })
      playStore.setState({ paused, held: held && mode === 'play' })
    })

  beforeEach(() => {
    uninstall = installTransport({ speedChosen } as unknown as Controls)
    sessionStore.getState().set({ connection: 'connected', playBusy: false })
    playStore.setState({ speed: 1, speedApplies: true })
    show('edit')
    view = mount(
      <>
        <Transport />
        <PlayPill />
      </>,
    )
  })
  afterEach(() => {
    view.unmount()
    uninstall()
  })

  const button = (name: string) =>
    [...document.querySelectorAll('button')].find((b) => b.textContent === name)
  const speedButton = () => find<HTMLButtonElement>('[aria-label="Speed of the game"]')

  it('offers Play in Edit, with Step and speed off and why', () => {
    expect(button('Play')).toBeDefined()
    expect(button('Pause')).toBeUndefined()
    expect(button('Step')!.getAttribute('aria-description')).toBe('Press Play first.')
    expect(speedButton().getAttribute('aria-description')).toBe('Press Play first.')
    expect(document.body.textContent).not.toContain('Playing')
  })

  it('shows Stop, Pause, Step and speed in Play, and keeps the focus', () => {
    const toggle = button('Play')!
    act(() => toggle.focus())
    show('play')
    expect(button('Stop')).toBe(toggle)
    expect(document.activeElement).toBe(toggle)
    expect(button('Pause')).toBeDefined()
    expect(button('Step')!.getAttribute('aria-description')).toBeNull()
    expect(speedButton().textContent).toBe('1x')
    expect(document.body.textContent).toContain('PlayingStop brings the scene back as it was.')
  })

  it('offers Resume while paused', () => {
    show('play', true)
    expect(button('Resume')).toBeDefined()
    expect(button('Pause')).toBeUndefined()
    expect(document.body.textContent).toContain('PausedStop brings the scene back as it was.')
  })

  it('promises no way back without a held scene', async () => {
    show('play', false, false)
    expect(document.body.textContent).toContain(
      'There is no earlier scene to go back to: changes stay.',
    )
    act(() => button('Stop')!.focus())
    await expect
      .poll(() => document.body.textContent)
      .toContain('End Play. There is no earlier scene to go back to.')
  })

  it('names no speed in a Play that is not ours', () => {
    show('play')
    act(() => playStore.setState({ speedApplies: false }))
    expect(speedButton().textContent).toBe('Speed')
  })

  it('looks like Edit without a connection, whatever the mode says', () => {
    show('play')
    act(() => sessionStore.getState().set({ connection: 'idle' }))
    const toggle = document.querySelector('button')!
    expect(toggle.className).toContain('primary')
    expect(button('Pause')).toBeUndefined()
    expect(button('Step')!.getAttribute('aria-description')).not.toBeNull()
    expect(speedButton().getAttribute('aria-description')).toBe('Press Play first.')
    expect(document.body.textContent).not.toContain('Playing')
  })

  it('chooses a speed from the menu', async () => {
    show('play')
    act(() => speedButton().click())
    await settle()
    const items = [...document.querySelectorAll<HTMLElement>('[role="menuitemcheckbox"]')]
    expect(items.map((item) => item.textContent)).toEqual(['0.1x', '0.25x', '0.5x', '1x', '2x'])
    expect(items[3]!.getAttribute('aria-checked')).toBe('true')
    act(() => items[1]!.click())
    await settle()
    expect(playStore.getState().speed).toBe(0.25)
    expect(speedChosen).toHaveBeenCalledTimes(1)
    expect(speedButton().textContent).toBe('0.25x')
  })
})
