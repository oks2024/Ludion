import { Checkbox as Base } from '@base-ui/react/checkbox'
import { cx } from './cx.ts'
import { Icon } from './icons.tsx'
import { Tooltip } from './Tooltip.tsx'
import styles from './Checkbox.module.css'

export interface CheckboxProps {
  label: string
  checked: boolean
  /** Some of several things are on and some off. */
  mixed?: boolean
  onChange: (checked: boolean) => void
  /** Keeps the label for a screen reader only. */
  hideLabel?: boolean
  disabledReason?: string
}

export function Checkbox({
  label,
  checked,
  mixed,
  onChange,
  hideLabel,
  disabledReason,
}: CheckboxProps) {
  const disabled = disabledReason !== undefined
  return (
    <Tooltip text={disabledReason}>
      <label className={cx(styles.row, disabled && styles.disabled)}>
        <Base.Root
          className={styles.box}
          checked={checked}
          indeterminate={mixed}
          onCheckedChange={(next) => onChange(next)}
          readOnly={disabled}
          aria-label={label}
          aria-disabled={disabled || undefined}
          aria-description={disabledReason}
        >
          <Base.Indicator className={styles.indicator}>
            {mixed ? <span className={styles.dash} /> : <Icon name="check" size={12} />}
          </Base.Indicator>
        </Base.Root>
        {!hideLabel && <span className={styles.label}>{label}</span>}
      </label>
    </Tooltip>
  )
}
