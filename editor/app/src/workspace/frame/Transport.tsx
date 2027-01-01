import { useCommand } from '../commands/useCommand.ts'
import { selectStops, useSession } from '../store/session.ts'
import { Button } from '../ui/index.ts'
import styles from './Transport.module.css'

export function Transport() {
  const toggle = useCommand('play.toggle')
  const stops = useSession(selectStops)
  return (
    <div className={styles.transport}>
      <Button
        variant={stops ? 'ghost' : 'primary'}
        icon={stops ? 'stop' : 'play'}
        className={styles.button}
        disabledReason={toggle.reason}
        aria-keyshortcuts={toggle.shortcut}
        onClick={toggle.run}
      >
        {toggle.title}
      </Button>
    </div>
  )
}
