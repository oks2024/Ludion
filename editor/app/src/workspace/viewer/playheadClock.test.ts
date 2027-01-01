import type { Command } from '@ludion/protocol'
import { describe, expect, it, vi } from 'vitest'
import { createPlayheadClock } from './playheadClock.ts'

const settle = () => new Promise((done) => setTimeout(done, 0))

function setup() {
  const sent: Command[] = []
  let hold: (() => void) | null = null
  let slow = false
  let failing = false
  let frame: (() => void) | null = null
  let requested = 0
  let at = 0
  const onError = vi.fn()
  const clock = createPlayheadClock({
    call: (command) => {
      sent.push(command)
      if (failing) return Promise.reject(new Error('no'))
      if (!slow) return Promise.resolve()
      return new Promise<void>((done) => (hold = done))
    },
    entity: { index: 3, generation: 0 },
    clip: 'walk',
    length: 1,
    step: 0.25,
    loops: true,
    onError,
    now: () => at,
    raf: {
      request: (fn) => {
        frame = fn
        requested++
        return 1
      },
      cancel: () => {
        frame = null
      },
    },
  })
  return {
    clock,
    sent,
    onError,
    /** The `Playhead.at` values written so far. */
    positions: () =>
      sent.flatMap((c) =>
        c.method === 'component.set' && c.params.component === 'Playhead'
          ? [(c.params.value as unknown as { at: number }).at]
          : [],
      ),
    slow: () => (slow = true),
    release: async () => {
      slow = false
      hold?.()
      await settle()
    },
    fail: (on: boolean) => (failing = on),
    requested: () => requested,
    run(ms: number) {
      for (let left = ms; left > 0; left -= 100) {
        at += Math.min(left, 100)
        frame?.()
      }
    },
  }
}

describe('playhead clock', () => {
  it('pauses, then gives the object a playhead and the clip', async () => {
    const t = setup()
    await t.clock.start()
    expect(t.sent.map((c) => (c.method === 'component.set' ? c.params.component : c.method))).toEqual(
      ['sim.pause', 'Playhead', 'Animation'],
    )
    expect(t.sent[2]).toMatchObject({
      params: {
        value: { clip: 'walk', started: 0, speed: 1, hold: 1, clock: { playhead: { index: 3 } } },
      },
    })
  })

  it('keeps only the newest value while a write runs', async () => {
    const t = setup()
    await t.clock.start()
    t.slow()
    t.clock.seek(0.1)
    t.clock.seek(0.2)
    t.clock.seek(0.3)
    t.clock.seek(0.5)
    await t.release()
    expect(t.positions()).toEqual([0, 0.1 * 60, 0.5 * 60])
  })

  it('writes while it plays', async () => {
    const t = setup()
    await t.clock.start()
    t.clock.watch(() => {})
    t.clock.play()
    t.run(250)
    await settle()
    expect(t.positions().at(-1)).toBeCloseTo(15)
  })

  it('shows the last pose at the end of a loop', async () => {
    const t = setup()
    await t.clock.start()
    t.clock.seek(1)
    await settle()
    const last = t.positions().at(-1)!
    expect(last).toBeLessThan(60)
    expect(last).toBeCloseTo(60, 1)
  })

  it('pauses on a failed write, reports it once and tries again', async () => {
    const t = setup()
    await t.clock.start()
    t.clock.watch(() => {})
    t.clock.play()
    t.fail(true)
    t.run(250)
    await settle()
    expect(t.clock.getState().playing).toBe(false)
    expect(t.onError).toHaveBeenCalledOnce()
    t.fail(false)
    t.clock.seek(0.5)
    await settle()
    expect(t.positions().at(-1)).toBe(30)
  })

  it('writes nothing after dispose', async () => {
    const t = setup()
    await t.clock.start()
    t.clock.dispose()
    t.clock.seek(0.5)
    t.clock.play()
    await settle()
    expect(t.positions()).toEqual([0])
  })

  it('does nothing at all after dispose', async () => {
    const t = setup()
    await t.clock.start()
    t.clock.watch(() => {})
    t.clock.dispose()
    t.clock.watch(() => {})
    t.clock.play()
    t.clock.seek(0.5)
    t.clock.stepBy(1)
    t.clock.setSpeed(2)
    await t.clock.start()
    expect(t.requested()).toBe(0)
    expect(t.clock.getState()).toMatchObject({ playing: false, time: 0, speed: 1 })
    expect(t.sent).toHaveLength(3)
  })

  it('reports a failed start once, however often it was asked for', async () => {
    const t = setup()
    t.fail(true)
    const first = t.clock.start()
    const second = t.clock.start()
    t.clock.play()
    await expect(Promise.all([first, second])).resolves.toBeDefined()
    expect(t.onError).toHaveBeenCalledOnce()
    expect(t.sent).toHaveLength(1)
    expect(t.clock.getState().playing).toBe(false)
  })

  it('starts the engine on play, and plays only once it is ready', async () => {
    const t = setup()
    t.fail(true)
    await t.clock.start()
    t.fail(false)
    t.slow()
    t.clock.watch(() => {})
    t.clock.play()
    expect(t.clock.getState().playing).toBe(false)
    await t.release()
    expect(t.clock.getState().playing).toBe(true)
    t.run(250)
    await settle()
    expect(t.positions().at(-1)).toBeCloseTo(15)
  })

  it.each(['pause', 'dispose'] as const)('takes the play back on %s', async (take) => {
    const t = setup()
    t.slow()
    t.clock.play()
    t.clock[take]()
    await t.release()
    expect(t.clock.getState().playing).toBe(false)
  })

  it('writes the time it was moved to while it was not ready', async () => {
    const t = setup()
    t.clock.seek(0.25)
    t.clock.stepBy(1)
    expect(t.sent).toEqual([])
    await t.clock.start()
    await settle()
    expect(t.positions()).toEqual([0, 30])
  })

  it('forgets what the engine took before a new start', async () => {
    const t = setup()
    await t.clock.start()
    t.clock.seek(0.5)
    await settle()
    await t.clock.start()
    await settle()
    expect(t.positions()).toEqual([0, 30, 0, 30])
  })
})
