// Which row shows a refusal: the field it points to, or the nearest one above it that is drawn.

import { childrenOf, type FieldNode } from './model.ts'

export interface FormError {
  readonly pointer: string
  readonly message: string
  /** What to do next. */
  readonly help: string
}

export const within = (pointer: string, outer: string): boolean =>
  pointer === outer || pointer.startsWith(`${outer}/`)

/** `opaque` rows draw nothing below them: an overridden or engine-written one. */
export function placeErrors(
  nodes: readonly FieldNode[],
  errors: readonly FormError[],
  opaque: (node: FieldNode) => boolean = (node) => node.engineWritten,
): Map<string, FormError[]> {
  const drawn: string[] = ['']
  const walk = (node: FieldNode): void => {
    drawn.push(node.pointer)
    if (!opaque(node)) childrenOf(node).forEach(walk)
  }
  nodes.forEach(walk)
  const placed = new Map<string, FormError[]>()
  for (const error of errors) {
    const home = drawn.filter((p) => within(error.pointer, p)).reduce((a, b) => (b.length > a.length ? b : a), '')
    placed.set(home, [...(placed.get(home) ?? []), error])
  }
  return placed
}
