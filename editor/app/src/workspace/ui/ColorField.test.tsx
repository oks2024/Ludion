// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ColorField } from './ColorField.tsx'
import { find, mount, type } from './testDom.ts'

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
