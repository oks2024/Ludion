import type { IconName } from '../ui/index.ts'

const ICONS: Record<string, IconName> = {
  scene: 'scene',
  character: 'person',
  voxel: 'cube',
  mesh: 'cube',
  'mesh-edit': 'cube',
  gltf: 'cube',
  sculpt: 'cube',
  assembly: 'cube',
  part: 'cube',
  prefab: 'prefab',
  sprite: 'image',
  image: 'image',
  texture: 'image',
  atlas: 'image',
  pattern: 'spark',
  sound: 'sound',
}

export function kindIcon(kind: string): IconName {
  return ICONS[kind] ?? 'code'
}
