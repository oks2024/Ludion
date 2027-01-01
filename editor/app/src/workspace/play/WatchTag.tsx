// The tag beside the watched object in the picture: its name, clip and speed.

import { useEffect, useRef, useState } from 'react'
import type { CameraKit, Viewport } from '../../editor/gizmo/camera'
import { readSceneCamera, sceneCameraQuery, type SceneCamera } from '../../editor/gizmo/scene.ts'
import type { ProtocolClient } from '../../protocol/client'
import { parseEntityBounds, type OverlayLayout, type Rect } from '../../viewer/picking.ts'
import { sceneStore } from '../store/scene.ts'
import { entityKey, useSelection } from '../store/selection.ts'
import { useSession } from '../store/session.ts'
import type { EntityId } from '../store/types.ts'
import { inPlay } from './inPlay.ts'
import { createSpeed, tagDetail } from './objectSpeed.ts'
import { selectionFeed, type FeedAnswer } from './selectionFeed.ts'
import { positionAt, tagPlace, type RelativeBox, type Sample, type TagPlace } from './tagPlace.ts'
import styles from './WatchTag.module.css'

export interface WatchTagProps {
  readonly client: ProtocolClient
  /** The camera the picture is drawn through. */
  kit(scene: SceneCamera | null, size: Viewport): CameraKit | null
  /** Where the picture lies in its stage. */
  layout(): OverlayLayout | null
  /** The camera whose picture is on screen, for the bounds. */
  boundsCamera(): 'scene' | 'view'
  /** The object's box in the stage, or null. */
  onBox?(rect: Rect | null): void
}

const SHOWN = ['Name', 'Animation', 'Transform', 'Camera', 'RenderView']
/** Also the pace at which a missing camera is looked for. */
const BOUNDS_MS = 2000
/** Readings kept to find where the object stood when its bounds were taken. */
const KEPT = 30
const JUMP_PX = 200
const TAG = { width: 128, height: 40 }

type Vec = readonly [number, number, number]

export function WatchTag(props: WatchTagProps) {
  const playing = useSession(inPlay)
  const ids = useSelection((s) => s.ids)
  if (!playing || ids.length !== 1) return null
  return <Tag key={entityKey(ids[0]!)} {...props} id={ids[0]!} />
}

function Tag({ id, ...props }: WatchTagProps & { id: EntityId }) {
  const [text, setText] = useState<{ name: string; detail: string } | null>(null)
  const element = useRef<HTMLDivElement>(null)
  const latest = useRef(props)
  latest.current = props
  const { client } = props

  useEffect(() => {
    const key = entityKey(id)
    const feed = selectionFeed(client)
    const speed = createSpeed()
    let alive = true
    let camera: EntityId | null = null
    // Counts the cameras found, to tell whether an answer was asked for the present one.
    let found = 0
    // There is no one camera to place the tag by.
    let lost = false
    let looking = false
    let lookedAt = 0
    let position: Vec | null = null
    let scene: SceneCamera | null = null
    // The bounds as answered, until the position at their frame turns them into `box`.
    let world: { min: Vec; max: Vec; frame: number | null } | null = null
    let samples: Sample[] = []
    let box: RelativeBox | null = null
    let bounds: { at: number; frame: number | null } | null = null
    let asking = false
    let measured = false
    let previous: TagPlace | null = null

    const show = () => {
      const tag = element.current
      if (!tag) return
      let place: TagPlace | null = null
      const layout = latest.current.layout()
      if (world !== null && position !== null) {
        const from = world.frame === null ? position : positionAt(samples, world.frame)
        if (from !== null) {
          const relative = (v: Vec): Vec => [v[0] - from[0], v[1] - from[1], v[2] - from[2]]
          box = { min: relative(world.min), max: relative(world.max) }
          world = null
        }
      }
      // A first box still waiting for its position would make the tag jump when it lands.
      const ready = measured && (world === null || box !== null)
      if (ready && !lost && position !== null && layout !== null) {
        const kit = latest.current.kit(scene, { width: layout.engineWidth, height: layout.engineHeight })
        const size = { width: tag.offsetWidth || TAG.width, height: TAG.height }
        if (kit !== null) place = tagPlace(position, box, kit, layout, size)
      }
      tag.style.visibility = place === null ? 'hidden' : 'visible'
      if (place !== null) {
        const near = previous !== null && Math.hypot(place.x - previous.x, place.y - previous.y) <= JUMP_PX
        tag.dataset.glide = near ? 'on' : 'off'
        tag.style.transform = `translate(${place.x}px, ${place.y}px)`
      }
      previous = place
      latest.current.onBox?.(place?.box ?? null)
    }

    // The bounds list every object of the scene, so they are asked for seldom.
    const measure = async (frame: number | null) => {
      asking = true
      bounds = { at: performance.now(), frame }
      const epoch = sceneStore.getState().epoch
      let answered: typeof world = null
      try {
        const camera = latest.current.boundsCamera()
        const answer = await client.callFull({ method: 'render.bounds', params: { camera } })
        const entry = parseEntityBounds(answer.body)?.find((one) => entityKey(one.entity) === key)
        if (entry) answered = { min: entry.worldAabb.min, max: entry.worldAabb.max, frame: answer.frame }
      } catch {
        // A scene without a camera has no bounds; the tag stands at the object's position.
      }
      asking = false
      if (!alive) return
      if (sceneStore.getState().epoch !== epoch) {
        // These are bounds of a world that is gone: ask again with the next reading.
        bounds = null
        return
      }
      world = answered ?? world
      measured = true
      show()
    }

    const lose = () => {
      camera = null
      scene = null
      lost = true
    }

    const findCamera = async () => {
      looking = true
      lookedAt = performance.now()
      let main: EntityId | null = null
      try {
        const body = await client.call({ method: 'query.entities', params: sceneCameraQuery() })
        if (body.kind === 'query_result') {
          const mains = body.entities.filter((match) => !('RenderView' in (match.components ?? {})))
          if (mains.length === 1) main = mains[0]!.entity
        }
      } catch {
        // Looked for again, like a camera that is not there.
      }
      looking = false
      if (!alive) return
      if (main === null) {
        lose()
        show()
        return
      }
      camera = main
      found += 1
      feed.askNow()
    }

    const stop = feed.read({
      shown: () => SHOWN,
      also: () => (camera === null ? [] : [camera]),
      before: () => found,
      onAnswer(answer: FeedAnswer) {
        const object = answer.objects.get(key)
        position = object?.world?.translation ?? null
        if (position !== null && answer.frame !== null) {
          // A frame that stands or goes back (a restored world) replaces what came at or after it.
          samples = [...samples.filter((s) => s.frame < answer.frame!), { frame: answer.frame, position }].slice(-KEPT)
        }
        const eye = camera === null ? undefined : answer.objects.get(entityKey(camera))
        if (eye) {
          lost = false
          scene = readSceneCamera({
            kind: 'query_result',
            // A camera that hangs under another object stands where its world pose says.
            entities: [{ entity: camera, components: { ...eye.components, Transform: eye.world ?? eye.components.Transform } }],
          })
        } else if (camera !== null && answer.asked === found) {
          lose()
        }
        if (camera === null && !looking && performance.now() - lookedAt >= BOUNDS_MS) void findCamera()
        if (object && position !== null) {
          const name = object.components.Name
          const clip = answer.animationKnown
            ? object.animation?.clip
            : (object.components.Animation as { clip?: string } | undefined)?.clip
          const pace = speed.reading(key, position, answer.gameFrame)
          const next = {
            name: typeof name === 'string' ? name : `Object ${id.index}`,
            detail: tagDetail(clip ?? null, pace),
          }
          setText((last) => (last?.name === next.name && last.detail === next.detail ? last : next))
        }
        const due =
          bounds !== null && answer.frame !== bounds.frame && performance.now() - bounds.at >= BOUNDS_MS
        if (!asking && (bounds === null || due)) void measure(answer.frame)
        show()
      },
    })
    void findCamera()
    return () => {
      alive = false
      stop()
      latest.current.onBox?.(null)
    }
  }, [client, id])

  return (
    <div ref={element} className={styles.tag} style={{ visibility: 'hidden' }}>
      <span className={styles.name}>{text?.name}</span>
      <span className={styles.detail}>{text?.detail}</span>
    </div>
  )
}
