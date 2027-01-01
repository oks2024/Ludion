// Dragging rows onto other rows to change their parent. Pointer events only: the packaged app on
// Windows takes HTML drag and drop for itself.

import { useEffect, useRef, useState, type PointerEvent, type RefObject } from 'react'
import { entityKey } from '../../editor/hierarchy'
import { sceneStore } from '../store/scene.ts'
import { sessionStore } from '../store/session.ts'
import { selectionStore } from '../store/selection.ts'
import { watch } from '../store/watch.ts'
import { fold } from './listState.ts'
import { isInherited, runObjectOp } from './objectOps.ts'
import { objectsStore } from './objectsStore.ts'
import { ROW_HEIGHT } from './ObjectRow.tsx'
import { dropTarget, type Drop, type ListRow } from './tree.ts'

export interface Drag {
  readonly x: number
  readonly y: number
  readonly label: string
  readonly drop: Drop
}

const THRESHOLD = 4
const TOP_EDGE = 8
const SCROLL_EDGE = 24
const SCROLL_STEP = 8
const UNFOLD_MS = 600

export function useRowDrag(scroller: RefObject<HTMLElement | null>, visible: readonly ListRow[]) {
  const [drag, setDrag] = useState<Drag | null>(null)
  const shown = useRef(visible)
  useEffect(() => {
    shown.current = visible
  }, [visible])
  const cancel = useRef<(() => void) | null>(null)
  /** The release that ends a drag is no click. */
  const dragged = useRef(false)
  useEffect(() => () => cancel.current?.(), [])

  const start = (event: PointerEvent, row: ListRow): void => {
    const session = sessionStore.getState()
    dragged.current = false
    if (event.button !== 0 || session.mode !== 'edit' || session.client === null) return
    cancel.current?.()
    const selection = selectionStore.getState()
    const subjects = selection.keys.has(entityKey(row.entity)) ? selection.ids : [row.entity]
    const from = { x: event.clientX, y: event.clientY }
    let active = false
    let at = from
    let drop: Drop = { kind: 'none' }
    let unfolding: { key: string; timer: ReturnType<typeof setTimeout> } | null = null
    let scrolling: ReturnType<typeof setInterval> | undefined

    const noUnfold = () => {
      clearTimeout(unfolding?.timer)
      unfolding = null
    }

    const update = (): void => {
      const box = scroller.current?.getBoundingClientRect()
      const inside =
        box !== undefined &&
        at.x >= box.left &&
        at.x <= box.right &&
        at.y >= box.top &&
        at.y <= box.bottom
      let over: ListRow | null = null
      drop = { kind: 'none' }
      if (inside) {
        const y = at.y - box.top
        const { scrollTop } = scroller.current!
        const topEdge = y < TOP_EDGE && scrollTop === 0
        over = topEdge ? null : (shown.current[Math.floor((y + scrollTop) / ROW_HEIGHT)] ?? null)
        drop = dropTarget(objectsStore.getState().rows, subjects, over, isInherited)
      }
      const shut = over !== null && over.children && !over.open ? over.key : null
      if (unfolding?.key !== shut) {
        noUnfold()
        if (shut !== null) {
          unfolding = { key: shut, timer: setTimeout(() => fold(shut, false), UNFOLD_MS) }
        }
      }
      const label = subjects.length === 1 ? row.name : `${subjects.length} objects`
      setDrag({ ...at, label, drop })
    }

    const autoscroll = (): void => {
      const element = scroller.current
      if (element === null) return
      const box = element.getBoundingClientRect()
      const step =
        at.y < box.top + SCROLL_EDGE
          ? -SCROLL_STEP
          : at.y > box.bottom - SCROLL_EDGE
            ? SCROLL_STEP
            : 0
      const before = element.scrollTop
      if (step !== 0) element.scrollTop += step
      if (element.scrollTop !== before) update()
    }

    const onMove = (move: globalThis.PointerEvent): void => {
      at = { x: move.clientX, y: move.clientY }
      if (!active) {
        if (Math.hypot(at.x - from.x, at.y - from.y) < THRESHOLD) return
        active = true
        dragged.current = true
        scrolling = setInterval(autoscroll, 30)
      }
      update()
    }
    /** `released`: the pointer is up already. */
    const stop = (released = false): void => {
      // The click of the release follows it at once, and is the last thing the drag swallows.
      const forget = () => {
        window.removeEventListener('pointerup', forget)
        window.removeEventListener('pointercancel', forget)
        setTimeout(() => {
          dragged.current = false
        })
      }
      if (released) {
        forget()
      } else {
        window.addEventListener('pointerup', forget)
        window.addEventListener('pointercancel', forget)
      }
      window.removeEventListener('pointermove', onMove)
      window.removeEventListener('pointerup', onUp)
      window.removeEventListener('pointercancel', onCancel)
      window.removeEventListener('keydown', onKey, true)
      stopWatching()
      stopWatchingScene()
      clearInterval(scrolling)
      noUnfold()
      cancel.current = null
      setDrag(null)
    }
    const onCancel = (): void => stop(true)
    const onUp = (): void => {
      stop(true)
      if (!active || (drop.kind !== 'top' && drop.kind !== 'on')) return
      const parent = drop.kind === 'on' ? drop.parent : null
      void runObjectOp((ops) => ops.setParent(subjects, parent))
    }
    const onKey = (key: KeyboardEvent): void => {
      if (key.key !== 'Escape') return
      // Only the drag ends: the selection stays.
      key.preventDefault()
      key.stopPropagation()
      stop()
    }
    window.addEventListener('pointermove', onMove)
    window.addEventListener('pointerup', onUp)
    window.addEventListener('pointercancel', onCancel)
    window.addEventListener('keydown', onKey, true)
    // Nothing is sent before the release, so entering Play just ends the drag.
    const stopWatching = watch(sessionStore, (state) => {
      if (state.mode !== 'edit') stop()
    })
    // The rows under the pointer are of the scene that was left.
    const stopWatchingScene = watch(sceneStore, (state, previous) => {
      if (state.epoch !== previous.epoch) stop()
    })
    cancel.current = () => stop()
  }

  return { drag, start, dragged }
}
