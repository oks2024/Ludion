// The left column of a viewer: its animations, frames or parts, under headings.

import { useMemo, useState } from 'react'
import { Icon } from '../../ui/icons.tsx'
import { VirtualList } from '../../ui/VirtualList.tsx'
import { flatten, keyboardRow, landOn, type SideGroup, type SideRow } from './sideRows.ts'
import styles from './SideList.module.css'
import '../../ui/tokens.css'

export type { SideGroup, SideItem } from './sideRows.ts'

const ROW_HEIGHT = 26

function Row({ row }: { row: SideRow }) {
  // Marked as a control of its own, so that a click on a heading selects nothing.
  if (row.type !== 'item') {
    return (
      <span className={row.type === 'heading' ? styles.heading : styles.empty} data-no-select>
        {row.text}
      </span>
    )
  }
  const { name, detail, picture, icon, indent = 0 } = row.item
  return (
    <>
      {indent > 0 && <span className={styles.indent} style={{ width: indent * 14 - 7 }} />}
      {(picture || icon) && (
        <span className={styles.picture}>{picture ?? (icon && <Icon name={icon} />)}</span>
      )}
      <span className={styles.name}>{name}</span>
      {detail !== undefined && <span className={styles.detail}>{detail}</span>}
    </>
  )
}

interface Keyboard {
  /** The selection as last rendered. */
  readonly ids: readonly string[]
  /** The row the keyboard goes on from. */
  readonly used: string | null
  /** What this list itself last asked for. */
  readonly own: string | null
  /** A row chosen from outside, to bring into view. */
  readonly jump: string | null
}

export function SideList({
  label,
  groups,
  selected,
  onSelect,
}: {
  label: string
  groups: readonly SideGroup[]
  /** Several when the tab has more than one thing chosen, as a clip and a part. */
  selected: string | readonly string[] | null
  onSelect(id: string): void
}) {
  const rows = useMemo(() => flatten(groups), [groups])
  const ids = typeof selected === 'string' ? [selected] : (selected ?? [])
  const chosen = new Set(ids)
  const [state, setState] = useState<Keyboard>({ ids, used: null, own: null, jump: null })
  // Adjusted while rendering: an id gained from outside takes the keyboard with it.
  if (ids.length !== state.ids.length || ids.some((id, i) => id !== state.ids[i])) {
    const outside = ids.find((id) => !state.ids.includes(id) && id !== state.own) ?? null
    setState({ ids, used: outside ?? state.used, own: null, jump: outside })
  }
  const active = keyboardRow(rows, chosen, state.used)
  const jump = rows.findIndex((row) => row.type === 'item' && row.item.id === state.jump)
  return (
    <VirtualList
      label={label}
      className={styles.list}
      count={rows.length}
      rowHeight={ROW_HEIGHT}
      active={active}
      scrollTo={jump >= 0 ? jump : undefined}
      isSelected={(index) => {
        const row = rows[index]
        return row?.type === 'item' && chosen.has(row.item.id)
      }}
      onActiveChange={(index) => {
        const row = rows[landOn(rows, active, index)]
        if (row?.type !== 'item') return
        const { id } = row.item
        setState((before) => ({ ...before, used: id, own: id, jump: null }))
        onSelect(row.item.id)
      }}
      renderRow={(index) => <Row row={rows[index]} />}
    />
  )
}
