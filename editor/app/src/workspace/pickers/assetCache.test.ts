import { afterEach, describe, expect, it, vi } from 'vitest'
import { assetCache } from './assetCache.ts'
import { createFakeAssets } from './fakeAssets.ts'
import type { AssetSource } from './source.ts'

const settle = () => new Promise<void>((done) => setTimeout(done, 0))

describe('asset cache', () => {
  afterEach(() => vi.useRealTimers())

  it('asks once for two watchers and again after a change', async () => {
    const source = createFakeAssets()
    const list = assetCache(source).list(['sound'])
    list.watch(() => {})
    assetCache(source).list(['sound']).watch(() => {})
    await settle()
    expect(source.asked.lists).toBe(1)
    expect(list.get().value?.assets).toHaveLength(2)
    source.set([])
    await settle()
    expect(list.get().value?.assets).toHaveLength(0)
  })

  it('reads a picture again when it is announced', async () => {
    const source = createFakeAssets(undefined, () => ({ state: 'pending' }))
    const picture = assetCache(source).thumbnail('voxels/anvil.voxel.yaml')
    picture.watch(() => {})
    await settle()
    expect(picture.get().value).toEqual({ state: 'pending' })
    source.setThumbnail('voxels/anvil.voxel.yaml', { state: 'ready', url: 'x' })
    await settle()
    expect(picture.get().value).toEqual({ state: 'ready', url: 'x' })
  })

  it('asks again while the project is still being read', async () => {
    vi.useFakeTimers()
    let calls = 0
    const source: AssetSource = {
      list: async () => ({ assets: [], complete: ++calls > 2 }),
      thumbnail: async () => ({ state: 'none' }),
      watch: () => () => {},
    }
    assetCache(source).list([]).watch(() => {})
    await vi.advanceTimersByTimeAsync(5000)
    expect(calls).toBe(3)
  })
})
