// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { Menu } from './Menu.tsx'
import { menuSections, type MenuEntry } from './menuModel.ts'
import { find, key, mount, settle } from './testDom.ts'

describe('Menu', () => {
  let view: ReturnType<typeof mount>
  afterEach(() => view.unmount())

  const open = async (items: MenuEntry[]) => {
    view = mount(<Menu items={items} trigger={<button>Add</button>} />)
    const trigger = find<HTMLButtonElement>('button')
    act(() => trigger.focus())
    act(() => trigger.click())
    await settle()
    return trigger
  }
  const press = async (name: string) => {
    key(document.activeElement!, name)
    await settle()
  }
  const focused = () => document.activeElement?.textContent

  it('runs the item the arrows reach, and closes', async () => {
    const run = vi.fn()
    await open([
      { kind: 'item', label: 'Cube', run: () => {} },
      { kind: 'item', label: 'Lamp', run },
    ])
    await press('ArrowDown')
    if (focused() === 'Cube') await press('ArrowDown')
    expect(focused()).toBe('Lamp')
    act(() => (document.activeElement as HTMLElement).click())
    await settle()
    expect(run).toHaveBeenCalledTimes(1)
    expect(document.querySelector('[role="menu"]')).toBeNull()
  })

  it('reaches a disabled item, says why, and does not run it', async () => {
    const run = vi.fn()
    await open([{ kind: 'item', label: 'Paste', disabledReason: 'Copy an object first', run }])
    const item = find('[role="menuitem"]')
    expect(item.getAttribute('aria-disabled')).toBe('true')
    expect(item.getAttribute('aria-description')).toBe('Copy an object first')
    act(() => item.click())
    expect(run).not.toHaveBeenCalled()
  })

  it('closes on Escape and gives the focus back', async () => {
    const trigger = await open([{ kind: 'item', label: 'Cube', run: () => {} }])
    await press('Escape')
    expect(document.querySelector('[role="menu"]')).toBeNull()
    expect(document.activeElement).toBe(trigger)
  })
})

describe('menuSections', () => {
  const item = (label: string): MenuEntry => ({ kind: 'item', label, run: () => {} })

  it('splits at headings and separators, without stray lines', () => {
    const sections = menuSections([
      { kind: 'separator' },
      item('a'),
      { kind: 'separator' },
      { kind: 'heading', label: 'Light' },
      item('b'),
      { kind: 'heading', label: 'Game' },
      item('c'),
      { kind: 'separator' },
    ])
    expect(sections.map((s) => [s.heading, s.separated, s.entries.length])).toEqual([
      [undefined, false, 1],
      ['Light', true, 1],
      ['Game', false, 1],
    ])
  })
})
