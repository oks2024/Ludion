import { useEffect, useState } from 'react'

/** A popup's open state, own or given. A disabled field is closed, and stays closed afterwards. */
export function useOpen(
  controlled: boolean | undefined,
  onOpenChange: ((open: boolean) => void) | undefined,
  disabled: boolean,
) {
  const [own, setOwn] = useState(false)
  const wanted = controlled ?? own
  const setOpen = (next: boolean) => {
    if (next && disabled) return
    setOwn(next)
    onOpenChange?.(next)
  }
  useEffect(() => {
    if (!disabled || !wanted) return
    setOwn(false)
    onOpenChange?.(false)
  }, [disabled, wanted, onOpenChange])
  return [wanted && !disabled, setOpen] as const
}
