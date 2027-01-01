/* eslint-disable react/only-export-components -- a page, not a module */
// The Add component popup and the card menu over a fake scene, for the dev server only.
// `?fail` makes every Add fail; the A key opens the popup as a command would.

import { StrictMode, useEffect, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { AssetPicker } from '../pickers/AssetPicker.tsx'
import { createFakeAssets } from '../pickers/fakeAssets.ts'
import { createFakeObjects } from '../pickers/fakeObjects.ts'
import { ObjectPicker } from '../pickers/ObjectPicker.tsx'
import { Button, isTyping, Menu, Toaster } from '../ui/index.ts'
import { AddComponent } from './AddComponent.tsx'
import type { Run } from './applyPlan.ts'
import { CATALOGUE } from './catalogue.ts'
import { componentMenu } from './componentMenu.ts'
import { context, id, object } from './testScene.ts'

const assets = createFakeAssets()
const objects = createFakeObjects()
const crate = object(1, { Transform: {}, Mesh: {}, Collider: {}, NavGoal: {}, NavAgent: {} }, 'crate-1')
const bare = object(2, { Transform: {}, Mesh: {} }, 'crate-2')
const ctx = context([crate, bare], {}, {
  schemas: Object.fromEntries([...CATALOGUE.keys()].map((name) => [name, {}])),
})

const run: Run = async () =>
  location.search.includes('fail')
    ? {
        ok: false,
        message: 'Add Point light to crate-2 did not work. Nothing was changed.',
        detail: 'L1234: the engine refused the value at /PointLight/range.',
        restored: true,
      }
    : { ok: true, spawned: [], notes: [] }

function Demo() {
  const [open, setOpen] = useState(false)
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'a' && !isTyping(event.target)) setOpen(true)
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [])
  return (
    <div className="ws" style={{ position: 'fixed', right: 12, bottom: 12, width: 300, display: 'grid', gap: 8 }}>
      <Menu
        items={componentMenu({ ctx, component: 'NavAgent', targets: [id(1)], clip: null, run, context: async () => ctx })}
        trigger={<Button icon="dots">Card menu</Button>}
      />
      <AddComponent
        targets={[id(2)]}
        context={async () => ctx}
        run={run}
        open={open}
        onOpenChange={setOpen}
        renderAssetChoice={(props) => <AssetPicker source={assets} {...props} />}
        renderObjectChoice={(props) => <ObjectPicker objects={objects} {...props} />}
      />
      <Toaster />
    </div>
  )
}

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <Demo />
  </StrictMode>,
)
