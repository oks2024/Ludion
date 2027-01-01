import { describe, expect, it } from 'vitest'
import { moveId, orderTabs } from './tabOrder.ts'

const tabs = (...ids: string[]) => ids.map((id) => ({ id }))
const ids = (list: readonly { id: string }[]) => list.map((tab) => tab.id)

describe('orderTabs', () => {
  it('follows the dragged order and keeps a new tab after its neighbour', () => {
    expect(ids(orderTabs(tabs('a', 'b', 'c'), []))).toEqual(['a', 'b', 'c'])
    expect(ids(orderTabs(tabs('a', 'b', 'c'), ['c', 'a', 'b']))).toEqual(['c', 'a', 'b'])
    // A replaced tab: the new id takes the place in the list.
    expect(ids(orderTabs(tabs('new', 'b', 'c'), ['a', 'c', 'b']))).toEqual(['new', 'c', 'b'])
    expect(ids(orderTabs(tabs('a', 'b', 'd'), ['b', 'a']))).toEqual(['b', 'd', 'a'])
  })

  it('moves an id', () => {
    expect(moveId(['a', 'b', 'c'], 'a', 2)).toEqual(['b', 'c', 'a'])
    expect(moveId(['a', 'b', 'c'], 'c', 0)).toEqual(['c', 'a', 'b'])
  })
})
