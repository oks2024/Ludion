import { useEffect, useState } from 'react'
import { Switch, Toaster } from '../ui'
import { ButtonsPanel } from './ButtonsPanel.tsx'
import { FeedbackPanel } from './FeedbackPanel.tsx'
import { FieldsPanel } from './FieldsPanel.tsx'
import { ListsPanel } from './ListsPanel.tsx'
import styles from './Gallery.module.css'

export function Gallery() {
  const [live, setLive] = useState(() => location.hash === '#live')
  useEffect(() => {
    if (live) document.documentElement.dataset.mode = 'live'
    else delete document.documentElement.dataset.mode
  }, [live])
  return (
    <div className={`ws ${styles.page}`}>
      <header className={styles.header}>
        <h1>Controls</h1>
        <span>Live accent</span>
        <Switch label="Live accent" checked={live} onChange={setLive} />
      </header>
      <main className={styles.columns}>
        <ButtonsPanel />
        <FieldsPanel />
        <ListsPanel />
        <FeedbackPanel />
      </main>
      <Toaster />
    </div>
  )
}
