// Play, step, speed and time for anything that moves. While it plays only the parts that show the
// time subscribe to it.

import {
  memo,
  useCallback,
  useEffect,
  useRef,
  useSyncExternalStore,
  type KeyboardEvent,
  type PointerEvent,
  type ReactNode,
} from 'react'
import { Button, cx, IconButton, Select } from '../ui/index.ts'
import { frameAt, SPEEDS, type TransportClock, type TransportState } from './transportClock.ts'
import styles from './TransportBar.module.css'

export interface TransportBarProps {
  clock: TransportClock
  /** What plays: a clip's name, or its frame rate. */
  label: string
  frames?: readonly { key: string; picture?: ReactNode }[]
  marks?: readonly { time: number; label: string }[]
  disabledReason?: string
}

/** `select` must answer a primitive, so that a change elsewhere in the state renders nothing. */
function useClock<T extends string | number | boolean | null>(
  clock: TransportClock,
  select: (state: TransportState) => T,
): T {
  return useSyncExternalStore(clock.watch, () => select(clock.getState()))
}

export function TransportBar({ clock, label, frames, marks, disabledReason }: TransportBarProps) {
  const playing = useClock(clock, (s) => s.playing)
  const speed = useClock(clock, (s) => s.speed)
  const length = useClock(clock, (s) => s.length)
  return (
    <div className={styles.bar}>
      <div className={styles.row}>
        <Button
          variant="ghost"
          className={styles.play}
          icon={playing ? 'pause' : 'play'}
          disabledReason={disabledReason}
          onClick={() => (playing ? clock.pause() : clock.play())}
        >
          {playing ? 'Pause' : 'Play'}
        </Button>
        <IconButton
          icon="step"
          label="Next frame"
          disabledReason={disabledReason}
          onClick={() => clock.stepBy(1)}
        />
        <Select
          label="Speed"
          className={styles.speed}
          options={SPEEDS.map((value) => ({ value: String(value), label: `${value}x` }))}
          value={String(speed)}
          onChange={(value) => clock.setSpeed(Number(value))}
          disabledReason={disabledReason}
        />
        <span className={styles.label}>{label}</span>
        <TimeText clock={clock} />
      </div>
      {length !== null &&
        (frames ? (
          <FrameStrip
            clock={clock}
            frames={frames}
            length={length}
            disabled={disabledReason !== undefined}
          />
        ) : (
          <TimeBar
            clock={clock}
            length={length}
            marks={marks}
            disabled={disabledReason !== undefined}
          />
        ))}
    </div>
  )
}

function TimeText({ clock }: { clock: TransportClock }) {
  const hundredths = useClock(clock, (s) => Math.round(s.time * 100))
  return <span className={styles.time}>{(hundredths / 100).toFixed(2)} s</span>
}

function FrameStrip({
  clock,
  frames,
  length,
  disabled,
}: {
  clock: TransportClock
  frames: NonNullable<TransportBarProps['frames']>
  length: number
  disabled: boolean
}) {
  const count = frames.length
  // The pictures share the length evenly; there may be fewer of them than engine steps.
  const each = length / count
  const current = useClock(clock, (s) => frameAt(s.time, each, count))
  const seek = useCallback((index: number) => clock.seek(index * each), [clock, each])
  return (
    <div className={styles.frames}>
      {frames.map((frame, index) => (
        <FrameCell
          key={frame.key}
          index={index}
          picture={frame.picture}
          on={index === current}
          disabled={disabled}
          onSeek={seek}
        />
      ))}
    </div>
  )
}

const FrameCell = memo(function FrameCell({
  index,
  picture,
  on,
  disabled,
  onSeek,
}: {
  index: number
  picture: ReactNode
  on: boolean
  disabled: boolean
  onSeek: (index: number) => void
}) {
  return (
    <button
      type="button"
      className={cx(styles.frame, on && styles.on)}
      aria-label={`Frame ${index + 1}`}
      aria-current={on || undefined}
      disabled={disabled}
      onClick={() => onSeek(index)}
    >
      {picture ?? index + 1}
    </button>
  )
})

function TimeBar({
  clock,
  length,
  marks,
  disabled,
}: {
  clock: TransportClock
  length: number
  marks: TransportBarProps['marks']
  disabled: boolean
}) {
  const time = useClock(clock, (s) => Math.round(s.time * 1000) / 1000)
  /** Set while dragging: whether to play on afterwards. */
  const drag = useRef<boolean | null>(null)
  const share = (at: number): string =>
    `${length > 0 ? Math.min(100, (at / length) * 100) : 0}%`

  const seekAt = (event: PointerEvent<HTMLDivElement>): void => {
    const box = event.currentTarget.getBoundingClientRect()
    if (box.width > 0) clock.seek(((event.clientX - box.left) / box.width) * length)
  }
  const end = useCallback((): void => {
    if (drag.current === true) clock.play()
    drag.current = null
  }, [clock])
  // A time bar that goes away mid-drag never sees the pointer come up.
  useEffect(() => end, [end])
  const onKeyDown = (event: KeyboardEvent): void => {
    if (event.key === 'ArrowLeft') clock.stepBy(-1)
    else if (event.key === 'ArrowRight') clock.stepBy(1)
    else if (event.key === 'Home') clock.seek(0)
    else if (event.key === 'End') clock.seek(length)
    else return
    event.preventDefault()
    event.stopPropagation()
  }

  return (
    <div className={styles.timeline}>
      <div
        className={cx(styles.track, disabled && styles.disabled)}
        role="slider"
        tabIndex={disabled ? -1 : 0}
        aria-label="Time"
        aria-valuemin={0}
        aria-valuemax={length}
        aria-valuenow={time}
        aria-valuetext={`${time.toFixed(2)} s`}
        aria-disabled={disabled || undefined}
        onKeyDown={disabled ? undefined : onKeyDown}
        onPointerDown={(event) => {
          if (disabled || event.button !== 0) return
          drag.current = clock.getState().playing
          event.currentTarget.setPointerCapture?.(event.pointerId)
          clock.pause()
          seekAt(event)
        }}
        onPointerMove={(event) => {
          if (drag.current !== null) seekAt(event)
        }}
        onPointerUp={end}
        onPointerCancel={end}
      >
        <div className={styles.line}>
          <div className={styles.done} style={{ width: share(time) }} />
        </div>
        {marks?.map((mark) => (
          <span
            key={`${mark.label} ${mark.time}`}
            className={styles.mark}
            style={{ left: share(mark.time) }}
            title={`${mark.label} at ${mark.time.toFixed(2)} s`}
          />
        ))}
        <span className={styles.head} style={{ left: share(time) }} />
      </div>
    </div>
  )
}
