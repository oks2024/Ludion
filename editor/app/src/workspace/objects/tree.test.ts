import { describe, expect, it } from 'vitest'
import { id, link, row } from './testRows.ts'
import {
  REFUSED,
  defaultCollapsed,
  dropTarget,
  foldsOver,
  keyAction,
  moveRefusal,
  rangeBetween,
  topMost,
  visibleRows,
  type ListRow,
  type Locked,
} from './tree.ts'

const NONE = new Set<string>()
const free: Locked = () => false

// Forge (anvil, hearth (coals)), Props (stall instance: stall/stall, stall/awning), sun
const ROWS = [
  row(0, 'Forge'),
  row(1, 'anvil', 0),
  row(2, 'hearth', 0),
  row(3, 'coals', 2),
  row(4, 'Props'),
  row(5, 'stall/stall', 4, link(5, 'stall')),
  row(6, 'stall/awning', 5, link(5, 'stall/awning')),
  row(7, 'sun'),
]

const shown = (query = '', collapsed: ReadonlySet<string> = NONE, rows = ROWS) =>
  visibleRows(rows, { collapsed, query })
const names = (list: readonly ListRow[]) => list.map((r) => r.name)

describe('visibleRows', () => {
  it('shows the tree with a line over the parts of a prefab', () => {
    expect(shown().map((r) => `${'.'.repeat(r.depth)}${r.name}`)).toEqual([
      'Forge',
      '.anvil',
      '.hearth',
      '..coals',
      'Props',
      '.stall',
      '..stall/stall',
      '...stall/awning',
      'sun',
    ])
  })

  it('folds any parent and keeps the row of the folded one', () => {
    const list = shown('', new Set(['0:0', 'inst:5:0']))
    expect(names(list)).toEqual(['Forge', 'Props', 'stall', 'sun'])
    expect(list[0]).toMatchObject({ children: true, open: false })
  })

  it('finds by name without case, under all parents, whatever is folded', () => {
    const list = shown(' COAL ', new Set(['0:0', '2:0']))
    expect(names(list)).toEqual(['Forge', 'hearth', 'coals'])
    expect(list.map((r) => r.children)).toEqual([true, true, false])
    expect(shown('nothing like it')).toEqual([])
  })

  it('loses nobody to a loop or a missing parent', () => {
    const broken = [row(0, 'a', 1), row(1, 'b', 0), row(2, 'orphan', 99), row(3, 'under', 0)]
    const list = shown('', NONE, broken)
    expect(names(list).sort()).toEqual(['a', 'b', 'orphan', 'under'])
    expect(list.find((r) => r.name === 'orphan')).toMatchObject({ depth: 0, dangling: true })
    expect(list.find((r) => r.name === 'a')).toMatchObject({ depth: 0, cyclic: true })
    // Looking for what stands over a loop ends too.
    expect(() => foldsOver(broken, id(3))).not.toThrow()
    expect(names(shown('under', NONE, broken))).toEqual(['a', 'under'])
  })

  it('lays out 2,000 rows in a few milliseconds', () => {
    const many = Array.from({ length: 2000 }, (_, i) =>
      row(i, `object-${i}`, i % 50 === 0 ? null : i - (i % 50)),
    )
    const times = Array.from({ length: 30 }, () => {
      const start = performance.now()
      expect(shown('', NONE, many)).toHaveLength(2000)
      return performance.now() - start
    })
    expect(Math.min(...times)).toBeLessThan(5)
  })
})

describe('folds', () => {
  it('starts with prefabs and long groups folded', () => {
    const many = Array.from({ length: 21 }, (_, i) => row(10 + i, `p-${i}`, 4))
    expect([...defaultCollapsed([...ROWS, ...many])].sort()).toEqual(['4:0', 'inst:5:0'])
    expect([...defaultCollapsed(ROWS)]).toEqual(['inst:5:0'])
  })

  it('names what must open for an object to have its row', () => {
    expect(foldsOver(ROWS, id(3))).toEqual(['2:0', '0:0'])
    expect(foldsOver(ROWS, id(6))).toContain('inst:5:0')
    expect(foldsOver(ROWS, id(5))).toEqual(['4:0'])
    expect(foldsOver(ROWS, id(7))).toEqual([])
  })
})

describe('rangeBetween', () => {
  it('takes the run either way, the clicked one last', () => {
    const list = shown()
    expect(rangeBetween(list, '1:0', '4:0')).toEqual([id(1), id(2), id(3), id(4)])
    expect(rangeBetween(list, '4:0', '1:0')).toEqual([id(4), id(3), id(2), id(1)])
  })

  it('names the root of a prefab once, and takes a lone row for a lost anchor', () => {
    const list = shown()
    expect(rangeBetween(list, '4:0', '6:0')).toEqual([id(4), id(5), id(6)])
    expect(rangeBetween(list, 'gone', '7:0')).toEqual([id(7)])
    expect(rangeBetween(list, '1:0', 'gone')).toEqual([])
  })
})

describe('keyAction', () => {
  const list = shown()
  const act = (key: string, active: number, rows: readonly ListRow[] = list) =>
    keyAction(key, rows, active, 3)
  const move = (index: number) => ({ kind: 'move', index })

  it('moves within the list', () => {
    expect(act('ArrowDown', -1)).toEqual(move(0))
    expect(act('ArrowUp', -1)).toEqual(move(8))
    expect(act('ArrowUp', 0)).toEqual(move(0))
    expect(act('End', 0)).toEqual(move(8))
    expect(act('Home', 5)).toEqual(move(0))
    expect(act('PageDown', 7)).toEqual(move(8))
    expect(act('PageUp', 5)).toEqual(move(2))
    expect(act('ArrowDown', 0, [])).toEqual({ kind: 'none' })
  })

  it('folds, then goes to the parent; unfolds, then goes to the first child', () => {
    expect(act('ArrowLeft', 2)).toEqual({ kind: 'fold', key: '2:0' })
    expect(act('ArrowLeft', 3)).toEqual(move(2))
    expect(act('ArrowLeft', 8)).toEqual({ kind: 'none' })
    expect(act('ArrowRight', 2)).toEqual(move(3))
    expect(act('ArrowRight', 3)).toEqual({ kind: 'none' })
    expect(act('ArrowRight', 0, shown('', new Set(['0:0'])))).toEqual({ kind: 'unfold', key: '0:0' })
  })

  it('jumps to the next name with the letter, round the end', () => {
    expect(act('s', 0)).toEqual(move(5))
    expect(act('S', 8)).toEqual(move(5))
    expect(act('z', 0)).toEqual({ kind: 'none' })
    expect(act('F2', 0)).toEqual({ kind: 'none' })
  })
})

describe('moving', () => {
  const list = shown()
  const onto = (name: string) => list.find((r) => r.name === name)!
  const drop = (subjects: number[], over: ListRow | null, locked = free) =>
    dropTarget(ROWS, subjects.map(id), over, locked)

  it('makes the dragged objects children of the row, or top-level ones', () => {
    expect(drop([7], onto('Forge'))).toEqual({ kind: 'on', key: '0:0', parent: id(0) })
    expect(drop([1], null)).toEqual({ kind: 'top' })
    expect(drop([1], onto('Forge'))).toEqual({ kind: 'none' })
    expect(drop([7], null)).toEqual({ kind: 'none' })
  })

  it('refuses a row inside the dragged ones', () => {
    expect(drop([0], onto('coals'))).toMatchObject({ kind: 'refused', reason: REFUSED.self })
    expect(drop([7, 2], onto('hearth'))).toMatchObject({ kind: 'refused', reason: REFUSED.self })
  })

  it('refuses inherited objects and the inside of a prefab, not an instance as a whole', () => {
    const locked = (n: number) => (other: { index: number }) => other.index === n
    expect(drop([1], null, locked(1))).toMatchObject({ reason: REFUSED.inherited })
    expect(drop([7], onto('Forge'), locked(0))).toMatchObject({ reason: REFUSED.inheritedTarget })
    expect(drop([6], null)).toMatchObject({ reason: REFUSED.part })
    expect(drop([7], onto('stall/awning'))).toMatchObject({ reason: REFUSED.partTarget })
    expect(drop([5], onto('Forge'))).toMatchObject({ kind: 'on' })
    expect(moveRefusal(ROWS, [id(5)], null, free)).toBeNull()
  })

  it('drops what sits under another of the chosen', () => {
    expect(topMost(ROWS, [3, 0, 7, 1].map(id))).toEqual([id(0), id(7)])
    expect(topMost([row(0, 'a', 1), row(1, 'b', 0)], [id(0)])).toEqual([id(0)])
  })
})
