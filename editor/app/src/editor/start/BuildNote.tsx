import { Icon } from '../../workspace/ui/index.ts'
import { Details } from './Details.tsx'
import type { BuildNoteText } from './model.ts'
import styles from './BuildNote.module.css'

export function BuildNote({ note }: { note: BuildNoteText }) {
  return (
    <div className={styles.note}>
      <span className={styles.icon}>
        <Icon name="warning" />
      </span>
      <div>
        <div className={styles.sentence}>{note.sentence}</div>
        <Details text={note.details} />
      </div>
    </div>
  )
}
