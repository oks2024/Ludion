import { describe, expect, it } from 'vitest'
import { advance, createProgress } from './clipProgress.ts'
import type { AnimationReading } from './readAnimation.ts'

const clip = (seconds: number, over: Partial<AnimationReading> = {}): AnimationReading => ({
  clip: 'walk',
  seconds,
  length: 1,
  loops: true,
  speed: 1,
  rate: 1 / 60,
  layers: [],
  ...over,
})

/** A progress on a clock the test moves, 10 ms to a frame. */
function rig() {
  let now = 0
  let queued: (() => void) | null = null
  const seen: number[] = []
  const progress = createProgress({
    now: () => now,
    raf: (fn) => {
      queued = fn
      return () => void (queued = null)
    },
  })
  const stop = progress.watch(() => seen.push(progress.time()))
  return {
    progress,
    seen,
    stop,
    asking: () => queued !== null,
    send: (animation: AnimationReading, ticks: number) => progress.reading(animation, ticks, now),
    pass(ms: number) {
      for (let left = ms; left > 0; left -= 10) {
        now += Math.min(10, left)
        const frame = queued as (() => void) | null
        queued = null
        frame?.()
      }
    },
  }
}

describe('advance', () => {
  it('counts the whole turns a loop made', () => {
    expect(advance(clip(0), clip(0.25, { rate: 1 / 60 }), 75)).toBeCloseTo(1.25)
    expect(advance(clip(0.9), clip(0), 6)).toBeCloseTo(0.1)
    expect(advance(clip(0.01, { length: 0.05 }), clip(0.01, { length: 0.05 }), 6)).toBeCloseTo(0.1)
  })

  it('says nothing where a loop strays from its rate', () => {
    expect(advance(clip(0.8), clip(0.1), 6)).toBeNull()
    expect(advance(clip(5, { length: 10 }), clip(5.5, { length: 10 }), 6)).toBeNull()
    expect(advance(clip(5, { length: 10 }), clip(5.2, { length: 10 }), 6)).toBeCloseTo(0.2)
  })

  it('says nothing where the time jumped', () => {
    expect(advance(clip(0.5), clip(0.1, { clip: 'wave' }), 6)).toBeNull()
    expect(advance(clip(0.5, { loops: false }), clip(0.1, { loops: false }), 6)).toBeNull()
    expect(advance(clip(0), clip(0, { length: 0 }), 6)).toBeNull()
  })
})

describe('createProgress', () => {
  it('ends exactly on the last reading when the game pauses, and then asks for no frames', () => {
    const r = rig()
    r.send(clip(0), 0)
    r.pass(100)
    r.send(clip(0.1), 6)
    r.pass(50)
    expect(r.progress.time()).toBeCloseTo(0.05)
    r.pass(50)
    r.send(clip(0.1), 0)
    r.pass(200)
    expect(r.progress.time()).toBe(0.1)
    expect(r.asking()).toBe(false)
  })

  it('moves a tenth as fast in slow motion', () => {
    const r = rig()
    r.send(clip(0), 0)
    for (let i = 1; i <= 10; i++) {
      r.pass(100)
      r.send(clip(i * 0.01), 0.6)
    }
    r.pass(100)
    expect(r.progress.time()).toBe(0.1)
    expect(Math.max(...r.seen)).toBeLessThanOrEqual(0.1 + 1e-9)
  })

  it('passes the end of a loop once', () => {
    const r = rig()
    r.send(clip(0.9), 0)
    r.pass(100)
    r.send(clip(0.1), 12)
    r.pass(100)
    const falls = r.seen.slice(2).filter((time, i) => time < r.seen[i + 1]!)
    expect(falls).toHaveLength(1)
    expect(r.progress.time()).toBe(0.1)
  })

  it('follows a clip of 0.05 s', () => {
    const r = rig()
    const short = (seconds: number) => clip(seconds, { length: 0.05 })
    r.send(short(0.01), 0)
    r.pass(100)
    r.send(short(0.03), 7.2)
    r.pass(100)
    expect(r.progress.time()).toBe(0.03)
    expect(r.seen.every((time) => time >= 0 && time < 0.05)).toBe(true)
  })

  it('shows a loop that was started again at once', () => {
    const r = rig()
    r.send(clip(0.8), 0)
    r.pass(100)
    r.seen.length = 0
    r.send(clip(0.5), 6)
    r.pass(200)
    expect(new Set(r.seen)).toEqual(new Set([0.5]))
    expect(r.asking()).toBe(false)
  })

  it('stops at the end of a clip that does not loop', () => {
    const r = rig()
    const shot = (seconds: number) => clip(seconds, { loops: false })
    r.send(shot(0.95), 0)
    r.pass(100)
    r.send(shot(1), 6)
    r.pass(100)
    r.send(shot(1), 6)
    r.pass(100)
    expect(r.progress.time()).toBe(1)
    expect(r.asking()).toBe(false)
  })

  it('shows another clip at once', () => {
    const r = rig()
    r.send(clip(0.5), 0)
    r.pass(100)
    r.send(clip(0.2, { clip: 'wave' }), 6)
    expect(r.progress.time()).toBe(0.2)
    expect(r.asking()).toBe(false)
  })

  it('catches up quickly after two seconds without an answer', () => {
    const r = rig()
    r.send(clip(0), 0)
    r.pass(2000)
    r.send(clip(0), 120)
    r.pass(400)
    expect(r.progress.time()).toBe(0)
    expect(r.asking()).toBe(false)
  })

  it('never falls except at a wrap, over 200 readings with jitter', () => {
    const r = rig()
    let seconds = 0
    r.send(clip(0), 0)
    for (let i = 0; i < 200; i++) {
      r.pass(70 + ((i * 37) % 60))
      const ticks = 4 + (i % 5)
      seconds = (seconds + ticks / 60) % 1
      r.send(clip(seconds), ticks)
    }
    r.pass(400)
    for (let i = 1; i < r.seen.length; i++) {
      const fell = r.seen[i - 1]! - r.seen[i]!
      if (fell > 1e-9) expect(fell).toBeGreaterThan(0.5)
    }
    expect(r.progress.time()).toBeCloseTo(seconds)
  })

  it('asks for no frames while nobody watches', () => {
    const r = rig()
    r.stop()
    r.send(clip(0), 0)
    r.pass(100)
    r.send(clip(0.1), 6)
    expect(r.asking()).toBe(false)
  })
})
