// The object list as data: which rows show, what a key or a drag does to them.

import {
  EMPTY_OVERRIDES,
  buildTree,
  displayName,
  entityKey,
  type HierarchyRow,
  type InstanceStatus,
  type OverrideView,
} from '../../editor/hierarchy'
import type { EntityId } from '../store/types.ts'

export interface ListRow {
  /** The object's `index:generation`, or `inst:` and its root's for the line over a prefab's parts. */
  readonly key: string
  readonly entity: EntityId
  readonly name: string
  readonly depth: number
  readonly parent: string | null
  readonly children: boolean
  readonly open: boolean
  readonly instance?: {
    readonly source: string
    readonly parts: number
    readonly status?: InstanceStatus
  }
  readonly dangling?: boolean
  readonly cyclic?: boolean
  readonly overridden?: boolean
}

export interface ListOptions {
  readonly collapsed: ReadonlySet<string>
  readonly query: string
  readonly overrides?: OverrideView
}

/** Every row, as if nothing were folded. */
function allRows(rows: readonly HierarchyRow[], overrides: OverrideView): ListRow[] {
  const outline = buildTree(rows, overrides)
  const above: string[] = []
  return outline.map((line, at) => {
    const children = (outline[at + 1]?.depth ?? -1) > line.depth
    above.length = line.depth
    const parent = above.at(-1) ?? null
    const shared = { depth: line.depth, parent, children, open: true }
    const row: ListRow =
      line.kind === 'instance'
        ? {
            ...shared,
            key: line.key,
            entity: line.root,
            name: line.name,
            instance: { source: line.source, parts: line.parts, status: line.status },
          }
        : {
            ...shared,
            key: entityKey(line.row.entity),
            entity: line.row.entity,
            name: displayName(line.row),
            dangling: line.dangling,
            cyclic: line.cyclic,
            overridden: line.overridden,
          }
    above.push(row.key)
    return row
  })
}

export function visibleRows(rows: readonly HierarchyRow[], options: ListOptions): ListRow[] {
  const all = allRows(rows, options.overrides ?? EMPTY_OVERRIDES)
  const query = options.query.trim().toLowerCase()
  if (query !== '') return matching(all, query)
  const out: ListRow[] = []
  let folded = Infinity
  for (const row of all) {
    if (row.depth > folded) continue
    const shut = row.children && options.collapsed.has(row.key)
    folded = shut ? row.depth : Infinity
    out.push(shut ? { ...row, open: false } : row)
  }
  return out
}

/** The rows whose name holds `query`, each under all of its parents. */
function matching(all: readonly ListRow[], query: string): ListRow[] {
  const keep = new Set<string>()
  const byKey = new Map(all.map((row) => [row.key, row]))
  for (const row of all) {
    if (!row.name.toLowerCase().includes(query)) continue
    for (let at: ListRow | undefined = row; at !== undefined && !keep.has(at.key); ) {
      keep.add(at.key)
      at = at.parent === null ? undefined : byKey.get(at.parent)
    }
  }
  const out = all.filter((row) => keep.has(row.key))
  return out.map((row, at) => ({ ...row, children: (out[at + 1]?.depth ?? -1) > row.depth }))
}

const LARGE_GROUP = 20

/** What is folded when a project is first shown: prefabs, and groups too long to scan. */
export function defaultCollapsed(rows: readonly HierarchyRow[]): Set<string> {
  const children = new Map<string, number>()
  const folded = new Set<string>()
  for (const row of rows) {
    if (row.prefab !== null) folded.add(`inst:${entityKey(row.prefab.root)}`)
    if (row.parent === null) continue
    const parent = entityKey(row.parent)
    const count = (children.get(parent) ?? 0) + 1
    children.set(parent, count)
    if (count > LARGE_GROUP) folded.add(parent)
  }
  return folded
}

const byKeyOf = (rows: readonly HierarchyRow[]) => new Map(rows.map((r) => [entityKey(r.entity), r]))

/** The rows' keys that must be open for `id` to have a row of its own. */
export function foldsOver(rows: readonly HierarchyRow[], id: EntityId): string[] {
  const byKey = byKeyOf(rows)
  const out: string[] = []
  const seen = new Set<string>()
  let at = byKey.get(entityKey(id))
  while (at !== undefined && !seen.has(entityKey(at.entity))) {
    const key = entityKey(at.entity)
    seen.add(key)
    if (seen.size > 1) out.push(key)
    // A prefab's root has the instance line itself to show for it.
    if (at.prefab !== null && (seen.size > 1 || entityKey(at.prefab.root) !== key)) {
      out.push(`inst:${entityKey(at.prefab.root)}`)
    }
    at = at.parent === null ? undefined : byKey.get(entityKey(at.parent))
  }
  return out
}

/** The objects from the row `anchor` to the row `to`, the one of `to` last. */
export function rangeBetween(rows: readonly ListRow[], anchor: string, to: string): EntityId[] {
  const end = rows.findIndex((row) => row.key === to)
  if (end < 0) return []
  const from = rows.findIndex((row) => row.key === anchor)
  const start = from < 0 ? end : from
  const run = rows.slice(Math.min(start, end), Math.max(start, end) + 1)
  if (start > end) run.reverse()
  const seen = new Set<string>()
  const last = entityKey(rows[end]!.entity)
  const ids = run.flatMap((row) => {
    const key = entityKey(row.entity)
    if (key === last || seen.has(key)) return []
    seen.add(key)
    return [row.entity]
  })
  return [...ids, rows[end]!.entity]
}

export type KeyAction =
  | { readonly kind: 'move'; readonly index: number }
  | { readonly kind: 'fold' | 'unfold'; readonly key: string }
  | { readonly kind: 'none' }

const NONE: KeyAction = { kind: 'none' }

export function keyAction(
  key: string,
  rows: readonly ListRow[],
  active: number,
  page: number,
): KeyAction {
  const last = rows.length - 1
  if (last < 0) return NONE
  const move = (index: number): KeyAction => ({
    kind: 'move',
    index: Math.max(0, Math.min(last, index)),
  })
  const row = rows[active]
  switch (key) {
    case 'ArrowUp':
      return move(active < 0 ? last : active - 1)
    case 'ArrowDown':
      return move(active + 1)
    case 'Home':
      return move(0)
    case 'End':
      return move(last)
    case 'PageUp':
      return move(active - page)
    case 'PageDown':
      return move(active + page)
    case 'ArrowLeft': {
      if (row === undefined) return NONE
      if (row.children && row.open) return { kind: 'fold', key: row.key }
      const parent = rows.findIndex((other) => other.key === row.parent)
      return parent < 0 ? NONE : move(parent)
    }
    case 'ArrowRight':
      if (row === undefined || !row.children) return NONE
      return row.open ? move(active + 1) : { kind: 'unfold', key: row.key }
  }
  if (!/^[\p{L}\p{N}]$/u.test(key)) return NONE
  const letter = key.toLowerCase()
  for (let step = 1; step <= rows.length; step++) {
    const index = (Math.max(active, -1) + step) % rows.length
    if (rows[index]!.name.toLowerCase().startsWith(letter)) return move(index)
  }
  return NONE
}

export const REFUSED = {
  inherited: 'This object comes from a base scene. Open the base scene to change it.',
  inheritedTarget: 'That object comes from a base scene. Put objects inside it there.',
  part: 'This is part of a prefab. Unpack the prefab to move it on its own.',
  partName: 'This is part of a prefab. Unpack the prefab to rename it.',
  partTarget: 'Objects cannot be put inside a prefab.',
  self: 'An object cannot go inside itself.',
} as const

export type Locked = (id: EntityId) => boolean

/** A part under another part of the same prefab: it has no place of its own. */
function innerPart(byKey: ReadonlyMap<string, HierarchyRow>, row: HierarchyRow): boolean {
  if (row.prefab === null || row.parent === null) return false
  const parent = byKey.get(entityKey(row.parent))?.prefab
  return parent != null && entityKey(parent.root) === entityKey(row.prefab.root)
}

/** Why `ids` cannot go under `parent` (null: the top level), or null when they can. */
export function moveRefusal(
  rows: readonly HierarchyRow[],
  ids: readonly EntityId[],
  parent: EntityId | null,
  locked: Locked,
): string | null {
  const byKey = byKeyOf(rows)
  for (const id of ids) {
    if (locked(id)) return REFUSED.inherited
    const row = byKey.get(entityKey(id))
    if (row !== undefined && innerPart(byKey, row)) return REFUSED.part
  }
  if (parent === null) return null
  const moved = new Set(ids.map(entityKey))
  const seen = new Set<string>()
  for (let at: EntityId | null = parent; at !== null && !seen.has(entityKey(at)); ) {
    const key = entityKey(at)
    if (moved.has(key)) return REFUSED.self
    seen.add(key)
    at = byKey.get(key)?.parent ?? null
  }
  if (locked(parent)) return REFUSED.inheritedTarget
  return byKey.get(entityKey(parent))?.prefab != null ? REFUSED.partTarget : null
}

/** `ids` without those that sit somewhere under another of them, in the same order. */
export function topMost(rows: readonly HierarchyRow[], ids: readonly EntityId[]): EntityId[] {
  const byKey = byKeyOf(rows)
  const chosen = new Set(ids.map(entityKey))
  return ids.filter((id) => {
    const seen = new Set([entityKey(id)])
    let at = byKey.get(entityKey(id))?.parent ?? null
    while (at !== null && !seen.has(entityKey(at))) {
      if (chosen.has(entityKey(at))) return false
      seen.add(entityKey(at))
      at = byKey.get(entityKey(at))?.parent ?? null
    }
    return true
  })
}

export type Drop =
  | { readonly kind: 'none' }
  | { readonly kind: 'top' }
  | { readonly kind: 'on'; readonly key: string; readonly parent: EntityId }
  | { readonly kind: 'refused'; readonly key: string | null; readonly reason: string }

/** What a release does: on a row the objects become its children; `over` null is the top level. */
export function dropTarget(
  rows: readonly HierarchyRow[],
  subjects: readonly EntityId[],
  over: ListRow | null,
  locked: Locked,
): Drop {
  const parent = over?.entity ?? null
  const key = over?.key ?? null
  const moved = topMost(rows, subjects)
  const reason = moveRefusal(rows, moved, parent, locked)
  if (reason !== null) return { kind: 'refused', key, reason }
  const byKey = byKeyOf(rows)
  const there = (id: EntityId) => {
    const now = byKey.get(entityKey(id))?.parent ?? null
    return (now && entityKey(now)) === (parent && entityKey(parent))
  }
  if (moved.every(there)) return { kind: 'none' }
  return parent === null ? { kind: 'top' } : { kind: 'on', key: key!, parent }
}

/** The name of the prefab instance whose root is `root`, as its line shows it. */
export function instanceName(rows: readonly HierarchyRow[], root: EntityId): string {
  const key = `inst:${entityKey(root)}`
  const line = buildTree(rows).find((row) => row.kind === 'instance' && row.key === key)
  return line?.kind === 'instance' ? line.name : 'the prefab'
}
