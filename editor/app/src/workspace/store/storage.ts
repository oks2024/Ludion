// Every read and write of browser storage: it can be absent (node) or refuse (private mode).

export function readStored(key: string): string | null {
  try {
    return localStorage.getItem(key)
  } catch {
    return null
  }
}

export function writeStored(key: string, value: string): void {
  try {
    localStorage.setItem(key, value)
  } catch {
    // The value stays in memory for this session.
  }
}
