// The Inspector section above the standard form of a Collider.

import type { InspectorSection, SectionProps } from '../inspector/contract.ts'
import { FitCollider, type FitContext } from './FitCollider.tsx'

export function createColliderSection(context: FitContext): InspectorSection {
  const Section = (props: SectionProps) => <FitCollider {...props} context={context} />
  return {
    id: 'collider-fit',
    title: 'Collider size',
    icon: 'cube',
    order: 100,
    component: 'Collider',
    load: async () => ({ default: Section }),
  }
}
