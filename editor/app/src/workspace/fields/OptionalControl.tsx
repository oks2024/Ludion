import { Select, Switch } from '../ui'
import { useWriter } from './context.ts'
import { Fields } from './Fields.tsx'
import { FieldView } from './FieldView.tsx'
import { LEAF } from './leafKinds.ts'
import { LeafControl } from './LeafControl.tsx'
import type { FieldNode } from './model.ts'
import { Row } from './Row.tsx'
import styles from './form.module.css'

export function OptionalControl({ node }: { node: FieldNode & { kind: 'optional' } }) {
  const write = useWriter(node)
  const { inner } = node
  const turn = (on: boolean) => write.commit(on ? node.enabled : null)
  return (
    <>
      <Row node={node}>
        <div className={styles.optional}>
          {node.partly ? (
            <Select
              label={`${node.label} on or off`}
              value={null}
              placeholder="Several values"
              options={[
                { value: 'on', label: 'On for all' },
                { value: 'off', label: 'Off for all' },
              ]}
              onChange={(next) => {
                if (next === 'off') return write.commit(null)
                // Only those that lack the part get it.
                write.commitEach((own) => own ?? structuredClone(node.enabled))
              }}
            />
          ) : (
            <Switch label={`${node.label} on`} checked={node.present} onChange={turn} />
          )}
          {inner !== null && LEAF.has(inner.kind) && <LeafControl node={inner} />}
        </div>
      </Row>
      {node.partly && <p className={styles.note}>Only some selected objects have this. Changes below reach those.</p>}
      {inner !== null && !LEAF.has(inner.kind) && (
        <div className={styles.inside}>
          {inner.kind === 'group' ? <Fields fields={inner.fields} /> : <FieldView node={inner} quiet />}
        </div>
      )}
    </>
  )
}
