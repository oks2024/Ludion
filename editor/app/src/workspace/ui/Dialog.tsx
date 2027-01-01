import { Dialog as Base } from '@base-ui/react/dialog'
import type { ReactNode } from 'react'
import { Button } from './Button.tsx'
import { InDialog } from './layer.ts'
import { Spinner } from './Spinner.tsx'
import styles from './Dialog.module.css'

export interface DialogAction {
  label: string
  run: () => void
  kind?: 'primary' | 'danger'
  disabledReason?: string
}

export interface DialogProps {
  open: boolean
  /** Escape, the close button and a click outside all ask for this. */
  onClose: () => void
  title: string
  children?: ReactNode
  actions?: DialogAction[]
  /** While set, the dialog cannot be closed and its actions wait. Says what is going on. */
  busy?: string
}

export function Dialog({ open, onClose, title, children, actions = [], busy }: DialogProps) {
  return (
    <Base.Root
      open={open}
      onOpenChange={(next) => {
        if (!next && !busy) onClose()
      }}
    >
      <Base.Portal>
        <Base.Backdrop className={styles.backdrop} />
        <Base.Popup className={`ws ${styles.popup}`} aria-busy={busy !== undefined}>
          <InDialog.Provider value>
            <Base.Title className={styles.title}>{title}</Base.Title>
            <div className={styles.body}>{children}</div>
            <div className={styles.actions}>
              {busy !== undefined && (
                <span className={styles.busy} role="status">
                  <Spinner />
                  {busy}
                </span>
              )}
              {actions.map((action) => (
                <Button
                  key={action.label}
                  variant={action.kind ?? 'plain'}
                  disabledReason={busy ?? action.disabledReason}
                  onClick={action.run}
                >
                  {action.label}
                </Button>
              ))}
            </div>
          </InDialog.Provider>
        </Base.Popup>
      </Base.Portal>
    </Base.Root>
  )
}
