import { Button as Base } from '@base-ui/react/button'
import type { ComponentPropsWithRef } from 'react'
import { cx } from './cx.ts'
import { Icon, type IconName } from './icons.tsx'
import { Tooltip, type TooltipProps } from './Tooltip.tsx'
import styles from './IconButton.module.css'

export interface IconButtonProps
  extends Omit<ComponentPropsWithRef<'button'>, 'disabled' | 'children'> {
  icon: IconName
  /** The accessible name and the tooltip. */
  label: string
  shortcut?: string
  /** Set to make this a toggle. */
  pressed?: boolean
  disabledReason?: string
  size?: 'normal' | 'small'
  tooltipSide?: TooltipProps['side']
}

export function IconButton({
  icon,
  label,
  shortcut,
  pressed,
  disabledReason,
  size = 'normal',
  tooltipSide,
  className,
  type = 'button',
  ...rest
}: IconButtonProps) {
  return (
    <Tooltip
      text={disabledReason ? `${label}: ${disabledReason}` : label}
      shortcut={shortcut}
      side={tooltipSide}
    >
      <Base
        {...rest}
        type={type}
        className={cx(styles.button, size === 'small' && styles.small, className)}
        aria-label={label}
        aria-pressed={pressed}
        aria-description={disabledReason}
        disabled={disabledReason !== undefined}
        focusableWhenDisabled
      >
        <Icon name={icon} size={size === 'small' ? 14 : 16} />
      </Base>
    </Tooltip>
  )
}
