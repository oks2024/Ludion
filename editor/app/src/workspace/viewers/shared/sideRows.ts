// The side list as one flat run of rows, and where the keyboard may stand in it.

import type { ReactNode } from 'react'
import type { IconName } from '../../ui/icons.tsx'

export interface SideItem {
  /** Unique in the whole list. */
  readonly id: string
  readonly name: string
  /** Right-aligned: '8 fps'. */
  readonly detail?: string
  /** 20 x 20. */
  readonly picture?: ReactNode
  /** When there is no picture. */
  readonly icon?: IconName
  /** Depth in a tree, 0 when left out. */
  readonly indent?: number
}

export interface SideGroup {
  readonly title: string
  readonly items: readonly SideItem[]
  readonly empty?: string
}

export type SideRow =
  | { readonly type: 'heading'; readonly text: string }
  | { readonly type: 'item'; readonly item: SideItem }
  | { readonly type: 'empty'; readonly text: string }

export function flatten(groups: readonly SideGroup[]): SideRow[] {
  return groups.flatMap(({ title, items, empty }): SideRow[] => {
    const rows: SideRow[] = items.map((item) => ({ type: 'item', item }))
    if (rows.length === 0 && empty !== undefined) rows.push({ type: 'empty', text: empty })
    return [{ type: 'heading', text: title }, ...rows]
  })
}

/** The row the keyboard is on: the one last used while it is selected or nothing is, else the first
 *  selected; -1 with neither. */
export function keyboardRow(
  rows: readonly SideRow[],
  selected: ReadonlySet<string>,
  lastUsed: string | null,
): number {
  const used = rows.findIndex((row) => row.type === 'item' && row.item.id === lastUsed)
  if (used >= 0 && (selected.size === 0 || selected.has(lastUsed!))) return used
  return rows.findIndex((row) => row.type === 'item' && selected.has(row.item.id))
}

/** The item a move from `from` to `to` ends on; `from` when there is none that way. */
export function landOn(rows: readonly SideRow[], from: number, to: number): number {
  const step = Math.sign(to - from)
  if (step === 0) return from
  for (let i = to; i >= 0 && i < rows.length; i += step) {
    if (rows[i].type === 'item') return i
  }
  // Nothing onward: the last item passed on the way there.
  for (let i = to - step; i !== from && i >= 0 && i < rows.length; i -= step) {
    if (rows[i].type === 'item') return i
  }
  return from
}
