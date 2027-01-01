import { useEffect, useRef, useState, type PointerEvent } from 'react'
import { cx } from './cx.ts'
import { followPointer } from './drag.ts'
import { draggedSize, keyedSize } from './splitter.ts'
import styles from './Splitter.module.css'

export interface SplitterProps {
  label: string
  /** Of the bar itself: a `vertical` bar stands between columns and sets a width. */
  orientation: 'vertical' | 'horizontal'
  size: number
  min: number
  max: number
  /** Where a double click goes back to. */
  defaultSize: number
  /** The sized panel is right of or below the bar. */
  invert?: boolean
  onChange: (size: number) => void
  /** Once a drag or a key has settled: the moment to save the layout. */
  onCommit?: (size: number) => void
  className?: string
}

export function Splitter({
  label,
  orientation,
  size,
  min,
  max,
  defaultSize,
  invert = false,
  onChange,
  onCommit,
  className,
}: SplitterProps) {
  const [dragging, setDragging] = useState(false)
  const stop = useRef<(() => void) | null>(null)
  useEffect(() => () => stop.current?.(), [])
  const vertical = orientation === 'vertical'
  // A drag outlives renders: its limits and callbacks are read as they are now.
  const latest = useRef({ min, max, invert, onChange, onCommit })
  latest.current = { min, max, invert, onChange, onCommit }

  const set = (next: number) => {
    onChange(next)
    onCommit?.(next)
  }

  const startDrag = (event: PointerEvent) => {
    if (event.button !== 0) return
    event.preventDefault()
    const from = vertical ? event.clientX : event.clientY
    const start = size
    let current = size
    const end = () => {
      unfollow()
      document.body.style.cursor = ''
      stop.current = null
      setDragging(false)
      if (current !== start) latest.current.onCommit?.(current)
    }
    const unfollow = followPointer({
      move: (e) => {
        const { min, max, invert, onChange } = latest.current
        const delta = (vertical ? e.clientX : e.clientY) - from
        const next = draggedSize(start, delta, invert, { min, max })
        if (next === current) return
        current = next
        onChange(next)
      },
      release: end,
      cancel: end,
    })
    document.body.style.cursor = vertical ? 'col-resize' : 'row-resize'
    stop.current = end
    setDragging(true)
  }

  return (
    <div
      role="separator"
      tabIndex={0}
      aria-label={label}
      aria-orientation={orientation}
      aria-valuenow={size}
      aria-valuemin={min}
      aria-valuemax={max}
      className={cx(styles.splitter, styles[orientation], dragging && styles.dragging, className)}
      onPointerDown={startDrag}
      onDoubleClick={() => set(defaultSize)}
      onKeyDown={(event) => {
        const next = keyedSize(event.key, event.shiftKey, size, orientation, invert, { min, max })
        if (next === null) return
        event.preventDefault()
        if (next !== size) set(next)
      }}
    />
  )
}
