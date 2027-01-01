import { Button, EmptyState, Progress, showToast, Spinner } from '../ui'
import { Block } from './Block.tsx'
import styles from './Gallery.module.css'

export function FeedbackPanel() {
  return (
    <div className={styles.panel}>
      <Block title="Messages">
        <div className={styles.line}>
          <Button
            onClick={() =>
              showToast({
                message: 'crate-1 deleted',
                action: { label: 'Undo', run: () => showToast({ message: 'crate-1 is back' }) },
              })
            }
          >
            With Undo
          </Button>
          <Button
            onClick={() =>
              showToast({
                message:
                  'The scene could not be saved because the file is read only. Make it writable, then save again.',
                error: true,
              })
            }
          >
            Error
          </Button>
        </div>
      </Block>
      <Block title="Progress">
        <div className={styles.line}>
          <Progress label="Importing" value={40} />
        </div>
        <div className={styles.line}>
          <Progress label="Starting the game" value={null} />
        </div>
        <div className={styles.line}>
          <Spinner label="Loading" />
          <span>Loading…</span>
        </div>
      </Block>
      <Block title="Nothing to show">
        <EmptyState
          icon="search"
          title="No object matches"
          text="Try a shorter name, or clear the search."
          action={{ label: 'Clear search', run: () => {} }}
        />
      </Block>
    </div>
  )
}
