// Says over the picture that the game plays, and what happens to changes made now.

import { useSession } from '../store/session.ts'
import { Pill } from '../ui/index.ts'
import { selectInPlay } from './control.ts'
import { selectHeld, selectPaused, usePlay } from './playStore.ts'
import styles from './PlayPill.module.css'

export function PlayPill() {
  const playing = useSession(selectInPlay)
  const paused = usePlay(selectPaused)
  const held = usePlay(selectHeld)
  if (!playing) return null
  return (
    <Pill>
      <div className={styles.text}>
        <strong>{paused ? 'Paused' : 'Playing'}</strong>
        <span className={styles.note}>
          {held
            ? 'Stop brings the scene back as it was.'
            : 'There is no earlier scene to go back to: changes stay.'}
        </span>
      </div>
    </Pill>
  )
}
