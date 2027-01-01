import { Input } from '@base-ui/react/input'
import type { ComponentPropsWithRef } from 'react'
import { cx } from './cx.ts'
import { Icon } from './icons.tsx'
import styles from './SearchBox.module.css'

export interface SearchBoxProps
  extends Omit<ComponentPropsWithRef<'input'>, 'value' | 'onChange' | 'type' | 'className' | 'disabled'> {
  /** The accessible name; also the placeholder unless one is given. */
  label: string
  value: string
  onChange: (value: string) => void
  className?: string
}

export function SearchBox({
  label,
  value,
  onChange,
  placeholder = label,
  onKeyDown,
  className,
  ...rest
}: SearchBoxProps) {
  return (
    <div className={cx(styles.box, className)}>
      <Icon name="search" size={14} />
      <Input
        {...rest}
        className={styles.input}
        type="text"
        aria-label={label}
        placeholder={placeholder}
        value={value}
        onValueChange={(next) => onChange(next)}
        onKeyDown={(event) => {
          if (event.key === 'Escape' && value) {
            // Only the text goes: a dialog around the box stays open.
            event.preventDefault()
            event.stopPropagation()
            onChange('')
          }
          onKeyDown?.(event)
        }}
      />
      {value && (
        <button
          type="button"
          className={styles.clear}
          aria-label="Clear search"
          onClick={(event) => {
            const input = event.currentTarget.parentElement?.querySelector('input')
            onChange('')
            input?.focus()
          }}
        >
          <Icon name="close" size={12} />
        </button>
      )}
    </div>
  )
}
