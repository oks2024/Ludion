// A file of the project as the asset list describes it.

export interface AssetRef {
  /** Relative to the project folder. */
  readonly file: string
  /** What a component field takes; absent when no scene can name the file. */
  readonly path?: string
  readonly kind: string
  readonly name: string
  readonly thumbnail?:
    | { readonly state: 'ready'; readonly url: string }
    | { readonly state: 'pending' }
    | { readonly state: 'none'; readonly reason?: string }
  readonly problem?: string
}

const KIND_LABELS: ReadonlyMap<string, string> = new Map([
  ['scene', 'Scene'],
  ['image', 'Image'],
  ['sound', 'Sound'],
  ['gltf', '3D file'],
  ['mesh', 'Mesh'],
  ['mesh-edit', 'Mesh edit'],
  ['texture', 'Texture'],
  ['terrain', 'Terrain'],
  ['voxel', 'Voxel model'],
  ['voxel-ops', 'Voxel edit'],
  ['profile', 'Profile'],
  ['settings', 'Settings'],
  ['input-bindings', 'Controls'],
  ['map', 'Map'],
  ['map-kit', 'Map kit'],
  ['assembly', 'Voxel assembly'],
  ['part', 'Voxel part'],
  ['character', 'Character'],
  ['prefab', 'Prefab'],
  ['path', 'Path'],
  ['patrol', 'Patrol route'],
  ['animation', 'Animation'],
  ['sprite', 'Sprite'],
  ['palette', 'Palette'],
  ['atlas', 'Atlas'],
  ['atlas-source', 'Atlas recipe'],
  ['font', 'Font'],
  ['font-source', 'Font recipe'],
  ['fonts', 'Font list'],
  ['sculpt', 'Sculpt'],
  ['generation', 'Generation recipe'],
  ['origin', 'Origin record'],
  ['touch-layout', 'Touch layout'],
  ['pattern', 'Projectile pattern'],
  ['paired', 'Paired animation'],
])

export function kindLabel(kind: string): string {
  return KIND_LABELS.get(kind) ?? 'File'
}
