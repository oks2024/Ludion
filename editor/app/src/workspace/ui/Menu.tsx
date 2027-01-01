import { Menu as Base } from '@base-ui/react/menu'
import type { ReactElement } from 'react'
import { MenuPopup } from './MenuEntries.tsx'
import type { MenuEntry } from './menuModel.ts'

export interface MenuProps {
  items: readonly MenuEntry[]
  /** The button that opens the menu: one element that takes a ref and DOM props. */
  trigger: ReactElement<Record<string, unknown>>
  open?: boolean
  onOpenChange?: (open: boolean) => void
  side?: 'top' | 'bottom' | 'left' | 'right'
  align?: 'start' | 'center' | 'end'
}

export function Menu({ items, trigger, open, onOpenChange, side, align = 'start' }: MenuProps) {
  return (
    <Base.Root open={open} onOpenChange={onOpenChange}>
      <Base.Trigger render={trigger} />
      <MenuPopup items={items} side={side} align={align} />
    </Base.Root>
  )
}
