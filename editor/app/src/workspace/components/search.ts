// Finds components by plain words: the title first, then the search words, then the sentence. One
// wrong, missing, extra or swapped letter still finds.

import type { CatalogueRow } from './catalogue.ts'

const TYPO_LENGTH = 4

function tokens(text: string): string[] {
  return text.toLowerCase().split(/[^a-z0-9]+/).filter(Boolean)
}

/** Whether `a` turns into `b` with at most one edit (a swap of neighbours counts as one). */
export function oneEditApart(a: string, b: string): boolean {
  if (Math.abs(a.length - b.length) > 1) return false
  let i = 0
  while (i < a.length && i < b.length && a[i] === b[i]) i++
  if (i === a.length && i === b.length) return true
  const rest = (x: string, n: number) => x.slice(i + n)
  return (
    rest(a, 1) === rest(b, 1) ||
    rest(a, 1) === rest(b, 0) ||
    rest(a, 0) === rest(b, 1) ||
    (a[i] === b[i + 1] && a[i + 1] === b[i] && rest(a, 2) === rest(b, 2))
  )
}

function matchWord(token: string, word: string): number {
  if (word === token) return 3
  if (word.startsWith(token)) return 2
  if (token.length >= TYPO_LENGTH && oneEditApart(token, word)) return 1
  return 0
}

function best(token: string, words: readonly string[]): number {
  return words.reduce((top, word) => Math.max(top, matchWord(token, word)), 0)
}

function score(row: CatalogueRow, query: string[]): number {
  const title = tokens(row.title)
  const name = row.name.toLowerCase()
  let total = 0
  for (const token of query) {
    const inTitle = Math.max(best(token, title), name.startsWith(token) ? 2 : 0)
    // A typo in the title ranks below a right word among the search words.
    const titleScore = inTitle >= 2 ? inTitle * 80 : inTitle * 15
    const words = best(token, row.words) * 40
    const sentence = best(token, tokens(row.sentence)) * 5
    const here = Math.max(titleScore, words, sentence)
    if (here === 0) return 0
    total += here
  }
  // Among equals, and near equals, the one people reach for.
  if (row.rank !== undefined) total += 150 - row.rank * 2
  if (title.join(' ') === query.join(' ')) total += 1000
  return total
}

function popularity(row: CatalogueRow): number {
  return row.rank ?? 1000
}

/** The rows Add component lists for `query`, best first; with none, the most used first. */
export function searchComponents(rows: readonly CatalogueRow[], query: string): CatalogueRow[] {
  const offered = rows.filter((row) => !row.hidden)
  const asked = tokens(query)
  const ties = (a: CatalogueRow, b: CatalogueRow) =>
    popularity(a) - popularity(b) || a.title.localeCompare(b.title)
  if (asked.length === 0) return offered.sort(ties)
  return offered
    .map((row) => ({ row, points: score(row, asked) }))
    .filter((hit) => hit.points > 0)
    .sort((a, b) => b.points - a.points || ties(a.row, b.row))
    .map((hit) => hit.row)
}
