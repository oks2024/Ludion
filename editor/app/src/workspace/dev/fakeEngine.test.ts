import { describe, expect, it } from 'vitest'
import { mutationToEntries } from '../../editor/mutations'
import { UndoHistory, executeRedo, executeUndo } from '../../editor/undo'
import { componentSet, entityRef } from '../../protocol/commands'
import { createFakeEngine } from './fakeEngine.ts'
import { courtyard, largeScene } from './sampleScene.ts'

const engineOf = () => createFakeEngine(courtyard())
const named = (engine: ReturnType<typeof engineOf>, name: string) =>
  engine.entities().find((e) => e.components.Name === name)!

describe('the sample scenes', () => {
  it('names every object once and parents only to objects that are there', () => {
    for (const scene of [courtyard(), largeScene(2000)]) {
      const ids = new Set(scene.map((e) => e.id.index))
      expect(new Set(scene.map((e) => e.components.Name)).size).toBe(scene.length)
      for (const e of scene) {
        const parent = e.components.Parent as { index: number } | undefined
        if (parent !== undefined) expect(ids.has(parent.index)).toBe(true)
      }
    }
    expect(largeScene(2000)).toHaveLength(2000)
  })
})

describe('createFakeEngine', () => {
  it('answers a set with what the component held', async () => {
    const engine = engineOf()
    const entity = named(engine, 'crate-1').id
    const body = await engine.call(componentSet(entity, 'Transform', { translation: [1, 2, 3] }))
    expect(body).toMatchObject({ kind: 'component_set', previous: { translation: [1.3, 0.45, -4.9] } })
    expect(named(engine, 'crate-1').components.Transform).toEqual({ translation: [1, 2, 3] })
  })

  it('destroys the children with their parent', async () => {
    const engine = engineOf()
    const body = await engine.call({
      method: 'entity.destroy',
      params: { entity: entityRef(named(engine, 'lantern-1').id) },
    })
    expect(body).toMatchObject({
      kind: 'entity_destroyed',
      descendants: [{ components: { Name: 'lantern-light-1' } }],
    })
    expect(named(engine, 'lantern-light-1')).toBeUndefined()
  })

  it('keeps the world position on reparent and refuses a cycle', async () => {
    const engine = engineOf()
    const light = named(engine, 'lantern-light-1').id
    await engine.call({ method: 'entity.reparent', params: { entity: entityRef(light), parent: null, keep: 'world' } })
    expect(named(engine, 'lantern-light-1').components.Transform).toMatchObject({
      translation: [3.2, 1.35, expect.closeTo(-2.5)],
    })
    const props = named(engine, 'Props').id
    await expect(
      engine.call({
        method: 'entity.reparent',
        params: { entity: entityRef(props), parent: entityRef(named(engine, 'anvil').id), keep: 'local' },
      }),
    ).rejects.toThrow('inside itself')
  })

  it('goes through an undo and a redo of the real history', async () => {
    const engine = engineOf()
    const history = new UndoHistory()
    history.setEntityRefs(new Map([['Parent', ['']]]))
    const command = { method: 'entity.destroy', params: { entity: entityRef(named(engine, 'lantern-2').id) } } as const
    history.pushGroup(mutationToEntries({ command, body: await engine.call(command) }))
    const count = engine.entities().length
    await executeUndo(history, engine.call)
    expect(engine.entities()).toHaveLength(count + 2)
    const parent = named(engine, 'lantern-light-2').components.Parent
    expect(parent).toEqual(named(engine, 'lantern-2').id)
    await executeRedo(history, engine.call)
    expect(engine.entities()).toHaveLength(count)
  })

  it('describes the committed components and rejects what it does not know', async () => {
    const engine = engineOf()
    const body = (await engine.call({ method: 'engine.describe' })) as unknown as {
      description: { components: Record<string, unknown> }
    }
    expect(Object.keys(body.description.components)).toContain('Transform')
    await expect(engine.call({ method: 'sim.pause' })).rejects.toThrow('sim.pause')
  })
})
