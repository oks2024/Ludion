// The engine's frames with the view camera over them. It takes a client, not a stage slot, so that
// any connection can be shown.

import {
  useCallback,
  useEffect,
  useImperativeHandle,
  useRef,
  useState,
  type PointerEvent,
  type ReactNode,
  type Ref,
  type SyntheticEvent,
} from 'react'
import { useViewCamera, type ViewCamera } from '../../editor/camera/useViewCamera.ts'
import type { CameraPose, Sphere, Viewport } from '../../editor/voxel/orbit.ts'
import type { ProtocolClient } from '../../protocol/client.ts'
import { diagnosticText } from '../../viewer/diagnostic.ts'
import { useFrameStream } from '../../viewer/useFrameStream.ts'
import { Button, cx, EmptyState, IconButton, Spinner } from '../ui/index.ts'
import { isPopupOpen } from '../ui/openPopup.ts'
import { NO_FRAME_AFTER_MS, pictureCard, type PictureCard } from './pictureState.ts'
import type { StageState } from './stageSession.ts'
import styles from './EnginePicture.module.css'

export interface EnginePictureProps {
  client: ProtocolClient | null
  state: StageState
  onRetry: () => void
  onAddScenes?: () => void
  /** With `scenePath`, the name under which the camera's place is remembered. */
  viewId: string
  scenePath: string
  plainLeftOrbits?: boolean
  selectionBounds?: () => Sphere | null
  homePose?: () => CameraPose | null
  baseFovYDeg?: number
  /** What is shown, in the top left corner. */
  label?: string
  /** Receives the camera: presets, frame and home. */
  controlsRef?: Ref<ViewCamera>
  children?: ReactNode
}

/** Things drawn over the picture keep their own clicks. */
const OWN_POINTER = 'button, input, select, a, summary, [role="slider"], [data-no-camera]'

/** A popup opened from over the picture lies outside it, and React still bubbles its events here. */
const isInside = (event: SyntheticEvent): boolean =>
  event.currentTarget.contains(event.target as Node)

export function EnginePicture({
  client,
  state,
  onRetry,
  onAddScenes,
  viewId,
  scenePath,
  plainLeftOrbits = true,
  selectionBounds,
  homePose,
  baseFovYDeg,
  label,
  controlsRef,
  children,
}: EnginePictureProps) {
  const pictureRef = useRef<HTMLDivElement | null>(null)
  const canvasRef = useRef<HTMLCanvasElement | null>(null)
  const [viewport, setViewport] = useState<Viewport>({ width: 16, height: 9 })
  const frames = useFrameStream(client, canvasRef, null)
  // The camera listens on the window: it acts on a press that is nobody else's.
  const acceptsKey = useCallback((event: KeyboardEvent): boolean => {
    // A stage has no game camera for `G` to show.
    if (event.defaultPrevented || event.code === 'KeyG' || isPopupOpen(document)) return false
    const target = event.target as Node
    if (target === document || target === document.body || target === document.documentElement) {
      return true
    }
    return pictureRef.current?.contains(target) === true
  }, [])
  const camera = useViewCamera({
    acceptsKey,
    client,
    viewId,
    scenePath,
    viewport,
    plainLeftOrbits,
    selectionBounds,
    homePose,
    baseFovYDeg,
  })
  useImperativeHandle(controlsRef, () => camera)

  // A picture is looked at through the editor's own camera, never the scene's.
  const { setMode } = camera
  useEffect(() => setMode('view'), [setMode, viewId, scenePath])

  useEffect(() => {
    const canvas = canvasRef.current
    if (canvas === null) return
    const report = (): void => {
      const { width, height } = canvas.getBoundingClientRect()
      if (width > 0 && height > 0) setViewport({ width, height })
    }
    report()
    const observer = new ResizeObserver(report)
    observer.observe(canvas)
    return () => observer.disconnect()
  }, [])

  const waiting = state.kind === 'live' && !frames.receiving
  const [late, setLate] = useState(false)
  useEffect(() => {
    if (!waiting) return
    const timer = setTimeout(() => setLate(true), NO_FRAME_AFTER_MS)
    return () => {
      clearTimeout(timer)
      setLate(false)
    }
  }, [waiting])

  const onPointerDown = useCallback(
    (event: PointerEvent<HTMLElement>): void => {
      if (!isInside(event) || (event.target as Element).closest(OWN_POINTER) !== null) return
      // The camera's keys work after a click on the picture, wherever the focus was.
      if (camera.handlers.onPointerDown(event)) event.currentTarget.focus({ preventScroll: true })
    },
    [camera.handlers],
  )

  const card = pictureCard(state, late && waiting)

  return (
    <div
      ref={pictureRef}
      className={styles.picture}
      tabIndex={-1}
      {...camera.handlers}
      onPointerDown={onPointerDown}
      onWheel={(event) => isInside(event) && camera.handlers.onWheel(event)}
      onContextMenu={(event) => isInside(event) && camera.handlers.onContextMenu(event)}
    >
      <canvas ref={canvasRef} className={cx(styles.canvas, state.kind === 'lost' && styles.dim)} />
      {children}
      {label !== undefined && <span className={styles.label}>{label}</span>}
      {card && <Card card={card} onRetry={onRetry} onAddScenes={onAddScenes} />}
      {camera.error && (
        <div className={styles.error} role="alert" data-no-camera>
          <div>
            <span>The camera could not be moved.</span>
            <details className={styles.details}>
              <summary>Details</summary>
              <pre>{diagnosticText(camera.error)}</pre>
            </details>
          </div>
          <IconButton icon="close" label="Close" size="small" onClick={camera.dismissError} />
        </div>
      )}
    </div>
  )
}

function Card({
  card,
  onRetry,
  onAddScenes,
}: {
  card: PictureCard
  onRetry: () => void
  onAddScenes?: () => void
}) {
  const action =
    card.action === 'retry'
      ? { label: 'Retry', run: onRetry }
      : card.action === 'addScenes' && onAddScenes
        ? { label: 'Add preview stage', run: onAddScenes }
        : null
  return (
    <div className={cx(styles.card, card.tone === 'over' && styles.over)} role="status">
      {card.tone === 'problem' ? (
        <EmptyState icon="warning" title={card.text} />
      ) : (
        <div className={styles.busy}>
          <Spinner />
          <span>{card.text}</span>
        </div>
      )}
      {action && <Button onClick={action.run}>{action.label}</Button>}
      {card.detail !== null && (
        <details className={styles.details}>
          <summary>Details</summary>
          <pre>{card.detail}</pre>
        </details>
      )}
    </div>
  )
}
