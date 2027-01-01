import { Button } from './Button.tsx'
import { Icon, type IconName } from './icons.tsx'
import styles from './EmptyState.module.css'

export interface EmptyStateProps {
  icon: IconName
  title: string
  /** What to do next. */
  text?: string
  action?: { label: string; run: () => void; disabledReason?: string }
}

export function EmptyState({ icon, title, text, action }: EmptyStateProps) {
  return (
    <div className={styles.empty}>
      <span className={styles.icon}>
        <Icon name={icon} size={24} />
      </span>
      <strong className={styles.title}>{title}</strong>
      {text && <p className={styles.text}>{text}</p>}
      {action && (
        <Button onClick={action.run} disabledReason={action.disabledReason}>
          {action.label}
        </Button>
      )}
    </div>
  )
}
