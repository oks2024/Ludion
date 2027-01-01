import { cx, Icon } from '../ui/index.ts'
import { NO_PATH } from './assetFilter.ts'
import styles from './AssetCard.module.css'
import { choiceKind, choiceName, choiceValue, type Choice } from './choices.ts'
import type { AssetSource } from './source.ts'
import { Thumb } from './Thumb.tsx'

export function AssetCard({
  id,
  choice,
  source,
  current,
  showKind,
  onChoose,
}: {
  id: string
  choice: Choice
  source: AssetSource
  current: boolean
  showKind: boolean
  onChoose: () => void
}) {
  const blocked = choiceValue(choice) === undefined
  return (
    <div
      id={id}
      className={cx(styles.card, blocked && styles.blocked)}
      data-choice={choiceName(choice)}
      aria-current={current || undefined}
      aria-disabled={blocked || undefined}
      title={blocked ? NO_PATH : choice.type === 'asset' ? choice.asset.file : undefined}
      onClick={onChoose}
    >
      {choice.type === 'asset' ? (
        <Thumb source={source} asset={choice.asset} size={24} className={styles.picture} />
      ) : (
        <span className={styles.picture}>
          <Icon name={choice.type === 'none' ? 'close' : (choice.extra.icon ?? 'cube')} size={24} />
        </span>
      )}
      {current && (
        <span className={styles.mark}>
          <Icon name="check" size={12} />
        </span>
      )}
      <span className={styles.name}>{choiceName(choice)}</span>
      {showKind && <span className={styles.kind}>{choiceKind(choice)}</span>}
    </div>
  )
}
