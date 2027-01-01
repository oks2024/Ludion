// What kind of thing an object is, judged by the components it has: its icon in the list.

import type { IconName } from '../ui/icons.tsx'

export interface ObjectType {
  readonly type: string
  readonly icon: IconName
  readonly label: string
}

const kind = (type: string, icon: IconName, label: string): ObjectType => ({ type, icon, label })

const ZONES = ['AudioZone', 'CameraZone', 'NoiseZone', 'SpatialVolume']
const INTERFACE = [
  'UiRect', 'UiText', 'UiList', 'UiShape', 'UiGroup', 'UiLayout', 'UiRadial', 'UiSlider',
  'UiScrollBar', 'UiSpan', 'Text',
]

/** The first line with a component the object has wins. */
const TABLE: readonly (readonly [readonly string[], ObjectType])[] = [
  [['Camera'], kind('camera', 'camera', 'Camera view')],
  [['DirectionalLight'], kind('sun', 'sun', 'Sun')],
  [['PointLight', 'SpotLight'], kind('lamp', 'bulb', 'Light')],
  [['ParticleEmitter'], kind('effect', 'spark', 'Effect')],
  [['AudioEmitter'], kind('sound', 'sound', 'Sound')],
  [ZONES, kind('zone', 'zone', 'Zone')],
  [INTERFACE, kind('interface', 'layers', 'Interface')],
  [['PatrolFollower', 'Perceiver', 'CharacterMotor'], kind('character', 'person', 'Character')],
  [['Sprite', 'Tilemap'], kind('image', 'image', 'Picture')],
  [['Terrain', 'Mesh'], kind('shape', 'cube', 'Model')],
]

const PREFAB = kind('prefab', 'prefab', 'Prefab')
const FOLDER = kind('folder', 'folder', 'Group')
export const PLAIN = kind('plain', 'box', 'Object')

/** The components worth asking the engine about. */
export const PROBED: readonly string[] = TABLE.flatMap(([components]) => components)

export function objectType(
  has: (component: string) => boolean,
  facts: { readonly prefabRoot: boolean; readonly children: boolean },
): ObjectType {
  const line = TABLE.find(([components]) => components.some(has))
  if (line !== undefined) return line[1]
  if (facts.prefabRoot) return PREFAB
  return facts.children ? FOLDER : PLAIN
}
