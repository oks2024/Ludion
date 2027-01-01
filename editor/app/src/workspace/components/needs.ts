// What a component cannot work without. Each row names where the rule is written: a diagnostic code
// the engine raises (`ludion explain`), or a `ludion docs` topic.

/** Added together with the component. */
export interface Need {
  readonly component: string
  /** Any of these already on the object is as good. */
  readonly or?: readonly string[]
  readonly source: string
}

const needs = (component: string, source: string, or?: string[]): Need =>
  or === undefined ? { component, source } : { component, source, or }

const PLACED: readonly [string, string][] = [
  ['Mesh', 'docs components'],
  ['Sprite', 'docs sprites'],
  ['MeshGrid', 'docs mesh-grids'],
  ['Tilemap', 'docs tilemaps'],
  ['Text', 'docs components'],
  ['Collider', 'docs collision'],
  ['CharacterMotor', 'docs motor'],
  ['ThrustMotor', 'docs thrust-motor'],
  ['PointLight', 'docs lighting'],
  ['SpotLight', 'docs lighting'],
  ['ReflectionProbe', 'docs reflection-probes'],
  ['GiVolume', 'docs global-illumination'],
  ['Camera', 'docs camera'],
  ['Decal', 'docs decals'],
  ['DropShadow', 'docs drop-shadow'],
  ['ParticleEmitter', 'docs particles'],
  ['GroundMarker', 'docs ground-telegraphs'],
  ['Trail', 'docs weapon-trails'],
  ['AudioEmitter', 'docs audio-space'],
  ['AudioListener', 'docs audio-space'],
  ['AudioZone', 'docs audio-zones'],
  ['NavAgent', 'docs nav'],
  ['NavBlocker', 'docs nav'],
  ['NavObstacle', 'docs nav'],
  ['Perceiver', 'docs perception'],
  ['SightTarget', 'docs perception'],
  ['NoiseZone', 'docs perception'],
  ['SurfaceOverlay', 'docs physics'],
  ['SurfaceRibbon', 'docs surface-ribbons'],
  ['SpatialVolume', 'docs spatial-3d'],
  ['PathFollower', 'docs path'],
]

export const NEEDS: ReadonlyMap<string, readonly Need[]> = (() => {
  const table = new Map<string, Need[]>(PLACED.map(([name, source]) => [name, [needs('Transform', source)]]))
  const add = (name: string, ...more: Need[]) => table.set(name, [...(table.get(name) ?? []), ...more])
  add('CameraRig', needs('Camera', 'L1307'))
  add('ViewmodelLens', needs('Camera', 'docs viewmodel'))
  add('RenderView', needs('Camera', 'docs render-views'))
  add('PostProfile', needs('PostProcess', 'docs render-views'))
  add('Viewmodel', needs('Mesh', 'docs viewmodel'))
  add('CameraZone', needs('Collider', 'L1554'))
  add('GroundMarkerClip', needs('GroundMarker', 'L2342'))
  add('SurfaceVelocity', needs('Collider', 'L1299'))
  add('SurfaceTag', needs('Collider', 'docs physics'))
  add('Joint', needs('Transform', 'docs physics-joints'))
  add('QueryLayers', needs('Collider', 'L1501', ['CharacterMotor']))
  add('LaneConstraint', needs('CharacterMotor', 'L1302'))
  add('IgnoreCollisions', needs('CharacterMotor', 'docs motor'))
  add('ThrustMotor', needs('Collider', 'L1791'))
  add('NavGoal', needs('NavAgent', 'docs nav'))
  add('PatrolFollower', needs('NavAgent', 'docs patrol'))
  add('UiLayout', needs('UiGroup', 'L1617'))
  add('UiSpan', needs('UiGroup', 'L1617'))
  add('UiValue', needs('UiGroup', 'L1617'))
  add('UiSlider', needs('UiGroup', 'L1617'), needs('UiValue', 'L1617'))
  add('UiScrollBar', needs('UiGroup', 'L1617'), needs('UiLayout', 'L1617'))
  add('UiFocusGroup', needs('UiGroup', 'L1625'), needs('UiLayout', 'L1625'))
  add('UiTooltip', needs('UiGroup', 'L1617', ['UiRect', 'UiText', 'UiShape', 'UiList']))
  add('UiDraggable', needs('UiGroup', 'docs ui-pointer'))
  add('UiDropTarget', needs('UiGroup', 'docs ui-pointer'))
  add('UiValueStep', needs('UiGroup', 'docs ui-value-step'))
  add('UiTween', needs('UiRect', 'docs ui-tweens', ['UiText', 'UiList']))
  return table
})()

/** A component that cannot share an object with another. */
export const CONFLICTS: readonly (readonly [string, string, string])[] = [
  ['CharacterMotor', 'Collider', 'L1295'],
  ['CharacterMotor', 'ThrustMotor', 'L1791'],
]

/** Something about the object's parent or its other parts, which adding cannot supply. */
export interface Precondition {
  /** One of these on the object `on` names. */
  readonly any: readonly string[]
  /** The object itself, its `Parent`, or the screen group its UI element names in `group`. */
  readonly on: 'self' | 'parent' | 'group'
  readonly hint: string
  readonly source: string
}

export const PRECONDITIONS: ReadonlyMap<string, Precondition> = new Map<string, Precondition>([
  // A Joint asks which two objects it links, so it cannot be added on the side.
  ['JointMotor', { any: ['Joint'], on: 'self', hint: 'add a "Joint" first', source: 'docs physics-joints' }],
  ['MotorLean', { any: ['ThrustMotor'], on: 'parent', hint: 'make it a child of an object with a "Thrust motor" first', source: 'L1795' }],
  ['UiFocusable', { any: ['UiFocusGroup'], on: 'group', hint: 'put it inside a "Menu panel" first', source: 'L1625' }],
  ['UiSlot', { any: ['UiLayout'], on: 'group', hint: 'put it inside a "Screen layout" first', source: 'docs ui-layout' }],
  ['ParentJoint', { any: ['Mesh'], on: 'parent', hint: 'make it a child of a character model first', source: 'docs character-sockets' }],
  ['Animation', { any: ['Mesh', 'Sprite', 'PrefabInstance'], on: 'self', hint: 'add a "Mesh" with a model, or a "Sprite", first', source: 'docs sprite-animation' }],
  ['AnimationLayers', { any: ['Mesh', 'PrefabInstance'], on: 'self', hint: 'add a "Mesh" with a character model first', source: 'docs animation-layers' }],
  ['IkTargets', { any: ['Mesh', 'PrefabInstance'], on: 'self', hint: 'add a "Mesh" with a character model first', source: 'docs skinned-ik' }],
])

/** What does nothing in a scene without a `physics:` block (a 3D or rigid Collider too). */
export const NEEDS_PHYSICS: ReadonlyMap<string, string> = new Map([
  ['CharacterMotor', 'L1296'],
  ['ThrustMotor', 'L1792'],
  ['Terrain', 'L1780'],
  ['Joint', 'docs physics-joints'],
  ['CoverHolder', 'docs cover-places'],
])

/** What must be added with `component` to an object holding `present`, what it needs first. */
export function missingFor(component: string, present: Iterable<string>): string[] {
  const have = new Set(present)
  const out: string[] = []
  const visit = (name: string) => {
    for (const need of NEEDS.get(name) ?? []) {
      if (have.has(need.component) || (need.or ?? []).some((other) => have.has(other))) continue
      have.add(need.component)
      visit(need.component)
      out.push(need.component)
    }
  }
  visit(component)
  return out
}

/** The component of `present` that `component` cannot sit beside, if any. */
export function conflictFor(component: string, present: Iterable<string>): string | null {
  const have = new Set(present)
  for (const [a, b] of CONFLICTS) {
    if (component === a && have.has(b)) return b
    if (component === b && have.has(a)) return a
  }
  return null
}
