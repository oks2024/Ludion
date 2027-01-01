import { useContext, useLayoutEffect, useRef } from 'react'
import { IconButton } from '../ui'
import { useForm, useWriter, type EntityRef } from './context.ts'
import { ListItem } from './ListItem.tsx'
import { Errors } from './Errors.tsx'
import { Fold } from './Fold.tsx'
import { ItemContext, useItemRows } from './itemKeys.ts'
import type { FieldNode } from './model.ts'
import { parts } from './pointer.ts'
import styles from './form.module.css'

export function ListControl({ node, quiet }: { node: FieldNode & { kind: 'list' }; quiet?: boolean }) {
  const form = useForm()
  const write = useWriter(node)
  const outer = useContext(ItemContext)
  const held = Array.isArray(node.value) ? (node.value as unknown[]) : []
  const { rows, rearrange } = useItemRows(held)
  const position = parts(node.pointer).length
  const indices = held.map((_, i) => i)
  // Every change is made to each object's own list.
  const change = (to: (own: unknown[]) => unknown[] | undefined) =>
    write.commitEach((own) => to(Array.isArray(own) ? own : []))

  const root = useRef<HTMLDivElement>(null)
  const moved = useRef<{ key: number; from: number; way: 'up' | 'down' } | null>(null)
  // The moved row's node is re-inserted, which drops focus.
  useLayoutEffect(() => {
    const pending = moved.current
    const now = rows.findIndex((row) => row.key === pending?.key)
    if (!pending || now === pending.from) return
    moved.current = null
    const way = now === 0 ? 'down' : now === rows.length - 1 ? 'up' : pending.way
    root.current?.querySelector<HTMLElement>(`[data-item="${pending.key}"] [data-way="${way}"] button`)?.focus()
  })
  const move = (from: number, to: number) => {
    moved.current = { key: rows[from].key, from, way: to < from ? 'up' : 'down' }
    const order = [...indices]
    order.splice(to, 0, ...order.splice(from, 1))
    rearrange(order)
    change((own) => {
      if (from >= own.length || to >= own.length) return undefined
      const next = [...own]
      next.splice(to, 0, ...next.splice(from, 1))
      return next
    })
  }
  const add = (item: unknown) => change((own) => [...own, structuredClone(item)])
  const pickNew = node.newItem === undefined ? form.pickers.renderObject : undefined
  const plus =
    node.fixed || node.newItem === undefined ? undefined : (
      <IconButton icon="plus" size="small" label={`Add to ${node.label}`} onClick={() => add(node.newItem)} />
    )
  return (
    <Fold title={`${node.label} (${held.length})`} holds={[node.pointer]} menu={plus}>
      {!quiet && <Errors pointer={node.pointer} />}
      {node.mixed && <p className={styles.note}>Several values. Items are added, removed and moved in each object's own list.</p>}
      <div ref={root}>
        {node.items.map((item, i) => (
          <ItemContext.Provider key={rows[i].key} value={[...outer, { position, index: rows[i].index }]}>
            <ListItem node={item} number={i + 1} id={rows[i].key}>
              {!node.fixed && (
                <span className={styles.tools}>
                  <span data-way="up">
                    <IconButton icon="chevron-up" size="small" label={`Move ${node.label} ${i + 1} up`} disabledReason={i === 0 ? 'It is first' : undefined} onClick={() => move(i, i - 1)} />
                  </span>
                  <span data-way="down">
                    <IconButton icon="chevron-down" size="small" label={`Move ${node.label} ${i + 1} down`} disabledReason={i === held.length - 1 ? 'It is last' : undefined} onClick={() => move(i, i + 1)} />
                  </span>
                  <IconButton
                    icon="trash"
                    size="small"
                    label={`Remove ${node.label} ${i + 1}`}
                    onClick={() => {
                      rearrange(indices.filter((j) => j !== i))
                      change((own) => (i < own.length ? own.filter((_, j) => j !== i) : undefined))
                    }}
                  />
                </span>
              )}
            </ListItem>
          </ItemContext.Provider>
        ))}
      </div>
      {!node.fixed &&
        pickNew?.({
          node,
          label: `Add to ${node.label}`,
          value: null,
          mixed: false,
          onChange: (next: EntityRef | null) => next !== null && add(next),
        })}
    </Fold>
  )
}
