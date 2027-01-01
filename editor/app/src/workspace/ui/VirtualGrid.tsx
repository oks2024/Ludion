import { useVirtualizer } from '@tanstack/react-virtual'
import { useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import { cx } from './cx.ts'
import { gridColumns, nextCard, onControl } from './listKeys.ts'
import styles from './VirtualGrid.module.css'

export interface VirtualGridProps {
  label: string
  count: number
  minCardWidth?: number
  /** A card's height at the width it was given. */
  cardHeight: (width: number) => number
  renderCard: (index: number) => ReactNode
  /** The card the keyboard is on, or -1. */
  active: number
  onActiveChange: (index: number) => void
  /** Enter or a double click. */
  onActivate?: (index: number) => void
  className?: string
}

const GAP = 6
const PAD = 12

export function VirtualGrid({
  label,
  count,
  minCardWidth = 92,
  cardHeight,
  renderCard,
  active,
  onActiveChange,
  onActivate,
  className,
}: VirtualGridProps) {
  const scroller = useRef<HTMLDivElement>(null)
  const id = useId()
  const [width, setWidth] = useState(0)
  useLayoutEffect(() => {
    const element = scroller.current!
    const measure = () => setWidth(element.clientWidth)
    measure()
    if (typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(measure)
    observer.observe(element)
    return () => observer.disconnect()
  }, [])

  const inner = Math.max(0, width - PAD * 2)
  const columns = gridColumns(inner, minCardWidth, GAP)
  const cardWidth = Math.max(minCardWidth, (inner - GAP * (columns - 1)) / columns)
  const height = cardHeight(cardWidth)
  const virtual = useVirtualizer({
    count: Math.ceil(count / columns),
    getScrollElement: () => scroller.current,
    estimateSize: () => height,
    gap: GAP,
    paddingEnd: PAD,
    overscan: 2,
  })
  useEffect(() => virtual.measure(), [virtual, height])
  useEffect(() => {
    if (active >= 0) virtual.scrollToIndex(Math.floor(active / columns))
  }, [virtual, active, columns])

  const rows = virtual.getVirtualItems()
  return (
    <div
      ref={scroller}
      className={cx(styles.grid, className)}
      role="grid"
      tabIndex={0}
      aria-label={label}
      aria-rowcount={Math.ceil(count / columns)}
      aria-colcount={columns}
      aria-activedescendant={
        rows.some((row) => row.index === Math.floor(active / columns))
          ? `${id}-${active}`
          : undefined
      }
      onKeyDown={(event) => {
        if (event.target !== event.currentTarget) return
        const page = Math.max(1, Math.floor(event.currentTarget.clientHeight / (height + GAP)))
        const next = nextCard(event.key, Math.min(active, count - 1), count, columns, page)
        if (next !== null) {
          event.preventDefault()
          onActiveChange(next)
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
            className={styles.row}
            role="row"
            aria-rowindex={row.index + 1}
            style={{
              height,
              gridTemplateColumns: `repeat(${columns}, minmax(0, 1fr))`,
              transform: `translateY(${row.start}px)`,
            }}
          >
            {Array.from(
              { length: Math.min(columns, count - row.index * columns) },
              (_, column) => row.index * columns + column,
            ).map((index) => (
              <div
                key={index}
                id={`${id}-${index}`}
                className={styles.card}
                role="gridcell"
                aria-selected={index === active}
                onClick={(event) => !onControl(event) && onActiveChange(index)}
                onDoubleClick={(event) => !onControl(event) && onActivate?.(index)}
              >
                {renderCard(index)}
              </div>
            ))}
          </div>
        ))}
      </div>
    </div>
  )
}
