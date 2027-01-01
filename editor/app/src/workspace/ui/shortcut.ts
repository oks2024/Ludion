// Shortcuts are written once, platform-neutral: `Mod+Shift+S`, `F2`, `[`, `Delete`.
// `Mod` is Ctrl on Windows and Command on macOS.

export type Platform = 'windows' | 'macos'

export function currentPlatform(): Platform {
  return typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.platform)
    ? 'macos'
    : 'windows'
}

export type ShortcutEvent = Pick<
  KeyboardEvent,
  'key' | 'code' | 'ctrlKey' | 'metaKey' | 'shiftKey' | 'altKey'
>

type Modifier = 'Mod' | 'Ctrl' | 'Alt' | 'Shift'

interface Parsed {
  mods: ReadonlySet<Modifier>
  key: string
}

function parse(shortcut: string): Parsed {
  // A trailing "+" is the plus key itself, not a separator.
  const plus = shortcut === '+' || shortcut.endsWith('++')
  const parts = (plus ? shortcut.slice(0, -1) : shortcut).split('+').filter(Boolean)
  const key = plus ? '+' : (parts.pop() ?? '')
  return { mods: new Set(parts as Modifier[]), key }
}

const MAC_MODS: [Modifier, string][] = [
  ['Ctrl', '⌃'],
  ['Alt', '⌥'],
  ['Shift', '⇧'],
  ['Mod', '⌘'],
]
const WINDOWS_MODS: [Modifier, string][] = [
  ['Mod', 'Ctrl'],
  ['Ctrl', 'Ctrl'],
  ['Alt', 'Alt'],
  ['Shift', 'Shift'],
]

const MAC_KEYS: Record<string, string> = {
  Delete: '⌦',
  Backspace: '⌫',
  Enter: '↩',
  Escape: 'Esc',
  ArrowUp: '↑',
  ArrowDown: '↓',
  ArrowLeft: '←',
  ArrowRight: '→',
}
const WINDOWS_KEYS: Record<string, string> = {
  Delete: 'Del',
  Escape: 'Esc',
  ArrowUp: '↑',
  ArrowDown: '↓',
  ArrowLeft: '←',
  ArrowRight: '→',
}

export function formatShortcut(shortcut: string, platform: Platform = currentPlatform()): string {
  const { mods, key } = parse(shortcut)
  const mac = platform === 'macos'
  const names = (mac ? MAC_MODS : WINDOWS_MODS)
    .filter(([mod]) => mods.has(mod))
    .map(([, label]) => label)
  const label = (mac ? MAC_KEYS : WINDOWS_KEYS)[key] ?? (key.length === 1 ? key.toUpperCase() : key)
  return mac ? names.join('') + label : [...names, label].join('+')
}

const LATIN = /^[a-z0-9]$/i

/** Characters that European layouts put behind AltGr. */
const ALT_GR_CHARACTERS = new Set('[]{}\\|@#^`~€¤')

export type ShortcutMatch = 'exact' | 'position'

const NAMED_KEYS: Record<string, string> = { space: ' ' }

/** A letter of a script other than Latin: Cyrillic, Greek and the like. */
const OTHER_SCRIPT = /^(?!\p{Script=Latin})\p{L}$/u

/**
 * `event.key` wins: it is the character the layout types, so on AZERTY `Mod+Z` is the key printed
 * Z (which sits where QWERTY has W). The physical position (`event.code`) stands in only where the
 * layout cannot type the shortcut's character: a letter under another script, and a digit on a row
 * that types `&é"` unshifted. A digit found by position gives way to an exact match, since that
 * row also types `-` and `_`.
 */
function keyMatch(event: ShortcutEvent, key: string): ShortcutMatch | null {
  const wanted = NAMED_KEYS[key.toLowerCase()] ?? key.toLowerCase()
  if (event.key.toLowerCase() === wanted) return 'exact'
  // The backtick is a dead key on French (AltGr+7) and US international keyboards, so no
  // character arrives to compare.
  if (key === '`' && event.key === 'Dead') {
    const french = event.code === 'Digit7' && event.ctrlKey && event.altKey
    return french || event.code === 'Backquote' ? 'exact' : null
  }
  if (/^\d$/.test(key)) {
    return !LATIN.test(event.key) && event.code === `Digit${key}` ? 'position' : null
  }
  return LATIN.test(key) && OTHER_SCRIPT.test(event.key) && event.code === `Key${key.toUpperCase()}`
    ? 'position'
    : null
}

/** How a key press meets a shortcut: by the character typed, by the key's position, or not. */
export function matchShortcut(
  event: ShortcutEvent,
  shortcut: string,
  platform: Platform = currentPlatform(),
): ShortcutMatch | null {
  const { mods, key } = parse(shortcut)
  const mac = platform === 'macos'
  const ctrl = mods.has('Ctrl') || (!mac && mods.has('Mod'))
  const meta = mac && mods.has('Mod')
  // Windows reports AltGr as Ctrl+Alt. When it types a character, neither is a modifier of the
  // shortcut: French AltGr+5 is `[`, never `Mod+Alt+5`.
  const altGr = !mac && event.ctrlKey && event.altKey
  const typed = altGr && (ALT_GR_CHARACTERS.has(event.key) || event.key === 'Dead')
  const symbol = key.length === 1 && !LATIN.test(key)
  const bare = !mods.has('Mod') && !mods.has('Ctrl') && !mods.has('Alt')
  if (typed && !(symbol && bare)) return null
  if (symbol && bare) {
    // Shift, AltGr and a Mac's Option are how a layout types the character.
    const held = !altGr && (event.ctrlKey || (!mac && event.altKey))
    return event.metaKey || held ? null : keyMatch(event, key)
  }
  // A punctuation key may need Shift to be typed; one the shortcut names must still be down.
  const shift = symbol ? event.shiftKey || !mods.has('Shift') : event.shiftKey === mods.has('Shift')
  return event.ctrlKey === ctrl && event.metaKey === meta && event.altKey === mods.has('Alt') && shift
    ? keyMatch(event, key)
    : null
}

export function matchesShortcut(
  event: ShortcutEvent,
  shortcut: string,
  platform: Platform = currentPlatform(),
): boolean {
  return matchShortcut(event, shortcut, platform) !== null
}

const TEXT_ENTRY =
  'input, textarea, select, [contenteditable]:not([contenteditable="false"]), .cm-editor, .xterm'

// Input types that take no typed text keep the window's shortcuts working.
const NOT_TYPING = new Set(['button', 'checkbox', 'radio', 'range', 'color', 'submit', 'reset'])

/** True when a key press on `target` belongs to text entry rather than to a shortcut. */
export function isTyping(target: EventTarget | null): boolean {
  const element = target as Element | null
  if (typeof element?.closest !== 'function') return false
  const entry = element.closest(TEXT_ENTRY)
  if (!entry) return false
  return !(entry.tagName === 'INPUT' && NOT_TYPING.has((entry as HTMLInputElement).type))
}
