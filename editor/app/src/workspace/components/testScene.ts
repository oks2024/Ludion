// A `PlanContext` over hand-written objects, for the tests.

import type { ObjectFacts, PlanContext, SceneFacts } from './plan.ts'

export const id = (index: number) => ({ index, generation: 0 })

export const object = (index: number, components: Record<string, unknown>, name = `thing-${index}`): ObjectFacts => ({
  entity: id(index),
  name,
  components: { Name: name, ...components },
})

export function context(objects: ObjectFacts[], scene: Partial<SceneFacts> = {}, more: Partial<PlanContext> = {}): PlanContext {
  return {
    objects,
    scene: { id: 'a.yaml', load: '1', physics: true, generatedFrom: null, base: null, plane: null, ...scene },
    schemas: Object.fromEntries(
      ['Transform', 'Name', 'Parent', 'Mesh', 'Collider', 'Trail', 'Sprite', 'PrefabInstance', 'CharacterMotor', 'CameraZone'].map((n) => [
        n,
        n === 'Parent' ? { required: ['index', 'generation'] } : n === 'Trail' ? { required: ['tip'] } : {},
      ]),
    ),
    refs: new Map(),
    ...more,
  }
}
