// @vitest-environment jsdom
import { act, useState } from 'react'
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from 'vitest'
import { find, key, mount } from './testDom.ts'
import { VirtualList } from './VirtualList.tsx'

// jsdom has no layout: every element gets a 600 px viewport.
const size = { offsetHeight: 600, offsetWidth: 240, clientHeight: 600 }
const previous = new Map<string, PropertyDescriptor | undefined>()
beforeAll(() => {
  for (const [name, value] of Object.entries(size)) {
    previous.set(name, Object.getOwnPropertyDescriptor(HTMLElement.prototype, name))
    Object.defineProperty(HTMLElement.prototype, name, { configurable: true, get: () => value })
  }
})
afterAll(() => {
  for (const [name, descriptor] of previous) {
    if (descriptor) Object.defineProperty(HTMLElement.prototype, name, descriptor)
    else delete (HTMLElement.prototype as unknown as Record<string, unknown>)[name]
  }
})

function Rows() {
  const [active, setActive] = useState(0)
  return (
    <VirtualList
      label="Objects"
      count={2000}
      rowHeight={26}
      active={active}
      onActiveChange={setActive}
      renderRow={(i) => `row ${i}`}
    />
  )
}

describe('VirtualList', () => {
  let view: ReturnType<typeof mount>
  afterEach(() => view.unmount())

  it('mounts only what can be seen of 2,000 rows', () => {
    view = mount(<Rows />)
    const rows = document.querySelectorAll('[role="option"]')
    expect(rows.length).toBeGreaterThan(20)
    expect(rows.length).toBeLessThan(80)
    expect(rows[0].getAttribute('aria-setsize')).toBe('2000')
  })

  it('acts on no row that is gone, and moves from the last one', () => {
    const [change, activate] = [vi.fn(), vi.fn()]
    const list = (count: number) => (
      <VirtualList label="l" count={count} rowHeight={26} active={500} onActiveChange={change} onActivate={activate} renderRow={String} />
    )
    view = mount(list(2000))
    view.render(list(3))
    key(find('[role="listbox"]'), 'Enter')
    key(find('[role="listbox"]'), 'ArrowUp')
    expect(activate).not.toHaveBeenCalled()
    expect(change.mock.calls[0][0]).toBe(1)
  })

  it('says what a click asks for, and leaves a control in a row alone', () => {
    const [change, activate] = [vi.fn(), vi.fn()]
    view = mount(
      <VirtualList label="l" count={5} rowHeight={26} active={-1} onActiveChange={change} onActivate={activate} renderRow={() => <button>eye</button>} />,
    )
    const click = (target: Element, type: string, init = {}) =>
      act(() => {
        target.dispatchEvent(new MouseEvent(type, { bubbles: true, ...init }))
      })
    click(find('button'), 'click')
    click(find('button'), 'dblclick')
    expect([change.mock.calls, activate.mock.calls]).toEqual([[], []])
    click(find('[role="option"]'), 'click', { ctrlKey: true, shiftKey: true })
    expect(change.mock.calls).toEqual([[0, { toggle: true, range: true }]])
  })

  it('moves the active row with the keyboard', () => {
    view = mount(<Rows />)
    const list = find('[role="listbox"]')
    const selected = () => document.querySelector('[aria-selected="true"]')?.textContent
    key(list, 'ArrowDown')
    key(list, 'ArrowDown')
    expect(selected()).toBe('row 2')
    expect(list.getAttribute('aria-activedescendant')).toMatch(/-2$/)
    key(list, 'Home')
    expect(selected()).toBe('row 0')
  })
})
