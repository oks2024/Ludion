import { Toast } from '@base-ui/react/toast'

export const toastManager = Toast.createToastManager()

export interface ToastRequest {
  message: string
  /** For example Undo; running it closes the message. */
  action?: { label: string; run: () => void }
  /** Stays until closed. */
  error?: boolean
}

export const LINGER_MS = 6000

/** Shows a short message; needs a mounted `Toaster`. Returns the id that closes it. */
export function showToast({ message, action, error }: ToastRequest): string {
  const id: string = toastManager.add({
    title: message,
    type: error ? 'error' : 'info',
    priority: error ? 'high' : 'low',
    timeout: error ? 0 : LINGER_MS,
    actionProps: action && {
      children: action.label,
      onClick: () => {
        toastManager.close(id)
        action.run()
      },
    },
  })
  return id
}

export function closeToast(id: string) {
  toastManager.close(id)
}
