// What is already known of a source, shared by every field and card over it.

import { createResource, type Resource } from './resource.ts'
import type { AssetList, AssetSource, Thumbnail } from './source.ts'

export interface AssetCache {
  list(kinds: readonly string[]): Resource<AssetList>
  thumbnail(file: string): Resource<Thumbnail>
}

const caches = new WeakMap<AssetSource, AssetCache>()

export function assetCache(source: AssetSource): AssetCache {
  const known = caches.get(source)
  if (known) return known
  const lists = new Map<string, Resource<AssetList>>()
  const pictures = new Map<string, Resource<Thumbnail>>()
  source.watch(({ files, thumbnails, all }) => {
    if (all || files.length > 0) for (const list of lists.values()) list.invalidate()
    if (all) for (const picture of pictures.values()) picture.invalidate()
    else for (const file of [...files, ...thumbnails]) pictures.get(file)?.invalidate()
  })
  const keep = <T>(map: Map<string, Resource<T>>, key: string, make: () => Resource<T>) => {
    let resource = map.get(key)
    if (!resource) map.set(key, (resource = make()))
    return resource
  }
  const cache: AssetCache = {
    list: (kinds) =>
      keep(lists, kinds.join(','), () =>
        createResource(
          () => source.list(kinds),
          (list) => !list.complete,
        ),
      ),
    // A picture still being made is announced by the source, so it is not polled.
    thumbnail: (file) => keep(pictures, file, () => createResource(() => source.thumbnail(file))),
  }
  caches.set(source, cache)
  return cache
}
