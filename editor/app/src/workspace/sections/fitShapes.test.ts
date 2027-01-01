import { describe, expect, it } from 'vitest'
import type { PlanContext, SceneFacts, SizeFacts } from '../components/plan.ts'
import { fitShapes } from './fitShapes.ts'

const id = (index: number) => ({ index, generation: 0 })

function context(
  objects: readonly Record<string, unknown>[],
  scene: Partial<SceneFacts> = {},
  sizeOf?: () => SizeFacts,
): PlanContext {
  return {
    objects: objects.map((components, index) => ({ entity: id(index), name: `crate-${index}`, components })),
    scene: { id: 's', load: '1', physics: true, generatedFrom: null, base: null, plane: null, ...scene },
    schemas: {},
    refs: {} as PlanContext['refs'],
    sizeOf,
  }
}

const solid = { shape: { box: { half_extents: [0.5, 0.5, 0.5] } } }
const box = (scale: number, collider: object = solid) => ({
  Mesh: { shape: 'cube' },
  Transform: { scale: [scale, scale, scale] },
  Collider: collider,
})
const one = (components: Record<string, unknown>, scene?: Partial<SceneFacts>, sizeOf?: () => SizeFacts) =>
  fitShapes(context([components], scene, sizeOf), [id(0)])

describe('fitShapes', () => {
  it('gives each object the size of what is seen', () => {
    const fit = fitShapes(context([box(2), box(4)]), [id(0), id(1)])
    expect(fit.pointer).toBe('/shape')
    expect(fit.values).toEqual([{ box: { half_extents: [1, 1, 1] } }, { box: { half_extents: [2, 2, 2] } }])
    expect(fit.notes[0]).toBe('Sized 2 of 2 objects.')
  })

  it('says the size it gave one object', () => {
    expect(one(box(2)).notes[0]).toBe('Sized to 2 x 2 x 2 m.')
  })

  it('keeps a flat collider flat, also with physics off', () => {
    const fit = one(box(2, { shape: { circle: { radius: 0.1 } } }), { physics: false })
    expect(fit.values).toEqual([{ circle: { radius: 1 } }])
    const aabb = one(box(2, { shape: { aabb: { half_extents: [1, 2] } } }), { physics: false })
    expect(aabb.values).toEqual([{ aabb: { half_extents: [1, 1] } }])
    // A collider without a shape is a circle.
    expect(one(box(2, {})).values).toEqual([{ circle: { radius: 1 } }])
  })

  it('keeps the kind of shape chosen', () => {
    const shape = (held: object) => one(box(2, { shape: held })).values[0]
    expect(shape({ sphere: { radius: 9 } })).toEqual({ sphere: { radius: 1 } })
    expect(shape({ cylinder: { half_height: 9, radius: 9 } })).toEqual({ cylinder: { half_height: 1, radius: 1 } })
    expect(shape({ capsule: { half_height: 9, radius: 9 } })).toEqual({ capsule: { half_height: 0.001, radius: 1 } })
  })

  it('says what a shape made by hand was', () => {
    const fit = one(box(2, { shape: { convex: { points: [] } } }))
    expect(fit.values).toEqual([{ box: { half_extents: [1, 1, 1] } }])
    expect(fit.notes.join(' ')).toContain('had a shape of wrapped points; press Undo')
  })

  it('writes movement and shape together on a child', () => {
    const child = { ...box(2, { ...solid, body: { static: { restitution: 0.5 } }, sensor: false }), Parent: id(1) }
    const fit = fitShapes(context([child, {}]), [id(0)])
    expect(fit.pointer).toBe('')
    expect(fit.values).toEqual([
      { shape: { box: { half_extents: [1, 1, 1] } }, body: { kinematic: { restitution: 0.5 } }, sensor: false },
    ])
    expect(fit.notes.join(' ')).toContain('Moved by the game')
  })

  it('writes nothing on a second press for a model off its middle', () => {
    const offset = { Mesh: { shape: { voxel: 'a.voxel.yaml' } }, Collider: solid }
    const sizeOf = () => ({ asset: [1, 2, 1] as const })
    const shape = one(offset, undefined, sizeOf).values[0] as { compound: { parts: object[] } }
    const saved = { compound: { parts: [{ ...shape.compound.parts[0], rotation: [0, 0, 0] }] } }
    const again = one({ ...offset, Collider: { shape: saved } }, undefined, sizeOf)
    expect(again.values).toEqual([undefined])
    expect(again.notes).toEqual(['crate-0 already fits.'])
  })

  it('says what is missing for an object of no known size', () => {
    const fit = one({ Collider: solid })
    expect(fit.values).toEqual([undefined])
    expect(fit.notes.join(' ')).toContain('Give it a model or a sprite')
    const model = one({ Mesh: { shape: { asset: 'a.mesh.yaml' } }, Collider: solid })
    expect(model.notes.join(' ')).toContain('model could not be read')
  })

  it('does not write a solid shape into a scene without physics', () => {
    const fit = one(box(2), { physics: false })
    expect(fit.values).toEqual([undefined])
    expect(fit.notes.join(' ')).toContain('Switch it on in the World tab')
  })

  it('says so when it already fits', () => {
    const fit = one(box(1))
    expect(fit.values).toEqual([undefined])
    expect(fit.notes).toEqual(['crate-0 already fits.'])
  })
})
