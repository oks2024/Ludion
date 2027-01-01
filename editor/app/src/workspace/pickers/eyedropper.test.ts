import { beforeEach, describe, expect, it } from 'vitest'
import { eyedropperStore, type EyedropperRequest } from './eyedropper.ts'
import { objectsFrom, refusalOf } from './objects.ts'
import { fakeObject } from './fakeObjects.ts'

const taken: number[] = []
const request = (owner: string, several = false): EyedropperRequest => ({
  owner,
  label: 'Target',
  needs: [],
  several,
  judge: async (id) => (id.index === 9 ? 'not that one' : null),
  take: (id) => taken.push(id.index),
})
const id = (index: number) => ({ index, generation: 0 })
const { arm, disarm, offer } = eyedropperStore.getState()

describe('eyedropper', () => {
  beforeEach(() => {
    disarm()
    taken.length = 0
  })

  it('takes one pick and disarms', async () => {
    arm(request('a'))
    await offer(id(1))
    await offer(id(2))
    expect(taken).toEqual([1])
    expect(eyedropperStore.getState().request).toBeNull()
  })

  it('stays armed with the reason for a target that does not fit', async () => {
    arm(request('a'))
    await offer(id(9))
    expect(eyedropperStore.getState()).toMatchObject({ refusal: 'not that one' })
    await offer(null)
    expect(eyedropperStore.getState().refusal).toContain('Nothing is there')
    expect(taken).toEqual([])
  })

  it('takes several for a list, and only its owner ends it', async () => {
    arm(request('a', true))
    await offer(id(1))
    await offer(id(2))
    disarm('b')
    expect(eyedropperStore.getState().request?.owner).toBe('a')
    expect(taken).toEqual([1, 2])
  })

  it('drops an answer that arrives after disarming', async () => {
    arm(request('a'))
    const pending = offer(id(1))
    disarm('a')
    await pending
    expect(taken).toEqual([])
  })
})

describe('objects', () => {
  it('reads a query reply', () => {
    const body = {
      kind: 'query_result',
      entities: [{ entity: id(3), components: { Name: 'guard', Camera: {} } }, { entity: null }],
    }
    expect(objectsFrom(body)).toEqual([{ id: id(3), name: 'guard', components: ['Name', 'Camera'] }])
  })

  it('says what a target lacks', () => {
    expect(refusalOf(fakeObject(1, 'guard'), ['PointLight'])).toContain(
      '“guard” does not have a point light',
    )
    expect(refusalOf(fakeObject(1, 'x', 'Camera'), ['Camera'])).toBeNull()
  })
})
