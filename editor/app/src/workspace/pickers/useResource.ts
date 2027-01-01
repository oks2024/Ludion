import { useCallback, useSyncExternalStore } from 'react'
import type { Loaded, Resource } from './resource.ts'

export function useResource<T>(resource: Resource<T>): Loaded<T> {
  const watch = useCallback((listener: () => void) => resource.watch(listener), [resource])
  return useSyncExternalStore(watch, resource.get)
}
