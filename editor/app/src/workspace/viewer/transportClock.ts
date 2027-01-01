// The time behind a transport bar. A clock driven by an engine implements the same interface.

export interface TransportState {
  playing: boolean
  time: number
  /** Null for an effect that never ends. */
  length: number | null
  speed: number
  /** One frame, in seconds. */
  step: number
}

export interface TransportClock {
  getState(): TransportState
  watch(fn: () => void): () => void
  play(): void
  pause(): void
  stepBy(steps: number): void
  seek(time: number): void
  setSpeed(speed: number): void
}

export const SPEEDS = [0.1, 0.25, 0.5, 1, 2]

/** The most one advance adds: a window that was hidden or stalled does not jump ahead. */
const MAX_ADVANCE_MS = 100

/** Keeps a time that sits on a frame boundary from rounding down into the frame before. */
const EPSILON = 1e-6

export function frameAt(time: number, step: number, count: number): number {
  if (count <= 0 || step <= 0) return 0
  return Math.min(count - 1, Math.max(0, Math.floor(time / step + EPSILON)))
}

export interface LocalClockOptions {
  length: number
  step: number
  loops: boolean
  /** Milliseconds. */
  now?: () => number
  raf?: { request(fn: () => void): number; cancel(handle: number): void }
}

const windowFrames = {
  request: (fn: () => void) => requestAnimationFrame(fn),
  cancel: (handle: number) => cancelAnimationFrame(handle),
}

export function createLocalClock({
  length,
  step,
  loops,
  now = () => performance.now(),
  raf = windowFrames,
}: LocalClockOptions): TransportClock & {
  setRange(length: number, step: number, loops: boolean): void
} {
  let state: TransportState = { playing: false, time: 0, length, step, speed: 1 }
  let looping = loops
  const listeners = new Set<() => void>()
  let frame: number | null = null
  /** When the time was last brought up to date; null while time stands still. */
  let last: number | null = null

  /** The state with the time that has passed since `last` added. */
  const advanced = (): TransportState => {
    if (last === null) return state
    const at = now()
    let time = state.time + (Math.min(at - last, MAX_ADVANCE_MS) / 1000) * state.speed
    last = at
    let playing = state.playing
    if (time >= length) {
      if (looping) {
        time = length > 0 ? time % length : 0
      } else {
        time = length
        playing = false
      }
    }
    return { ...state, time, playing }
  }

  const schedule = (): void => {
    const run = state.playing && listeners.size > 0
    if (run) {
      last ??= now()
      frame ??= raf.request(tick)
    } else {
      last = null
      if (frame !== null) raf.cancel(frame)
      frame = null
    }
  }

  const commit = (next: TransportState): void => {
    const changed = (Object.keys(next) as (keyof TransportState)[]).some(
      (key) => next[key] !== state[key],
    )
    state = next
    schedule()
    if (changed) for (const fn of [...listeners]) fn()
  }

  function tick(): void {
    frame = null
    commit(advanced())
  }

  const clamp = (time: number): number => Math.min(length, Math.max(0, time))

  return {
    getState: () => state,
    watch(fn) {
      listeners.add(fn)
      schedule()
      return () => {
        listeners.delete(fn)
        schedule()
      }
    },
    play() {
      const time = !looping && state.time >= length ? 0 : state.time
      commit({ ...state, time, playing: true })
    },
    pause() {
      commit({ ...advanced(), playing: false })
    },
    stepBy(steps) {
      const at = advanced()
      const index = Math.floor(at.time / step + EPSILON) + steps
      const count = Math.ceil(length / step - EPSILON)
      const time =
        looping && count > 0 ? (((index % count) + count) % count) * step : clamp(index * step)
      commit({ ...at, time, playing: false })
    },
    seek(time) {
      const at = advanced()
      commit({ ...at, time: clamp(time) })
    },
    setSpeed(speed) {
      commit({ ...advanced(), speed })
    },
    setRange(nextLength, nextStep, nextLoops) {
      const at = advanced()
      length = nextLength
      step = nextStep
      looping = nextLoops
      commit({ ...at, length, step, time: clamp(at.time) })
    },
  }
}
