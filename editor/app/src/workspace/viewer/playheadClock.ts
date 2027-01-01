// Shows a clip on a stage at whatever time the transport says. The engine stays paused, also during
// play: this clock keeps the time and writes it to the object's `Playhead`.
//
// Only for a stage. On an object of a game these writes would be real edits: unsaved work that a
// save would put in the scene file.

import { componentSet, entityRef } from '../../protocol/commands.ts'
import type { Command } from '@ludion/protocol'
import { createLocalClock, type LocalClockOptions, type TransportClock } from './transportClock.ts'

export interface PlayheadClockOptions extends LocalClockOptions {
  call(command: Command): Promise<unknown>
  entity: { readonly index: number; readonly generation: number }
  clip: string
  /** Clip seconds per tick of the engine. */
  rate?: number
  onError(error: unknown): void
}

export interface PlayheadClock extends TransportClock {
  /** Pauses the engine and puts the object on this clock. A failure goes to `onError`. */
  start(): Promise<void>
  dispose(): void
}

/** A loop shows its first pose at its length, so its last pose is read this much before. */
const LOOP_END_SECONDS = 1e-4

export function createPlayheadClock({
  call,
  entity,
  clip,
  rate = 1 / 60,
  onError,
  ...options
}: PlayheadClockOptions): PlayheadClock {
  const local = createLocalClock(options)
  const { length, loops } = options
  let ready = false
  let dead = false
  let failed = false
  let writing = false
  let starting: Promise<void> | null = null
  /** Play was asked for before the engine was ready. */
  let wantsPlay = false
  /** The newest value to show, and the last one the engine took. */
  let wanted: number | null = null
  let written: number | null = null

  const position = (): number => {
    const { time } = local.getState()
    return (loops && time >= length ? length - LOOP_END_SECONDS : time) / rate
  }

  const flush = async (): Promise<void> => {
    if (writing) return
    writing = true
    while (!dead && wanted !== null && wanted !== written) {
      const at = wanted
      try {
        await call(componentSet(entity, 'Playhead', { at }))
        written = at
      } catch (error) {
        if (dead) break
        failed = true
        wanted = null
        local.pause()
        onError(error)
      }
    }
    writing = false
  }

  const push = (): void => {
    if (!ready || dead || failed) return
    wanted = position()
    void flush()
  }

  const again = (run: () => void): void => {
    failed = false
    run()
    push()
  }

  const begin = async (): Promise<void> => {
    ready = false
    wanted = null
    written = null
    try {
      await call({ method: 'sim.pause' })
      if (dead) return
      await call(componentSet(entity, 'Playhead', { at: 0 }))
      if (dead) return
      written = 0
      await call(
        componentSet(entity, 'Animation', {
          clip,
          started: 0,
          speed: 1,
          hold: 1,
          clock: { playhead: entityRef(entity) },
        }),
      )
      if (dead) return
      ready = true
      failed = false
      if (wantsPlay) local.play()
      wantsPlay = false
      push()
    } catch (error) {
      wantsPlay = false
      if (dead) return
      local.pause()
      onError(error)
    }
  }

  const start = (): Promise<void> => {
    if (dead) return Promise.resolve()
    starting ??= begin().finally(() => (starting = null))
    return starting
  }

  return {
    getState: local.getState,
    watch(fn) {
      if (dead) return () => {}
      return local.watch(() => {
        push()
        fn()
      })
    },
    play() {
      if (dead) return
      if (ready) {
        again(() => local.play())
        return
      }
      // The bar shows Pause only once the picture can move.
      wantsPlay = true
      void start()
    },
    seek(time) {
      if (!dead) again(() => local.seek(time))
    },
    stepBy(steps) {
      if (dead) return
      wantsPlay = false
      again(() => local.stepBy(steps))
    },
    pause() {
      if (dead) return
      wantsPlay = false
      local.pause()
      push()
    },
    setSpeed(speed) {
      if (dead) return
      local.setSpeed(speed)
      push()
    },
    start,
    dispose() {
      dead = true
      local.pause()
    },
  }
}
