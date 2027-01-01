import type { NodeKind } from './model.ts'

/** Kinds drawn as one control, with no fields of their own under them. */
export const LEAF: ReadonlySet<NodeKind> = new Set(['number', 'vector', 'colour', 'switch', 'choice', 'text', 'name', 'asset', 'object'])
