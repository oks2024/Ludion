// The last colours used, kept by the browser. A failing storage only loses the memory.

const KEY = 'ludion.recentColours'
const MAX = 8

export function recentColours(): string[] {
  try {
    return (localStorage.getItem(KEY) ?? '').split(',').filter((c) => /^#[0-9a-f]{6}$/.test(c)).slice(0, MAX)
  } catch {
    return []
  }
}

export function rememberColour(hex: string): void {
  try {
    localStorage.setItem(KEY, [hex, ...recentColours().filter((c) => c !== hex)].slice(0, MAX).join(','))
  } catch {
    // Storage is full or blocked.
  }
}
