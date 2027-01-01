import { describe, expect, it } from 'vitest'
import type { DocumentKind } from './contract.ts'
import { kindFor } from './kinds.ts'

const kind = (id: string, priority?: number): DocumentKind => ({
  id,
  label: id,
  icon: 'code',
  opens: { kinds: ['sprite'], priority },
  load: async () => {
    throw new Error('not loaded')
  },
})

const asset = { file: 'a.yaml', kind: 'sprite', name: 'a' }

describe('kindFor', () => {
  it('takes the highest priority, and the first among equals', () => {
    expect(kindFor(asset, [kind('a'), kind('b', 2), kind('c', 1)])?.id).toBe('b')
    expect(kindFor(asset, [kind('a'), kind('b', 0)])?.id).toBe('a')
    expect(kindFor({ ...asset, kind: 'mesh' }, [kind('a')])).toBeNull()
  })
})
