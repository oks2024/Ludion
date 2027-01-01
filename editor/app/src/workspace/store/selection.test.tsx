// @vitest-environment jsdom
import { act, memo } from 'react'
import { createRoot } from 'react-dom/client'
import { describe, expect, it } from 'vitest'
import { createSelectionStore, SELECTION_LIMIT, selectionStore, useIsSelected } from './selection.ts'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const id = (index: number) => ({ index, generation: 0 })

describe('the selection', () => {
  it('keeps order, drops duplicates and remembers the primary one', () => {
    const store = createSelectionStore()
    const ids = () => store.getState().ids.map((e) => e.index)
    store.getState().select([id(1), id(2), id(1)])
    expect(ids()).toEqual([1, 2])
    store.getState().add([id(1)])
    expect(ids()).toEqual([2, 1])
    store.getState().toggle(id(2))
    store.getState().toggle(id(3))
    expect(ids()).toEqual([1, 3])
    store.getState().remap(id(1), id(4))
    expect(ids()).toEqual([4, 3])
    expect([...store.getState().keys].sort()).toEqual(['3:0', '4:0'])
    store.getState().clear()
    expect(ids()).toEqual([])
  })

  it('holds at most what the engine holds, the last of them', () => {
    const store = createSelectionStore()
    store.getState().select(Array.from({ length: SELECTION_LIMIT + 5 }, (_, i) => id(i)))
    expect(store.getState().ids).toHaveLength(SELECTION_LIMIT)
    expect(store.getState().ids.at(-1)).toEqual(id(SELECTION_LIMIT + 4))
    expect(store.getState().keys.has('0:0')).toBe(false)
  })

  it('stays the same object when nothing changes', () => {
    const store = createSelectionStore()
    store.getState().select([id(1)])
    const before = store.getState()
    store.getState().select([id(1)])
    store.getState().remap(id(9), id(10))
    expect(store.getState()).toBe(before)
  })

  it('re-renders two of 2,000 rows when it moves from one object to another', () => {
    let renders = 0
    const Row = memo(function Row({ index }: { index: number }) {
      renders += 1
      return <li>{useIsSelected(id(index)) ? 'on' : 'off'}</li>
    })
    selectionStore.getState().select([id(0)])
    const root = createRoot(document.createElement('ul'))
    act(() => root.render(Array.from({ length: 2000 }, (_, i) => <Row key={i} index={i} />)))
    expect(renders).toBe(2000)
    act(() => selectionStore.getState().select([id(1)]))
    expect(renders).toBe(2002)
    act(() => root.unmount())
    selectionStore.getState().clear()
  })
})
