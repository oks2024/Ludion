import type { IconName } from './icons.tsx'

export interface MenuItem {
  kind: 'item'
  label: string
  icon?: IconName
  shortcut?: string
  /** A second, quieter line. */
  hint?: string
  /** Set to make the item a toggle; the menu stays open. */
  checked?: boolean
  danger?: boolean
  disabledReason?: string
  run: () => void
}

export interface MenuSubmenu {
  kind: 'submenu'
  label: string
  icon?: IconName
  disabledReason?: string
  items: MenuEntry[]
}

export type MenuEntry =
  | MenuItem
  | MenuSubmenu
  | { kind: 'separator' }
  | { kind: 'heading'; label: string }

export interface MenuSection {
  heading?: string
  /** A separator stands above this section. */
  separated: boolean
  entries: (MenuItem | MenuSubmenu)[]
}

/** Splits a flat list at headings and separators, so each heading can label its own group. */
export function menuSections(entries: readonly MenuEntry[]): MenuSection[] {
  const sections: MenuSection[] = []
  let next: MenuSection = { separated: false, entries: [] }
  const flush = () => {
    if (next.entries.length) sections.push(next)
  }
  for (const entry of entries) {
    if (entry.kind === 'separator') {
      flush()
      next = { separated: sections.length > 0, entries: [] }
    } else if (entry.kind === 'heading') {
      flush()
      next = {
        heading: entry.label,
        separated: next.separated && !next.entries.length,
        entries: [],
      }
    } else {
      next.entries.push(entry)
    }
  }
  flush()
  return sections
}
