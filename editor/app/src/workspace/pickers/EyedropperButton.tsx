import { Button } from '@base-ui/react/button'
import { Pipette } from 'lucide-react'
import type { Ref } from 'react'
import { Tooltip } from '../ui/index.ts'
import styles from './EyedropperButton.module.css'

/** The kit's icon button, with the one icon it does not have. */
export function EyedropperButton({
  label,
  armed,
  disabledReason,
  onClick,
  ref,
}: {
  label: string
  armed: boolean
  disabledReason?: string
  onClick: () => void
  ref?: Ref<HTMLButtonElement>
}) {
  const hint = armed ? 'Stop picking' : `Click an object in the view for ${label}`
  return (
    <Tooltip text={disabledReason ?? hint}>
      <Button
        ref={ref}
        className={styles.button}
        aria-label={`Pick ${label} in the view`}
        aria-pressed={armed}
        aria-description={disabledReason}
        disabled={disabledReason !== undefined}
        focusableWhenDisabled
        onClick={onClick}
      >
        <Pipette size={14} strokeWidth={1.5} absoluteStrokeWidth aria-hidden="true" />
      </Button>
    </Tooltip>
  )
}
