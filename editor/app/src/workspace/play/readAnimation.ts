// `query.entities` with `animation: true`, which an engine without the field refuses by name. The
// refusal is remembered per client, so the answers simply start carrying the clip once it knows it.

import type { ProtocolClient } from '../../protocol/client'
import { ProtocolError } from '../../protocol/client.ts'
import { entityRef } from '../../protocol/commands.ts'
import type { EntityId } from '../store/types.ts'

export interface ClipLayer {
  readonly name: string
  readonly clip: string
  readonly seconds: number
  readonly length: number
  readonly weight: number
  /** A blend of clips: `length` is one cycle, not seconds. */
  readonly blend?: boolean
}

export interface AnimationReading {
  readonly clip: string
  readonly seconds: number
  readonly length: number
  readonly loops: boolean
  readonly speed: number
  /** Clip seconds per tick of the object's clock. */
  readonly rate: number
  /** The flipbook's picture. */
  readonly frame?: string
  readonly blend?: boolean
  readonly from?: { readonly clip: string; readonly weight: number }
  readonly layers: readonly ClipLayer[]
}

export interface WorldPose {
  readonly translation: readonly [number, number, number]
  readonly rotation?: readonly [number, number, number]
  readonly scale?: readonly [number, number, number]
}

export interface WatchMatch {
  readonly entity: EntityId
  readonly components: Readonly<Record<string, unknown>>
  readonly world?: WorldPose
  readonly animation?: AnimationReading
}

export interface WatchQuery {
  readonly matches: readonly WatchMatch[]
  readonly frame: number | null
  readonly gameFrame: number | null
  readonly animationKnown: boolean
}

const withoutAnimation = new WeakSet<object>()

const refusesAnimation = (error: unknown): boolean =>
  error instanceof ProtocolError &&
  error.code === 'L3001' &&
  (error.path ?? '').startsWith('/params') &&
  error.diagnosticMessage.includes('unknown field `animation`')

export async function queryWithAnimation(
  client: Pick<ProtocolClient, 'callFull'>,
  ask: { readonly include: readonly string[]; readonly entities: readonly EntityId[] },
): Promise<WatchQuery> {
  const plain = {
    filter: [] as string[],
    include: [...ask.include],
    entities: ask.entities.map(entityRef),
    world: true,
  }
  const send = async (animation: boolean): Promise<WatchQuery> => {
    // A const, not a literal in the command: the generated types do not name `animation` yet.
    const params = animation ? { ...plain, animation } : plain
    const { body, frame, gameFrame } = await client.callFull({ method: 'query.entities', params })
    const matches = body.kind === 'query_result' ? (body.entities as unknown as WatchMatch[]) : []
    return {
      matches: matches.map((match) => ({ ...match, components: match.components ?? {} })),
      frame,
      gameFrame,
      animationKnown: animation,
    }
  }
  if (withoutAnimation.has(client)) return send(false)
  try {
    return await send(true)
  } catch (error) {
    if (!refusesAnimation(error)) throw error
    withoutAnimation.add(client)
    return send(false)
  }
}
