import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { describe, expect, it } from 'vitest'
import { ICON_NAMES } from '../ui/icons.tsx'
import { CATALOGUE, describeComponent, GROUPS } from './catalogue.ts'
import { NEEDS, PRECONDITIONS } from './needs.ts'
import { startValue } from './startValue.ts'

const schemas = JSON.parse(
  readFileSync(
    fileURLToPath(new URL('../../../../../crates/ludion-components/tests/snapshots/component_schemas.json', import.meta.url)),
    'utf8',
  ),
) as Record<string, unknown>
const registered = Object.keys(schemas)

describe('the catalogue', () => {
  it('has a row for every registered component and none without one', () => {
    expect(registered.filter((n) => !CATALOGUE.has(n))).toEqual([])
    expect([...CATALOGUE.keys()].filter((n) => !registered.includes(n))).toEqual([])
  })

  it('writes short plain sentences', () => {
    for (const row of CATALOGUE.values()) {
      expect(row.sentence.length, row.name).toBeLessThanOrEqual(90)
      expect(row.sentence, row.name).not.toMatch(/[`_{}[\]]|[a-z][A-Z]/)
      expect(row.title, row.name).not.toMatch(/[_`]|[a-z][A-Z]/)
    }
  })

  it('uses only the closed groups and known icons', () => {
    for (const row of CATALOGUE.values()) {
      expect(GROUPS, row.name).toContain(row.group)
      expect(ICON_NAMES, row.name).toContain(row.icon)
    }
  })

  it('names only registered components in needs, conditions and choices', () => {
    for (const [name, needs] of NEEDS) {
      expect(registered).toContain(name)
      for (const need of needs) expect(registered).toContain(need.component)
    }
    for (const name of PRECONDITIONS.keys()) expect(registered).toContain(name)
    for (const name of registered) expect(startValue(name).value).toBeDefined()
  })

  it('lets the schema win and covers a game component', () => {
    expect(describeComponent('Mesh', { 'x-group': 'Level', 'x-engine-written': true })).toMatchObject({
      group: 'Level',
      engineWritten: true,
      hidden: true,
    })
    expect(describeComponent('EnemyBrain', { description: 'Thinks for an enemy. More detail.' })).toMatchObject({
      title: 'Enemy brain',
      group: 'This game',
      sentence: 'Thinks for an enemy.',
    })
  })
})
