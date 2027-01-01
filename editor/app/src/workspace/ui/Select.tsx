import { Select as Base } from '@base-ui/react/select'
import { useState } from 'react'
import { cx } from './cx.ts'
import { Icon, type IconName } from './icons.tsx'
import { useLayerClass } from './layer.ts'
import { Tooltip } from './Tooltip.tsx'
import styles from './Select.module.css'

export interface SelectOption<T extends string> {
  value: T
  label: string
  icon?: IconName
}

export interface SelectProps<T extends string> {
  label: string
  options: readonly SelectOption<T>[]
  value: T | null
  onChange: (value: T) => void
  placeholder?: string
  disabledReason?: string
  className?: string
}

/** Past this many options the list gets a search box. */
const SEARCH_ABOVE = 12

export function Select<T extends string>({
  label,
  options,
  value,
  onChange,
  placeholder = 'Choose…',
  disabledReason,
  className,
}: SelectProps<T>) {
  const [open, setOpen] = useState(false)
  const layer = useLayerClass()
  const disabled = disabledReason !== undefined
  const searchable = options.length > SEARCH_ABOVE
  const current = options.find((option) => option.value === value)
  const items = options.map((option) => (
    <Base.Item key={option.value} className={styles.item} value={option.value} label={option.label}>
      {option.icon && <Icon name={option.icon} />}
      <Base.ItemText className={styles.text}>{option.label}</Base.ItemText>
      <Base.ItemIndicator className={styles.indicator}>
        <Icon name="check" size={14} />
      </Base.ItemIndicator>
    </Base.Item>
  ))
  const root = (
    <Base.Root
      value={value}
      onValueChange={(next) => next !== null && onChange(next as T)}
      open={open && !disabled}
      onOpenChange={setOpen}
      readOnly={disabled}
    >
      <Tooltip text={disabledReason}>
        <Base.Trigger
          className={cx(styles.trigger, className)}
          aria-label={label}
          aria-disabled={disabled || undefined}
          aria-description={disabledReason}
          data-disabled={disabled || undefined}
        >
          {current?.icon && <Icon name={current.icon} />}
          <span className={cx(styles.text, !current && styles.placeholder)}>
            {current?.label ?? placeholder}
          </span>
          <Icon name="chevron-down" size={14} />
        </Base.Trigger>
      </Tooltip>
      <Base.Portal>
        <Base.Positioner
          className={cx(styles.positioner, layer)}
          sideOffset={4}
          alignItemWithTrigger={false}
          collisionPadding={8}
        >
          <Base.Popup className={`ws ${styles.popup}`}>
            {searchable ? (
              <>
                <Base.Input
                  className={styles.search}
                  aria-label={`Search ${label}`}
                  placeholder="Search"
                />
                <Base.Empty className={styles.empty}>Nothing matches</Base.Empty>
                <Base.List className={styles.list}>{items}</Base.List>
              </>
            ) : (
              <Base.List className={styles.list}>{items}</Base.List>
            )}
          </Base.Popup>
        </Base.Positioner>
      </Base.Portal>
    </Base.Root>
  )
  return searchable ? <Base.FilterProvider>{root}</Base.FilterProvider> : root
}
