// An Inspector section for a component `Note { text }`.

import { useRef, useState } from 'react'
import type { InspectorSection, SectionProps } from '../inspector/contract.ts'

function NoteSection({ value, mixed, edit }: SectionProps) {
  const text = (value as { text?: string } | undefined)?.text ?? ''
  /** What is being typed; null when nothing is. A ref, because blur can follow Escape at once. */
  const typed = useRef<string | null>(null)
  const [draft, setDraft] = useState<string | null>(null)
  const show = (next: string | null) => {
    typed.current = next
    setDraft(next)
  }
  const commit = () => {
    if (typed.current === null) return
    edit.commit('/text', typed.current)
    show(null)
  }
  return (
    <input
      aria-label="Note text"
      value={draft ?? (mixed.has('/text') ? '' : text)}
      placeholder={mixed.has('/text') ? 'Several values' : undefined}
      onChange={(event) => {
        show(event.target.value)
        edit.preview('/text', event.target.value)
      }}
      onBlur={commit}
      onKeyDown={(event) => {
        if (event.key === 'Enter') commit()
        if (event.key === 'Escape' && typed.current !== null) {
          show(null)
          edit.cancel()
        }
      }}
    />
  )
}

export const noteSection: InspectorSection = {
  id: 'note',
  title: 'Note',
  icon: 'code',
  order: 100,
  component: 'Note',
  replaces: true,
  load: async () => ({ default: NoteSection }),
}
