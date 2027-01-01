/* eslint-disable react/only-export-components -- a page, not a module */
// The real form with the pickers over a fake project, for the dev server only.
// `#c=Mesh,Collider` picks the components; `&two` selects two objects.

import { StrictMode, useMemo, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { parseWire } from '../../protocol/wireJson.ts'
import raw from '../../../../../crates/ludion-components/tests/snapshots/component_schemas.json?raw'
import type { PlanContext } from '../components/plan.ts'
import { SchemaForm } from '../fields/index.ts'
import { createFakeAssets } from '../pickers/fakeAssets.ts'
import { createFakeObjects } from '../pickers/fakeObjects.ts'
import { Toaster } from '../ui/index.ts'
import { FitCollider } from './FitCollider.tsx'
import { createFormPickers } from './formPickers.tsx'
import { createModelOverrides } from './modelOverrides.tsx'
import { createTestPort } from './testPort.ts'

const SCHEMAS = parseWire(raw) as Record<string, unknown>
const VALUES: Record<string, unknown> = {
  Mesh: { shape: { voxel: 'voxels/anvil.voxel.yaml' }, color: [0.8, 0.35, 0.1, 1] },
  Collider: { shape: { box: { half_extents: [0.5, 0.5, 0.5] } } },
  AudioEmitter: { sound: '' },
  Joint: { a: { index: 1, generation: 0 }, b: { index: 2, generation: 0 }, kind: { fixed: {} } },
}

const assets = createFakeAssets()
const pickers = createFormPickers({ assets, objects: createFakeObjects(), names: () => undefined, self: () => [] })
const overridesFor = createModelOverrides(assets)

const query = new URLSearchParams(location.hash.slice(1))
const shown = (query.get('c') ?? 'Mesh,Collider,AudioEmitter,Joint').split(',')
const ids = (query.has('two') ? [0, 1] : [0]).map((index) => ({ index, generation: 0 }))

const context = async (): Promise<PlanContext> => ({
  objects: ids.map((entity, i) => ({
    entity,
    name: `crate-${i + 1}`,
    components: { Mesh: { shape: 'cube' }, Transform: { scale: [2, 1 + i, 2] }, Collider: VALUES.Collider },
  })),
  scene: { id: 'demo', load: '1', physics: true, generatedFrom: null, base: null, plane: null },
  schemas: SCHEMAS,
  refs: {} as PlanContext['refs'],
})

function Card({ component }: { component: string }) {
  const [, setCount] = useState(0)
  const store = useMemo(
    () => createTestPort(ids.map(() => VALUES[component] ?? {}), () => setCount((n) => n + 1)),
    [component],
  )
  const values = store.values()
  return (
    <section style={{ borderBottom: '1px solid var(--line, #333)', padding: '8px 10px' }}>
      <h3 style={{ margin: '0 0 8px', font: '600 12px sans-serif' }}>{component}</h3>
      {component === 'Collider' && (
        <FitCollider
          target={{ entities: ids, primary: ids.at(-1)!, components: ['Collider'] }}
          value={values[0]}
          values={values}
          mixed={new Set()}
          edit={store.port}
          context={context}
        />
      )}
      <SchemaForm
        schema={SCHEMAS[component]}
        component={component}
        values={values}
        port={store.port}
        pickers={pickers}
        overrides={overridesFor(component, values[0])}
      />
    </section>
  )
}

document.documentElement.style.background = '#16171b'
document.body.style.margin = '0'
createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <div className="ws" style={{ width: 320 }}>
      {shown.map((component) => (
        <Card key={component} component={component} />
      ))}
    </div>
    <Toaster />
  </StrictMode>,
)
