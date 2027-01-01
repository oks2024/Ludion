// One edit of a value: a drag, a held arrow key, a colour pick. It keeps the callbacks it began
// with, so it lands on what it began on whatever the control shows by the time it ends, and it
// ends once.

export interface Edit<T> {
  value: T
  onPreview?: (value: T) => void
  onCommit: (value: T) => void
}

export interface Gesture<T> {
  readonly start: T
  readonly current: T
  move(next: T): void
  /** Commits where the edit stands, unless it is back where it started. */
  commit(): void
  /** Shows the starting value again and commits nothing. */
  revert(): void
}

export function beginGesture<T>({ value, onPreview, onCommit }: Edit<T>): Gesture<T> {
  let current = value
  let over = false
  const end = () => {
    const first = !over
    over = true
    return first && current !== value
  }
  return {
    start: value,
    get current() {
      return current
    },
    move(next) {
      if (over || next === current) return
      current = next
      onPreview?.(next)
    },
    commit() {
      if (end()) onCommit(current)
    },
    revert() {
      if (end()) onPreview?.(value)
    },
  }
}
