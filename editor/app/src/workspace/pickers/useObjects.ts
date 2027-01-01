import { createResource, type Resource } from './resource.ts'
import type { ObjectInfo, ObjectSource } from './objects.ts'
import { useResource } from './useResource.ts'

type Objects = Resource<readonly ObjectInfo[]>

const caches = new WeakMap<ObjectSource, Map<string, Objects>>()

function objectList(source: ObjectSource, include: readonly string[]): Objects {
  let lists = caches.get(source)
  if (!lists) {
    const made = new Map<string, Objects>()
    source.watch(() => {
      for (const list of made.values()) list.invalidate()
    })
    caches.set(source, (lists = made))
  }
  const key = include.join(',')
  let list = lists.get(key)
  if (!list) lists.set(key, (list = createResource(() => source.list(include))))
  return list
}

export function useObjects(source: ObjectSource, include: readonly string[]) {
  const resource = objectList(source, include)
  return { ...useResource(resource), reload: resource.reload }
}
