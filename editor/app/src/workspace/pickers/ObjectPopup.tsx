import { useId, useMemo, useState, type KeyboardEvent, type RefObject } from 'react'
import { entityKey } from '../store/selection.ts'
import type { EntityId } from '../store/types.ts'
import { Button, Icon, SearchBox, VirtualList } from '../ui/index.ts'
import { nextRow } from '../ui/listKeys.ts'
import {
  needsPhrase,
  objectIcon,
  objectName,
  refusalOf,
  searchObjects,
  type ObjectInfo,
} from './objects.ts'
import styles from './ObjectPopup.module.css'
import { useCursor } from './useCursor.ts'

const ROW = 28

export function ObjectPopup({
  label,
  objects,
  error,
  onRetry,
  needs,
  chosen,
  mixed,
  mayBeEmpty,
  search,
  onChoose,
}: {
  label: string
  /** Undefined until they are read. */
  objects: readonly ObjectInfo[] | undefined
  error?: string
  onRetry: () => void
  needs: readonly string[]
  chosen: readonly EntityId[]
  mixed: boolean
  mayBeEmpty: boolean
  search: RefObject<HTMLInputElement | null>
  /** `null` is "None". */
  onChoose: (id: EntityId | null) => void
}) {
  const [query, setQuery] = useState('')
  const id = useId()
  const keys = new Set(chosen.map(entityKey))
  // By content: an inline `needs` array must not filter again.
  const needsKey = needs.join(',')
  // Only objects that fit are listed; the eyedropper is where a wrong one gets its reason.
  const rows = useMemo((): (ObjectInfo | null)[] => {
    if (!objects) return []
    const wanted = needsKey ? needsKey.split(',') : []
    const fit = searchObjects(
      objects.filter((object) => refusalOf(object, wanted) === null),
      query,
    )
    return [...(mayBeEmpty && !query ? [null] : []), ...fit]
  }, [objects, needsKey, query, mayBeEmpty])
  const rowKeys = useMemo(() => rows.map((row) => (row ? entityKey(row.id) : 'none')), [rows])
  const isCurrent = (row: ObjectInfo | null) =>
    !mixed && (row ? keys.has(entityKey(row.id)) : chosen.length === 0)
  const opening = query ? Math.min(0, rows.length - 1) : rows.findIndex(isCurrent)
  const { active, move, reset } = useCursor(rowKeys, opening)
  const choose = (index: number) => onChoose(rows[index]?.id ?? null)

  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key === 'Enter') {
      event.preventDefault()
      if (active >= 0) choose(active)
      return
    }
    if (query && (event.key === 'Home' || event.key === 'End')) return
    const next = nextRow(event.key, active, rows.length, 8)
    if (next === null) return
    event.preventDefault()
    move(next)
  }

  return (
    <div className={styles.popup} data-object-popup="">
      <SearchBox
        ref={search}
        label={`Search ${label.toLowerCase()}`}
        placeholder="Find an object"
        value={query}
        onChange={(next) => {
          setQuery(next)
          reset()
        }}
        onKeyDown={onKeyDown}
        aria-activedescendant={active >= 0 ? `${id}-${active}` : undefined}
      />
      {/* `VirtualList` reports a click and an arrow key alike, so choosing is read here. */}
      <div
        className={styles.body}
        style={{ height: rows.length > 0 ? Math.min(8, rows.length) * ROW : undefined }}
        onClick={(event) => {
          const row = (event.target as Element).closest('[role="option"]')
          const index = row?.querySelector('[data-index]')?.getAttribute('data-index')
          if (index != null) choose(Number(index))
        }}
        onKeyDown={(event) => {
          if (event.key !== 'Enter' || active < 0) return
          event.preventDefault()
          choose(active)
        }}
      >
        {!objects ? (
          error ? (
            <div className={styles.empty} role="alert">
              <p>The objects could not be read: {error}</p>
              <Button size="small" onClick={onRetry}>
                Try again
              </Button>
            </div>
          ) : (
            <p className={styles.empty}>Reading the scene’s objects…</p>
          )
        ) : rows.length === 0 ? (
          <p className={styles.empty}>
            {query
              ? 'Nothing matches. Try a shorter word.'
              : needs.length > 0
                ? `No object has ${needsPhrase(needs)} yet. Add it to an object first.`
                : 'The scene has no objects yet.'}
          </p>
        ) : (
          <VirtualList
            label={label}
            count={rows.length}
            rowHeight={ROW}
            active={active}
            onActiveChange={move}
            isSelected={(index) => {
              const row = rows[index]
              return row !== null && keys.has(entityKey(row.id))
            }}
            renderRow={(index) => {
              const row = rows[index]
              return (
                <span
                  id={`${id}-${index}`}
                  className={styles.row}
                  data-index={index}
                  data-active={index === active}
                >
                  <Icon name={row ? objectIcon(row.components) : 'close'} size={14} />
                  <span className={styles.name}>{row ? objectName(row) : 'None'}</span>
                  {row && keys.has(entityKey(row.id)) && <Icon name="check" size={14} />}
                </span>
              )
            }}
          />
        )}
      </div>
    </div>
  )
}
