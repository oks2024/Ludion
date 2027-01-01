// Every component in plain words: what Add component lists, and what a section is titled. The
// schema's `x-group` and `x-engine-written` win over a row.

import type { IconName } from '../ui/icons.tsx'

export const GROUPS = [
  'Basics',
  'Shape',
  'Light',
  'Look',
  'Physics',
  'Movement',
  'AI',
  'Combat',
  'Animation',
  'Effects',
  'Sound',
  'Interface',
  'Camera',
  'Level',
] as const

export type Group = (typeof GROUPS)[number] | 'This game'

export interface CatalogueRow {
  readonly name: string
  readonly title: string
  readonly group: Group
  readonly sentence: string
  readonly words: readonly string[]
  readonly icon: IconName
  /** 1 is the most used; absent past the first twenty or so. */
  readonly rank?: number
  /** The engine writes it: never offered, folded away under "Runtime". */
  readonly engineWritten: boolean
  /** Not offered in Add component: only a game's code, or another action, makes it. */
  readonly hidden: boolean
}

type Row = [name: string, sentence: string, words: string]

const GROUPED: readonly [Group, IconName, readonly Row[]][] = [
  [
    'Basics',
    'cube',
    [
      ['Name', 'Gives the object a name you can read in lists.', 'label rename title id'],
      ['Transform', 'Places the object: where it is, how it is turned and how big it is.', 'position move rotate scale place size location'],
      ['Visibility', 'Hides the object, or only its shadow.', 'hide show invisible hidden shadow'],
      ['Parent', 'Attaches the object to another, so that it moves with it.', 'child attach group hierarchy follow'],
      ['Static', 'Says the object never moves, so that it can be drawn faster.', 'fixed still speed performance optimise'],
    ],
  ],
  [
    'Shape',
    'cube',
    [
      ['Mesh', 'Draws a 3D shape or model, with a colour and a surface finish.', 'model cube sphere colour color material glow shape 3d visible draw paint'],
      ['Sprite', 'Draws a flat picture, such as a character or a sign in a 2D scene.', 'picture image 2d texture billboard character flat'],
      ['MeshGrid', 'Draws many shapes in a grid, such as a floor of tiles.', 'floor tiles ground blocks repeat'],
      ['Tilemap', 'Draws a 2D map made of small square tiles.', '2d map level tiles floor grid'],
      ['Text', 'Writes words in the world, such as a sign or a name above a head.', 'label words sign writing font letters'],
      ['Terrain', 'Draws the ground of the level, with hills and valleys, and makes it solid.', 'ground land hills mountain landscape floor'],
      ['Viewmodel', 'Draws the object as the item held in first person, such as a weapon.', 'first person weapon tool hands gun held'],
      ['RenderLayers', 'Puts the object in named layers that some cameras can leave out.', 'layer show only camera filter'],
    ],
  ],
  [
    'Light',
    'bulb',
    [
      ['PointLight', 'Lights everything around it, like a lamp or a torch.', 'lamp glow torch bright candle bulb illuminate'],
      ['SpotLight', 'Shines a cone of light in one direction, like a torch beam.', 'spot beam cone flashlight torch stage glow'],
      ['DirectionalLight', 'A sun: lights the whole scene from one direction.', 'sun daylight moon shadows outdoor'],
      ['Environment', 'Sets the sky, the clouds and the light that comes from them.', 'sky clouds ambient background weather horizon'],
      ['GiVolume', 'Makes light bounce off walls inside its box, for softer indoor light.', 'bounce indirect global illumination ambient soft'],
      ['GiDynamic', 'Lets a moving lamp keep bouncing light around.', 'moving light bounce indirect'],
      ['ReflectionProbe', 'Makes shiny surfaces nearby reflect the room around this point.', 'mirror shine reflect glossy metal'],
      ['LightExposure', 'Lets game rules ask how brightly this object is lit.', 'stealth shadow dark hidden brightness'],
    ],
  ],
  [
    'Look',
    'image',
    [
      ['PostProcess', 'Changes the look of the whole picture: colour, blur, glow and more.', 'effects bloom colour grade blur filter vignette glow'],
      ['PostProfile', 'Names a picture look so that another camera can use it.', 'look preset filter'],
      ['ScreenEffect', 'Lays a filter over the screen or a part of it.', 'filter overlay flash tint fade screen'],
      ['Decal', 'Paints a mark onto surfaces, such as a crack, a sign or a stain.', 'sticker paint stain blood crack poster mark'],
      ['DropShadow', 'Puts a soft dark spot on the floor under the object.', 'blob shadow ground soft'],
      ['Fade', 'Makes the object partly see-through.', 'transparent opacity ghost invisible dissolve'],
      ['OccludedSilhouette', 'Shows the object as a coloured shape when a wall hides it.', 'outline x-ray behind wall highlight see through'],
      ['SkyBody', 'Draws a moon, a planet or a second sun in the sky.', 'moon planet sun star space'],
    ],
  ],
  [
    'Physics',
    'box',
    [
      ['Collider', 'Makes the object solid, so that things bump into it instead of passing through.', 'solid collision wall floor block bump hit physics obstacle'],
      ['Velocity', 'Gives the object a speed and a spin.', 'speed move throw spin push'],
      ['Joint', 'Links two solid objects, like a hinge or a rope.', 'hinge rope chain link door swing'],
      ['JointMotor', 'Drives a joint, so that a hinge turns or a piston pushes.', 'motor hinge turn piston drive'],
      ['JointPoses', 'Names positions a jointed part can be driven to.', 'pose ragdoll joint'],
      ['PoseBlend', 'Chooses how strongly a ragdoll holds a named pose.', 'ragdoll pose strength'],
      ['QueryLayers', 'Adds layers that rays and searches can find the object on.', 'layer raycast filter detect'],
      ['IgnoreCollisions', 'Lets a character walk through chosen objects.', 'ghost pass through ignore'],
      ['SurfaceTag', 'Says what the object is made of, for footsteps and impacts.', 'material ground wood metal footstep surface'],
      ['SurfaceOverlay', 'Marks a patch of floor with another surface, such as a puddle.', 'puddle rug wet ice patch'],
      ['SurfaceVelocity', 'Turns the object into a conveyor belt that carries what stands on it.', 'conveyor belt moving floor'],
      ['SpatialVolume', 'Lets game rules find this object quickly by where it is.', 'search area find nearby'],
    ],
  ],
  [
    'Movement',
    'person',
    [
      ['CharacterMotor', 'Lets a character walk, fall, climb steps and push things.', 'walk run jump player character controller move'],
      ['ThrustMotor', 'Moves a flying or floating thing by thrust, drag and turning.', 'fly hover ship drone spaceship car'],
      ['MotorLean', 'Tilts a part of a flying thing as it turns and speeds up.', 'tilt roll bank lean'],
      ['PathFollower', 'Moves the object along a drawn path.', 'rail track move along route platform'],
      ['LaneConstraint', 'Keeps a walking character on a drawn track.', 'rail track side scroller lane'],
      ['Tween', 'Animates the object smoothly: move, turn, grow or change colour.', 'animate bounce spin move pulse'],
      ['ParentJoint', 'Holds the object at one joint of a character, such as a hand.', 'hand socket hold weapon attach bone'],
    ],
  ],
  [
    'AI',
    'person',
    [
      ['NavAgent', 'Lets a character find its way to a place, going around walls.', 'walk path finding enemy npc move ai chase'],
      ['NavGoal', 'Tells a walking character where to go.', 'destination target go to'],
      ['NavBlocker', 'Makes characters go around this object while it is in the way.', 'obstacle block path door'],
      ['NavObstacle', 'Makes characters step aside for this moving thing.', 'avoid vehicle moving'],
      ['NavLink', 'Adds a shortcut characters can take, such as a jump or a ladder.', 'jump ladder drop shortcut'],
      ['PatrolFollower', 'Sends a character round a drawn patrol route.', 'guard route walk loop sentry'],
      ['Perceiver', 'Lets a character see and hear: a guard that notices the player.', 'sight hearing vision guard detect enemy'],
      ['SightTarget', 'Marks an object that a watching character can notice.', 'seen visible detect player'],
      ['NoiseZone', 'Makes sounds inside this area easier or harder to hear for characters.', 'loud quiet stealth rain'],
      ['AiFocus', 'Marks the hero: nearby characters think more often.', 'player centre performance'],
      ['AiLevels', 'Sets how far away characters start to think less often.', 'performance distance update'],
      ['NavGroup', 'Moves a whole squad to one goal together.', 'squad army unit move group'],
      ['Formation', 'Arranges a squad in a line, a block or a wedge.', 'squad army line wedge unit'],
      ['CoverHolder', 'Lets a character claim a place to hide behind.', 'cover hide wall shelter'],
    ],
  ],
  [
    'Combat',
    'spark',
    [
      ['TargetAssist', 'Helps an attacker aim at the nearest enemy.', 'auto aim lock on'],
      ['TargetAssistInput', 'Carries what the player is aiming at, for the game to fill in.', 'aim input'],
      ['MeleeSwing', 'A weapon swing under way, started by the game.', 'sword punch hit attack'],
      ['PairedAction', 'A two-character move under way, such as a takedown.', 'takedown grab execution'],
      ['PatternPlayer', 'Fires a pattern of bullets over time.', 'shoot bullets boss spray turret gun'],
      ['Volley', 'One burst of bullets in flight.', 'bullets shot'],
    ],
  ],
  [
    'Animation',
    'clock',
    [
      ['Animation', 'Plays an animation on the model or picture.', 'clip walk idle play move'],
      ['AnimationLayers', 'Plays extra animations over the main one, such as a wave while walking.', 'blend overlay upper body'],
      ['IkTargets', 'Reaches a hand or a foot towards a chosen point.', 'inverse kinematics reach feet hands look'],
      ['SkinBone', 'Makes the object follow one bone of a skinned character.', 'bone attach hand follow'],
      ['Playhead', 'A clock the game sets, which effects and animations can follow.', 'time scrub sequence'],
    ],
  ],
  [
    'Effects',
    'spark',
    [
      ['ParticleEmitter', 'Sprays small particles, such as smoke, sparks, fire or dust.', 'fire smoke sparks dust explosion magic rain glow fx'],
      ['Rain', 'Makes it rain.', 'weather water drops storm'],
      ['RainOccluder', 'Says whether the object keeps the rain off what is under it.', 'roof shelter dry'],
      ['GroundMarker', 'Draws a warning shape on the floor, such as a circle or a cone.', 'telegraph area attack indicator ring'],
      ['GroundMarkerClip', 'Cuts a floor warning shape off where walls stand.', 'telegraph wall cut'],
      ['Trail', 'Draws a ribbon behind a moving point, such as a sword swipe.', 'streak swoosh sword tail'],
      ['SurfaceRibbon', 'Leaves a lasting mark on the ground, such as tyre tracks.', 'skid tracks footprint mark'],
    ],
  ],
  [
    'Sound',
    'sound',
    [
      ['AudioEmitter', 'Plays a looping sound from this place, louder as you get closer.', 'audio sound noise music loop speaker'],
      ['AudioListener', 'Marks where the player hears from.', 'ears microphone hearing'],
      ['AudioZone', 'Changes the ambience and echo while the listener is inside it.', 'ambience reverb echo room atmosphere music'],
    ],
  ],
  [
    'Interface',
    'layers',
    [
      ['UiRect', 'Shows a box or a picture on the screen.', 'hud panel image button background health bar'],
      ['UiText', 'Shows words on the screen.', 'hud label score title writing'],
      ['UiShape', 'Draws a circle, a ring or a rounded box on the screen.', 'hud circle ring outline bar'],
      ['UiGroup', 'Holds screen items together so that they move and hide as one.', 'panel container menu window'],
      ['UiLayout', 'Lines up the items in a group, in a row, a column or a grid.', 'row column grid arrange menu'],
      ['UiSlot', 'Sets the place of an item within its row or grid.', 'order position'],
      ['UiSpan', 'Stretches a group to fill the space it is in.', 'stretch fill width height'],
      ['UiList', 'Shows a menu of text lines to pick from.', 'menu options choose'],
      ['UiRadial', 'Shows a round menu, such as a weapon wheel.', 'wheel weapon select circle'],
      ['UiValue', 'Holds a number the player can change, such as the volume.', 'volume count setting number'],
      ['UiValueStep', 'Makes a button that raises or lowers a number.', 'plus minus button'],
      ['UiSlider', 'Draws a slider for a number.', 'bar volume drag'],
      ['UiScrollBar', 'Adds a scroll bar to a long list.', 'scroll'],
      ['UiFocus', 'Lets the keyboard or a gamepad move between menu items.', 'controller gamepad keyboard cursor'],
      ['UiFocusGroup', 'Makes a group of items the gamepad cursor can move through.', 'menu controller navigation'],
      ['UiFocusable', 'Marks one item the gamepad cursor can reach.', 'select button controller'],
      ['UiTooltip', 'Shows a hint when the pointer rests on an item.', 'hint help popup hover'],
      ['UiTooltipView', 'Sets how hints look and how soon they appear.', 'hint popup delay'],
      ['UiDraggable', 'Lets the player drag an item with the mouse.', 'drag drop inventory'],
      ['UiDropTarget', 'Marks where a dragged item may be dropped.', 'drag drop inventory slot'],
      ['UiTween', 'Animates a screen item: slide, fade, grow or pulse.', 'animate appear slide fade'],
      ['UiWorldAnchor', 'Keeps a screen item above an object in the world.', 'name tag health bar follow'],
      ['SubtitleView', 'Shows the spoken lines as subtitles.', 'captions dialogue speech'],
    ],
  ],
  [
    'Camera',
    'camera',
    [
      ['Camera', 'The eye of the scene: what the player sees.', 'view lens look eye screen'],
      ['CameraRig', 'Makes the camera follow, orbit or track a target.', 'follow third person chase orbit shake'],
      ['CameraZone', 'Changes how the camera behaves while the player is in this area.', 'area switch angle room'],
      ['CameraOffset', 'Nudges the camera, for game code to use.', 'shake recoil'],
      ['RenderView', 'Draws this camera into its own picture, such as a map or a screen.', 'minimap monitor second camera texture'],
      ['ViewmodelLens', 'Sets how the item held in first person is drawn.', 'weapon field of view first person'],
    ],
  ],
  [
    'Level',
    'prefab',
    [
      ['PrefabInstance', 'Records which prefab this part came from.', 'prefab link'],
      ['Residue', 'Keeps this object as you left it when you come back to the level.', 'remember persist save'],
    ],
  ],
]

/** Written by the engine while it runs. */
const ENGINE_ROWS: readonly Row[] = [
  ['AnimGraphState', 'Which state the animation graph is in.', ''],
  ['BlendClock', 'Where a blended animation is in its cycle.', ''],
  ['CharacterMotorState', 'What the walking character found on its last step.', ''],
  ['CoverRest', 'Whether a movable piece of cover has come to rest.', ''],
  ['FormationSlot', 'The place of a member in its squad.', ''],
  ['FormationState', 'The places of a whole squad.', ''],
  ['MeleeSwingState', 'How far the weapon swing has got and what it hit.', ''],
  ['MotorLeanState', 'How far a flying thing is tilted now.', ''],
  ['NavGroupRoute', 'The route a squad is walking.', ''],
  ['NavObstacleState', 'How fast a moving obstacle is going.', ''],
  ['NavRoute', 'The route a walking character has planned.', ''],
  ['NavSteering', 'Which way a walking character wants to go now.', ''],
  ['PatrolState', 'Where a guard is on its patrol.', ''],
  ['PendingNoise', 'A noise that has not yet been heard.', ''],
  ['PerceiverStatus', 'When a watching character last looked.', ''],
  ['PerceptionState', 'The counters behind sight and hearing.', ''],
  ['PoseSnapshot', 'The pose an animation fades back from.', ''],
  ['SightSampleRecord', 'What a watching character saw of one target.', ''],
  ['StimulusRecord', 'Something a watching character remembers.', ''],
  ['TargetAssistState', 'Which target the attacker has now.', ''],
  ['ThrustMotorState', 'What a flying thing carries from one step to the next.', ''],
  ['UiFocusState', 'Which menu item is selected now.', ''],
  ['UiPointerState', 'What the mouse is over now.', ''],
  ['UiTooltipState', 'Which hint is showing now.', ''],
]

/** Which group each engine-written row sits in. */
const ENGINE_GROUPS: Record<string, Group> = {
  AnimGraphState: 'Animation',
  BlendClock: 'Animation',
  CharacterMotorState: 'Movement',
  CoverRest: 'AI',
  FormationSlot: 'AI',
  FormationState: 'AI',
  MeleeSwingState: 'Combat',
  MotorLeanState: 'Movement',
  NavGroupRoute: 'AI',
  NavObstacleState: 'AI',
  NavRoute: 'AI',
  NavSteering: 'AI',
  PatrolState: 'AI',
  PendingNoise: 'AI',
  PerceiverStatus: 'AI',
  PerceptionState: 'AI',
  PoseSnapshot: 'Animation',
  SightSampleRecord: 'AI',
  StimulusRecord: 'AI',
  TargetAssistState: 'Combat',
  ThrustMotorState: 'Movement',
  UiFocusState: 'Interface',
  UiPointerState: 'Interface',
  UiTooltipState: 'Interface',
}

/** Made by another action or by a game's code, so not offered by Add component. */
const HIDDEN = new Set([
  'Transform',
  'Parent',
  'PrefabInstance',
  'PairedAction',
  'Volley',
  'MeleeSwing',
  'CameraOffset',
  'TargetAssistInput',
])

/** Transform is added with whatever needs it, and offered too: an object can lack one. */
HIDDEN.delete('Transform')

const RANKED = [
  'Mesh',
  'Collider',
  'PointLight',
  'Sprite',
  'AudioEmitter',
  'Camera',
  'ParticleEmitter',
  'CharacterMotor',
  'SpotLight',
  'Text',
  'DirectionalLight',
  'Animation',
  'Environment',
  'UiText',
  'UiRect',
  'NavAgent',
  'CameraRig',
  'Decal',
  'PostProcess',
  'Tween',
]

const TITLES: Record<string, string> = {
  GiVolume: 'Bounce light area',
  GiDynamic: 'Moving bounce light',
  PointLight: 'Point light',
  DirectionalLight: 'Sun light',
  PostProcess: 'Post effects',
  PostProfile: 'Picture look',
  OccludedSilhouette: 'Silhouette behind walls',
  SurfaceTag: 'Surface',
  SurfaceOverlay: 'Surface patch',
  SurfaceVelocity: 'Conveyor belt',
  SpatialVolume: 'Search area',
  NavAgent: 'Path finder',
  NavGoal: 'Walk to',
  NavBlocker: 'Path blocker',
  NavObstacle: 'Moving obstacle',
  NavLink: 'Shortcut',
  PatrolFollower: 'Patrol',
  Perceiver: 'Sight and hearing',
  SightTarget: 'Can be seen',
  AiFocus: 'AI focus',
  AiLevels: 'AI levels',
  IkTargets: 'Reach targets',
  AudioEmitter: 'Sound',
  AudioListener: 'Listener',
  AudioZone: 'Sound area',
  UiRect: 'Screen box',
  UiText: 'Screen text',
  UiShape: 'Screen shape',
  UiGroup: 'Screen group',
  UiLayout: 'Screen layout',
  UiSlot: 'Screen slot',
  UiSpan: 'Screen stretch',
  UiList: 'Screen menu',
  UiRadial: 'Screen wheel',
  UiValue: 'Screen value',
  UiValueStep: 'Screen value button',
  UiSlider: 'Screen slider',
  UiScrollBar: 'Scroll bar',
  UiFocus: 'Menu cursor',
  UiFocusGroup: 'Menu panel',
  UiFocusable: 'Menu item',
  UiTooltip: 'Tooltip',
  UiTooltipView: 'Tooltip style',
  UiDraggable: 'Draggable',
  UiDropTarget: 'Drop place',
  UiTween: 'Screen animation',
  UiWorldAnchor: 'Follow an object on screen',
  SubtitleView: 'Subtitles',
  ViewmodelLens: 'Held item lens',
  Viewmodel: 'Held item',
  TargetAssist: 'Aim help',
  TargetAssistInput: 'Aim input',
}

function titleOf(name: string): string {
  const spaced = name.replace(/([a-z0-9])([A-Z])/g, '$1 $2').toLowerCase()
  return spaced.charAt(0).toUpperCase() + spaced.slice(1)
}

function row(name: string, group: Group, icon: IconName, sentence: string, words: string): CatalogueRow {
  const rank = RANKED.indexOf(name)
  const engineWritten = name in ENGINE_GROUPS
  return {
    name,
    title: TITLES[name] ?? titleOf(name),
    group,
    sentence,
    words: words === '' ? [] : words.split(' '),
    icon,
    ...(rank < 0 ? {} : { rank: rank + 1 }),
    engineWritten,
    hidden: engineWritten || HIDDEN.has(name),
  }
}

export const CATALOGUE: ReadonlyMap<string, CatalogueRow> = new Map(
  [
    ...GROUPED.flatMap(([group, icon, rows]) => rows.map(([n, s, w]) => row(n, group, icon, s, w))),
    ...ENGINE_ROWS.map(([n, s, w]) => row(n, ENGINE_GROUPS[n]!, 'code', s, w)),
  ].map((r) => [r.name, r]),
)

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function firstSentence(text: string): string {
  const line = (text.split('\n\n')[0] ?? '').replaceAll('\n', ' ').replace(/[`[\]]/g, '').trim()
  const sentence = /^.*?[.!?](?=\s|$)/.exec(line)?.[0] ?? line
  return sentence.length <= 90 ? sentence : `${sentence.slice(0, 89)}…`
}

/** The row of one component of the connected engine, a game's own included. */
export function describeComponent(name: string, schema?: unknown): CatalogueRow {
  const known = CATALOGUE.get(name)
  const s = isObject(schema) ? schema : {}
  const base: CatalogueRow = known ?? {
    name,
    title: titleOf(name),
    group: 'This game',
    sentence: firstSentence(typeof s.description === 'string' ? s.description : '') || 'Part of this game.',
    words: [],
    icon: 'code',
    engineWritten: false,
    hidden: false,
  }
  const group = s['x-group']
  const engineWritten = s['x-engine-written'] === true || base.engineWritten
  return {
    ...base,
    group: typeof group === 'string' ? (group as Group) : base.group,
    engineWritten,
    hidden: base.hidden || engineWritten,
  }
}

/** The rows of every component the engine has (`engine.describe`'s `components`). */
export function catalogueOf(schemas: Readonly<Record<string, unknown>>): CatalogueRow[] {
  return Object.entries(schemas).map(([name, schema]) => describeComponent(name, schema))
}
