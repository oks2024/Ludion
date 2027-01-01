// Hierarchy rows for the tests, with the object's index as its id.

import type { HierarchyRow, PrefabLink } from '../../editor/hierarchy'

export const id = (index: number) => ({ index, generation: 0 })

export function row(
  index: number,
  name: string,
  parent: number | null = null,
  prefab: PrefabLink | null = null,
): HierarchyRow {
  return { entity: id(index), name, parent: parent === null ? null : id(parent), prefab }
}

export const link = (root: number, part: string): PrefabLink => ({
  source: 'prefabs/stall.prefab.yaml',
  part,
  root: id(root),
})
