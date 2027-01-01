import { Tooltip as Base } from '@base-ui/react/tooltip'
import type { ReactElement } from 'react'
import { formatShortcut } from './shortcut.ts'
import styles from './Tooltip.module.css'

export interface TooltipProps {
  /** Nothing is shown when empty. */
  text?: string
  shortcut?: string
  side?: 'top' | 'bottom' | 'left' | 'right'
  /** One element that takes a ref and DOM props. */
  children: ReactElement<Record<string, unknown>>
}

export function Tooltip({ text, shortcut, side = 'bottom', children }: TooltipProps) {
  return (
    <Base.Root
      disabled={!text}
      // Escape that hides a tooltip still reaches the dialog or drag it was meant for.
      onOpenChange={(_, details) => details.reason === 'escape-key' && details.allowPropagation()}
    >
      <Base.Trigger delay={350} render={children} />
      <Base.Portal>
        <Base.Positioner className={styles.positioner} side={side} sideOffset={6}>
          <Base.Popup className={`ws ${styles.popup}`}>
            {text}
            {shortcut && <span className={styles.key}>{formatShortcut(shortcut)}</span>}
          </Base.Popup>
        </Base.Positioner>
      </Base.Portal>
    </Base.Root>
  )
}
