// A list item has no name of its own. Its row is followed by content, so that what is half typed in
// it stays with it when items are inserted, removed or moved.

import { createContext, useRef } from 'react'
import { same } from './pointer.ts'

export interface ItemRow {
  readonly key: number
  value: unknown
  /** Where the item is now; `null` once it is gone. */
  readonly index: { current: number | null }
}

/** The lists around a control, outermost first: which part of its pointer each one numbers. */
export const ItemContext = createContext<readonly { position: number; index: ItemRow['index'] }[]>([])

export function matchRows(before: readonly ItemRow[], held: readonly unknown[], nextKey: () => number): ItemRow[] {
  const taken = new Set<ItemRow>()
  const rows: (ItemRow | undefined)[] = held.map(() => undefined)
  const claim = (i: number, row: ItemRow) => {
    rows[i] = row
    taken.add(row)
  }
  held.forEach((value, i) => {
    if (before[i] && same(before[i].value, value)) claim(i, before[i])
  })
  held.forEach((value, i) => {
    if (rows[i]) return
    const moved = before.find((row) => !taken.has(row) && same(row.value, value))
    if (moved) claim(i, moved)
  })
  // Only a list of the same length can have had an item changed where it stands.
  if (before.length === held.length) {
    held.forEach((_, i) => {
      if (!rows[i] && !taken.has(before[i])) claim(i, before[i])
    })
  }
  const out = held.map((value, i) => {
    const row = rows[i] ?? { key: nextKey(), value, index: { current: i } }
    row.value = value
    row.index.current = i
    return row
  })
  for (const row of before) if (!taken.has(row)) row.index.current = null
  return out
}

export function useItemRows(held: readonly unknown[]) {
  const rows = useRef<ItemRow[]>([])
  const last = useRef(0)
  rows.current = matchRows(rows.current, held, () => (last.current += 1))
  return {
    rows: rows.current,
    /** Says where our own edit is about to put the items, so that equal ones are not confused. */
    rearrange(order: readonly number[]) {
      rows.current.forEach((row, i) => {
        if (!order.includes(i)) row.index.current = null
      })
      rows.current = order.map((i) => rows.current[i])
    },
  }
}
