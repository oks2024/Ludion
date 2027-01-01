import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createResource } from './resource.ts'

beforeEach(() => vi.useFakeTimers())
afterEach(() => vi.useRealTimers())

describe('createResource', () => {
  it('tries a failed poll again, ever later but within 10 s', async () => {
    const at: number[] = []
    let working = true
    const resource = createResource(
      async () => {
        at.push(Date.now())
        if (!working) throw new Error('busy')
        working = false
        return { complete: false }
      },
      (value) => !value.complete,
    )
    const stop = resource.watch(() => {})
    await vi.advanceTimersByTimeAsync(60_000)
    const pauses = at.slice(1).map((time, i) => time - at[i])
    expect(pauses.slice(0, 8)).toEqual([500, 500, 1000, 2000, 4000, 8000, 10_000, 10_000])
    expect(resource.get()).toEqual({ value: { complete: false }, error: 'busy' })
    // One good answer, then it fails again: the first poll after it resets the pause.
    working = true
    await vi.advanceTimersByTimeAsync(10_000 - ((Date.now() - at.at(-1)!) % 10_000))
    expect(resource.get().error).toBeUndefined()
    stop()
    const calls = at.length
    await vi.advanceTimersByTimeAsync(60_000)
    expect(at).toHaveLength(calls)
  })
})
