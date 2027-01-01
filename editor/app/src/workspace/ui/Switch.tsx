import { Switch as Base } from '@base-ui/react/switch'
import { Tooltip } from './Tooltip.tsx'
import styles from './Switch.module.css'

export interface SwitchProps {
  label: string
  checked: boolean
  onChange: (checked: boolean) => void
  disabledReason?: string
}

export function Switch({ label, checked, onChange, disabledReason }: SwitchProps) {
  const disabled = disabledReason !== undefined
  return (
    <Tooltip text={disabledReason}>
      <Base.Root
        className={styles.switch}
        checked={checked}
        onCheckedChange={(next) => onChange(next)}
        readOnly={disabled}
        aria-label={label}
        aria-disabled={disabled || undefined}
        aria-description={disabledReason}
        data-disabled={disabled || undefined}
      >
        <Base.Thumb className={styles.thumb} />
      </Base.Root>
    </Tooltip>
  )
}
