import { Select, Switch } from '../ui'
import { Box } from './Box.tsx'
import { ColourControl } from './ColourControl.tsx'
import { useForm, useWriter, type EntityRef } from './context.ts'
import type { FieldNode } from './model.ts'
import { NumberControl } from './NumberControl.tsx'
import { isRecord } from './schema.ts'
import { VectorControl } from './VectorControl.tsx'
import styles from './form.module.css'

const SEVERAL = 'Several values'

/** The control of a field that has no fields of its own. */
export function LeafControl({ node }: { node: FieldNode }) {
  const form = useForm()
  const write = useWriter(node)
  const placeholder = node.mixed ? SEVERAL : 'Not set'
  const text = !node.mixed && typeof node.value === 'string' ? node.value : ''
  const textBox = (nullable: boolean) => (
    <Box label={node.label} field={node.pointer} value={text} placeholder={placeholder} onCommit={(next) => write.commit(nullable && next === '' ? null : next)} />
  )
  switch (node.kind) {
    case 'number':
      return <NumberControl node={node} />
    case 'vector':
      return <VectorControl node={node} />
    case 'colour':
      return <ColourControl node={node} />
    case 'switch':
      return node.mixed ? (
        <Select
          label={node.label}
          value={null}
          placeholder={SEVERAL}
          options={[{ value: 'on', label: 'On' }, { value: 'off', label: 'Off' }]}
          onChange={(next) => write.commit(next === 'on')}
        />
      ) : (
        <Switch label={node.label} checked={node.value === true} onChange={write.commit} />
      )
    case 'choice':
      return (
        <Select
          label={node.label}
          value={node.mixed || typeof node.value !== 'string' ? null : node.value}
          placeholder={placeholder}
          options={node.options}
          onChange={(next) => write.commit(node.options.find((o) => o.value === next)!.write)}
        />
      )
    case 'text':
      return textBox(node.nullable)
    case 'name': {
      const names = form.pickers.choices?.(node.source, node)
      return names === undefined ? (
        textBox(node.nullable)
      ) : (
        <Select label={node.label} value={text === '' ? null : text} placeholder={placeholder} options={names} onChange={write.commit} />
      )
    }
    case 'asset':
      return form.pickers.renderAsset ? (
        <>
          {form.pickers.renderAsset({
            node,
            label: node.label,
            value: text === '' ? null : text,
            mixed: node.mixed,
            kinds: node.assetKinds,
            onChange: write.commit,
          })}
        </>
      ) : (
        textBox(node.nullable)
      )
    case 'object': {
      const held = !node.mixed && isRecord(node.value) ? (node.value as unknown as EntityRef) : null
      if (form.pickers.renderObject) {
        return <>{form.pickers.renderObject({ node, label: node.label, value: held, mixed: node.mixed, onChange: write.commit })}</>
      }
      return (
        <Box
          label={node.label}
          field={node.pointer}
          value={held === null ? '' : `${held.index}:${held.generation}`}
          placeholder={placeholder}
          onCommit={(next) => {
            const match = /^(\d+):(\d+)$/.exec(next.trim())
            if (match) return write.commit({ index: Number(match[1]), generation: Number(match[2]) })
            if (next === '' && node.nullable) return write.commit(null)
            return 'Write an object as 12:0, or press Escape.'
          }}
        />
      )
    }
    default:
      return <span className={styles.note}>Change this under Advanced.</span>
  }
}
