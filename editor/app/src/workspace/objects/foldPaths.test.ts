import { describe, expect, it } from 'vitest'
import { foldKeys, foldPaths } from './foldPaths.ts'
import { link, row } from './testRows.ts'

const scene = (from: number) => [
  row(from, 'box'),
  row(from + 1, 'lid', from),
  row(from + 2, 'box'),
  row(from + 3, 'lid', from + 2),
  row(from + 4, 'a/b #2'),
  row(from + 5, 'stall/stall', null, link(from + 5, 'stall')),
  row(from + 6, 'stall/awning', from + 5, link(from + 5, 'stall/awning')),
]

describe('fold paths', () => {
  it('finds the same rows again under new ids, siblings of one name apart', () => {
    const stored = foldPaths(scene(0), new Set(['2:0', '4:0', 'inst:5:0']))
    expect(stored).toEqual(['box#2', 'a%2Fb%20%232', '@stall'])
    expect([...foldKeys(scene(20), new Set(stored))]).toEqual(['22:0', '24:0', 'inst:25:0'])
  })

  it('tells a prefab line from the object under it', () => {
    const stored = foldPaths(scene(0), new Set(['5:0']))
    expect(stored).toEqual(['@stall/stall%2Fstall'])
    expect([...foldKeys(scene(0), new Set(stored))]).toEqual(['5:0'])
  })

  it('folds nothing for a path the scene does not have', () => {
    expect(foldKeys(scene(0), new Set(['crate', 'box#3'])).size).toBe(0)
  })
})
