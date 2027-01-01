// Which rows of a component show first, under headings, under More and under Runtime.

import type { FieldNode } from './model.ts'

/** A component with this many fields or fewer shows them all, without headings. */
const FEW = 8

export interface Rows {
  readonly plain: readonly FieldNode[]
  readonly headings: readonly { readonly title: string; readonly fields: readonly FieldNode[] }[]
  readonly more: readonly FieldNode[]
  readonly runtime: readonly FieldNode[]
}

const unset = (node: FieldNode): boolean =>
  !node.changed && (node.kind === 'optional' ? !node.present && !node.mixed : node.value === undefined && !node.mixed)

export function arrange(fields: readonly FieldNode[]): Rows {
  const runtime = fields.filter((f) => f.engineWritten)
  const own = fields.filter((f) => !f.engineWritten)
  if (own.length <= FEW) return { plain: own, headings: [], more: [], runtime }
  const more = own.filter(unset)
  const shown = own.filter((f) => !unset(f))
  const titles = [...new Set(shown.flatMap((f) => (f.heading === undefined ? [] : [f.heading])))]
  return {
    plain: shown.filter((f) => f.heading === undefined),
    headings: titles.map((title) => ({ title, fields: shown.filter((f) => f.heading === title) })),
    more,
    runtime,
  }
}
