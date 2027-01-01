import { useCallback, useRef, useState, type ReactNode } from 'react'
import { cx } from './cx.ts'
import { FieldScrub, type ScrubStart } from './scrub.ts'
import { Tooltip } from './Tooltip.tsx'
import styles from './FieldRow.module.css'

export interface FieldRowProps {
  label: string
  /** Shown as the label's tooltip. */
  description?: string
  /** The value holds only until the game stops. */
  temporary?: boolean
  trailing?: ReactNode
  children: ReactNode
}

export function FieldRow({ label, description, temporary, trailing, children }: FieldRowProps) {
  const scrub = useRef<ScrubStart | null>(null)
  const [scrubbable, setScrubbable] = useState(false)
  const register = useCallback((start: ScrubStart) => {
    scrub.current = start
    setScrubbable(true)
    return () => {
      scrub.current = null
      setScrubbable(false)
    }
  }, [])
  return (
    <div className={cx(styles.row, temporary && styles.temporary)}>
      <Tooltip text={description} side="left">
        <span
          className={cx(styles.label, scrubbable && styles.scrub)}
          tabIndex={description ? 0 : undefined}
          aria-description={description}
          onPointerDown={(event) => scrub.current?.(event)}
        >
          {label}
        </span>
      </Tooltip>
      <div className={styles.value}>
        <FieldScrub.Provider value={register}>{children}</FieldScrub.Provider>
        {trailing}
      </div>
    </div>
  )
}
