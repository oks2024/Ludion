// @vitest-environment jsdom

import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { TransportBar } from './TransportBar.tsx'
import { createLocalClock } from './transportClock.ts'

let host: HTMLDivElement
let root: ReturnType<typeof createRoot>
let at = 0
let pending: (() => void) | null = null

beforeEach(() => {
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
  at = 0
  pending = null
  host = document.body.appendChild(document.createElement('div'))
  root = createRoot(host)
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
})

const clockOf = () =>
  createLocalClock({
    length: 1,
    step: 0.25,
    loops: true,
    now: () => at,
    raf: {
      request: (fn) => {
        pending = fn
        return 1
      },
      cancel: () => {
        pending = null
      },
    },
  })

const run = (ms: number) =>
  act(() => {
    for (let left = ms; left > 0; left -= 100) {
      at += Math.min(left, 100)
      pending?.()
    }
  })

const button = (name: string) =>
  [...host.querySelectorAll('button')].find(
    (b) => b.getAttribute('aria-label') === name || b.textContent === name,
  )!
const click = (name: string) => act(() => button(name).click())

describe('transport bar', () => {
  it('plays, steps and shows the time', () => {
    const clock = clockOf()
    act(() => root.render(<TransportBar clock={clock} label="walk" />))
    click('Play')
    run(380)
    expect(host.textContent).toContain('0.38 s')
    click('Next frame')
    expect(clock.getState()).toMatchObject({ time: 0.5, playing: false })
    expect(button('Play')).toBeDefined()
  })

  it('sets the speed from its menu', async () => {
    const clock = clockOf()
    act(() => root.render(<TransportBar clock={clock} label="walk" />))
    const trigger = host.querySelector<HTMLElement>('[aria-label="Speed"]')!
    expect(trigger.textContent).toContain('1x')
    await act(async () => {
      trigger.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }))
    })
    const option = [...document.querySelectorAll<HTMLElement>('[role="option"]')].find(
      (o) => o.textContent === '0.25x',
    )!
    await act(async () => {
      option.click()
    })
    expect(clock.getState().speed).toBe(0.25)
  })

  it('seeks to a clicked frame', () => {
    const clock = clockOf()
    const frames = [0, 1, 2, 3].map((i) => ({ key: String(i) }))
    act(() => root.render(<TransportBar clock={clock} label="walk" frames={frames} />))
    click('Frame 3')
    expect(clock.getState().time).toBe(0.5)
    expect(button('Frame 3').getAttribute('aria-current')).toBe('true')
  })

  it('renders the frame cells only when the frame changes', () => {
    const clock = clockOf()
    const seen = vi.fn()
    function Picture({ i }: { i: number }) {
      seen(i)
      return i
    }
    const frames = [0, 1, 2, 3].map((i) => ({ key: String(i), picture: <Picture i={i} /> }))
    act(() => root.render(<TransportBar clock={clock} label="walk" frames={frames} />))
    click('Play')
    seen.mockClear()
    run(100)
    run(100)
    expect(seen).not.toHaveBeenCalled()
    run(100)
    // The cell that lost the light and the one that got it; their pictures are the same elements.
    expect(button('Frame 2').getAttribute('aria-current')).toBe('true')
    expect(seen.mock.calls.length).toBeLessThanOrEqual(2)
  })

  it('pauses while dragging and plays on afterwards', () => {
    const clock = clockOf()
    act(() => root.render(<TransportBar clock={clock} label="walk" />))
    const track = host.querySelector<HTMLElement>('[role="slider"]')!
    track.getBoundingClientRect = () => ({ left: 100, width: 200 }) as DOMRect
    const pointer = (type: string, clientX: number) =>
      act(() => {
        track.dispatchEvent(new MouseEvent(type, { bubbles: true, clientX, button: 0 }))
      })
    click('Play')
    pointer('pointerdown', 150)
    expect(clock.getState()).toMatchObject({ playing: false, time: 0.25 })
    pointer('pointermove', 250)
    expect(clock.getState().time).toBe(0.75)
    pointer('pointerup', 250)
    expect(clock.getState().playing).toBe(true)
  })

  it.each([true, false])('goes on as before when it leaves mid-drag (playing: %s)', (playing) => {
    const clock = clockOf()
    act(() => root.render(<TransportBar clock={clock} label="walk" />))
    if (playing) click('Play')
    act(() => {
      host
        .querySelector('[role="slider"]')!
        .dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0 }))
    })
    act(() => root.render(null))
    expect(clock.getState().playing).toBe(playing)
  })

  const track = () => host.querySelector<HTMLElement>('[role="slider"]')!
  const key = (name: string) =>
    act(() => {
      track().dispatchEvent(new KeyboardEvent('keydown', { key: name, bubbles: true }))
    })

  it('moves by keys on the time bar', () => {
    const clock = clockOf()
    act(() => root.render(<TransportBar clock={clock} label="walk" />))
    key('ArrowRight')
    key('ArrowRight')
    expect(clock.getState().time).toBe(0.5)
    key('ArrowLeft')
    expect(clock.getState().time).toBe(0.25)
    key('End')
    expect(clock.getState().time).toBe(1)
    key('Home')
    expect(clock.getState().time).toBe(0)
  })

  it('puts each mark at its place', () => {
    const marks = [
      { time: 0.25, label: 'step' },
      { time: 0.75, label: 'land' },
    ]
    act(() => root.render(<TransportBar clock={clockOf()} label="walk" marks={marks} />))
    const shown = [...host.querySelectorAll<HTMLElement>('[title]')]
    expect(shown.map((m) => [m.title, m.style.left])).toEqual([
      ['step at 0.25 s', '25%'],
      ['land at 0.75 s', '75%'],
    ])
  })

  it('does not seek by click or key when disabled', () => {
    const clock = clockOf()
    act(() => root.render(<TransportBar clock={clock} label="walk" disabledReason="No clip." />))
    track().getBoundingClientRect = () => ({ left: 0, width: 100 }) as DOMRect
    act(() => {
      track().dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, clientX: 50, button: 0 }))
    })
    key('ArrowRight')
    key('End')
    const frames = [0, 1, 2, 3].map((i) => ({ key: String(i) }))
    act(() =>
      root.render(
        <TransportBar clock={clock} label="walk" frames={frames} disabledReason="No clip." />,
      ),
    )
    click('Frame 3')
    click('Next frame')
    click('Play')
    expect(clock.getState()).toMatchObject({ time: 0, playing: false })
  })
})
