// A scene's objects that exist only in memory, for tests and the demo page.

import type { ObjectInfo, ObjectSource } from './objects.ts'

export function fakeObject(index: number, name: string | null, ...components: string[]): ObjectInfo {
  return { id: { index, generation: 0 }, name, components: name ? ['Name', ...components] : components }
}

export const SAMPLE_OBJECTS: readonly ObjectInfo[] = [
  fakeObject(1, 'guard'),
  fakeObject(2, 'smith'),
  fakeObject(3, 'main camera', 'Camera'),
  fakeObject(4, 'forge-light', 'PointLight'),
  fakeObject(5, 'forge-sparks', 'ParticleEmitter'),
  fakeObject(6, 'crate-1'),
  fakeObject(7, 'anvil'),
  fakeObject(8, null),
]

export function createFakeObjects(initial: readonly ObjectInfo[] = SAMPLE_OBJECTS) {
  let objects = initial
  const listeners = new Set<() => void>()
  const source: ObjectSource & { set(next: readonly ObjectInfo[]): void } = {
    list: async () => objects,
    watch: (listener) => {
      listeners.add(listener)
      return () => void listeners.delete(listener)
    },
    set: (next) => {
      objects = next
      for (const listener of listeners) listener()
    },
  }
  return source
}
