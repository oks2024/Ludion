// @vitest-environment jsdom
import { act, useState } from 'react'
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest'
import { key, mount } from '../../ui/testDom.ts'
import { SideList, type SideGroup } from './SideList.tsx'

// jsdom has no layout: every element gets a 600 px viewport.
const size = { offsetHeight: 600, offsetWidth: 240, clientHeight: 600, scrollHeight: 2626 }
beforeAll(() => {
  for (const [name, value] of Object.entries(size)) {
    Object.defineProperty(HTMLElement.prototype, name, { configurable: true, get: () => value })
  }
})
afterAll(() => {
  for (const name of Object.keys(size)) {
    delete (HTMLElement.prototype as unknown as Record<string, unknown>)[name]
  }
})

const groups: SideGroup[] = [
  { title: 'Clips', items: [{ id: 'walk', name: 'walk' }, { id: 'run', name: 'run' }] },
  { title: 'Parts', items: [{ id: 'head', name: 'head' }, { id: 'arm', name: 'arm' }] },
]

const options = () => [...document.querySelectorAll<HTMLElement>('[role=option]')]
const selected = () =>
  options()
    .filter((option) => option.getAttribute('aria-selected') === 'true')
    .map((option) => option.textContent)
const click = (text: string) =>
  act(() => {
    const option = options().find((each) => each.textContent === text)!
    ;(option.firstElementChild ?? option).dispatchEvent(new MouseEvent('click', { bubbles: true }))
  })

/** A model tab: one clip and one part, each replaced by a pick in its own group. */
function Model({ onSelect }: { onSelect(id: string): void }) {
  const [clip, setClip] = useState('walk')
  const [part, setPart] = useState('head')
  return (
    <SideList
      label="Model"
      groups={groups}
      selected={[clip, part]}
      onSelect={(id) => {
        onSelect(id)
        if (groups[0].items.some((item) => item.id === id)) setClip(id)
        else setPart(id)
      }}
    />
  )
}

describe('SideList', () => {
  it('shows one selection in each of two groups, and moves from the row last used', () => {
    const onSelect = vi.fn()
    const view = mount(<Model onSelect={onSelect} />)
    const list = document.querySelector('[role=listbox]')!
    expect(selected()).toEqual(['walk', 'head'])

    key(list, 'ArrowDown')
    expect(onSelect).toHaveBeenLastCalledWith('run')

    click('arm')
    expect(selected()).toEqual(['run', 'arm'])
    key(list, 'ArrowUp')
    expect(onSelect).toHaveBeenLastCalledWith('head')
    view.unmount()
  })

  it('goes on from a row chosen from outside, and brings it into view', () => {
    const scrolled = vi.fn()
    Element.prototype.scrollTo = scrolled
    const onSelect = vi.fn()
    const many: SideGroup[] = [
      {
        title: 'Frames',
        items: Array.from({ length: 100 }, (_, i) => ({ id: `${i}`, name: `f${i}` })),
      },
    ]
    const list = (selected: string[]) => (
      <SideList label="Frames" groups={many} selected={selected} onSelect={onSelect} />
    )
    const view = mount(list(['1']))
    const box = document.querySelector('[role=listbox]')!
    key(box, 'ArrowDown')
    scrolled.mockClear()
    view.render(list(['1', '60']))
    expect(scrolled.mock.calls.some(([to]) => to.top > 0)).toBe(true)
    key(box, 'ArrowDown')
    expect(onSelect).toHaveBeenLastCalledWith('61')

    // The row last used is no longer selected: on from the first that is.
    view.render(list(['5']))
    view.render(list(['5', '9']))
    view.render(list(['5']))
    key(box, 'ArrowDown')
    expect(onSelect).toHaveBeenLastCalledWith('6')
    view.unmount()
    delete (Element.prototype as unknown as Record<string, unknown>).scrollTo
  })

  it('selects nothing on a click on a heading', () => {
    const onSelect = vi.fn()
    const view = mount(
      <SideList label="Model" groups={groups} selected={null} onSelect={onSelect} />,
    )
    click('Parts')
    expect(onSelect).not.toHaveBeenCalled()
    view.unmount()
  })
})
