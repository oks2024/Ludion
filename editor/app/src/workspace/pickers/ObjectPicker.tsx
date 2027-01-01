import { Popover } from '@base-ui/react/popover'
import { useEffect, useId, useImperativeHandle, useMemo, useRef, type Ref } from 'react'
import { useStore } from 'zustand'
import { entityKey } from '../store/selection.ts'
import type { EntityId } from '../store/types.ts'
import { Button, cx, Icon, IconButton } from '../ui/index.ts'
import { useLayerClass } from '../ui/layer.ts'
import { eyedropperStore } from './eyedropper.ts'
import { EyedropperButton } from './EyedropperButton.tsx'
import {
  findObject,
  objectIcon,
  objectInclude,
  objectName,
  refusalOf,
  type ObjectSource,
} from './objects.ts'
import styles from './ObjectPicker.module.css'
import { ObjectPopup } from './ObjectPopup.tsx'
import { useObjects } from './useObjects.ts'
import { useOpen } from './useOpen.ts'

interface Shared {
  objects: ObjectSource
  label: string
  /** Components an object must have to be chosen. */
  needs?: readonly string[]
  /** The selected objects hold different values. */
  mixed?: boolean
  disabledReason?: string
  /** With `onOpenChange`, lets a command open the list. */
  open?: boolean
  onOpenChange?: (open: boolean) => void
  /** Lets a command start the eyedropper. */
  ref?: Ref<ObjectPickerHandle>
}

export interface ObjectPickerHandle {
  arm(): void
}

export type ObjectPickerProps = Shared &
  (
    | {
        several?: false
        value: EntityId | null
        onChange: (value: EntityId | null) => void
        mayBeEmpty?: boolean
      }
    | { several: true; value: readonly EntityId[]; onChange: (value: EntityId[]) => void }
  )

const NOTHING: readonly string[] = []

/** Give it a key naming the edited object and field: unmounting stops the eyedropper. */
export function ObjectPicker(props: ObjectPickerProps) {
  const { objects, label, needs = NOTHING, mixed = false, disabledReason } = props
  const include = useMemo(() => objectInclude(needs), [needs])
  const { value: list, error, reload } = useObjects(objects, include)
  const disabled = disabledReason !== undefined
  const [open, setOpen] = useOpen(props.open, props.onOpenChange, disabled)
  const search = useRef<HTMLInputElement>(null)
  const layer = useLayerClass()
  const dropper = useRef<HTMLButtonElement>(null)
  const owner = useId()
  const armed = useStore(eyedropperStore, (state) => state.request?.owner === owner)
  const refusal = useStore(eyedropperStore, (state) =>
    state.request?.owner === owner ? state.refusal : null,
  )
  const chosen: readonly EntityId[] = mixed
    ? []
    : props.several
      ? props.value
      : props.value
        ? [props.value]
        : []

  /** The request outlives the render that armed it. */
  const latest = useRef(props)
  const held = useRef(chosen)
  /** Lists written and not yet seen coming back, oldest first: a value may arrive late. */
  const sent = useRef<string[]>([])
  const chosenKey = chosen.map(entityKey).join()
  const seen = useRef(chosenKey)
  useEffect(() => {
    latest.current = props
    if (seen.current === chosenKey) return
    seen.current = chosenKey
    const at = sent.current.indexOf(chosenKey)
    sent.current = at < 0 ? [] : sent.current.slice(at + 1)
    if (sent.current.length === 0) held.current = chosen
  })
  useEffect(() => () => eyedropperStore.getState().disarm(owner), [owner])
  useEffect(() => {
    if (disabled) eyedropperStore.getState().disarm(owner)
  }, [disabled, owner])
  // An open list and the eyedropper are two ways to choose; only one is under way.
  useEffect(() => {
    if (open) eyedropperStore.getState().disarm(owner)
  }, [open, owner])

  /** One object replaces the value; in a list it is added, or taken out when `toggle`. */
  const write = (id: EntityId | null, toggle: boolean) => {
    const field = latest.current
    const same = (other: EntityId) => id !== null && entityKey(other) === entityKey(id)
    if (field.several) {
      if (!id) return
      const had = held.current.some(same)
      if (had && !toggle) return
      const next = had ? held.current.filter((other) => !same(other)) : [...held.current, id]
      held.current = next
      sent.current.push(next.map(entityKey).join())
      field.onChange(next)
      return
    }
    const now = field.value
    if (field.mixed || (id === null ? now !== null : !(now && same(now)))) field.onChange(id)
  }

  const toggleArmed = () => {
    const eyedropper = eyedropperStore.getState()
    if (armed) {
      eyedropper.disarm(owner)
      return
    }
    arm()
  }
  const arm = () => {
    if (disabled) return
    if (open) setOpen(false)
    eyedropperStore.getState().arm({
      owner,
      label,
      needs,
      several: props.several === true,
      judge: async (entity) => refusalOf(findObject(await objects.list(include), entity), needs),
      take: (entity) => write(entity, false),
      cancelled: () => dropper.current?.focus(),
    })
  }

  useImperativeHandle(props.ref, () => ({ arm }))

  const byKey = useMemo(
    () => new Map(list?.map((item) => [entityKey(item.id), item])),
    [list],
  )
  const single = !props.several && chosen.length === 1 ? chosen[0] : null
  const object = single ? byKey.get(entityKey(single)) : undefined
  const missing = single !== null && list !== undefined && !object
  const text = mixed
    ? 'Several values'
    : props.several
      ? chosen.length === 0
        ? 'None'
        : `${chosen.length} object${chosen.length === 1 ? '' : 's'}`
      : !single
        ? 'None'
        : missing
          ? 'Missing object'
          : object
            ? objectName(object)
            : '…'

  return (
    <div className={styles.picker}>
      <div className={styles.row}>
        <Popover.Root open={open} onOpenChange={setOpen}>
          <Popover.Trigger
            className={cx(styles.field, missing && styles.missing)}
            aria-label={`${label}: ${text}`}
            aria-disabled={disabled || undefined}
            aria-description={disabledReason}
            data-disabled={disabled || undefined}
          >
            <Icon name={missing ? 'warning' : object ? objectIcon(object.components) : 'cube'} size={14} />
            <span className={cx(styles.text, (mixed || chosen.length === 0) && styles.quiet)}>{text}</span>
            <Icon name="chevron-down" size={14} />
          </Popover.Trigger>
          <Popover.Portal>
            <Popover.Positioner className={layer} sideOffset={4} align="end" collisionPadding={8}>
              <Popover.Popup
                className={`ws ${styles.popup}`}
                aria-label={`Choose ${label.toLowerCase()}`}
                initialFocus={search}
              >
                <ObjectPopup
                  label={label}
                  objects={list}
                  error={error}
                  onRetry={reload}
                  needs={needs}
                  chosen={chosen}
                  mixed={mixed}
                  mayBeEmpty={!props.several && props.mayBeEmpty === true}
                  search={search}
                  onChoose={(id) => {
                    eyedropperStore.getState().disarm(owner)
                    write(id, true)
                    // A list takes several picks before the popup is closed.
                    if (!props.several) setOpen(false)
                  }}
                />
              </Popover.Popup>
            </Popover.Positioner>
          </Popover.Portal>
        </Popover.Root>
        <EyedropperButton
          ref={dropper}
          label={label}
          armed={armed}
          disabledReason={disabledReason}
          onClick={toggleArmed}
        />
      </div>
      {props.several && chosen.length > 0 && (
        <ul className={styles.list}>
          {chosen.map((id) => {
            const item = byKey.get(entityKey(id))
            const name = item ? objectName(item) : list ? 'Missing object' : '…'
            return (
              <li key={entityKey(id)} className={cx(!item && list && styles.missing)}>
                <Icon name={item ? objectIcon(item.components) : 'warning'} size={14} />
                <span className={styles.text}>{name}</span>
                <IconButton
                  icon="close"
                  size="small"
                  label={`Remove ${name}`}
                  disabledReason={disabledReason}
                  onClick={() => write(id, true)}
                />
              </li>
            )
          })}
        </ul>
      )}
      {missing && (
        <div className={styles.note}>
          <span>The object it pointed to was removed.</span>
          <Button size="small" onClick={() => setOpen(true)} disabledReason={disabledReason}>
            Choose another
          </Button>
        </div>
      )}
      {armed && (
        <p className={cx(styles.note, refusal && styles.refused)} role="status">
          {refusal ?? 'Click an object in the view. Escape stops.'}
        </p>
      )}
      {error && (
        <div className={cx(styles.note, styles.refused)} role="alert">
          <span>The objects could not be read: {error}</span>
          <Button size="small" onClick={reload}>
            Try again
          </Button>
        </div>
      )}
    </div>
  )
}
