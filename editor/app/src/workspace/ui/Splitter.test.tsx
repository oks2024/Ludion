// @vitest-environment jsdom
import { act, useState } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { Splitter } from './Splitter.tsx'
import { find, key, mount, pointer } from './testDom.ts'

const onCommit = vi.fn()

function Panel() {
  const [size, setSize] = useState(248)
  return (
    <Splitter
      label="Resize"
      orientation="vertical"
      size={size}
      min={200}
      max={400}
      defaultSize={248}
      onChange={setSize}
      onCommit={onCommit}
    />
  )
}

describe('Splitter', () => {
  let view: ReturnType<typeof mount>
  afterEach(() => view.unmount())

  it('drags inside its limits, saves once, and resets on a double click', () => {
    view = mount(<Panel />)
    const bar = find('[role="separator"]')
    const size = () => bar.getAttribute('aria-valuenow')
    pointer(bar, 'pointerdown', 0)
    pointer(window, 'pointermove', 900)
    expect(size()).toBe('400')
    pointer(window, 'pointermove', -900)
    pointer(window, 'pointerup', -900)
    expect(size()).toBe('200')
    expect(onCommit.mock.calls).toEqual([[200]])
    key(bar, 'ArrowLeft')
    expect(size()).toBe('200')
    key(bar, 'End')
    expect(size()).toBe('400')
    act(() => {
      bar.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))
    })
    expect(size()).toBe('248')
  })

  it('ends a drag whose release never arrived', () => {
    onCommit.mockClear()
    view = mount(<Panel />)
    const bar = find('[role="separator"]')
    pointer(bar, 'pointerdown', 0)
    pointer(window, 'pointermove', 50)
    act(() => {
      window.dispatchEvent(new PointerEvent('pointermove', { clientX: 90, buttons: 0 }))
    })
    pointer(window, 'pointermove', 120)
    expect(bar.getAttribute('aria-valuenow')).toBe('298')
    expect(onCommit.mock.calls).toEqual([[298]])
  })
})
