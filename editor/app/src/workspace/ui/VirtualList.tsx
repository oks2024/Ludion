import { useVirtualizer } from '@tanstack/react-virtual'
import { useEffect, useId, useRef, type ReactNode } from 'react'
import { cx } from './cx.ts'
import { nextRow, onControl } from './listKeys.ts'
import { currentPlatform } from './shortcut.ts'
import styles from './VirtualList.module.css'

/** What a click or key asks for beside moving: add or remove one, or take the run up to it. */
export interface SelectModifiers {
  toggle: boolean
  range: boolean
}

export interface VirtualListProps {
  label: string
  count: number
  rowHeight: number
  renderRow: (index: number) => ReactNode
  /** The row the keyboard is on, or -1. */
  active: number
  onActiveChange: (index: number, select: SelectModifiers) => void
  /** Enter or a double click. */
  onActivate?: (index: number) => void
  /** Rows shown as chosen; by default the active one. */
  isSelected?: (index: number) => boolean
  /** Set to bring a row into view; it follows the active row anyway. */
  scrollTo?: number
  className?: string
}

export function VirtualList({
  label,
  count,
  rowHeight,
  renderRow,
  active,
  onActiveChange,
  onActivate,
  isSelected,
  scrollTo,
  className,
}: VirtualListProps) {
  const scroller = useRef<HTMLDivElement>(null)
  const id = useId()
  const virtual = useVirtualizer({
    count,
    getScrollElement: () => scroller.current,
    estimateSize: () => rowHeight,
    overscan: 8,
  })
  useEffect(() => {
    if (active >= 0) virtual.scrollToIndex(active)
  }, [virtual, active])
  useEffect(() => {
    if (scrollTo !== undefined) virtual.scrollToIndex(scrollTo, { align: 'center' })
  }, [virtual, scrollTo])

  const rows = virtual.getVirtualItems()
  const modifiers = (event: { shiftKey: boolean; ctrlKey: boolean; metaKey: boolean }) => ({
    toggle: currentPlatform() === 'macos' ? event.metaKey : event.ctrlKey,
    range: event.shiftKey,
  })
  return (
    <div
      ref={scroller}
      className={cx(styles.list, className)}
      role="listbox"
      tabIndex={0}
      aria-label={label}
      aria-multiselectable={isSelected ? true : undefined}
      aria-activedescendant={
        rows.some((row) => row.index === active) ? `${id}-${active}` : undefined
      }
      onKeyDown={(event) => {
        if (event.target !== event.currentTarget) return
        const page = Math.max(1, Math.floor(event.currentTarget.clientHeight / rowHeight) - 1)
        const next = nextRow(event.key, Math.min(active, count - 1), count, page)
        if (next !== null) {
          event.preventDefault()
          onActiveChange(next, modifiers(event))
        } else if (event.key === 'Enter' && active >= 0 && active < count) {
          event.preventDefault()
          onActivate?.(active)
        }
      }}
    >
      <div className={styles.space} style={{ height: virtual.getTotalSize() }}>
        {rows.map((row) => (
          <div
            key={row.key}
            id={`${id}-${row.index}`}
            className={styles.row}
            style={{ height: rowHeight, transform: `translateY(${row.start}px)` }}
            role="option"
            aria-selected={isSelected?.(row.index) ?? row.index === active}
            aria-setsize={count}
            aria-posinset={row.index + 1}
            data-active={row.index === active || undefined}
            onClick={(event) => {
              if (!onControl(event)) onActiveChange(row.index, modifiers(event))
            }}
            onDoubleClick={(event) => {
              if (!onControl(event)) onActivate?.(row.index)
            }}
          >
            {renderRow(row.index)}
          </div>
        ))}
      </div>
    </div>
  )
}
