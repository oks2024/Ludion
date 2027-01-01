import { Slider as Base } from '@base-ui/react/slider'
import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { cx } from './cx.ts'
import { followPointer } from './drag.ts'
import { beginGesture, type Gesture } from './gesture.ts'
import { NumberField } from './NumberField.tsx'
import { clamp } from './numberText.ts'
import { Tooltip } from './Tooltip.tsx'
import styles from './Slider.module.css'

export interface SliderProps {
  label: string
  value: number
  /** The range the bar covers; the number box may go past it, up to `hardMin` and `hardMax`. */
  min: number
  max: number
  hardMin?: number
  hardMax?: number
  step?: number
  unit?: string
  onPreview?: (value: number) => void
  onCommit: (value: number) => void
  disabledReason?: string
}

export function Slider({
  label,
  value,
  min,
  max,
  hardMin,
  hardMax,
  step = (max - min) / 100,
  unit,
  onPreview,
  onCommit,
  disabledReason,
}: SliderProps) {
  const [live, setLive] = useState<number | null>(null)
  const edit = useRef<Gesture<number> | null>(null)
  // Set from the press to the release. A cancelled drag goes on being reported until then.
  const drag = useRef<{ stop: () => void; cancelled: boolean } | null>(null)
  const disabled = disabledReason !== undefined

  const finish = (keep: boolean) => {
    const gesture = edit.current
    if (!gesture) return
    edit.current = null
    setLive(null)
    if (keep) gesture.commit()
    else gesture.revert()
  }
  const endDrag = () => {
    drag.current?.stop()
    drag.current = null
  }
  const cancelDrag = () => {
    if (drag.current) drag.current.cancelled = true
    finish(false)
  }
  const startDrag = () => {
    endDrag()
    const stop = followPointer({
      move: () => {},
      release: () => {
        finish(true)
        drag.current = null
      },
      cancel: cancelDrag,
    })
    drag.current = { stop, cancelled: false }
  }

  useLayoutEffect(() => {
    if (!disabled) return
    finish(false)
    endDrag()
    // Only the change to disabled ends an edit.
  }, [disabled])

  // A slider that goes away keeps a held arrow key and puts a drag back.
  const close = useRef(() => {})
  close.current = () => {
    finish(!drag.current)
    endDrag()
  }
  useEffect(() => () => close.current(), [])

  const bar = (
    <div
      className={cx(styles.bar, disabled && styles.disabled)}
      // A disabled thumb takes no focus, so the bar does, to say why.
      tabIndex={disabled ? 0 : undefined}
      aria-description={disabledReason}
      onPointerDownCapture={(event) => !disabled && event.button === 0 && startDrag()}
      onKeyDown={(event) => {
        if (event.key !== 'Escape' || !edit.current) return
        event.preventDefault()
        event.stopPropagation()
        finish(false)
      }}
      onKeyUp={() => !drag.current && finish(true)}
      onBlur={() => !drag.current && finish(true)}
    >
      <Base.Root
        className={styles.root}
        value={clamp(live ?? value, min, max)}
        min={min}
        max={max}
        step={step}
        largeStep={step * 10}
        disabled={disabled}
        onValueChange={(next) => {
          if (disabled || drag.current?.cancelled) return
          const gesture = (edit.current ??= beginGesture({ value, onPreview, onCommit }))
          setLive(next as number)
          gesture.move(next as number)
        }}
        onValueCommitted={(_, details) => {
          // A held arrow reports each repeat; its one commit waits for the key to come up.
          if (details.reason !== 'keyboard') finish(true)
        }}
      >
        <Base.Control className={styles.control}>
          <Base.Track className={styles.track}>
            <Base.Indicator className={styles.indicator} />
            <Base.Thumb className={styles.thumb} getAriaLabel={() => label} />
          </Base.Track>
        </Base.Control>
      </Base.Root>
    </div>
  )
  return (
    <div className={styles.slider}>
      <Tooltip text={disabledReason}>{bar}</Tooltip>
      <NumberField
        className={styles.number}
        label={label}
        value={live ?? value}
        min={hardMin}
        max={hardMax}
        step={step}
        unit={unit}
        onPreview={onPreview}
        onCommit={onCommit}
        disabledReason={disabledReason}
        discardRejected={live !== null}
      />
    </div>
  )
}
