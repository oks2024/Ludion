import type { ReactNode } from 'react'
import { FieldRow, showToast, type MenuEntry } from '../ui'
import { parseWire, stringifyWire } from '../../protocol/wireJson.ts'
import { check } from './check.ts'
import { resetEdit } from './changed.ts'
import { useForm, useWriter } from './context.ts'
import { Errors } from './Errors.tsx'
import { send } from './mixed.ts'
import type { FieldNode } from './model.ts'
import { RowMenu } from './RowMenu.tsx'
import { withValue } from './pointer.ts'
import styles from './form.module.css'

export interface RowProps {
  node: FieldNode
  children: ReactNode
  /** Another row of the same field already shows its refusals. */
  quiet?: boolean
}

export function Row({ node, children, quiet }: RowProps) {
  const { live } = useForm()
  const write = useWriter(node)
  const paste = async () => {
    const refuse = (message: string) => showToast({ message, error: true })
    let value: unknown
    try {
      value = parseWire(await navigator.clipboard.readText())
    } catch {
      return refuse('Nothing to paste. Copy a value first.')
    }
    const { schema, values } = live.current
    const wrong = check(schema, withValue(values[0], node.pointer, value), schema, '', values[0])
    if (wrong !== null) return refuse(`That value does not fit ${node.label}. Copy one from the same kind of field.`)
    write.commit(value)
  }
  const items = (): MenuEntry[] => {
    const reset = resetEdit(node, live.current.values, live.current.find)
    return [
      {
        kind: 'item',
        label: 'Reset to default',
        icon: 'undo',
        disabledReason: reset === null ? 'It already has its default' : undefined,
        run: () => {
          live.current.edited(node.pointer)
          send(live.current.port, 'commit', reset!)
        },
      },
      {
        kind: 'item',
        label: 'Copy value',
        icon: 'copy',
        disabledReason: node.value === undefined ? 'Nothing is set' : undefined,
        run: () => void navigator.clipboard.writeText(stringifyWire(node.value)),
      },
      { kind: 'item', label: 'Paste value', run: () => void paste() },
    ]
  }
  return (
    <>
      <div className={styles.row} data-pointer={node.pointer}>
        <span className={styles.mark} role="img" aria-label={`${node.label} is changed from the default`} data-shown={node.changed || undefined} aria-hidden={!node.changed} />
        <FieldRow
          label={node.label}
          description={node.help ?? undefined}
          trailing={
            <span className={styles.menu}>
              <RowMenu label={node.label} items={items} />
            </span>
          }
        >
          {children}
        </FieldRow>
      </div>
      {!quiet && <Errors pointer={node.pointer} />}
    </>
  )
}
