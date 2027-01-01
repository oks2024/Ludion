import type { ComponentPropsWithRef } from 'react'
import { cx } from './cx.ts'
import styles from './Chip.module.css'

export interface ChipProps extends Omit<ComponentPropsWithRef<'button'>, 'disabled'> {
  selected?: boolean
}

export function Chip({ selected = false, className, type = 'button', ...rest }: ChipProps) {
  return (
    <button {...rest} type={type} className={cx(styles.chip, className)} aria-pressed={selected} />
  )
}
