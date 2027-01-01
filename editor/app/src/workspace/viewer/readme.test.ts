import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { describe, expect, it } from 'vitest'

const read = (name: string): string =>
  readFileSync(fileURLToPath(new URL(name, import.meta.url)))
    .toString()
    .replaceAll('\r\n', '\n')

describe('viewer README', () => {
  it('copies its code from example.tsx', () => {
    const blocks = [...read('./README.md').matchAll(/<!-- from example\.tsx -->\n```tsx\n([\s\S]*?)```/g)]
    const example = read('./example.tsx')
    expect(blocks.length).toBeGreaterThan(0)
    for (const [, block] of blocks) expect(example).toContain(block)
  })
})
