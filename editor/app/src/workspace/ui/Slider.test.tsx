// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { Slider } from './Slider.tsx'
import { find, key, mount, pointer, settle, type } from './testDom.ts'

describe('Slider', () => {
  let view: ReturnType<typeof mount>
  afterEach(() => view.unmount())

  const slider = (more: Partial<Parameters<typeof Slider>[0]> = {}) => (
    <Slider label="Glow" value={0} min={0} max={100} step={1} onCommit={() => {}} {...more} />
  )
  /** Presses the bar and moves along it, leaving the button down. */
  const startDrag = () => {
    const control = find('[data-orientation="horizontal"] > div')
    control.getBoundingClientRect = () => ({ left: 0, right: 100, top: 0, bottom: 16, width: 100, height: 16, x: 0, y: 0, toJSON: () => null })
    // jsdom has no pointer capture.
    control.setPointerCapture = () => {}
    control.releasePointerCapture = () => {}
    control.hasPointerCapture = () => false
    pointer(control, 'pointerdown', 20, 8)
    pointer(document, 'pointermove', 40, 8)
    pointer(document, 'pointermove', 60, 8)
  }
  const drop = () => pointer(document, 'pointerup', 60, 8)

  it('lands a drag on what it began on', () => {
    const [first, second] = [vi.fn(), vi.fn()]
    view = mount(slider({ onCommit: first }))
    startDrag()
    view.render(slider({ value: 90, onCommit: second }))
    drop()
    expect(first).toHaveBeenCalledTimes(1)
    expect(second).not.toHaveBeenCalled()
  })

  it.each(['unmounted', 'disabled', 'cancelled by Escape'])('puts a drag back when %s', (end) => {
    const [commit, preview] = [vi.fn(), vi.fn()]
    view = mount(slider({ onCommit: commit, onPreview: preview }))
    startDrag()
    if (end === 'unmounted') view.render(<i />)
    else if (end === 'disabled') {
      view.render(slider({ onCommit: commit, onPreview: preview, disabledReason: 'no' }))
    } else {
      key(window, 'Escape')
      pointer(document, 'pointermove', 80, 8)
    }
    drop()
    expect(preview).toHaveBeenLastCalledWith(0)
    expect(commit).not.toHaveBeenCalled()
  })

  it('makes one commit of a held arrow', () => {
    const commit = vi.fn()
    view = mount(slider({ onCommit: commit }))
    const thumb = find('input[type="range"]')
    for (let i = 0; i < 5; i++) key(thumb, 'ArrowRight')
    expect(commit).not.toHaveBeenCalled()
    key(thumb, 'ArrowRight', 'keyup')
    expect(commit.mock.calls).toEqual([[5]])
  })

  it('marks unreadable text in its box until the bar sets the value', () => {
    const commit = vi.fn()
    view = mount(slider({ onCommit: commit }))
    const box = find<HTMLInputElement>('input[type="text"]')
    type(box, 'nine')
    act(() => box.blur())
    expect(box.getAttribute('aria-invalid')).toBe('true')
    expect(box.dataset.field).toBe('Glow')
    expect(commit).not.toHaveBeenCalled()
    key(find('input[type="range"]'), 'ArrowRight')
    expect(box.getAttribute('aria-invalid')).toBeNull()
    expect(box.value).toBe('1')
  })

  const setup = () => {
    const onCommit = vi.fn()
    const onPreview = vi.fn()
    view = mount(
      <Slider label="Glow" value={0} min={0} max={100} step={1} onCommit={onCommit} onPreview={onPreview} />,
    )
    return { onCommit, onPreview }
  }

  it('makes one commit of a whole drag', async () => {
    const { onCommit, onPreview } = setup()
    const control = find('[data-orientation="horizontal"] > div')
    control.getBoundingClientRect = () => ({ left: 0, right: 100, top: 0, bottom: 16, width: 100, height: 16, x: 0, y: 0, toJSON: () => null })
    // jsdom has no pointer capture.
    control.setPointerCapture = () => {}
    control.releasePointerCapture = () => {}
    control.hasPointerCapture = () => false
    pointer(control, 'pointerdown', 20, 8)
    await settle()
    for (const x of [40, 60, 80]) pointer(document, 'pointermove', x, 8)
    expect(onCommit).not.toHaveBeenCalled()
    pointer(document, 'pointerup', 80, 8)
    expect(onPreview.mock.calls.length).toBeGreaterThan(1)
    expect(onCommit).toHaveBeenCalledTimes(1)
    expect(onCommit).toHaveBeenLastCalledWith(onPreview.mock.lastCall![0])
  })

  it('commits an arrow press on release', () => {
    const { onCommit } = setup()
    key(find('input[type="range"]'), 'ArrowRight')
    key(find('input[type="range"]'), 'ArrowRight', 'keyup')
    expect(onCommit.mock.calls).toEqual([[1]])
  })
})
