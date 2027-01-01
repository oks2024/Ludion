// A project that exists only in memory, for tests and the demo page.

import type { AssetRef } from '../assets.ts'
import { SAMPLE_ASSETS } from './sampleFiles.ts'
import type { AssetChange, AssetSource, Thumbnail } from './source.ts'

export interface FakeAssets extends AssetSource {
  readonly asked: { lists: number; thumbnails: string[] }
  set(assets: readonly AssetRef[]): void
  setThumbnail(file: string, thumbnail: Thumbnail): void
}

export function createFakeAssets(
  initial: readonly AssetRef[] = SAMPLE_ASSETS,
  pictures: (asset: AssetRef) => Thumbnail = () => ({ state: 'none' }),
): FakeAssets {
  let assets = initial
  const own = new Map<string, Thumbnail>()
  const listeners = new Set<(change: AssetChange) => void>()
  const tell = (change: Partial<AssetChange>) => {
    for (const listener of listeners) listener({ files: [], thumbnails: [], all: false, ...change })
  }
  const asked = { lists: 0, thumbnails: [] as string[] }
  return {
    asked,
    list: async (kinds) => {
      asked.lists += 1
      return {
        complete: true,
        assets: assets.filter((asset) => kinds.length === 0 || kinds.includes(asset.kind)),
      }
    },
    thumbnail: async (file) => {
      asked.thumbnails.push(file)
      const asset = assets.find((candidate) => candidate.file === file)
      return own.get(file) ?? (asset ? pictures(asset) : { state: 'none' })
    },
    watch: (listener) => {
      listeners.add(listener)
      return () => void listeners.delete(listener)
    },
    set: (next) => {
      assets = next
      tell({ all: true })
    },
    setThumbnail: (file, thumbnail) => {
      own.set(file, thumbnail)
      tell({ thumbnails: [file] })
    },
  }
}
