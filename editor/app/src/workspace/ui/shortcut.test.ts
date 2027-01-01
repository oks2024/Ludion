import { describe, expect, it } from 'vitest'
import {
  formatShortcut,
  isTyping,
  matchesShortcut,
  matchShortcut,
  type ShortcutEvent,
} from './shortcut.ts'

const press = (key: string, code: string, mods: Partial<ShortcutEvent> = {}): ShortcutEvent => ({
  key,
  code,
  ctrlKey: false,
  metaKey: false,
  shiftKey: false,
  altKey: false,
  ...mods,
})

describe('formatShortcut', () => {
  it('writes Windows and macOS forms', () => {
    expect(formatShortcut('Mod+Shift+S', 'windows')).toBe('Ctrl+Shift+S')
    expect(formatShortcut('Mod+Shift+S', 'macos')).toBe('⇧⌘S')
    expect(formatShortcut('F2', 'windows')).toBe('F2')
    expect(formatShortcut('[', 'macos')).toBe('[')
    expect(formatShortcut('Delete', 'windows')).toBe('Del')
    expect(formatShortcut('Mod++', 'windows')).toBe('Ctrl++')
  })
})

describe('matchesShortcut', () => {
  it('takes Mod as Ctrl on Windows and Command on macOS, with exact modifiers', () => {
    const ctrlS = press('s', 'KeyS', { ctrlKey: true })
    expect(matchesShortcut(ctrlS, 'Mod+S', 'windows')).toBe(true)
    expect(matchesShortcut(ctrlS, 'Mod+S', 'macos')).toBe(false)
    expect(matchesShortcut(press('s', 'KeyS', { metaKey: true }), 'Mod+S', 'macos')).toBe(true)
    expect(matchesShortcut(ctrlS, 'Mod+Shift+S', 'windows')).toBe(false)
    expect(matchesShortcut(ctrlS, 'S', 'windows')).toBe(false)
  })

  it('follows the printed letter on AZERTY, never the position', () => {
    // AZERTY: the key printed Z is at QWERTY's W, and the other way round.
    const z = press('z', 'KeyW', { ctrlKey: true })
    expect(matchesShortcut(z, 'Mod+Z', 'windows')).toBe(true)
    expect(matchesShortcut(z, 'Mod+W', 'windows')).toBe(false)
    expect(matchesShortcut(press('a', 'KeyQ'), 'A', 'windows')).toBe(true)
    expect(matchesShortcut(press('a', 'KeyQ'), 'Q', 'windows')).toBe(false)
  })

  it('falls back to the position when the layout types no Latin character', () => {
    expect(matchesShortcut(press('&', 'Digit1'), '1', 'windows')).toBe(true)
    expect(matchesShortcut(press('я', 'KeyZ', { ctrlKey: true }), 'Mod+Z', 'windows')).toBe(true)
  })

  it('takes a French AltGr character as that character, never as Ctrl+Alt', () => {
    const altGr = { ctrlKey: true, altKey: true }
    expect(matchesShortcut(press('[', 'Digit5', altGr), '[', 'windows')).toBe(true)
    expect(matchesShortcut(press(']', 'Minus', altGr), ']', 'windows')).toBe(true)
    expect(matchesShortcut(press('`', 'Digit7', altGr), '`', 'windows')).toBe(true)
    expect(matchesShortcut(press('Dead', 'Digit7', altGr), '`', 'windows')).toBe(true)
    expect(matchesShortcut(press('Dead', 'BracketLeft'), '`', 'windows')).toBe(false)
    expect(matchesShortcut(press('[', 'Digit5', altGr), 'Mod+Alt+5', 'windows')).toBe(false)
    expect(matchesShortcut(press('[', 'Digit5', altGr), 'Mod+Alt+[', 'windows')).toBe(false)
    // Real Ctrl+Alt on a key with nothing behind AltGr still counts.
    expect(matchesShortcut(press('&', 'Digit1', altGr), 'Mod+Alt+1', 'windows')).toBe(true)
  })

  it('ignores the Shift or AltGr a layout needs to type punctuation', () => {
    expect(matchesShortcut(press('[', 'Digit5', { ctrlKey: true, altKey: true }), '[', 'windows')).toBe(true)
    expect(matchesShortcut(press('?', 'Slash', { shiftKey: true }), '?', 'windows')).toBe(true)
    expect(matchesShortcut(press('[', 'BracketLeft', { ctrlKey: true }), '[', 'windows')).toBe(false)
    expect(matchesShortcut(press('Delete', 'Delete', { shiftKey: true }), 'Delete', 'windows')).toBe(false)
  })
})

describe('position fallback', () => {
  const exact = (e: ShortcutEvent, s: string) => matchShortcut(e, s, 'windows')

  it('never turns punctuation into a letter', () => {
    expect(exact(press(',', 'KeyM'), 'M')).toBeNull()
    expect(exact(press(',', 'KeyM', { ctrlKey: true }), 'Mod+M')).toBeNull()
    expect(matchShortcut(press('Â', 'KeyW', { altKey: true }), 'Alt+W', 'macos')).toBeNull()
  })

  it('says whether a digit was typed or only sits there', () => {
    expect(exact(press('6', 'Digit6', { shiftKey: false }), '6')).toBe('exact')
    expect(exact(press('-', 'Digit6'), '6')).toBe('position')
    expect(exact(press('-', 'Digit6'), '-')).toBe('exact')
  })

  it('takes what a Mac types with Option or Shift, Space, and a named Shift', () => {
    expect(matchShortcut(press('[', 'Digit5', { altKey: true }), '[', 'macos')).toBe('exact')
    expect(matchShortcut(press('[', 'Digit5', { altKey: true, shiftKey: true }), '[', 'macos')).toBe('exact')
    expect(exact(press(' ', 'Space'), 'Space')).toBe('exact')
    expect(exact(press('[', 'BracketLeft', { ctrlKey: true }), 'Mod+Shift+[')).toBeNull()
  })
})

describe('isTyping', () => {
  const inside = (selector: string, type?: string) => {
    const entry = { tagName: selector.toUpperCase(), type }
    return {
      closest: (list: string) => (list.split(', ').some((s) => s.startsWith(selector)) ? entry : null),
    } as unknown as EventTarget
  }

  it('is true in text entry, code editor and terminal only', () => {
    for (const s of ['textarea', 'select', '[contenteditable]', '.cm-editor', '.xterm']) {
      expect(isTyping(inside(s)), s).toBe(true)
    }
    expect(isTyping(inside('input', 'text'))).toBe(true)
    expect(isTyping(inside('input', 'checkbox'))).toBe(false)
    expect(isTyping(inside('div'))).toBe(false)
    expect(isTyping(null)).toBe(false)
  })
})
