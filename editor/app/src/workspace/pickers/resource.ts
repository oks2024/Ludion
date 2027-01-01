// One value that is loaded while somebody shows it, kept afterwards, and loaded again when told.

export interface Loaded<T> {
  readonly value?: T
  readonly error?: string
}

export interface Resource<T> {
  /** The same object until something changes. */
  get(): Loaded<T>
  watch(listener: () => void): () => void
  reload(): void
  /** Loads again if somebody is watching, else forgets. */
  invalidate(): void
}

const AGAIN_MS = 500
const LONGEST_MS = 10_000

/** `unfinished`: the value is asked for again shortly. */
export function createResource<T>(
  load: () => Promise<T>,
  unfinished: (value: T) => boolean = () => false,
): Resource<T> {
  let state: Loaded<T> = {}
  let ticket = 0
  let fresh = false
  let timer: ReturnType<typeof setTimeout> | undefined
  /** The pause before a failed poll is tried again. */
  let pause = AGAIN_MS
  const listeners = new Set<() => void>()
  const set = (next: Loaded<T>) => {
    state = next
    for (const listener of listeners) listener()
  }
  const reload = () => {
    const run = ++ticket
    fresh = true
    clearTimeout(timer)
    load().then(
      (value) => {
        if (run !== ticket) return
        pause = AGAIN_MS
        set({ value })
        if (unfinished(value) && listeners.size > 0) timer = setTimeout(reload, AGAIN_MS)
      },
      (error: unknown) => {
        if (run !== ticket) return
        fresh = false
        set({ value: state.value, error: error instanceof Error ? error.message : String(error) })
        if (state.value !== undefined && unfinished(state.value) && listeners.size > 0) {
          timer = setTimeout(reload, pause)
          pause = Math.min(LONGEST_MS, pause * 2)
        }
      },
    )
  }
  return {
    get: () => state,
    reload,
    watch: (listener) => {
      listeners.add(listener)
      const stale = state.value !== undefined && unfinished(state.value)
      if (listeners.size === 1 && (!fresh || stale)) reload()
      return () => {
        listeners.delete(listener)
        if (listeners.size === 0) clearTimeout(timer)
      }
    },
    invalidate: () => {
      if (listeners.size > 0) {
        reload()
        return
      }
      ticket += 1
      fresh = false
      state = {}
    },
  }
}
