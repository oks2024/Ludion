import { ContextMenu as Base } from '@base-ui/react/context-menu'
import type { ReactElement } from 'react'
import { MenuPopup } from './MenuEntries.tsx'
import type { MenuEntry } from './menuModel.ts'

export interface ContextMenuProps {
  items: readonly MenuEntry[]
  /** The area that answers a right click: one element that takes a ref and DOM props. */
  children: ReactElement<Record<string, unknown>>
  onOpenChange?: (open: boolean) => void
}

export function ContextMenu({ items, children, onOpenChange }: ContextMenuProps) {
  return (
    <Base.Root onOpenChange={onOpenChange}>
      <Base.Trigger render={children} />
      <MenuPopup items={items} />
    </Base.Root>
  )
}
