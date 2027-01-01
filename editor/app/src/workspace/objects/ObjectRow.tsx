import { memo } from 'react'
import { useIsSelected } from '../store/selection.ts'
import { cx } from '../ui/cx.ts'
import { Icon, type IconName } from '../ui/icons.tsx'
import styles from './ObjectRow.module.css'

export const ROW_HEIGHT = 26

export interface ObjectRowProps {
  id: string
  rowKey: string
  index: number
  generation: number
  top: number
  depth: number
  name: string
  icon: IconName
  title?: string
  children_: boolean
  open: boolean
  active: boolean
  renaming: boolean
  parts?: number
  /** Why the object or prefab needs attention. */
  warning?: string
  /** The parts a prefab instance dropped. */
  removed?: string
  moved?: boolean
  /** What was changed from the prefab. */
  changed?: string
  inherited?: boolean
  drop?: 'on' | 'refused'
  /** Set when hiding is possible: undefined shown, null hidden itself, else hidden by that parent. */
  hidden?: string | null
  canHide: boolean
  onRenamed: (name: string | null) => void
}

export const ObjectRow = memo(function ObjectRow(props: ObjectRowProps) {
  const selected = useIsSelected({ index: props.index, generation: props.generation })
  const hidden = props.hidden !== undefined
  return (
    <div
      id={props.id}
      role="treeitem"
      aria-level={props.depth + 1}
      aria-expanded={props.children_ ? props.open : undefined}
      aria-selected={selected}
      data-key={props.rowKey}
      data-active={props.active || undefined}
      data-drop={props.drop}
      className={cx(styles.row, props.inherited && styles.inherited, hidden && styles.hidden)}
      style={{ transform: `translateY(${props.top}px)`, paddingLeft: 6 + props.depth * 14 }}
      title={props.title}
    >
      <span className={styles.fold} data-fold={props.children_ || undefined}>
        {props.children_ && <Icon name={props.open ? 'chevron-down' : 'chevron-right'} size={12} />}
      </span>
      <Icon name={props.icon} size={15} />
      {props.renaming ? (
        <NameInput name={props.name} onDone={props.onRenamed} />
      ) : (
        <span className={styles.name}>{props.name}</span>
      )}
      {props.parts !== undefined && <span className={styles.count}>{props.parts}</span>}
      {props.removed !== undefined && (
        <span className={styles.flag} title={props.removed} aria-label={props.removed}>
          −
        </span>
      )}
      {props.moved && (
        <span className={styles.flag} title="Moved from the prefab's position" aria-label="Moved">
          <Icon name="move" size={12} />
        </span>
      )}
      {props.warning !== undefined && (
        <span className={styles.warning} title={props.warning} aria-label={props.warning}>
          <Icon name="warning" size={13} />
        </span>
      )}
      {props.changed !== undefined && (
        <span className={styles.changed} title={props.changed} aria-label="Changed" />
      )}
      {props.inherited && (
        <span className={styles.flag}>
          <Icon name="lock" size={12} />
        </span>
      )}
      {props.canHide && (
        <span
          className={styles.eye}
          data-eye
          role="button"
          aria-label={hidden ? 'Show' : 'Hide'}
          title={
            typeof props.hidden === 'string'
              ? `Hidden with ${props.hidden}`
              : hidden
                ? 'Show'
                : 'Hide'
          }
        >
          <Icon name={hidden ? 'eye-off' : 'eye'} size={13} />
        </span>
      )}
    </div>
  )
})

/** Enter or leaving the field keeps the name, Escape does not. */
function NameInput({ name, onDone }: { name: string; onDone: (name: string | null) => void }) {
  return (
    <input
      className={styles.input}
      aria-label="Name"
      defaultValue={name}
      ref={(input) => {
        if (input === null) return
        // After the menu that asked for the name has given the focus back.
        const timer = setTimeout(() => {
          input.focus()
          input.select()
        })
        return () => clearTimeout(timer)
      }}
      onKeyDown={(event) => {
        if (event.key !== 'Enter' && event.key !== 'Escape') return
        event.preventDefault()
        event.stopPropagation()
        onDone(event.key === 'Enter' ? event.currentTarget.value : null)
      }}
      onBlur={(event) => onDone(event.currentTarget.value)}
    />
  )
}
