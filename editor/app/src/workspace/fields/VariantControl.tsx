import { Select } from '../ui'
import { useState } from 'react'
import { Box } from './Box.tsx'
import { useForm, useWriter, type EntityRef } from './context.ts'
import { FieldView } from './FieldView.tsx'
import type { FieldNode, Option } from './model.ts'
import { withValue } from './pointer.ts'
import { Row } from './Row.tsx'
import styles from './form.module.css'

export function VariantControl({ node, quiet }: { node: FieldNode & { kind: 'variant' }; quiet?: boolean }) {
  const write = useWriter(node)
  const { pickers } = useForm()
  // A choice that points at an object is written once the object is named.
  const [asking, setAsking] = useState<Option | null>(null)
  const name = (ref: EntityRef) => {
    write.commit(withValue(asking!.write, asking!.needs!, ref))
    setAsking(null)
  }
  const label = `${node.label} ${asking?.label} object`
  // One value of its own (a size, a file) needs no second label.
  return (
    <>
      <Row node={node} quiet={quiet}>
        <Select
          label={node.label}
          // The choice differs when no settings can be shown for a chosen one.
          value={asking ? asking.value : node.mixed && node.fields.length === 0 ? null : node.chosen}
          placeholder={node.mixed ? 'Several values' : 'Not set'}
          options={node.options}
          onChange={(next) => {
            const option = node.options.find((o) => o.value === next)!
            if (option.needs !== undefined && next !== node.chosen) return setAsking(option)
            setAsking(null)
            write.commit(option.write)
          }}
        />
      </Row>
      {asking && (
        <div className={styles.inside}>
          <p className={styles.note}>Choose the object for {asking.label}.</p>
          {pickers.renderObject ? (
            pickers.renderObject({ node, label, value: null, mixed: false, onChange: (ref) => ref && name(ref) })
          ) : (
            <Box
              label={label}
              field={node.pointer}
              value=""
              placeholder="Object, as 12:0"
              onCommit={(text) => {
                const match = /^(\d+):(\d+)$/.exec(text.trim())
                if (!match) return 'Write an object as 12:0, or press Escape.'
                name({ index: Number(match[1]), generation: Number(match[2]) })
              }}
            />
          )}
        </div>
      )}
      {!asking && node.fields.length > 0 && (
        <div className={styles.inside}>
          {node.fields.map((field) => (
            <FieldView key={`${node.chosen}/${field.pointer.split('/').pop()}`} node={field} quiet={field.pointer === node.pointer} />
          ))}
        </div>
      )}
    </>
  )
}
