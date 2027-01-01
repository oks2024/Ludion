// @vitest-environment jsdom
import { act, useState } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { leaveField, rejectedField } from '../../viewer/rejectedFields.ts'
import { FieldRow } from './FieldRow.tsx'
import { NumberField } from './NumberField.tsx'
import { find, key, mount, pointer, type } from './testDom.ts'
import { VectorField } from './VectorField.tsx'

const STORED = 0.123456789

describe('NumberField', () => {
  let view: ReturnType<typeof mount>
  afterEach(() => view.unmount())

  const setup = () => {
    const onCommit = vi.fn()
    const onPreview = vi.fn()
    view = mount(
      <NumberField label="Speed" axis="x" value={STORED} onCommit={onCommit} onPreview={onPreview} />,
    )
    return { onCommit, onPreview, input: find<HTMLInputElement>('input') }
  }
  const blur = (input: HTMLInputElement) => act(() => input.blur())

  it('shows four decimals and never commits them by itself', () => {
    const { onCommit, input } = setup()
    expect(input.value).toBe('0.1235')
    act(() => input.focus())
    key(input, 'Enter')
    blur(input)
    type(input, '0.12')
    type(input, '0.1235')
    blur(input)
    expect(onCommit).not.toHaveBeenCalled()
  })

  it('commits typed text once, on Enter or blur', () => {
    const { onCommit, input } = setup()
    type(input, '2,5')
    expect(onCommit).not.toHaveBeenCalled()
    key(input, 'Enter')
    blur(input)
    expect(onCommit.mock.calls).toEqual([[2.5]])
  })

  it('restores on Escape', () => {
    const { onCommit, input } = setup()
    type(input, '9')
    key(input, 'Escape')
    expect(input.value).toBe('0.1235')
    expect(onCommit).not.toHaveBeenCalled()
  })

  it.each(['nine', ''])('keeps and marks %j when left, and sends nothing', (text) => {
    const { onCommit, onPreview, input } = setup()
    type(input, text)
    expect(input.getAttribute('aria-invalid')).toBeNull()
    blur(input)
    expect(input.value).toBe(text)
    expect(input.getAttribute('aria-invalid')).toBe('true')
    expect(input.getAttribute('aria-description')).toBe(
      'This is not a number. Type a number, or press Escape to go back.',
    )
    expect(onCommit).not.toHaveBeenCalled()
    expect(onPreview).not.toHaveBeenCalled()
    type(input, '3')
    expect(input.getAttribute('aria-invalid')).toBeNull()
    key(input, 'Escape')
    expect(input.value).toBe('0.1235')
  })

  it('marks on Enter, and Escape puts the value back', () => {
    const { input } = setup()
    type(input, 'nine')
    key(input, 'Enter')
    expect(input.getAttribute('aria-invalid')).toBe('true')
    key(input, 'Escape')
    expect(input.value).toBe('0.1235')
    expect(input.getAttribute('aria-invalid')).toBeNull()
  })

  it.each(['arrow key', 'drag'])('starts a %s from the stored value and clears the mark', (how) => {
    const { onCommit, input } = setup()
    type(input, 'nine')
    blur(input)
    if (how === 'arrow key') {
      key(input, 'ArrowUp')
      key(input, 'ArrowUp', 'keyup')
    } else {
      const tag = find('[aria-hidden="true"]')
      pointer(tag, 'pointerdown', 0)
      pointer(window, 'pointermove', 4)
      pointer(window, 'pointerup', 4)
    }
    expect(input.getAttribute('aria-invalid')).toBeNull()
    expect(onCommit).toHaveBeenCalledTimes(1)
    expect(onCommit.mock.lastCall![0]).toBeGreaterThan(STORED)
    expect(input.value).toBe('0.1235')
  })

  it('tells the ways out that its text is not valid', () => {
    const { input } = setup()
    type(input, 'nine')
    let left = ''
    act(() => {
      left = leaveField()
    })
    expect(left).toBe('marked')
    expect(rejectedField()).toEqual({ element: input, name: 'Speed' })
    view.render(<NumberField label="Speed" value={1} onCommit={() => {}} disabledReason="no" />)
    expect(rejectedField()).toBeNull()
    expect(find('input').dataset.commitsOnBlur).toBeUndefined()
  })

  it('drops rejected text when it goes away', () => {
    const { onCommit, input } = setup()
    type(input, 'nine')
    blur(input)
    view.render(<i />)
    expect(onCommit).not.toHaveBeenCalled()
    expect(rejectedField()).toBeNull()
  })

  it('names the axis of a vector box, and keeps the other axes when it is corrected', () => {
    const log: number[][] = []
    function Held() {
      const [v, set] = useState([1, 1])
      return <VectorField label="p" value={v} onCommit={(n) => (log.push(n), set(n))} />
    }
    view = mount(<Held />)
    const [x, y] = document.querySelectorAll('input')
    type(x, 'nine')
    blur(x)
    expect(rejectedField()?.name).toBe('p X')
    type(y, '6')
    blur(y)
    type(x, '4')
    blur(x)
    expect(log.at(-1)).toEqual([4, 6])
  })

  it('makes one commit of a held arrow key', () => {
    const { onCommit, onPreview, input } = setup()
    key(input, 'ArrowUp')
    key(input, 'ArrowUp')
    expect(onCommit).not.toHaveBeenCalled()
    key(input, 'ArrowUp', 'keyup')
    expect(onPreview).toHaveBeenCalledTimes(2)
    expect(onCommit.mock.calls).toEqual([[0.323456789]])
  })

  it('makes one commit of a drag, and none of a click', () => {
    const { onCommit, onPreview } = setup()
    const tag = find('[aria-hidden="true"]')
    pointer(tag, 'pointerdown', 100)
    pointer(window, 'pointerup', 100)
    pointer(tag, 'pointerdown', 100)
    pointer(window, 'pointermove', 110)
    pointer(window, 'pointermove', 120)
    pointer(window, 'pointerup', 120)
    expect(onPreview.mock.calls).toEqual([[0.623456789], [1.12345678900000]])
    expect(onCommit.mock.calls).toEqual([[1.123456789]])
  })

  it('puts the value back when a drag is cancelled by Escape', () => {
    const { onCommit, onPreview } = setup()
    pointer(find('[aria-hidden="true"]'), 'pointerdown', 100)
    pointer(window, 'pointermove', 140)
    key(window, 'Escape')
    pointer(window, 'pointerup', 140)
    expect(onPreview).toHaveBeenLastCalledWith(STORED)
    expect(onCommit).not.toHaveBeenCalled()
  })

  it('still commits when the preview has already reached the value prop', () => {
    const onCommit = vi.fn()
    const field = (value: number) => (
      <NumberField label="Speed" axis="x" value={value} onCommit={onCommit} />
    )
    view = mount(field(1))
    pointer(find('[aria-hidden="true"]'), 'pointerdown', 0)
    pointer(window, 'pointermove', 10)
    view.render(field(1.5))
    pointer(window, 'pointerup', 10)
    expect(onCommit.mock.calls).toEqual([[1.5]])
  })

  it('is dragged by its row label', () => {
    const onCommit = vi.fn()
    view = mount(
      <FieldRow label="Weight">
        <NumberField label="Weight" value={1} onCommit={onCommit} />
      </FieldRow>,
    )
    pointer(find('span'), 'pointerdown', 0)
    pointer(window, 'pointermove', 10)
    pointer(window, 'pointerup', 10)
    expect(onCommit.mock.calls).toEqual([[1.5]])
  })

  const field = (value: number, onCommit: (n: number) => void, more = {}) => (
    <NumberField label="Speed" axis="x" step={1} value={value} onCommit={onCommit} {...more} />
  )
  const tag = () => find('[aria-hidden="true"]')

  it('lands an edit on what it began on', () => {
    const [first, second] = [vi.fn(), vi.fn()]
    view = mount(field(1, first))
    type(find('input'), '5')
    view.render(field(2, second))
    blur(find('input'))
    pointer(tag(), 'pointerdown', 0)
    pointer(window, 'pointermove', 20)
    view.render(field(100, first))
    pointer(window, 'pointerup', 20)
    expect(first.mock.calls).toEqual([[5]])
    expect(second.mock.calls).toEqual([[12]])
  })

  it('drags on from text typed just before', () => {
    const log: number[] = []
    function Held() {
      const [n, set] = useState(1)
      return field(n, (next) => (log.push(next), set(next)))
    }
    view = mount(<Held />)
    type(find('input'), '50')
    pointer(tag(), 'pointerdown', 0)
    pointer(window, 'pointermove', 20)
    pointer(window, 'pointerup', 20)
    expect(log).toEqual([50, 60])
  })

  it('keeps both axes when one is dragged over text typed in another', () => {
    const log: number[][] = []
    function Held() {
      const [v, set] = useState([1, 1])
      return <VectorField label="p" step={1} value={v} onCommit={(n) => (log.push(n), set(n))} />
    }
    view = mount(<Held />)
    type(document.querySelectorAll('input')[1], '6')
    pointer(tag(), 'pointerdown', 0)
    pointer(window, 'pointermove', 20)
    pointer(window, 'pointerup', 20)
    expect(log.at(-1)).toEqual([11, 6])
  })

  it('keeps typed text and held arrows when it goes away, and puts a drag back', () => {
    const [commit, preview] = [vi.fn(), vi.fn()]
    view = mount(field(1, commit, { onPreview: preview }))
    type(find('input'), '5')
    view.render(<i />)
    view.render(field(1, commit, { onPreview: preview }))
    key(find('input'), 'ArrowUp')
    view.render(<i />)
    view.render(field(1, commit, { onPreview: preview }))
    pointer(tag(), 'pointerdown', 0)
    pointer(window, 'pointermove', 20)
    view.render(<i />)
    expect(commit.mock.calls).toEqual([[5], [2]])
    expect(preview).toHaveBeenLastCalledWith(1)
  })

  it('drops an edit when it becomes disabled', () => {
    const [commit, preview] = [vi.fn(), vi.fn()]
    view = mount(field(1, commit, { onPreview: preview }))
    type(find('input'), '5')
    view.render(field(1, commit, { disabledReason: 'no' }))
    expect(find<HTMLInputElement>('input').value).toBe('1')
    view.render(field(1, commit, { onPreview: preview }))
    pointer(tag(), 'pointerdown', 0)
    pointer(window, 'pointermove', 20)
    view.render(field(1, commit, { onPreview: preview, disabledReason: 'no' }))
    pointer(window, 'pointerup', 20)
    expect(preview).toHaveBeenLastCalledWith(1)
    expect(commit).not.toHaveBeenCalled()
  })

  it('ends a drag whose release never arrived', () => {
    const commit = vi.fn()
    view = mount(field(1, commit))
    pointer(tag(), 'pointerdown', 0)
    pointer(window, 'pointermove', 20)
    act(() => {
      window.dispatchEvent(new PointerEvent('pointermove', { clientX: 90, buttons: 0 }))
    })
    expect(commit.mock.calls).toEqual([[11]])
  })

  it('takes a typed 0 over a value too small to show', () => {
    const commit = vi.fn()
    view = mount(field(0.00003, commit))
    type(find('input'), '1')
    type(find('input'), '0')
    key(find('input'), 'Enter')
    expect(commit.mock.calls).toEqual([[0]])
  })
})
