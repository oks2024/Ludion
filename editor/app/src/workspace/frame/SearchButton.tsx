import { useCommand } from '../commands/useCommand.ts'
import { Icon } from '../ui/index.ts'
import styles from './SearchButton.module.css'

export function SearchButton() {
  const palette = useCommand('palette.open')
  return (
    <button type="button" className={styles.search} onClick={palette.run}>
      <Icon name="search" size={14} />
      <span className={styles.label}>Search or run a command</span>
      <span className={styles.key}>{palette.shortcut}</span>
    </button>
  )
}
