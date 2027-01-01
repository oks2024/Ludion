// The value a component starts with, and what has to be chosen before it can be added at all.

export interface Choice {
  /** Where in the value the chosen thing goes. */
  readonly pointer: string
  /** An asset kind of `asset.list`, a name list (`x-values`), `text`, or an object of the scene. */
  readonly kind: string | 'object'
  /** What to ask. */
  readonly ask: string
}

export interface StartValue {
  readonly value: unknown
  readonly needsChoice: readonly Choice[]
}

const choice = (pointer: string, kind: string, ask: string): Choice => ({ pointer, kind, ask })

const VALUES: Record<string, unknown> = {
  Name: 'Object',
  Text: { text: 'Text' },
  UiText: { text: 'Text' },
  AudioZone: { shape: { sphere: { radius: 3 } } },
  NoiseZone: { shape: { sphere: { radius: 3 } } },
  Perceiver: { sight: [{ name: 'front', range: 10, half_angle_deg: 45 }] },
  SightTarget: { class: 'player', points: [{ offset: [0, 0, 0] }] },
  PostProfile: { name: 'look' },
  RenderView: { name: 'view' },
  Formation: { layout: { block: {} } },
  NavGroup: { goal: { at: [0, 0, 0] } },
  Joint: { kind: { hinge: {} } },
  JointMotor: { target: [0], stiffness: 100, damping: 10 },
  JointPoses: { stiffness: 100, damping: 10, poses: {} },
  UiDraggable: { payload: 'item' },
  UiDropTarget: { accepts: ['item'] },
  IgnoreCollisions: { with: [] },
}

const CHOICES: Record<string, readonly Choice[]> = {
  AudioEmitter: [choice('/sound', 'sound', 'Choose the sound to play.')],
  Terrain: [choice('/source', 'terrain', 'Choose the terrain file.')],
  PathFollower: [choice('/path', 'path', 'Choose the path to follow.')],
  LaneConstraint: [choice('/path', 'path', 'Choose the track to stay on.')],
  PatrolFollower: [choice('/route', 'patrol', 'Choose the patrol route.')],
  PatternPlayer: [choice('/pattern', 'pattern', 'Choose the bullet pattern.')],
  SurfaceTag: [choice('/surface', 'surfaces', 'Choose what it is made of.')],
  SurfaceOverlay: [choice('/surface', 'surfaces', 'Choose the surface of the patch.')],
  SkinBone: [choice('/skin', 'object', 'Choose the character to follow.'), choice('/bone', 'joints', 'Choose the bone.')],
  ParentJoint: [choice('/joint', 'joints', 'Choose the joint to hold on to.')],
  PoseBlend: [choice('/pose', 'poses', 'Choose the pose.'), choice('/weight', 'number', 'Type how strongly, from 0 to 1.')],
  Trail: [choice('/tip', 'object', 'Choose the point the trail follows.')],
  Joint: [choice('/a', 'object', 'Choose the first object.'), choice('/b', 'object', 'Choose the second object.')],
  UiValueStep: [choice('/target', 'object', 'Choose the value the button changes.')],
  UiWorldAnchor: [choice('/target', 'object', 'Choose the object to stay above.')],
  RenderLayers: [choice('/layers/0', 'render-layers', 'Choose the layer.')],
  Animation: [choice('/clip', 'clips', 'Choose the animation to play.')],
}

export function startValue(component: string): StartValue {
  return { value: VALUES[component] ?? {}, needsChoice: CHOICES[component] ?? [] }
}

/** `value` with `chosen` written at `pointer`; the parts of the path it lacks are made. */
export function withChoice(value: unknown, pointer: string, chosen: unknown): unknown {
  const [key, ...rest] = pointer.split('/').slice(1)
  if (key === undefined) return chosen
  const index = /^\d+$/.test(key)
  const base = (typeof value === 'object' && value !== null ? value : index ? [] : {}) as Record<string, unknown>
  const copy = (Array.isArray(base) ? [...base] : { ...base }) as Record<string, unknown>
  copy[key] = withChoice(base[key], rest.length === 0 ? '' : `/${rest.join('/')}`, chosen)
  return copy
}
