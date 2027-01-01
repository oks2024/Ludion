/* eslint-disable react/only-export-components -- a page, not a module */
// Every state of the pickers over a fake project, for the dev server only.

import { StrictMode, useState } from 'react'
import { createRoot } from 'react-dom/client'
import type { EntityId } from '../store/types.ts'
import { FieldRow } from '../ui/index.ts'
import { AssetPicker, type AssetPickerProps } from './AssetPicker.tsx'
import { beginAssetDrag } from './assetDrag.ts'
import { createFakeAssets } from './fakeAssets.ts'
import { createFakeObjects, SAMPLE_OBJECTS } from './fakeObjects.ts'
import { eyedropperStore } from './eyedropper.ts'
import { ObjectPicker } from './ObjectPicker.tsx'
import { SAMPLE_ASSETS } from './sampleFiles.ts'

const COLOURS = ['#7a8699', '#8fbf7f', '#d9a066', '#6e7bff', '#c9705f']
// `?many` fills the project with 4,000 models, to time the popup.
const files = location.search.includes('many')
  ? Array.from({ length: 4000 }, (_, i) => {
      const file = `voxels/model-${i}.voxel.yaml`
      return { file, path: file, kind: 'voxel', name: `model ${i}` }
    })
  : SAMPLE_ASSETS
const assets = createFakeAssets(files, (asset) => {
  if (asset.kind === 'sound') return { state: 'none', reason: 'No picture for this file' }
  if (asset.name === 'smoke') return { state: 'pending' }
  const colour = COLOURS[asset.name.length % COLOURS.length]
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 30"><path d="M8 22 20 5l12 17z" fill="${colour}"/></svg>`
  return { state: 'ready', url: `data:image/svg+xml,${encodeURIComponent(svg)}` }
})
const objects = createFakeObjects()

function Asset({ initial, ...props }: { initial: string | null } & Partial<AssetPickerProps>) {
  const [value, setValue] = useState(initial)
  return (
    <AssetPicker
      source={assets}
      label="Model"
      kinds={['voxel']}
      extras={[{ value: 'cube', label: 'Cube' }]}
      mayBeEmpty
      {...props}
      value={value}
      onChange={setValue}
    />
  )
}

function One({ initial, needs }: { initial: EntityId | null; needs?: string[] }) {
  const [value, setValue] = useState(initial)
  return (
    <ObjectPicker objects={objects} label="Target" needs={needs} value={value} mayBeEmpty onChange={setValue} />
  )
}

function Many() {
  const [value, setValue] = useState(() => SAMPLE_OBJECTS.slice(0, 2).map((object) => object.id))
  return <ObjectPicker objects={objects} label="Targets" several value={value} onChange={setValue} />
}

function Demo() {
  return (
    <div className="ws" style={{ display: 'flex', gap: 40, padding: 24, alignItems: 'flex-start' }}>
      <div style={{ width: 320, display: 'grid', gap: 6 }}>
        <FieldRow label="Model">
          <Asset initial="voxels/anvil.voxel.yaml" />
        </FieldRow>
        <FieldRow label="Shape">
          <Asset initial="cube" />
        </FieldRow>
        <FieldRow label="Several kinds">
          <Asset initial={null} kinds={['voxel', 'sprite', 'sound', 'pattern']} />
        </FieldRow>
        <FieldRow label="Missing">
          <Asset initial="voxels/gone.voxel.yaml" />
        </FieldRow>
        <FieldRow label="Mixed">
          <Asset initial={null} mixed />
        </FieldRow>
        <FieldRow label="Disabled">
          <Asset initial="voxels/tree.voxel.yaml" disabledReason="Stop the game to change this" />
        </FieldRow>
        <FieldRow label="Target">
          <One initial={SAMPLE_OBJECTS[0].id} />
        </FieldRow>
        <FieldRow label="Camera">
          <One initial={null} needs={['Camera']} />
        </FieldRow>
        <FieldRow label="Gone">
          <One initial={{ index: 99, generation: 0 }} />
        </FieldRow>
        <FieldRow label="Targets">
          <Many />
        </FieldRow>
      </div>
      <div style={{ display: 'grid', gap: 4 }}>
        <strong>Drag a file onto a field</strong>
        {SAMPLE_ASSETS.slice(3, 10).map((asset) => (
          <div key={asset.file} data-drag={asset.name} onPointerDown={(e) => beginAssetDrag(asset, e)}>
            {asset.name}
          </div>
        ))}
        <strong>Stand-in for the view</strong>
        {SAMPLE_OBJECTS.map((object) => (
          <button key={object.id.index} onClick={() => void eyedropperStore.getState().offer(object.id)}>
            {object.name ?? 'no name'}
          </button>
        ))}
      </div>
    </div>
  )
}

document.body.style.cssText = 'margin:0;background:#0f1114'
createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <Demo />
  </StrictMode>,
)
