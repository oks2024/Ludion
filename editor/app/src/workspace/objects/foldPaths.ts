// Folds as they are stored: an id is good for one loaded world only, so a folded row is written as
// the names down to it.

import type { HierarchyRow } from '../../editor/hierarchy'
import { entityKey } from '../../editor/hierarchy'
import { visibleRows } from './tree.ts'

/** Every row's key with its path: `@` marks a prefab's line, `#n` the n-th sibling of one name. */
function paths(rows: readonly HierarchyRow[]): Map<string, string> {
  const named = new Map(rows.map((r) => [entityKey(r.entity), r.name ?? '']))
  const out = new Map<string, string>()
  const seen = new Map<string, number>()
  // Parents come before their children.
  for (const row of visibleRows(rows, { collapsed: new Set(), query: '' })) {
    // The escaping leaves no `/`, `#`, `@` or line break in a name.
    const name = row.instance
      ? `@${encodeURIComponent(row.name)}`
      : encodeURIComponent(named.get(row.key)!)
    const above = row.parent === null ? '' : `${out.get(row.parent)!}/`
    const first = above + name
    const nth = (seen.get(first) ?? 0) + 1
    seen.set(first, nth)
    out.set(row.key, nth === 1 ? first : `${first}#${nth}`)
  }
  return out
}

export function foldPaths(rows: readonly HierarchyRow[], keys: ReadonlySet<string>): string[] {
  return [...paths(rows)].flatMap(([key, path]) => (keys.has(key) ? [path] : []))
}

export function foldKeys(rows: readonly HierarchyRow[], stored: ReadonlySet<string>): Set<string> {
  return new Set([...paths(rows)].flatMap(([key, path]) => (stored.has(path) ? [key] : [])))
}
