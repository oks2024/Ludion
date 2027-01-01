import { useEffect, useId, useRef, useState, type KeyboardEvent, type ReactNode } from 'react'
import { cx, Icon, SearchBox } from '../ui/index.ts'
import { nextRow } from '../ui/listKeys.ts'
import styles from './AddComponent.module.css'
import type { AddRow, AddSection } from './addRows.ts'

const PAGE = 6
const MOVES = new Set(['ArrowUp', 'ArrowDown', 'PageUp', 'PageDown'])

export interface AddListProps {
  query: string
  onQuery: (query: string) => void
  sections: readonly AddSection[]
  onChoose: (row: AddRow) => void
  /** Shown in place of the rows when there are none. */
  empty: ReactNode
  /** On the way back from the choice page; on opening, the popup places the focus itself. */
  refocus: boolean
}

export function AddList({ query, onQuery, sections, onChoose, empty, refocus }: AddListProps) {
  const rows = sections.flatMap((section) => section.rows)
  const [active, setActive] = useState(0)
  const id = useId()
  const search = useRef<HTMLInputElement>(null)
  const current = rows[Math.min(active, rows.length - 1)]
  const optionId = (row: AddRow) => `${id}-${row.name}`
  const currentId = current && optionId(current)

  useEffect(() => {
    if (refocus) search.current?.focus()
  }, [])
  useEffect(() => {
    if (currentId) document.getElementById(currentId)?.scrollIntoView?.({ block: 'nearest' })
  }, [currentId])

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (MOVES.has(event.key)) {
      event.preventDefault()
      const next = nextRow(event.key, rows.indexOf(current!), rows.length, PAGE)
      if (next !== null) setActive(next)
    } else if (event.key === 'Enter') {
      event.preventDefault()
      if (current && !event.repeat) onChoose(current)
    }
  }

  return (
    <>
      <SearchBox
        ref={search}
        className={styles.search}
        label="Find a component"
        value={query}
        onChange={(next) => {
          setActive(0)
          onQuery(next)
        }}
        onKeyDown={onKeyDown}
        role="combobox"
        aria-expanded
        aria-controls={id}
        aria-activedescendant={currentId}
        spellCheck={false}
        autoComplete="off"
      />
      <div id={id} className={styles.list} role="listbox" aria-label="Components">
        {sections.map((section, i) => (
          <div key={section.heading ?? i} role="group" aria-label={section.heading}>
            {section.heading && <div className={styles.heading}>{section.heading}</div>}
            {section.rows.map((row) => (
              <div
                key={row.name}
                id={optionId(row)}
                role="option"
                aria-selected={row === current}
                aria-disabled={row.refused !== undefined || undefined}
                className={cx(styles.row, row === current && styles.active, row.refused && styles.refused)}
                onPointerMove={() => setActive(rows.indexOf(row))}
                // The search box keeps the keys.
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => onChoose(row)}
              >
                <Icon name={row.icon} size={14} />
                <div>
                  <div className={styles.title}>{row.title}</div>
                  <div className={styles.sentence}>{row.refused ?? row.sentence}</div>
                  {row === current && !row.refused && row.also.length > 0 && (
                    <div className={styles.also}>Also adds: {row.also.join(', ')}</div>
                  )}
                </div>
              </div>
            ))}
          </div>
        ))}
        {rows.length === 0 && empty}
      </div>
    </>
  )
}
