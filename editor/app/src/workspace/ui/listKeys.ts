import { clamp } from './numberText.ts'

/** The row a key moves to, `null` when the key moves nowhere. `active` is -1 before any row. */
export function nextRow(key: string, active: number, count: number, page: number): number | null {
  if (count === 0) return null
  const moves: Record<string, number> = {
    ArrowUp: active < 0 ? 0 : active - 1,
    ArrowDown: active + 1,
    PageUp: active - page,
    PageDown: active + page,
    Home: 0,
    End: count - 1,
  }
  return key in moves ? clamp(moves[key], 0, count - 1) : null
}

/** True for a press on a control inside a row or card, which is not a press on the row. */
export function onControl(event: { target: EventTarget }): boolean {
  return (event.target as Element).closest('button, input, [data-no-select]') !== null
}

export function gridColumns(width: number, minCardWidth: number, gap: number): number {
  return Math.max(1, Math.floor((width + gap) / (minCardWidth + gap)))
}

/** As `nextRow`, for cards laid out left to right over `columns`. */
export function nextCard(
  key: string,
  active: number,
  count: number,
  columns: number,
  pageRows: number,
): number | null {
  if (count === 0) return null
  if (active < 0) return key.startsWith('Arrow') || key === 'Home' ? 0 : null
  if (key === 'ArrowLeft') return Math.max(0, active - 1)
  if (key === 'ArrowRight') return Math.min(count - 1, active + 1)
  if (key === 'Home') return 0
  if (key === 'End') return count - 1
  const rows: Record<string, number> = {
    ArrowUp: -1,
    ArrowDown: 1,
    PageUp: -pageRows,
    PageDown: pageRows,
  }
  if (!(key in rows)) return null
  const row = Math.floor(active / columns)
  const last = Math.floor((count - 1) / columns)
  const target = clamp(row + rows[key], 0, last)
  // A short last row keeps the cursor on its final card.
  return target === row ? active : Math.min(count - 1, target * columns + (active % columns))
}
