import { Popover } from '@base-ui/react/popover'
import { useRef } from 'react'
import type { AssetRef } from '../assets.ts'
import { cx, Icon, Tooltip } from '../ui/index.ts'
import { useLayerClass } from '../ui/layer.ts'
import { assetCache } from './assetCache.ts'
import { nameOf, refusalFor } from './assetFilter.ts'
import styles from './AssetPicker.module.css'
import { AssetPopup } from './AssetPopup.tsx'
import { choiceValue, type Choice, type ExtraChoice } from './choices.ts'
import { DropTarget } from './DropTarget.tsx'
import { addRecent } from './recents.ts'
import type { AssetSource } from './source.ts'
import { Thumb } from './Thumb.tsx'
import { useOpen } from './useOpen.ts'
import { useResource } from './useResource.ts'

export interface AssetPickerProps {
  source: AssetSource
  /** The field's name, for the popup and screen readers. */
  label: string
  /** The kinds of file that fit (`x-asset-kind`). */
  kinds: readonly string[]
  /** What the field holds: a path, the value of an extra, or null. */
  value: string | null
  /** Called once per choice, and not at all when nothing changes. */
  onChange: (value: string | null) => void
  /** The selected objects hold different values. */
  mixed?: boolean
  extras?: readonly ExtraChoice[]
  mayBeEmpty?: boolean
  disabledReason?: string
  /** With `onOpenChange`, lets a command open the popup. */
  open?: boolean
  onOpenChange?: (open: boolean) => void
}

const NO_EXTRAS: readonly ExtraChoice[] = []

export function AssetPicker({
  source,
  label,
  kinds,
  value,
  onChange,
  mixed = false,
  extras = NO_EXTRAS,
  mayBeEmpty = false,
  disabledReason,
  open: controlled,
  onOpenChange,
}: AssetPickerProps) {
  const disabled = disabledReason !== undefined
  const [open, setOpen] = useOpen(controlled, onOpenChange, disabled)
  const search = useRef<HTMLInputElement>(null)
  const layer = useLayerClass()
  const { value: list } = useResource(assetCache(source).list(kinds))
  const extra = mixed ? undefined : extras.find((candidate) => candidate.value === value)
  const asset =
    mixed || value === null || extra ? undefined : list?.assets.find((a) => a.path === value)
  const missing = !mixed && value !== null && !extra && !asset && list?.complete === true
  const text = mixed
    ? 'Several values'
    : value === null
      ? 'None'
      : (extra?.label ?? asset?.name ?? (missing ? `Missing: ${nameOf(value)}` : nameOf(value)))

  const write = (next: string | null, chosen?: AssetRef) => {
    if (chosen) addRecent(chosen.kind, chosen.file)
    if (mixed || next !== value) onChange(next)
  }
  const choose = (choice: Choice) => {
    const next = choiceValue(choice)
    if (next === undefined) return
    setOpen(false)
    write(next, choice.type === 'asset' ? choice.asset : undefined)
  }

  return (
    <DropTarget
      className={styles.target}
      refusal={(dragged) => disabledReason ?? refusalFor(dragged, kinds)}
      onDrop={(dragged) => write(dragged.path!, dragged)}
    >
      <Popover.Root open={open} onOpenChange={setOpen}>
        <Tooltip text={disabledReason ?? (missing ? `The file ${value} is not in the project. Choose another.` : undefined)}>
          <Popover.Trigger
            className={cx(styles.field, missing && styles.missing)}
            aria-label={`${label}: ${text}`}
            aria-disabled={disabled || undefined}
            data-disabled={disabled || undefined}
          >
            {asset ? (
              <Thumb source={source} asset={asset} size={14} className={styles.thumb} />
            ) : (
              <span className={styles.thumb}>
                <Icon name={missing ? 'warning' : (extra?.icon ?? 'cube')} size={14} />
              </span>
            )}
            <span className={cx(styles.text, (mixed || value === null) && styles.quiet)}>{text}</span>
            <Icon name="chevron-down" size={14} />
          </Popover.Trigger>
        </Tooltip>
        <Popover.Portal>
          <Popover.Positioner className={layer} sideOffset={4} align="end" collisionPadding={8}>
            <Popover.Popup
              className={`ws ${styles.popup}`}
              aria-label={`Choose ${label.toLowerCase()}`}
              initialFocus={search}
            >
              <AssetPopup
                source={source}
                label={label}
                kinds={kinds}
                value={value}
                mixed={mixed}
                extras={extras}
                mayBeEmpty={mayBeEmpty}
                search={search}
                onChoose={choose}
              />
            </Popover.Popup>
          </Popover.Positioner>
        </Popover.Portal>
      </Popover.Root>
    </DropTarget>
  )
}
