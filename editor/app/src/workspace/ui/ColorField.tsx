import { Input } from '@base-ui/react/input'
import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { parseHex } from './color.ts'
import { cx } from './cx.ts'
import { beginGesture, type Gesture } from './gesture.ts'
import { Tooltip } from './Tooltip.tsx'
import styles from './ColorField.module.css'

export interface ColorFieldProps {
  label: string
  /** `#rrggbb`. */
  value: string
  /** Each colour passed through while the picker is dragged. */
  onPreview?: (value: string) => void
  onCommit: (value: string) => void
  disabledReason?: string
}

export function ColorField({ label, value, onPreview, onCommit, disabledReason }: ColorFieldProps) {
  const [draft, setDraft] = useState<string | null>(null)
  // The text with the field as it was at the first keystroke: where it is meant to land.
  const typing = useRef<{ text: string; from: ColorFieldProps } | null>(null)
  const swatch = useRef<HTMLInputElement>(null)
  const pick = useRef<Gesture<string> | null>(null)
  const latest = useRef<ColorFieldProps>(null!)
  latest.current = { label, value, onPreview, onCommit, disabledReason }
  const disabled = disabledReason !== undefined
  const invalid = draft !== null && parseHex(draft) === null

  const edit = (text: string | null) => {
    typing.current =
      text === null ? null : { text, from: typing.current?.from ?? latest.current }
    setDraft(text)
  }
  const commitDraft = () => {
    const pending = typing.current
    if (!pending) return
    edit(null)
    const hex = parseHex(pending.text)
    if (hex !== null && hex !== parseHex(pending.from.value)) pending.from.onCommit(hex)
  }
  const endPick = (keep: boolean) => {
    const gesture = pick.current
    if (!gesture) return
    pick.current = null
    if (keep) gesture.commit()
    else gesture.revert()
  }
  const showStored = () => {
    if (swatch.current) swatch.current.value = parseHex(latest.current.value) ?? '#000000'
  }

  // React's onChange is the native `input`; only the native `change` marks the end of a pick.
  useEffect(() => {
    const element = swatch.current!
    const input = () => {
      if (latest.current.disabledReason !== undefined) return
      const from = latest.current
      pick.current ??= beginGesture({ ...from, value: parseHex(from.value) ?? from.value })
      pick.current.move(element.value)
    }
    const change = () => endPick(true)
    element.addEventListener('input', input)
    element.addEventListener('change', change)
    element.addEventListener('blur', change)
    return () => {
      element.removeEventListener('input', input)
      element.removeEventListener('change', change)
      element.removeEventListener('blur', change)
    }
  }, [])

  useEffect(() => {
    if (!pick.current) showStored()
  }, [value])

  useLayoutEffect(() => {
    if (!disabled) return
    endPick(false)
    edit(null)
    showStored()
    // Only the change to disabled ends an edit.
  }, [disabled])

  // A field that goes away keeps what was typed or picked.
  const close = useRef(() => {})
  close.current = () => {
    endPick(true)
    commitDraft()
  }
  useEffect(() => () => close.current(), [])

  return (
    <Tooltip text={disabledReason}>
      <span className={cx(styles.color, disabled && styles.disabled)}>
        <input
          ref={swatch}
          className={styles.swatch}
          type="color"
          aria-label={`${label} picker`}
          aria-disabled={disabled || undefined}
          aria-description={disabledReason}
          defaultValue={parseHex(value) ?? '#000000'}
          onClick={(event) => disabled && event.preventDefault()}
        />
        <Input
          className={styles.hex}
          type="text"
          autoComplete="off"
          spellCheck={false}
          aria-label={label}
          aria-invalid={invalid || undefined}
          aria-disabled={disabled || undefined}
          aria-description={invalid ? 'Write a colour such as #754d2b' : disabledReason}
          readOnly={disabled}
          value={disabled ? value : (draft ?? value)}
          onValueChange={(next) => !disabled && edit(next)}
          onBlur={commitDraft}
          onKeyDown={(event) => {
            if (event.key === 'Enter') commitDraft()
            else if (event.key === 'Escape' && typing.current) {
              event.preventDefault()
              event.stopPropagation()
              edit(null)
            }
          }}
        />
      </span>
    </Tooltip>
  )
}
