// How fast an object moves through the world, and the two lines of its tag.

/** Ticks per second are not on the wire. */
export const TICKS_PER_SECOND = 60

const KEPT = 5
const STILL = 0.05

export interface SpeedMeter {
  /** In metres a second, or null before two readings. `subject` starts over when it changes. */
  reading(subject: string, position: readonly [number, number, number], tick: number | null): number | null
}

export function createSpeed(): SpeedMeter {
  let last: { subject: string; position: readonly [number, number, number]; tick: number } | null = null
  let speeds: number[] = []

  const median = () => {
    if (speeds.length === 0) return null
    const sorted = [...speeds].sort((a, b) => a - b)
    const half = sorted.length >> 1
    return sorted.length % 2 ? sorted[half]! : (sorted[half - 1]! + sorted[half]!) / 2
  }

  return {
    reading(subject, position, tick) {
      if (last !== null && last.subject !== subject) {
        last = null
        speeds = []
      }
      if (tick === null) return median()
      // A paused game keeps the last value.
      if (last !== null && tick > last.tick) {
        const moved = Math.hypot(...position.map((v, i) => v - last!.position[i]!))
        speeds = [...speeds, moved / ((tick - last.tick) / TICKS_PER_SECOND)].slice(-KEPT)
      }
      if (last === null || tick !== last.tick) last = { subject, position, tick }
      return median()
    },
  }
}

/** The tag's second line. */
export function tagDetail(clip: string | null, speed: number | null): string {
  const moving = speed !== null && speed >= STILL
  const pace = speed === null ? '' : moving ? `${speed.toFixed(1)} m/s` : 'not moving'
  if (!clip) return pace
  return moving ? `${clip}, ${pace}` : clip
}
