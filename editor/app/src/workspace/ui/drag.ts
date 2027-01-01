export interface DragHandlers {
  move: (event: PointerEvent) => void
  /** The button was let go, even where no `pointerup` arrived. */
  release: () => void
  /** Escape, or the pointer was taken away. */
  cancel: () => void
}

/** Follows the pointer on the window until the drag ends. Returns the call that stops following. */
export function followPointer({ move, release, cancel }: DragHandlers): () => void {
  const onMove = (event: PointerEvent) => {
    if (event.buttons === 0) end(release)
    else move(event)
  }
  const onUp = () => end(release)
  const onCancel = () => end(cancel)
  const onKey = (event: KeyboardEvent) => {
    if (event.key !== 'Escape') return
    // The Escape ends the drag and nothing else: a dialog around the control stays.
    event.preventDefault()
    event.stopPropagation()
    end(cancel)
  }
  const stop = () => {
    window.removeEventListener('pointermove', onMove)
    window.removeEventListener('pointerup', onUp)
    window.removeEventListener('pointercancel', onCancel)
    window.removeEventListener('keydown', onKey, true)
  }
  const end = (then: () => void) => {
    stop()
    then()
  }
  window.addEventListener('pointermove', onMove)
  window.addEventListener('pointerup', onUp)
  window.addEventListener('pointercancel', onCancel)
  window.addEventListener('keydown', onKey, true)
  return stop
}
