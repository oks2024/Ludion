import { useEffect, useRef, useState, type ReactNode } from 'react'
import { useStore } from 'zustand'
import type { AssetRef } from '../assets.ts'
import { cx } from '../ui/index.ts'
import { assetDragStore, registerDropTarget, type DragPoint } from './assetDrag.ts'
import styles from './DropTarget.module.css'

/** A place a dragged asset can be dropped on; it shows whether it takes the asset. */
export function DropTarget({
  refusal,
  onDrop,
  className,
  children,
}: {
  /** Why the asset is not taken, in plain words, or null when it is. */
  refusal: (asset: AssetRef) => string | null
  onDrop: (asset: AssetRef, point: DragPoint) => void
  className?: string
  children: ReactNode
}) {
  const [element, setElement] = useState<HTMLDivElement | null>(null)
  const latest = useRef({ refusal, onDrop })
  useEffect(() => {
    latest.current = { refusal, onDrop }
  })
  useEffect(() => {
    if (!element) return
    return registerDropTarget(element, {
      refusal: (asset) => latest.current.refusal(asset),
      drop: (asset, point) => latest.current.onDrop(asset, point),
    })
  }, [element])
  const over = useStore(assetDragStore, (state) =>
    element !== null && state.over === element ? (state.refusal === null ? 'yes' : 'no') : undefined,
  )
  return (
    <div ref={setElement} className={cx(styles.target, className)} data-drop={over}>
      {children}
    </div>
  )
}
