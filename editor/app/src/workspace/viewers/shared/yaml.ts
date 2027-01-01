// A project file's text as values, with the line of each for error messages.

import {
  isAlias,
  isCollection,
  isMap,
  isScalar,
  isSeq,
  LineCounter,
  parseDocument,
  visit,
  type Document,
  type Node,
} from 'yaml'
import { FileError } from './watchedFile.ts'

export interface YamlFile {
  readonly value: Record<string, unknown>
  /** 1-based; the nearest parent's line when the place itself is missing. */
  lineOf(place: readonly (string | number)[]): number | null
  /** Throws a `FileError` at that place. */
  fail(place: readonly (string | number)[], message: string): never
}

/** Where the innermost quoted text or bracket that ends at `offset` starts; null if none does. */
function openedAt(doc: Document, offset: number): number | null {
  let start: number | null = null
  // Outer nodes are visited first, so the last match is the innermost.
  visit(doc, (_, node) => {
    const open = isScalar(node)
      ? node.type === 'QUOTE_DOUBLE' || node.type === 'QUOTE_SINGLE'
      : isCollection(node) && node.flow
    const range = (node as Node).range
    if (open && range && range[1] === offset) start = range[0]
  })
  return start
}

/** Where the first alias without its anchor stands. */
function looseAlias(doc: Document): number | null {
  let offset: number | null = null
  visit(doc, {
    Alias(_, node) {
      if (node.resolve(doc)) return undefined
      offset = node.range?.[0] ?? null
      return visit.BREAK
    },
  })
  return offset
}

/** Throws a `FileError` with the line when the text is not valid. */
export function readYaml(text: string, file: string): YamlFile {
  const counter = new LineCounter()
  const doc = parseDocument(text, { lineCounter: counter, prettyErrors: false })
  const lineAt = (offset: number) => counter.linePos(offset).line
  const mistake = (offset: number | null, why: string) =>
    new FileError('This file has a mistake, so it cannot be read.', {
      file,
      line: offset === null ? null : lineAt(offset),
      detail: why.split('\n')[0],
    })

  const error = doc.errors[0]
  if (error) {
    // The parser notices an unclosed quote or bracket where it gives up, which can be far below.
    if (error.code !== 'MISSING_CHAR' && error.code !== 'BAD_INDENT') {
      throw mistake(error.pos[0], error.message)
    }
    const start = openedAt(doc, error.pos[0])
    if (start !== null) throw mistake(start, error.message)
    throw mistake(error.pos[0], `On or before this line: ${error.message}`)
  }
  let value: unknown
  try {
    value = doc.toJS()
  } catch (thrown) {
    // An alias without its anchor parses, and only fails here.
    throw mistake(looseAlias(doc), thrown instanceof Error ? thrown.message : String(thrown))
  }
  if (value === null || value === undefined) {
    throw new FileError('This file is empty. Put its contents back, then save it.', { file })
  }
  if (typeof value !== 'object' || Array.isArray(value)) {
    throw new FileError(
      'This file must be a list of named settings, such as "name: ship". Restore its contents, then save it.',
      { file, line: 1 },
    )
  }

  const startOf = (node: unknown): number | null => {
    const range = (node as Node | null | undefined)?.range
    return range ? lineAt(range[0]) : null
  }

  const lineOf = (place: readonly (string | number)[]) => {
    let node: unknown = doc.contents
    let line = startOf(node)
    for (const step of place) {
      if (isAlias(node)) node = node.resolve(doc)
      if (isMap(node)) {
        const pair = node.items.find(
          (item) => String(isScalar(item.key) ? item.key.value : item.key) === String(step),
        )
        if (!pair) break
        // The key's line: a block's own value starts one line further down.
        line = startOf(pair.key) ?? line
        node = pair.value
      } else if (isSeq(node) && typeof step === 'number' && step in node.items) {
        node = node.items[step]
        line = startOf(node) ?? line
      } else break
    }
    return line
  }

  return {
    value: value as Record<string, unknown>,
    lineOf,
    fail(place, message) {
      throw new FileError(message, { file, line: lineOf(place) })
    },
  }
}
