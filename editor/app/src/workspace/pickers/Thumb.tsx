import type { AssetRef } from '../assets.ts'
import { cx, Icon } from '../ui/index.ts'
import { assetCache } from './assetCache.ts'
import { kindIcon } from './kindIcon.ts'
import type { AssetSource } from './source.ts'
import { useResource } from './useResource.ts'
import styles from './Thumb.module.css'

/** A file's picture, asked for only while it is on screen. */
export function Thumb({
  source,
  asset,
  size,
  className,
}: {
  source: AssetSource
  asset: AssetRef
  size?: number
  className?: string
}) {
  const { value, error } = useResource(assetCache(source).thumbnail(asset.file))
  const waiting = !error && (value === undefined || value.state === 'pending')
  return (
    <span
      className={cx(styles.thumb, waiting && styles.waiting, className)}
      data-thumb={value?.state ?? (error ? 'none' : 'pending')}
      title={value?.state === 'none' ? value.reason : undefined}
    >
      {value?.state === 'ready' ? (
        <img src={value.url} alt="" draggable={false} />
      ) : (
        <Icon name={kindIcon(asset.kind)} size={size} />
      )}
    </span>
  )
}
