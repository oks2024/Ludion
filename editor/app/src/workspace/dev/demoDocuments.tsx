// Stand-ins for the viewers: the scene shows a still picture, the others a line of text.

import type { AssetRef } from '../assets.ts'
import type { DocumentKind, DocumentModel } from '../documents/contract.ts'
import type { IconName } from '../ui/icons.tsx'
import courtyardUrl from './courtyard.png'

interface DemoModel extends DocumentModel {
  readonly asset: AssetRef
}

function SceneMain() {
  return (
    <img
      src={courtyardUrl}
      alt="The courtyard"
      style={{ width: '100%', height: '100%', objectFit: 'cover', display: 'block' }}
    />
  )
}

function TextMain({ model }: { model: DemoModel }) {
  return <p style={{ padding: 16 }}>This is where {model.asset.name} opens.</p>
}

const kind = (
  id: string,
  label: string,
  icon: IconName,
  opens: readonly string[],
  Main: (props: { model: DemoModel }) => React.ReactNode,
  single?: true,
): DocumentKind => ({
  id,
  label,
  icon,
  opens: { kinds: opens },
  single,
  load: async () => ({
    createModel: (asset: AssetRef): DemoModel => ({ asset, dispose: () => {} }),
    Main,
  }),
})

export const DEMO_KINDS: readonly DocumentKind[] = [
  kind('scene', 'Scene', 'scene', ['scene'], SceneMain, true),
  kind('ship', 'Sprite', 'image', ['sprite', 'sound', 'patrol', 'texture', 'prefab'], TextMain),
  kind('guard', 'Character', 'person', ['character', 'voxel'], TextMain),
]
