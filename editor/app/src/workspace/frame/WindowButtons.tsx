// The window has no system frame, so these stand for it. A plain browser keeps its own.

import { getCurrentWindow } from '@tauri-apps/api/window'
import { isTauri } from '../../shell/tauri'
import styles from './WindowButtons.module.css'

export function WindowButtons() {
  if (!isTauri()) return null
  return (
    <div className={styles.buttons}>
      <button type="button" aria-label="Minimise" onClick={() => void getCurrentWindow().minimize()}>
        <svg viewBox="0 0 10 10">
          <path d="M0 5h10" />
        </svg>
      </button>
      <button type="button" aria-label="Maximise" onClick={() => void getCurrentWindow().toggleMaximize()}>
        <svg viewBox="0 0 10 10">
          <path d="M.5.5h9v9h-9z" />
        </svg>
      </button>
      {/* `close` raises the window's close request, which asks about unsaved work. */}
      <button
        type="button"
        className={styles.close}
        aria-label="Close"
        onClick={() => void getCurrentWindow().close()}
      >
        <svg viewBox="0 0 10 10">
          <path d="M0 0l10 10M10 0L0 10" />
        </svg>
      </button>
    </div>
  )
}
