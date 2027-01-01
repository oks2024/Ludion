// An in-memory world that answers the wire's methods in the wire's shapes, for the dev page and for
// tests. Poses compose by translation only.

import type { Command, ResponseBody } from '@ludion/protocol'
import { ProtocolError, type FullResponse } from '../../protocol/client'
import type { EntityId } from '../store/types.ts'
import type { SampleEntity } from './sampleScene.ts'

type Components = Record<string, unknown>

interface Params {
  entity: EntityId
  entities?: EntityId[] | null
  component: string
  value: unknown
  components?: Components
  name?: string | null
  parent?: EntityId | null
  keep: 'world' | 'local'
  filter?: string[]
  include?: string[]
}

export interface FakeEngine {
  call(command: Command): Promise<ResponseBody>
  callFull(command: Command): Promise<FullResponse>
  onEvent(): () => void
  onClose(): () => void
  /** A copy of the world, in id order. */
  entities(): SampleEntity[]
}

// A glob, so that the type check does not read the 800 KB file.
const SCHEMAS = import.meta.glob<unknown>(
  '../../../../../crates/ludion-components/tests/snapshots/component_schemas.json',
  { import: 'default' },
)

const schemas = (): Promise<unknown> => Object.values(SCHEMAS)[0]!()

const key = (id: EntityId): string => `${id.index}:${id.generation}`

const refused = (message: string): ProtocolError => new ProtocolError({ code: 'L0000', message })

export function createFakeEngine(
  start: readonly SampleEntity[],
  describe: () => Promise<unknown> = schemas,
): FakeEngine {
  const world = new Map<string, SampleEntity>(start.map((e) => [key(e.id), structuredClone(e)]))
  let nextIndex = start.reduce((top, e) => Math.max(top, e.id.index + 1), 0)
  let frame = 0

  const ordered = () => [...world.values()].sort((a, b) => a.id.index - b.id.index)

  const entityOf = (id: EntityId): SampleEntity => {
    const found = world.get(key(id))
    if (found === undefined) throw refused(`there is no entity ${id.index}v${id.generation}`)
    return found
  }

  const parentOf = (entity: SampleEntity): SampleEntity | undefined => {
    const parent = entity.components.Parent as EntityId | undefined
    return parent === undefined ? undefined : world.get(key(parent))
  }

  const translationOf = (entity: SampleEntity): number[] =>
    (entity.components.Transform as { translation?: number[] } | undefined)?.translation ?? [0, 0, 0]

  const worldPosition = (entity: SampleEntity | undefined): number[] => {
    const sum = [0, 0, 0]
    for (let at = entity; at !== undefined; at = parentOf(at)) {
      translationOf(at).forEach((n, i) => (sum[i]! += n))
    }
    return sum
  }

  /** The entity's descendants, parents before children. */
  const descendantsOf = (id: EntityId): SampleEntity[] => {
    const children = ordered().filter((e) => {
      const parent = e.components.Parent as EntityId | undefined
      return parent !== undefined && key(parent) === key(id)
    })
    return children.flatMap((child) => [child, ...descendantsOf(child.id)])
  }

  const componentOf = (id: EntityId, name: string): unknown => {
    const value = entityOf(id).components[name]
    if (value === undefined) throw refused(`the entity has no ${name}`)
    return value
  }

  const handlers: Record<string, (params: Params) => Promise<object> | object> = {
    'query.entities': ({ filter = [], include = [], entities }) => {
      const wanted = entities == null ? null : new Set(entities.map(key))
      const matches = ordered().filter(
        (e) => (wanted === null || wanted.has(key(e.id))) && filter.every((n) => n in e.components),
      )
      return {
        kind: 'query_result',
        entities: matches.map((e) => ({
          entity: e.id,
          components: Object.fromEntries(
            include.filter((n) => n in e.components).map((n) => [n, e.components[n]]),
          ),
        })),
      }
    },
    'component.get': ({ entity, component }) => ({
      kind: 'component_value',
      value: componentOf(entity, component),
    }),
    'component.set': ({ entity, component, value }) => {
      const { components } = entityOf(entity)
      const previous = components[component]
      components[component] = structuredClone(value)
      return { kind: 'component_set', ...(previous !== undefined && { previous }) }
    },
    'component.remove': ({ entity, component }) => {
      const previous = componentOf(entity, component)
      delete entityOf(entity).components[component]
      return { kind: 'component_removed', previous }
    },
    'entity.spawn': ({ components = {}, name }) => {
      const id = { index: nextIndex++, generation: 0 }
      world.set(key(id), {
        id,
        components: { ...structuredClone(components), ...(name != null && { Name: name }) },
      })
      return { kind: 'spawned', entity: id }
    },
    'entity.destroy': ({ entity }) => {
      const victim = entityOf(entity)
      const below = descendantsOf(entity)
      for (const gone of [victim, ...below]) world.delete(key(gone.id))
      return {
        kind: 'entity_destroyed',
        components: victim.components,
        descendants: below.map((e) => ({ entity: e.id, components: e.components })),
      }
    },
    'entity.reparent': ({ entity, parent, keep }) => {
      const moved = entityOf(entity)
      const target = parent == null ? undefined : entityOf(parent)
      for (let at = target; at !== undefined; at = parentOf(at)) {
        if (at === moved) throw refused('an object cannot be put inside itself')
      }
      const previousParent = (moved.components.Parent as EntityId | undefined) ?? null
      const previousTransform = moved.components.Transform
      if (keep === 'world' && previousTransform !== undefined) {
        const was = worldPosition(moved)
        const base = worldPosition(target)
        moved.components.Transform = {
          ...(previousTransform as object),
          translation: was.map((n, i) => n - base[i]!),
        }
      }
      if (target === undefined) delete moved.components.Parent
      else moved.components.Parent = { ...target.id }
      return {
        kind: 'reparented',
        previous_parent: previousParent,
        previous_transform: previousTransform ?? null,
      }
    },
    'engine.describe': async () => ({
      kind: 'engine_description',
      description: { components: await describe() },
    }),
  }

  const callFull = async (command: Command): Promise<FullResponse> => {
    const { method, params } = command as unknown as { method: string; params?: Params }
    const handler = handlers[method]
    if (handler === undefined) throw refused(`the fake engine does not know ${method}`)
    // Copies both ways: a caller's object is never the world's.
    const body = structuredClone(await handler((params ?? {}) as Params)) as ResponseBody
    frame += 1
    return { body, frame, gameFrame: frame }
  }

  return {
    callFull,
    call: async (command) => (await callFull(command)).body,
    onEvent: () => () => {},
    onClose: () => () => {},
    entities: () => structuredClone(ordered()),
  }
}
