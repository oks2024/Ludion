// What an undo step is called in a menu.

import type { UndoEntry } from '../../editor/undo'

function distinct(entries: readonly UndoEntry[]): number {
  return new Set(entries.map((e) => `${e.entity.index}:${e.entity.generation}`)).size
}

function objects(verb: string, count: number): string {
  return count === 1 ? `${verb} object` : `${verb} ${count} objects`
}

export function labelOf(entries: readonly UndoEntry[]): string {
  if (entries.length === 0) return ''
  const destroyed = entries.filter((e) => e.kind === 'destroy')
  if (destroyed.length > 0) return objects('Delete', distinct(destroyed))
  const spawned = entries.filter((e) => e.kind === 'spawn')
  if (spawned.length > 0) return objects('Add', distinct(spawned))
  if (entries.some((e) => e.kind === 'reparent')) return 'Change parent'
  const edits = entries.filter((e) => e.kind === 'set' || e.kind === 'remove')
  const names = new Set(edits.map((e) => e.component))
  const [name] = names
  if (names.size !== 1) return objects('Change', distinct(edits))
  if (name === 'Transform') return objects('Move', distinct(edits))
  return edits.every((e) => e.kind === 'remove') ? `Remove ${name}` : `Change ${name}`
}
