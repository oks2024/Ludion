import { useEffect, useRef, useState } from 'react'
import styles from './form.module.css'

export interface BoxProps {
  label: string
  /** The field's pointer, named when a save is refused beside unreadable text. */
  field: string
  value: string
  placeholder?: string
  /** Once per edit, with the text as typed. Returns why the text cannot be read, having written
   *  nothing. */
  onCommit: (text: string) => string | void
  /** True while typed text is waiting. */
  onDraft?: (drafting: boolean) => void
}

/** A text box for what the kit's number and colour fields cannot show: several values, nothing set,
 *  names. Like them it keeps the text on the way out; the write is built from what is held then. */
export function Box(props: BoxProps) {
  const [draft, setDraft] = useState<string | null>(null)
  const [wrong, setWrong] = useState<string | null>(null)
  const typing = useRef<{ text: string; from: string } | null>(null)
  const type = (text: string | null) => {
    typing.current = text === null ? null : { text, from: typing.current?.from ?? props.value }
    setDraft(text)
    setWrong(null)
    props.onDraft?.(text !== null)
  }
  const commit = () => {
    const pending = typing.current
    if (!pending) return
    const why = pending.text === pending.from ? undefined : props.onCommit(pending.text)
    // Unreadable text stays where it can be corrected.
    if (why) setWrong(why)
    else type(null)
  }
  const close = useRef(commit)
  close.current = commit
  useEffect(() => () => close.current(), [])
  return (
    <span className={styles.boxed}>
      <input
        className={styles.box}
        type="text"
        autoComplete="off"
        spellCheck={false}
        aria-label={props.label}
        aria-invalid={wrong !== null || undefined}
        aria-description={wrong ?? undefined}
        data-commits-on-blur
        data-field={props.field.slice(1)}
        placeholder={props.placeholder}
        value={draft ?? props.value}
        onChange={(event) => type(event.target.value)}
        onBlur={commit}
        onKeyDown={(event) => {
          if (event.key === 'Enter') commit()
          else if (event.key === 'Escape' && typing.current) {
            event.preventDefault()
            event.stopPropagation()
            type(null)
          }
        }}
      />
      {wrong !== null && (
        <span className={styles.error} role="alert">
          {wrong}
        </span>
      )}
    </span>
  )
}
