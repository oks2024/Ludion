// @vitest-environment jsdom
import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { describe, expect, it, vi } from 'vitest'
import { sectionKey } from '../inspector/sections.ts'
import { noteSection } from './noteSection.tsx'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

async function mount() {
  const { default: Section } = await noteSection.load()
  const edit = {
    preview: vi.fn(),
    commit: vi.fn(),
    previewEach: vi.fn(),
    commitEach: vi.fn(),
    cancel: vi.fn(),
  }
  const target = { entities: [], primary: { index: 1, generation: 0 }, components: ['Note'] }
  const element = document.createElement('div')
  document.body.append(element)
  const root = createRoot(element)
  act(() => root.render(<Section target={target} value={{ text: 'old' }} values={[{ text: 'old' }]} mixed={new Set()} edit={edit} />))
  const input = element.querySelector('input')!
  const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!
  const type = (text: string) =>
    act(() => {
      set.call(input, text)
      input.dispatchEvent(new Event('input', { bubbles: true }))
    })
  const key = (name: string) =>
    act(() => void input.dispatchEvent(new KeyboardEvent('keydown', { key: name, bubbles: true })))
  act(() => input.focus())
  const done = () => {
    act(() => root.unmount())
    element.remove()
  }
  return { edit, input, type, key, done }
}

describe('the note section', () => {
  it('previews each letter and commits once', async () => {
    const { edit, input, type, key, done } = await mount()
    type('a')
    type('ab')
    type('abc')
    expect(edit.preview).toHaveBeenCalledTimes(3)
    expect(edit.commit).not.toHaveBeenCalled()
    key('Enter')
    act(() => input.blur())
    expect(edit.commit.mock.calls).toEqual([['/text', 'abc']])
    done()
  })

  it('commits on blur, and gives up on Escape', async () => {
    const { edit, input, type, key, done } = await mount()
    type('x')
    key('Escape')
    expect(input.value).toBe('old')
    act(() => input.blur())
    expect(edit.cancel).toHaveBeenCalledOnce()
    expect(edit.commit).not.toHaveBeenCalled()
    act(() => input.focus())
    type('y')
    act(() => input.blur())
    expect(edit.commit.mock.calls).toEqual([['/text', 'y']])
    done()
  })

  it('types nothing of one object into the next, mounted under its own key', async () => {
    const { default: Section } = await noteSection.load()
    const element = document.createElement('div')
    document.body.append(element)
    const root = createRoot(element)
    const port = () => ({
      preview: vi.fn(),
      commit: vi.fn(),
      previewEach: vi.fn(),
      commitEach: vi.fn(),
      cancel: vi.fn(),
    })
    const show = (index: number, text: string, edit: ReturnType<typeof port>) => {
      const primary = { index, generation: 0 }
      const target = { entities: [primary], primary, components: ['Note'] }
      act(() =>
        root.render(
          <Section key={sectionKey(target, 'Note')} target={target} value={{ text }} values={[{ text }]} mixed={new Set()} edit={edit} />,
        ),
      )
    }
    const [a, b] = [port(), port()]
    show(1, 'of A', a)
    const input = element.querySelector('input')!
    act(() => input.focus())
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, 'typed')
      input.dispatchEvent(new Event('input', { bubbles: true }))
    })
    show(2, 'of B', b)
    const next = element.querySelector('input')!
    act(() => {
      next.focus()
      next.blur()
    })
    expect(next.value).toBe('of B')
    expect(b.commit).not.toHaveBeenCalled()
    act(() => root.unmount())
    element.remove()
  })
})
