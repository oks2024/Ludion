import { Input } from '@base-ui/react/input'
import {
  useContext,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent,
  type PointerEvent,
} from 'react'
import { flushSync } from 'react-dom'
import { cx } from './cx.ts'
import { followPointer } from './drag.ts'
import { beginGesture, type Gesture } from './gesture.ts'
import { clamp, formatNumber, parseNumber, stepValue } from './numberText.ts'
import { FieldScrub } from './scrub.ts'
import { Tooltip } from './Tooltip.tsx'
import styles from './NumberField.module.css'

export interface NumberFieldProps {
  label: string
  value: number
  /** Each value passed through while a drag or a held arrow key goes on. */
  onPreview?: (value: number) => void
  /** Once per edit: one call is one undo step. */
  onCommit: (value: number) => void
  axis?: 'x' | 'y' | 'z'
  /** A short draggable name inside the box, for a field with no row label. */
  prefix?: string
  unit?: string
  /** What one arrow press or two pixels of drag add; Shift takes ten times as much. */
  step?: number
  min?: number
  max?: number
  disabledReason?: string
  error?: string
  className?: string
  /** True while another control sets this value: text that could not be read then goes. */
  discardRejected?: boolean
}

interface Draft {
  text: string
  /** The field was left and the text is no number: it stays, and nothing of it is sent. */
  rejected?: boolean
}

interface Typing extends Draft {
  /** The field as it was at the first keystroke: where the text is meant to land. */
  from: NumberFieldProps
}

const DRAG_SLOP = 3
const PIXELS_PER_STEP = 2
const NOT_A_NUMBER = 'This is not a number. Type a number, or press Escape to go back.'

export function NumberField(props: NumberFieldProps) {
  const { label, value, axis, prefix, unit, disabledReason, error, className } = props
  const [draft, setDraftState] = useState<Draft | null>(null)
  const [live, setLive] = useState<number | null>(null)
  // The handlers read refs: Enter then blur, or a window listener, must see the latest.
  const typing = useRef<Typing | null>(null)
  const keys = useRef<Gesture<number> | null>(null)
  const drag = useRef<(() => void) | null>(null)
  const input = useRef<HTMLInputElement>(null)
  const latest = useRef(props)
  latest.current = props
  const disabled = disabledReason !== undefined

  const setDraft = (text: string | null) => {
    // Text typed over a rejected one is a new edit: other fields may have changed since.
    const from = (!typing.current?.rejected && typing.current?.from) || latest.current
    typing.current = text === null ? null : { text, from }
    setDraftState(typing.current)
  }

  const limit = (n: number, { min, max }: NumberFieldProps) => clamp(n, min, max)

  /** Returns the value committed, if one was. */
  const commitDraft = () => {
    const pending = typing.current
    if (!pending) return
    const { text, from } = pending
    const parsed = parseNumber(text, from.unit)
    const shownText = text === formatNumber(from.value)
    if (parsed === null && !shownText) {
      typing.current = { ...pending, rejected: true }
      setDraftState(typing.current)
      return
    }
    setDraft(null)
    // Text that reads as the shown value is no edit: committing it would round the stored one. A
    // typed 0 is exact, and may stand over a value too small to be shown.
    if (parsed === null || (parsed !== 0 && shownText)) return
    const next = limit(parsed, from)
    if (next === from.value) return
    from.onCommit(next)
    return next
  }

  const endKeys = (keep: boolean) => {
    const gesture = keys.current
    if (!gesture) return
    keys.current = null
    setLive(null)
    if (keep) gesture.commit()
    else gesture.revert()
    return keep ? gesture.current : undefined
  }

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (disabled) return
    if (event.key === 'ArrowUp' || event.key === 'ArrowDown') {
      event.preventDefault()
      const typed = typing.current && parseNumber(typing.current.text, typing.current.from.unit)
      const from = keys.current ? null : typed === null ? latest.current : typing.current!.from
      const gesture = (keys.current ??= beginGesture(from!))
      const { step = 0.1 } = latest.current
      const direction = event.key === 'ArrowUp' ? 1 : -1
      const size = event.shiftKey ? step * 10 : step
      const next = limit(stepValue(typed ?? gesture.current, direction, size), latest.current)
      setDraft(null)
      setLive(next)
      gesture.move(next)
    } else if (event.key === 'Enter') {
      endKeys(true)
      commitDraft()
    } else if (event.key === 'Escape' && (typing.current || keys.current)) {
      event.preventDefault()
      event.stopPropagation()
      setDraft(null)
      endKeys(false)
    }
  }

  const startDrag = (event: PointerEvent) => {
    if (latest.current.disabledReason !== undefined || event.button !== 0) return
    event.preventDefault()
    drag.current?.()
    // The press takes no focus, so text waiting here or in another field is committed by hand,
    // and flushed so that the drag starts from what it left.
    let typed: number | undefined
    flushSync(() => {
      typed = endKeys(true) ?? commitDraft()
      setDraft(null)
      const focused = document.activeElement
      if (focused instanceof HTMLInputElement && focused !== input.current) focused.blur()
    })
    const gesture = beginGesture({ ...latest.current, value: typed ?? latest.current.value })
    const startX = event.clientX
    let moved = false
    const finish = (keep: boolean) => {
      stop()
      document.body.style.cursor = ''
      drag.current = null
      setLive(null)
      if (keep) gesture.commit()
      else gesture.revert()
    }
    const stop = followPointer({
      move: (e) => {
        const dx = e.clientX - startX
        if (!moved && Math.abs(dx) < DRAG_SLOP) return
        moved = true
        document.body.style.cursor = 'ew-resize'
        const { step = 0.1 } = latest.current
        const steps = Math.round(dx / PIXELS_PER_STEP)
        const next = limit(
          stepValue(gesture.start, steps, e.shiftKey ? step * 10 : step),
          latest.current,
        )
        if (next === gesture.current) return
        setLive(next)
        gesture.move(next)
      },
      release: () => finish(true),
      cancel: () => finish(false),
    })
    drag.current = () => finish(false)
  }

  useLayoutEffect(() => {
    if (!disabled) return
    drag.current?.()
    endKeys(false)
    setDraft(null)
    // Only the change to disabled ends an edit.
  }, [disabled])

  useLayoutEffect(() => {
    if (props.discardRejected && typing.current?.rejected) setDraft(null)
  }, [props.discardRejected])

  // A field that goes away keeps what was typed and puts a drag back.
  const close = useRef(() => {})
  close.current = () => {
    drag.current?.()
    endKeys(true)
    commitDraft()
  }
  useEffect(() => () => close.current(), [])

  const registerScrub = useContext(FieldScrub)
  const startRef = useRef(startDrag)
  startRef.current = startDrag
  const scrubsFromRow = !axis && !prefix
  useEffect(() => {
    if (scrubsFromRow) return registerScrub?.((event) => startRef.current(event))
  }, [registerScrub, scrubsFromRow])

  const tag = prefix ?? axis?.toUpperCase()
  const shown = disabled ? formatNumber(value) : (draft?.text ?? formatNumber(live ?? value))
  const reason = disabledReason ?? (draft?.rejected ? NOT_A_NUMBER : error)
  return (
    <Tooltip text={reason}>
      <span className={cx(styles.field, axis && styles[axis], className)}>
        {tag && (
          <span className={styles.tag} aria-hidden="true" onPointerDown={startDrag}>
            {tag}
          </span>
        )}
        <Input
          ref={input}
          className={cx(styles.input, !!tag && styles.tagged)}
          type="text"
          inputMode="decimal"
          autoComplete="off"
          spellCheck={false}
          aria-label={label}
          aria-invalid={draft?.rejected || error ? true : undefined}
          aria-disabled={disabled || undefined}
          aria-description={reason}
          data-commits-on-blur={disabled ? undefined : true}
          data-field={disabled ? undefined : label}
          data-disabled={disabled || undefined}
          readOnly={disabled}
          value={shown}
          onValueChange={(next) => !disabled && setDraft(next)}
          onFocus={(event) => event.currentTarget.select()}
          onBlur={() => {
            endKeys(true)
            commitDraft()
          }}
          onKeyDown={onKeyDown}
          onKeyUp={(event) => {
            if (event.key === 'ArrowUp' || event.key === 'ArrowDown') endKeys(true)
          }}
        />
        {unit && <span className={styles.unit}>{unit}</span>}
      </span>
    </Tooltip>
  )
}
