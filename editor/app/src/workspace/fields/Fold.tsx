import { useContext, useState, type ReactNode } from 'react'
import { Section } from '../ui'
import { ErrorsContext } from './context.ts'
import { within } from './errors.ts'

export interface FoldProps {
  title: string
  /** The pointers inside: a refusal of one of them unfolds the group. */
  holds: readonly string[]
  defaultOpen?: boolean
  menu?: ReactNode
  children: ReactNode
}

export function Fold({ title, holds, defaultOpen = true, menu, children }: FoldProps) {
  const [open, setOpen] = useState(defaultOpen)
  const refused = [...useContext(ErrorsContext).keys()].some((p) => holds.some((h) => within(p, h)))
  // Stays unfolded once the refusal is corrected: folding would take the field from under the user.
  if (refused && !open) setOpen(true)
  return (
    <Section title={title} open={open || refused} onOpenChange={setOpen} menu={menu}>
      {children}
    </Section>
  )
}
