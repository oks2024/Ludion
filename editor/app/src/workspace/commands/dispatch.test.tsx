// @vitest-environment jsdom
// Escape belongs to an open popup of the kit, and to the selection only when none is open.

import { act, type ReactNode } from 'react'
import { createRoot } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { selectionStore } from '../store/selection.ts'
import { ContextMenu } from '../ui/ContextMenu.tsx'
import { Menu } from '../ui/Menu.tsx'
import { Select } from '../ui/Select.tsx'
import { VirtualList } from '../ui/VirtualList.tsx'
import { installShortcuts } from './dispatch.ts'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let uninstall: () => void
let element: HTMLElement
let root: ReturnType<typeof createRoot>

beforeEach(() => {
  uninstall = installShortcuts(window)
  element = document.createElement('div')
  document.body.append(element)
  root = createRoot(element)
  selectionStore.getState().select([{ index: 1, generation: 0 }])
})

afterEach(() => {
  act(() => root.unmount())
  element.remove()
  uninstall()
  selectionStore.getState().clear()
})

const settle = () => act(() => new Promise<void>((resolve) => setTimeout(resolve, 20)))
const render = async (node: ReactNode) => {
  act(() => root.render(node))
  await settle()
}
const escape = async () => {
  await act(async () => {
    const target = document.activeElement ?? document.body
    target.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
  })
  await settle()
}
const selected = () => selectionStore.getState().ids.length
const items = [{ kind: 'item' as const, label: 'One', run: () => {} }]
const options = (count: number) =>
  Array.from({ length: count }, (_, i) => ({ value: `${i}`, label: `Option ${i}` }))

async function open(target: Element, type: string) {
  await act(async () => {
    for (const name of type === 'contextmenu' ? [type] : ['pointerdown', 'mousedown', type]) {
      target.dispatchEvent(new MouseEvent(name, { bubbles: true, cancelable: true }))
    }
  })
  await settle()
}

describe('Escape', () => {
  it('clears the selection when nothing is open, also beside a list in the window', async () => {
    await render(
      <VirtualList label="Objects" count={1} rowHeight={24} renderRow={String} active={-1} onActiveChange={() => {}} />,
    )
    await escape()
    expect(selected()).toBe(0)
  })

  it.each([
    ['a menu', <Menu key="popup" items={items} trigger={<button>Open</button>} />, 'click', '[role="menu"]'],
    [
      'a context menu',
      <ContextMenu key="popup" items={items}>
        <button>Open</button>
      </ContextMenu>,
      'contextmenu',
      '[role="menu"]',
    ],
    [
      'a list to choose from',
      <Select key="popup" label="Pick" options={options(3)} value="0" onChange={() => {}} />,
      'click',
      '[role="listbox"]',
    ],
    [
      'a list with a search box',
      <Select key="popup" label="Pick" options={options(20)} value="0" onChange={() => {}} />,
      'click',
      '[role="listbox"]',
    ],
  ])('only closes %s', async (_name, node, type, popup) => {
    await render(node)
    await open(element.querySelector('button')!, type)
    expect(document.querySelector(popup)).not.toBeNull()
    await escape()
    expect(selected()).toBe(1)
    // With the popup gone, the next press is the window's again.
    await escape()
    expect(selected()).toBe(0)
  })
})
