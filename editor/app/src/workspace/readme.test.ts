// Every code block of the README is a verbatim part of the example file it names.

import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { describe, expect, it } from 'vitest'

const FOLDER = fileURLToPath(new URL('./', import.meta.url))
const read = (path: string) => readFileSync(join(FOLDER, path), 'utf8').replace(/\r\n/g, '\n')

const BLOCK = /<!-- from (example\/[\w.]+) -->\n```\w*\n([\s\S]*?)```/g

describe('the README', () => {
  it('quotes the examples as they are', () => {
    const readme = read('README.md')
    const blocks = [...readme.matchAll(BLOCK)]
    expect(blocks.length).toBe(readme.split('\n```').length >> 1)
    expect(blocks.length).toBeGreaterThan(0)
    for (const [, file, code] of blocks) {
      expect(read(file!), file).toContain(code!)
    }
  })
})
