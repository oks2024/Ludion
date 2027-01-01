// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { leaveField, rejectedField } from '../../viewer/rejectedFields.ts'
import { ColorField } from './ColorField.tsx'
import { find, key, mount, type } from './testDom.ts'

describe('ColorField', () => {
  let view: ReturnType<typeof mount>
  afterEach(() => view.unmount())

  const field = (onCommit: (c: string) => void, more = {}) => (
    <ColorField label="c" value="#000000" onCommit={onCommit} {...more} />
  )
  const pick = (color: string) => {
    const swatch = find<HTMLInputElement>('input[type=color]')
    swatch.value = color
    act(() => {
      swatch.dispatchEvent(new Event('input', { bubbles: true }))
    })
  }

  it('keeps a pick and typed text when it goes away', () => {
    const commit = vi.fn()
    view = mount(field(commit))
    pick('#ff0000')
    view.render(<i />)
    view.render(field(commit))
    type(find('input[type=text]'), '#0f0')
    view.render(<i />)
    expect(commit.mock.calls).toEqual([['#ff0000'], ['#00ff00']])
  })

  it('lands typed text on what it was typed for', () => {
    const [first, second] = [vi.fn(), vi.fn()]
    view = mount(field(first))
    type(find('input[type=text]'), '#ffffff')
    view.render(field(second, { value: '#111111' }))
    act(() => find<HTMLInputElement>('input[type=text]').blur())
    expect(first.mock.calls).toEqual([['#ffffff']])
    expect(second).not.toHaveBeenCalled()
  })

  const hex = () => find<HTMLInputElement>('input[type=text]')

  it.each(['#12', ''])('keeps and marks %j when left, and sends nothing', (text) => {
    const commit = vi.fn()
    view = mount(field(commit))
    type(hex(), text)
    expect(hex().getAttribute('aria-invalid')).toBeNull()
    let left = ''
    act(() => {
      left = leaveField()
    })
    expect(left).toBe('marked')
    expect(rejectedField()).toEqual({ element: hex(), name: 'c' })
    expect(hex().value).toBe(text)
    expect(hex().getAttribute('aria-description')).toBe(
      'This is not a colour. Write one such as #754d2b, or press Escape to go back.',
    )
    type(hex(), '#1')
    expect(hex().getAttribute('aria-invalid')).toBeNull()
    key(hex(), 'Escape')
    expect(hex().value).toBe('#000000')
    expect(commit).not.toHaveBeenCalled()
  })

  it('clears the mark on Enter then a pick, and drops the text when it goes away', () => {
    const commit = vi.fn()
    view = mount(field(commit))
    type(hex(), 'red')
    key(hex(), 'Enter')
    expect(hex().getAttribute('aria-invalid')).toBe('true')
    pick('#ff0000')
    expect(hex().getAttribute('aria-invalid')).toBeNull()
    view.render(<i />)
    view.render(field(commit))
    type(hex(), 'red')
    key(hex(), 'Enter')
    view.render(<i />)
    expect(commit.mock.calls).toEqual([['#ff0000']])
  })

  it('puts a pick back when it becomes disabled', () => {
    const [commit, preview] = [vi.fn(), vi.fn()]
    view = mount(field(commit, { onPreview: preview }))
    pick('#ff0000')
    view.render(field(commit, { onPreview: preview, disabledReason: 'no' }))
    expect(preview).toHaveBeenLastCalledWith('#000000')
    expect(find<HTMLInputElement>('input[type=color]').value).toBe('#000000')
    expect(commit).not.toHaveBeenCalled()
  })
})
