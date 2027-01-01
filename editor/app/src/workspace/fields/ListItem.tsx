import type { ReactNode } from 'react'
import { Errors } from './Errors.tsx'
import { FieldView } from './FieldView.tsx'
import { LEAF } from './leafKinds.ts'
import { LeafControl } from './LeafControl.tsx'
import type { FieldNode } from './model.ts'
import styles from './form.module.css'

export function ListItem({ node, number, id, children }: { node: FieldNode; number: number; id: number; children: ReactNode }) {
  return (
    <div className={styles.item} data-item={id}>
      {LEAF.has(node.kind) ? (
        // A row's own label column would leave a vector no room beside the buttons.
        <div className={styles.leaf}>
          <span>{number}</span>
          <LeafControl node={node} />
          <Errors pointer={node.pointer} />
        </div>
      ) : (
        <div>
          <FieldView node={node} />
        </div>
      )}
      {children}
    </div>
  )
}
