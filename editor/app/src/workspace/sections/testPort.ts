// A `FieldPort` that holds the values itself and records every write, for tests and the demo.

import { withValue, type FieldPort } from '../fields/index.ts'

export function createTestPort(initial: readonly unknown[], changed: () => void = () => {}) {
  let values = initial
  const writes: [string, unknown][] = []
  const save = (pointer: string, next: readonly unknown[]) => {
    values = values.map((v, i) => (next[i] === undefined ? v : withValue(v, pointer, next[i])))
    changed()
  }
  const all = (value: unknown) => values.map(() => value)
  const port: FieldPort = {
    preview: () => {},
    previewEach: () => {},
    commit: (pointer, value) => {
      writes.push([pointer, value])
      save(pointer, all(value))
    },
    commitEach: (pointer, next) => {
      writes.push([pointer, next])
      save(pointer, next)
    },
    cancel: () => {},
  }
  return { port, writes, values: () => values }
}
