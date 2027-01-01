import { describe, expect, it } from 'vitest'
import type { Command, ResponseBody } from '@ludion/protocol'
import { groundAhead, place, placeBlock, placementFor, type PlaceState } from './placement.ts'

const ship = { path: 'voxels/ship.voxel.yaml', kind: 'voxel', name: 'ship' }

describe('placementFor', () => {
  it('tags a shape by its kind', () => {
    for (const [kind, tag] of [['voxel', 'voxel'], ['assembly', 'assembly'], ['mesh', 'asset']]) {
      expect(placementFor({ ...ship, kind })).toMatchObject({
        components: { Mesh: { shape: { [tag]: ship.path } } },
      })
    }
  })

  it('knows prefabs and images, and says why not otherwise', () => {
    expect(placementFor({ ...ship, kind: 'prefab' })).toEqual({ kind: 'prefab', path: ship.path })
    const image = { ...ship, kind: 'image' }
    expect(placementFor(image, { width: 32, height: 16 })).toMatchObject({
      components: { Sprite: { texture: ship.path, size: [2, 1] } },
      lift: 0.5,
    })
    expect(placementFor(image)).toEqual({
      kind: 'object',
      name: 'ship',
      components: { Sprite: { texture: ship.path } },
      lift: 0.5,
    })
    expect(placementFor({ ...ship, kind: 'sound' }).kind).toBe('none')
    expect(placementFor({ kind: 'voxel', name: 'a' })).toMatchObject({
      reason: expect.stringMatching(/outside the folder/),
    })
  })
})

describe('placeBlock', () => {
  const ready = (
    session: Partial<PlaceState['session']> = {},
    savePath = 'a.yaml',
    generator = 'none',
  ): PlaceState => ({
    session: { client: {}, mode: 'edit', playBusy: false, ...session },
    scene: { work: { savePath }, generator: { kind: generator } },
  })
  const placement = placementFor(ship)

  it('gives the first reason that applies', () => {
    expect(placeBlock(ready(), placement)).toBeNull()
    expect(placeBlock(ready({ client: null }), { kind: 'none', reason: 'No.' })).toBe('No.')
    expect(placeBlock(ready({ client: null, mode: 'play' }), placement)).toBe('Run the game first.')
    expect(placeBlock(ready({ mode: 'play' }, ''), placement)).toBe('Stop the game first.')
    expect(placeBlock(ready({ playBusy: true }), placement)).toBe('Stop the game first.')
    expect(placeBlock(ready({}, '', 'generated'), placement)).toBe('Open a scene first.')
    expect(placeBlock(ready({}, 'a.yaml', 'generated'), placement)).toMatch(/made by a recipe/)
    expect(placeBlock(ready({}, 'a.yaml', 'unknown'), placement)).toMatch(/Wait until/)
    expect(placeBlock(ready({}, 'a.yaml', 'error'), placement)).toBe(
      'The scene file could not be read. Open the scene again.',
    )
  })
})

describe('groundAhead', () => {
  const at = (y: number, pitch: number, yaw = 0) =>
    groundAhead({ translation: [0, y, 0], rotation: [pitch, yaw, 0] })

  it('meets the ground when it is near', () => {
    expect(at(2, -45)).toEqual([0, 0, -2])
    expect(at(2, -45, 90)).toEqual([-5, 2, 0])
  })

  it('stays five metres ahead when the ground is not', () => {
    expect(at(2, 0)).toEqual([0, 2, -5])
    expect(at(2, 90)).toEqual([0, 7, 0])
    expect(at(100, -45)).toEqual([0, 96.46, -3.54])
  })
})

/** An engine that spawns what it is asked for. */
function engine(refuse = false) {
  const sent: Command[] = []
  const call = async (command: Command) => {
    sent.push(command)
    let body: unknown = { kind: 'query_result', entities: [] }
    if (command.method === 'query.entities') {
      const parts = [1, 2].map((index) => ({
        entity: { index, generation: 0 },
        components: { Name: index === 1 ? 'ship' : 'ship/gun' },
      }))
      const spawned = sent.some((earlier) => earlier.method === 'prefab.spawn')
      body = { kind: 'query_result', entities: spawned ? parts : [parts[0]] }
    } else if (refuse) {
      throw new Error('refused')
    } else if (command.method === 'entity.spawn') {
      body = { kind: 'spawned', entity: { index: 7, generation: 0 } }
    } else if (command.method === 'prefab.spawn') {
      body = { kind: 'prefab_spawned', entities: [1, 2].map((index) => ({ index, generation: 0 })) }
    } else if (command.method === 'engine.describe') {
      body = { kind: 'engine_description', description: { components: { Name: {} } } }
    }
    return body as ResponseBody
  }
  return { sent, call }
}

describe('place', () => {
  const placement = { kind: 'object', name: 'ship', components: { Mesh: {} }, lift: 0.5 } as const

  it('spawns an object under a free name, as one undo entry', async () => {
    const { sent, call } = engine()
    const placed = await place(call, placement, [1, 0, 2])
    expect(sent.at(-1)).toMatchObject({
      method: 'entity.spawn',
      params: {
        name: 'ship-2',
        components: { Mesh: {}, Transform: { translation: [1, 0.5, 2] } },
      },
    })
    expect(placed.entity).toEqual({ index: 7, generation: 0 })
    expect(placed.entries).toMatchObject([{ kind: 'spawn', entity: { index: 7 } }])
  })

  it('records every part of a prefab', async () => {
    const placed = await place(engine().call, { kind: 'prefab', path: 'a.prefab.yaml' }, [0, 0, 0])
    expect(placed.entries).toHaveLength(2)
    expect(placed.entity).toEqual({ index: 1, generation: 0 })
  })

  it('rejects with the refusal', async () => {
    await expect(place(engine(true).call, placement, [0, 0, 0])).rejects.toThrow('refused')
  })
})
