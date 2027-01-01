import { useState } from 'react'

/**
 * The row the keyboard is on, held by its key so that a list that reloads never changes what Enter
 * takes. `opening` is the row to start on, or -1 for none.
 */
export function useCursor(keys: readonly string[], opening: number) {
  const [held, setHeld] = useState<string | null>(null)
  if (held === null && opening >= 0) setHeld(keys[opening])
  return {
    active: held === null ? opening : keys.indexOf(held),
    move: (index: number) => setHeld(keys[index] ?? null),
    reset: () => setHeld(null),
  }
}
