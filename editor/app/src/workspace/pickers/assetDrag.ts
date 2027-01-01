// The one drag of an asset, by pointer events (the packaged app has no HTML drag and drop). Kept
// outside React so that panels, fields and the 3D view share it.

import { createStore } from 'zustand/vanilla'
import type { AssetRef } from '../assets.ts'
import styles from './assetDrag.module.css'

export interface DragPoint {
  readonly x: number
  readonly y: number
}

export interface DropHandlers {
  /** Why this target does not take the asset, or null when it does. */
  refusal(asset: AssetRef): string | null
  drop(asset: AssetRef, point: DragPoint): void
}

export interface AssetDragState {
  /** The dragged asset; null when nothing is dragged. */
  readonly asset: AssetRef | null
  /** The target under the pointer. */
  readonly over: Element | null
  readonly refusal: string | null
}

const IDLE: AssetDragState = { asset: null, over: null, refusal: null }
const THRESHOLD = 4

export const assetDragStore = createStore<AssetDragState>()(() => IDLE)

const targets = new WeakMap<Element, DropHandlers>()

export function registerDropTarget(element: Element, handlers: DropHandlers): () => void {
  targets.set(element, handlers)
  return () => {
    if (targets.get(element) === handlers) targets.delete(element)
  }
}

let stop: (() => void) | null = null

export function cancelAssetDrag(): void {
  stop?.()
}

function targetAt(node: EventTarget | null): Element | null {
  let element = node instanceof Element ? node : null
  while (element && !targets.has(element)) element = element.parentElement
  return element
}

/** The click the browser sends after a drag is not a click. */
function swallowClick(): void {
  const swallow = (event: Event) => {
    event.preventDefault()
    event.stopPropagation()
  }
  window.addEventListener('click', swallow, { capture: true, once: true })
  setTimeout(() => window.removeEventListener('click', swallow, { capture: true }), 0)
}

let forget: (() => void) | null = null

/** After Escape the button is still down: the click to swallow comes when it is let go. */
function swallowOnRelease(pointerId: number): void {
  const types = ['pointerup', 'pointermove', 'pointerdown', 'pointercancel'] as const
  const watch = (event: PointerEvent) => {
    if (event.pointerId !== pointerId) return
    if (event.type === 'pointermove' && event.buttons !== 0) return
    forget?.()
    if (event.type === 'pointerup') swallowClick()
  }
  forget = () => {
    forget = null
    for (const type of types) window.removeEventListener(type, watch, true)
  }
  for (const type of types) window.addEventListener(type, watch, true)
}

/** Call from `onPointerDown`. Nothing shows until the pointer has moved a few pixels. */
export function beginAssetDrag(
  asset: AssetRef,
  start: { button: number; pointerId: number; clientX: number; clientY: number },
): void {
  if (start.button !== 0) return
  cancelAssetDrag()
  forget?.()
  let ghost: HTMLElement | null = null
  const userSelect = document.body.style.userSelect
  const end = () => {
    window.removeEventListener('pointermove', onMove)
    window.removeEventListener('pointerup', onUp)
    window.removeEventListener('pointercancel', onCancel)
    window.removeEventListener('keydown', onKey, true)
    stop = null
    ghost?.remove()
    document.body.style.userSelect = userSelect
    assetDragStore.setState(IDLE, true)
  }
  const onMove = (event: PointerEvent) => {
    if (event.pointerId !== start.pointerId) return
    // The release was missed, so where the asset was meant to go is not known.
    if (event.buttons === 0) {
      end()
      return
    }
    const { clientX: x, clientY: y } = event
    if (!ghost) {
      if (Math.hypot(x - start.clientX, y - start.clientY) < THRESHOLD) return
      ghost = document.body.appendChild(document.createElement('div'))
      ghost.className = `ws ${styles.ghost}`
      ghost.dataset.assetGhost = ''
      document.body.style.userSelect = 'none'
      window.getSelection()?.removeAllRanges()
    }
    const over = targetAt(event.target)
    const refusal = over ? targets.get(over)!.refusal(asset) : null
    ghost.style.transform = `translate(${x + 12}px, ${y + 12}px)`
    ghost.textContent = refusal ? `${asset.name}: ${refusal}` : asset.name
    ghost.dataset.refused = String(refusal !== null)
    assetDragStore.setState({ asset, over, refusal }, true)
  }
  const onUp = (event: PointerEvent) => {
    if (event.pointerId !== start.pointerId) return
    const dragged = ghost !== null
    const over = targetAt(event.target)
    end()
    if (!dragged) return
    swallowClick()
    const handlers = over ? targets.get(over) : undefined
    if (handlers && handlers.refusal(asset) === null) {
      handlers.drop(asset, { x: event.clientX, y: event.clientY })
    }
  }
  const onCancel = (event: PointerEvent) => {
    if (event.pointerId === start.pointerId) end()
  }
  const onKey = (event: KeyboardEvent) => {
    if (event.key !== 'Escape') return
    // The Escape ends the drag and nothing else.
    event.preventDefault()
    event.stopPropagation()
    if (ghost) swallowOnRelease(start.pointerId)
    end()
  }
  window.addEventListener('pointermove', onMove)
  window.addEventListener('pointerup', onUp)
  window.addEventListener('pointercancel', onCancel)
  window.addEventListener('keydown', onKey, true)
  stop = end
}
