import { Button as Base } from '@base-ui/react/button'
import type { ComponentPropsWithRef } from 'react'
import { cx } from './cx.ts'
import { Icon, type IconName } from './icons.tsx'
import { Tooltip } from './Tooltip.tsx'
import styles from './Button.module.css'

export interface ButtonProps extends Omit<ComponentPropsWithRef<'button'>, 'disabled'> {
  /** `ghost` is the borderless toolbar button. */
  variant?: 'plain' | 'primary' | 'danger' | 'ghost'
  size?: 'normal' | 'small'
  icon?: IconName
  /** Set to disable the button; the text says why. */
  disabledReason?: string
}

export function Button({
  variant = 'plain',
  size = 'normal',
  icon,
  disabledReason,
  className,
  children,
  type = 'button',
  ...rest
}: ButtonProps) {
  const button = (
    <Base
      {...rest}
      type={type}
      className={cx(styles.button, styles[variant], size === 'small' && styles.small, className)}
      disabled={disabledReason !== undefined}
      focusableWhenDisabled
      aria-description={disabledReason}
    >
      {icon && <Icon name={icon} />}
      {children}
    </Base>
  )
  return <Tooltip text={disabledReason}>{button}</Tooltip>
}
