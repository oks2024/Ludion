// A poll can make differing values equal, or the reverse, which calls for another control. Swapping
// it under the user would commit what is half typed, so it stays while it is in use.

import { useRef, useState, type FocusEvent } from 'react'

export function useSteady(mixed: boolean) {
  const [focused, setFocused] = useState(false)
  const [drafting, setDrafting] = useState(false)
  const held = useRef(mixed)
  if (!focused && !drafting) held.current = mixed
  return {
    mixed: held.current,
    onDraft: setDrafting,
    focus: {
      onFocus: () => setFocused(true),
      onBlur: (event: FocusEvent) => {
        if (!event.currentTarget.contains(event.relatedTarget)) setFocused(false)
      },
    },
  }
}
