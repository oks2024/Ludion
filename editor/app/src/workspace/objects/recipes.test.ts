import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { describe, expect, it } from 'vitest'
import { ARCHETYPES } from '../../editor/palette'
import { RECIPES, RECIPE_GROUPS } from './recipes.ts'

interface Schema {
  properties?: Record<string, unknown>
  required?: string[]
  $defs?: Record<string, unknown>
}

const SCHEMAS = JSON.parse(
  readFileSync(
    fileURLToPath(
      new URL(
        '../../../../../crates/ludion-components/tests/snapshots/component_schemas.json',
        import.meta.url,
      ),
    ),
  ).toString(),
) as Record<string, Schema>

const piece = (id: string) => RECIPES.find((r) => r.id === id)!

describe('the Add menu', () => {
  it('has every piece of the palette, each once', () => {
    const ids = RECIPES.map((r) => r.id)
    expect(ARCHETYPES.map((a) => a.id).filter((id) => !ids.includes(id))).toEqual([])
    expect(new Set(ids).size).toBe(ids.length)
  })

  it('uses the palette piece where there is one', () => {
    for (const archetype of ARCHETYPES) {
      expect(piece(archetype.id).components).toBe(archetype.components)
    }
  })

  it('names its groups', () => {
    expect(RECIPE_GROUPS.map((g) => g.heading)).toEqual([
      'Basic',
      'Light and view',
      'Game',
      'Interface',
      'More',
    ])
  })

  // The palette's own pieces are the palette's to check.
  it.each(['empty', 'sphere', 'sound'])('writes only what the engine knows for "%s"', (id) => {
    for (const [component, value] of Object.entries(piece(id).components)) {
      const schema = SCHEMAS[component]!
      expect(schema, component).toBeDefined()
      const fields = Object.keys(value as object)
      expect(fields.filter((f) => !(f in schema.properties!))).toEqual([])
      expect((schema.required ?? []).filter((f) => !fields.includes(f))).toEqual([])
    }
  })

  it('makes a sphere of a shape the engine has', () => {
    const { shape } = piece('sphere').components.Mesh as { shape: string }
    expect(JSON.stringify(SCHEMAS.Mesh!.$defs!.MeshSource)).toContain(`"${shape}"`)
  })
})
