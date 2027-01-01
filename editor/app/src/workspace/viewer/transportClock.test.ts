import { describe, expect, it } from 'vitest'
import { createLocalClock, frameAt } from './transportClock.ts'

function setup(loops = true) {
  let at = 0
  let next = 1
  const frames = new Map<number, () => void>()
  const clock = createLocalClock({
    length: 1,
    step: 0.25,
    loops,
    now: () => at,
    raf: {
      request: (fn) => {
        frames.set(next, fn)
        return next++
      },
      cancel: (handle) => void frames.delete(handle),
    },
  })
  return {
    clock,
    frames,
    /** Time passes, then the pending animation frame runs. */
    run(ms: number) {
      at += ms
      const due = [...frames.values()]
      frames.clear()
      for (const fn of due) fn()
    },
    pass(ms: number) {
      at += ms
    },
    /** As `run`, in frames short enough to count in full. */
    play(ms: number) {
      for (let left = ms; left > 0; left -= 100) this.run(Math.min(left, 100))
    },
  }
}

describe('local clock', () => {
  it('asks for frames only while it plays and somebody watches', () => {
    const t = setup()
    t.clock.play()
    expect(t.frames.size).toBe(0)
    const off = t.clock.watch(() => {})
    expect(t.frames.size).toBe(1)
    off()
    expect(t.frames.size).toBe(0)
    t.clock.watch(() => {})
    t.clock.pause()
    expect(t.frames.size).toBe(0)
  })

  it('goes on from where it was after a pause in watching', () => {
    const t = setup()
    const off = t.clock.watch(() => {})
    t.clock.play()
    t.run(100)
    off()
    t.pass(5000)
    t.clock.watch(() => {})
    t.run(100)
    expect(t.clock.getState().time).toBeCloseTo(0.2)
  })

  it('wraps when it loops', () => {
    const t = setup()
    t.clock.watch(() => {})
    t.clock.play()
    t.play(1250)
    expect(t.clock.getState().time).toBeCloseTo(0.25)
    expect(t.clock.getState().playing).toBe(true)
  })

  it('does not jump ahead after a frame that was long in coming', () => {
    const t = setup()
    t.clock.watch(() => {})
    t.clock.play()
    t.run(60_000)
    expect(t.clock.getState().time).toBeCloseTo(0.1)
    t.clock.setSpeed(2)
    t.run(60_000)
    expect(t.clock.getState().time).toBeCloseTo(0.3)
  })

  it('stops at the end when it does not loop, and play starts again', () => {
    const t = setup(false)
    t.clock.watch(() => {})
    t.clock.play()
    t.play(3000)
    expect(t.clock.getState()).toMatchObject({ time: 1, playing: false })
    expect(t.frames.size).toBe(0)
    t.clock.play()
    expect(t.clock.getState()).toMatchObject({ time: 0, playing: true })
  })

  it('steps by frames, pausing', () => {
    const t = setup()
    t.clock.watch(() => {})
    t.clock.play()
    t.play(300)
    t.clock.stepBy(1)
    expect(t.clock.getState()).toMatchObject({ time: 0.5, playing: false })
    t.clock.stepBy(2)
    expect(t.clock.getState().time).toBe(0)
    t.clock.stepBy(-1)
    expect(t.clock.getState().time).toBe(0.75)
  })

  it('stays at the end when a step passes it and it does not loop', () => {
    const t = setup(false)
    t.clock.stepBy(9)
    expect(t.clock.getState().time).toBe(1)
  })

  it('clamps a seek', () => {
    const t = setup()
    t.clock.seek(7)
    expect(t.clock.getState().time).toBe(1)
    t.clock.seek(-1)
    expect(t.clock.getState().time).toBe(0)
  })

  it('changes speed without moving the time', () => {
    const t = setup()
    t.clock.watch(() => {})
    t.clock.play()
    t.play(200)
    t.clock.setSpeed(0.5)
    expect(t.clock.getState().time).toBeCloseTo(0.2)
    t.play(200)
    expect(t.clock.getState().time).toBeCloseTo(0.3)
  })

  it('takes a new range', () => {
    const t = setup()
    t.clock.seek(1)
    t.clock.setRange(0.5, 0.1, false)
    expect(t.clock.getState()).toMatchObject({ length: 0.5, step: 0.1, time: 0.5 })
  })

  it('finds the frame of a time', () => {
    expect(frameAt(0, 0.25, 4)).toBe(0)
    expect(frameAt(3 * (1 / 12), 1 / 12, 8)).toBe(3)
    expect(frameAt(1, 0.25, 4)).toBe(3)
  })
})
