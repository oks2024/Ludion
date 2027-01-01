// Which rows of a long list are mounted, and where to scroll to show one. Pure; `scrollTop` is
// relative to the first row.

export const ROW_HEIGHT = 22;

const OVERSCAN = 10;

/** The height assumed while there is no layout. */
const NO_LAYOUT_HEIGHT = 600;

/** The rows to mount: those in view, `OVERSCAN` more on each side. */
export function rowsInView(count: number, scrollTop: number, height: number): { start: number; end: number } {
  const view = height > 0 ? height : NO_LAYOUT_HEIGHT;
  const top = Math.max(0, Math.min(scrollTop, count * ROW_HEIGHT - view));
  return {
    start: Math.max(0, Math.floor(top / ROW_HEIGHT) - OVERSCAN),
    end: Math.min(count, Math.ceil((top + view) / ROW_HEIGHT) + OVERSCAN),
  };
}

/** The scroll position that brings row `index` into view, or null when it is in view. */
export function scrollFor(index: number, scrollTop: number, height: number): number | null {
  const view = height > 0 ? height : NO_LAYOUT_HEIGHT;
  const top = index * ROW_HEIGHT;
  if (top < scrollTop) return top;
  return top + ROW_HEIGHT > scrollTop + view ? Math.max(0, top + ROW_HEIGHT - view) : null;
}
