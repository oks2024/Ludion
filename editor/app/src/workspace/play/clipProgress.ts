// The time shown between two readings of a clip. It runs one reading behind and never guesses
// ahead, so that pause, step, slow motion and a stalled engine all show as they are.

import type { AnimationReading } from './readAnimation.ts'

/** After a stall the bar catches up at once instead of crawling over the whole gap. */
const MAX_GLIDE_MS = 400
/** A loop this far from where its rate puts it was started again: a quarter turn, or seconds. */
const STRAY_TURNS = 0.25
const STRAY_SECONDS = 0.15

const wrap = (time: number, length: number) => ((time % length) + length) % length

/** How far the clip moved between two readings, or null where the new time shows at once. */
export function advance(previous: AnimationReading, next: AnimationReading, ticks: number): number | null {
  if (previous.clip !== next.clip || previous.blend !== next.blend || !(next.length > 0)) return null
  const moved = next.seconds - previous.seconds
  if (!next.loops) return moved < 0 ? null : moved
  const within = wrap(moved, next.length)
  const turns = Math.round((next.rate * ticks - within) / next.length)
  const way = within + turns * next.length
  // A loop that was started again: gliding there, either way, would show times the clip never had.
  const stray = Math.abs(way - next.rate * ticks)
  return way < -1e-6 || stray > Math.min(next.length * STRAY_TURNS, STRAY_SECONDS) ? null : way
}

export interface ProgressDeps {
  now(): number
  /** Returns what cancels it. */
  raf(fn: () => void): () => void
}

const browser: ProgressDeps = {
  now: () => performance.now(),
  raf: (fn) => {
    const frame = requestAnimationFrame(fn)
    return () => cancelAnimationFrame(frame)
  },
}

export interface Progress {
  /** `ticks` of the object's clock since the last reading; `at` is when the answer came. */
  reading(animation: AnimationReading | null, ticks: number, at: number): void
  /** Called whenever the shown time changes. */
  watch(fn: () => void): () => void
  time(): number
}

export function createProgress(deps: ProgressDeps = browser): Progress {
  const watchers = new Set<() => void>()
  let last: AnimationReading | null = null
  let lastAt = 0
  let glide = { from: 0, to: 0, start: 0, ms: 0 }
  let cancel: (() => void) | null = null

  /** Unwrapped: may lie below zero or past the length of a loop. */
  const position = () => {
    const done = glide.ms > 0 ? Math.min(1, (deps.now() - glide.start) / glide.ms) : 1
    return done >= 1 ? glide.to : glide.from + (glide.to - glide.from) * done
  }

  const time = () => {
    if (last === null) return 0
    const at = position()
    return at === glide.to || !last.loops || !(last.length > 0) ? at : wrap(at, last.length)
  }

  const notify = () => watchers.forEach((fn) => fn())

  const moving = () => position() !== glide.to

  const run = () => {
    if (cancel !== null || watchers.size === 0 || !moving()) return
    cancel = deps.raf(() => {
      cancel = null
      notify()
      run()
    })
  }

  return {
    reading(animation, ticks, at) {
      const moved = last === null || animation === null ? null : advance(last, animation, ticks)
      const to = animation?.seconds ?? 0
      const behind = moved === null ? 0 : glide.to - position() + moved
      const ms = Math.min(MAX_GLIDE_MS, at - lastAt)
      glide = { from: to - behind, to, start: deps.now(), ms: behind === 0 ? 0 : ms }
      last = animation
      lastAt = at
      notify()
      run()
    },
    watch(fn) {
      watchers.add(fn)
      run()
      return () => {
        watchers.delete(fn)
        if (watchers.size > 0) return
        cancel?.()
        cancel = null
      }
    },
    time,
  }
}
