import { describe, expect, it } from 'vitest'
import { CATALOGUE } from './catalogue.ts'
import { searchComponents } from './search.ts'

const rows = [...CATALOGUE.values()]
const first = (query: string) => searchComponents(rows, query)[0]?.name
const top = (query: string) => searchComponents(rows, query).slice(0, 3).map((r) => r.name)

describe('searching components', () => {
  it.each([
    ['solid', 'Collider'],
    ['wall', 'Collider'],
    ['collider', 'Collider'],
    ['colider', 'Collider'],
    ['sound', 'AudioEmitter'],
    ['music', 'AudioEmitter'],
    ['walk', 'CharacterMotor'],
    ['lamp', 'PointLight'],
    ['sun', 'DirectionalLight'],
    ['camera', 'Camera'],
    ['smoke', 'ParticleEmitter'],
    ['colour', 'Mesh'],
    ['model', 'Mesh'],
    ['picture', 'Sprite'],
    ['sky', 'Environment'],
    ['rain', 'Rain'],
    ['patrol', 'PatrolFollower'],
    ['conveyor', 'SurfaceVelocity'],
    ['tooltip', 'UiTooltip'],
    ['terrain', 'Terrain'],
    ['bullets', 'PatternPlayer'],
    ['hinge', 'Joint'],
    ['sticker', 'Decal'],
    ['parti', 'ParticleEmitter'],
  ])('%s finds %s first', (query, name) => {
    expect(first(query)).toBe(name)
  })

  it('finds both lights and shapes for glow', () => {
    expect(top('glow')).toContain('PointLight')
    expect(searchComponents(rows, 'glow').map((r) => r.name)).toContain('Mesh')
  })

  it('lists the most used first with nothing typed, and never the engine-written', () => {
    const all = searchComponents(rows, '')
    expect(all.slice(0, 2).map((r) => r.name)).toEqual(['Mesh', 'Collider'])
    expect(all.some((r) => r.hidden)).toBe(false)
    expect(first('zzzzqqq')).toBeUndefined()
  })
})
