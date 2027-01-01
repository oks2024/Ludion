import { Progress as Base } from '@base-ui/react/progress'
import styles from './Progress.module.css'

export function Progress({ label, value }: { label: string; value: number | null }) {
  return (
    <Base.Root className={styles.root} value={value} aria-label={label}>
      <Base.Track className={styles.track}>
        <Base.Indicator className={styles.indicator} />
      </Base.Track>
    </Base.Root>
  )
}
