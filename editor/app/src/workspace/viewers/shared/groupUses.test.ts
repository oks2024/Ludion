import { describe, expect, it } from 'vitest'
import { groupUses, type UsesResult } from './groupUses.ts'

const assets = [
  { file: 'scenes/one.yaml', kind: 'scene', name: 'one' },
  { file: 'scenes/two.yaml', kind: 'scene', name: 'two' },
]
const use = (index: number) => ({
  entity: { index, generation: 0 },
  component: 'Mesh',
  pointer: '/shape',
})
const result = (entities: number[], files: string[]): UsesResult => ({
  entities: entities.map(use),
  files: files.map((file) => ({ file, pointers: [] })),
  complete: true,
})
const shape = (found: ReturnType<typeof groupUses>) =>
  found.groups.map(({ title, lines }) => [title, lines.map((line) => line.label)])

describe('groupUses', () => {
  it('names objects, scenes and other files', () => {
    const found = groupUses(
      result([4, 4, 12], ['scenes/one.yaml', 'scenes/two.yaml', 'prefabs/a.prefab.yaml']),
      new Map([['4:0', 'crate']]),
      'scenes/one.yaml',
      assets,
    )
    expect(shape(found)).toEqual([
      ['In this scene', ['crate', 'Object 12']],
      ['Scenes', ['two']],
      ['Other files', ['a.prefab.yaml']],
    ])
    expect(found.more).toBe(0)
  })

  it('lists the open scene when none of its objects uses the file', () => {
    const found = groupUses(result([], ['scenes/one.yaml']), new Map(), 'scenes/one.yaml', assets)
    expect(shape(found)).toEqual([['Scenes', ['one']]])
  })

  it('counts what is over twenty lines', () => {
    const many = Array.from({ length: 32 }, (_, i) => i)
    const found = groupUses(result(many, ['scenes/two.yaml']), new Map(), '', assets)
    expect(found.groups.map((group) => group.lines.length)).toEqual([20])
    expect(found.more).toBe(13)
  })

  it('has no groups without a use', () => {
    expect(groupUses(result([], []), new Map(), '', assets)).toEqual({ groups: [], more: 0 })
  })
})
