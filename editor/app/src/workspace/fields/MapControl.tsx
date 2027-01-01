import { IconButton } from '../ui'
import { Box } from './Box.tsx'
import { useWriter } from './context.ts'
import { Errors } from './Errors.tsx'
import { FieldView } from './FieldView.tsx'
import { Fold } from './Fold.tsx'
import type { FieldNode } from './model.ts'
import { isRecord } from './schema.ts'
import styles from './form.module.css'

export function MapControl({ node, quiet }: { node: FieldNode & { kind: 'map' }; quiet?: boolean }) {
  const write = useWriter(node)
  const held: Record<string, unknown> = isRecord(node.value) ? node.value : {}
  const refusal = (name: string): string | undefined => {
    if (name === '') return 'Give it a name, or press Escape.'
    if (Object.hasOwn(held, name)) return `There is already one called ${name}. Type another name, or press Escape.`
  }
  // Every change is made to each object's own set.
  const change = (to: (own: Record<string, unknown>) => Record<string, unknown> | undefined) =>
    write.commitEach((own) => to(isRecord(own) ? own : {}))
  return (
    <Fold title={`${node.label} (${node.entries.length})`} holds={[node.pointer]}>
      {!quiet && <Errors pointer={node.pointer} />}
      {node.mixed && <p className={styles.note}>Several values. Names are added and removed in each object's own set.</p>}
      {node.entries.map(({ key, node: entry }) => (
        <div key={key} className={styles.entry}>
          <div className={styles.item}>
            <Box
              label={`Name of ${node.label} ${key}`}
              field={`${node.pointer}/${key}`}
              value={key}
              onCommit={(name) => {
                const why = refusal(name)
                if (why) return why
                change((own) =>
                  key in own && !(name in own)
                    ? Object.fromEntries(Object.entries(own).map(([k, v]) => [k === key ? name : k, v]))
                    : undefined,
                )
              }}
            />
            <IconButton
              icon="trash"
              size="small"
              label={`Remove ${node.label} ${key}`}
              onClick={() => change((own) => (key in own ? Object.fromEntries(Object.entries(own).filter(([k]) => k !== key)) : undefined))}
            />
          </div>
          <FieldView node={entry} />
        </div>
      ))}
      <Box
        label={`New name in ${node.label}`}
        field={node.pointer}
        value=""
        placeholder="Type a name to add one"
        onCommit={(name) => {
          const why = refusal(name)
          if (why) return why
          change((own) => (name in own ? undefined : { ...own, [name]: structuredClone(node.newEntry) }))
        }}
      />
    </Fold>
  )
}
