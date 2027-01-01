import { describe, expect, it } from 'vitest'
// @ts-expect-error a script that node runs, without types
import { verdict } from './watchCost.mjs'

const limits = { ticksPercent: 2, frameMs: 0.2 }
const off = { ticks: [1000, 1002, 998, 1000], frame: [4, 4.02] }
const of = (ticks: number[], frame: number[]) => verdict(off, { ticks, frame }, limits).result

describe('verdict', () => {
  it('passes an even run', () => {
    expect(of([995, 997, 993, 995], [4.05, 4.06])).toBe('PASS')
  })

  it('has no result where the watched blocks disagree', () => {
    expect(of([995, 960, 993, 995], [4.05, 4.06])).toBe('NO RESULT')
    expect(of([995, 997, 993, 995], [4.05, 4.3])).toBe('NO RESULT')
  })

  it('has no result where the watch seems to speed the game up', () => {
    expect(of([1030, 1031, 1029, 1030], [4, 4.01])).toBe('NO RESULT')
    expect(of([1000, 1000, 1000, 1000], [3.8, 3.81])).toBe('NO RESULT')
  })

  it('fails a cost over a limit', () => {
    expect(of([950, 951, 949, 950], [4, 4.01])).toBe('FAIL')
    expect(of([1000, 1000, 1000, 1000], [4.4, 4.41])).toBe('FAIL')
  })
})
