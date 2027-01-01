import { stringifyWire } from '../../protocol/wireJson.ts'
import { Errors } from './Errors.tsx'
import { FieldView } from './FieldView.tsx'
import { Fold } from './Fold.tsx'
import type { FieldNode } from './model.ts'
import { arrange } from './rows.ts'
import styles from './form.module.css'

export function Fields({ fields }: { fields: readonly FieldNode[] }) {
  const rows = arrange(fields)
  // By name, not pointer: a list item that moves keeps its rows.
  const draw = (list: readonly FieldNode[]) =>
    list.map((node) => <FieldView key={node.pointer.split('/').pop()} node={node} />)
  const pointers = (list: readonly FieldNode[]) => list.map((node) => node.pointer)
  return (
    <>
      {draw(rows.plain)}
      {rows.headings.map(({ title, fields: under }) => (
        <Fold key={title} title={title} holds={pointers(under)}>
          {draw(under)}
        </Fold>
      ))}
      {rows.more.length > 0 && (
        <Fold title={`More (${rows.more.length})`} holds={pointers(rows.more)} defaultOpen={false}>
          {draw(rows.more)}
        </Fold>
      )}
      {rows.runtime.length > 0 && (
        <Fold title="Runtime" holds={pointers(rows.runtime)} defaultOpen={false}>
          {rows.runtime.map((node) => (
            <div key={node.pointer}>
              <div className={styles.readonly}>
                <span>{node.label}</span>
                <output aria-label={node.label}>
                  {node.mixed ? 'Several values' : node.value === undefined ? 'Not set' : stringifyWire(node.value)}
                </output>
              </div>
              <Errors pointer={node.pointer} />
            </div>
          ))}
        </Fold>
      )}
    </>
  )
}
