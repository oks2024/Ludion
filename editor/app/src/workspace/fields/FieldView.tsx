import { memo } from 'react'
import { useForm, useWriter } from './context.ts'
import { Errors } from './Errors.tsx'
import { Fields } from './Fields.tsx'
import { Fold } from './Fold.tsx'
import { LeafControl } from './LeafControl.tsx'
import { ListControl } from './ListControl.tsx'
import { MapControl } from './MapControl.tsx'
import type { FieldNode } from './model.ts'
import { OptionalControl } from './OptionalControl.tsx'
import { Row } from './Row.tsx'
import { VariantControl } from './VariantControl.tsx'

/** Drawn again only when its node changes. */
export const FieldView = memo(function FieldView({ node, quiet }: { node: FieldNode; quiet?: boolean }) {
  const form = useForm()
  const write = useWriter(node)
  const Own = form.overrides[node.pointer]
  if (Own) {
    return (
      <Row node={node} quiet={quiet}>
        <Own node={node} preview={write.preview} commit={write.commit} />
      </Row>
    )
  }
  switch (node.kind) {
    case 'group':
      return (
        <Fold title={node.label} holds={[node.pointer]}>
          {!quiet && <Errors pointer={node.pointer} />}
          <Fields fields={node.fields} />
        </Fold>
      )
    case 'list':
      return <ListControl node={node} quiet={quiet} />
    case 'map':
      return <MapControl node={node} quiet={quiet} />
    case 'variant':
      return <VariantControl node={node} quiet={quiet} />
    case 'optional':
      return <OptionalControl node={node} />
    default:
      return (
        <Row node={node} quiet={quiet}>
          <LeafControl node={node} />
        </Row>
      )
  }
})
