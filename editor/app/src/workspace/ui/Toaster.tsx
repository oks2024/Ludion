import { Toast } from '@base-ui/react/toast'
import { useEffect } from 'react'
import { Icon } from './icons.tsx'
import { LINGER_MS, toastManager } from './toasts.ts'
import styles from './Toaster.module.css'

const VISIBLE = 3

function List() {
  const { toasts } = Toast.useToastManager()
  // Newest first. An error waits for the reader, so a newer message never pushes it out of sight.
  const shown = toasts
    .filter((toast) => toast.transitionStatus !== 'ending')
    .sort((a, b) => Number(b.type === 'error') - Number(a.type === 'error'))
    .slice(0, VISIBLE)
  // A message counts down only while it can be read; back in view it gets its full time.
  useEffect(() => {
    for (const toast of toasts) {
      const timeout = toast.type !== 'error' && shown.includes(toast) ? LINGER_MS : 0
      if (toast.timeout !== timeout) toastManager.update(toast.id, { timeout })
    }
  })
  return toasts.map((toast) => (
    <Toast.Root
      key={toast.id}
      toast={toast}
      className={styles.toast}
      swipeDirection={[]}
      data-waiting={shown.includes(toast) ? undefined : true}
    >
      <Toast.Content className={styles.content}>
        {toast.type === 'error' && (
          <span className={styles.errorIcon}>
            <Icon name="error" />
          </span>
        )}
        <Toast.Title className={styles.title} />
        {toast.actionProps && <Toast.Action className={styles.action} />}
        <Toast.Close className={styles.close} aria-label="Close message">
          <Icon name="close" size={12} />
        </Toast.Close>
      </Toast.Content>
    </Toast.Root>
  ))
}

/** Mount once. Shows a stack of three; the rest wait behind them. */
export function Toaster() {
  return (
    <Toast.Provider toastManager={toastManager} limit={20}>
      <Toast.Portal>
        <Toast.Viewport className={`ws ${styles.viewport}`}>
          <List />
        </Toast.Viewport>
      </Toast.Portal>
    </Toast.Provider>
  )
}
