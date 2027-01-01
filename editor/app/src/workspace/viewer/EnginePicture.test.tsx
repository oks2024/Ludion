// @vitest-environment jsdom

import { act, createRef } from 'react'
import { createPortal } from 'react-dom'
import { createRoot } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ViewCamera } from '../../editor/camera/useViewCamera.ts'
import type { ProtocolClient } from '../../protocol/client.ts'
import { EnginePicture, type EnginePictureProps } from './EnginePicture.tsx'
import { createStageSession, type StageSession, type StageState } from './stageSession.ts'
import { useStage } from './useStage.ts'

const frameStream = vi.hoisted(() => vi.fn())
vi.mock('../../viewer/useFrameStream.ts', () => ({
  useFrameStream: (client: unknown) => {
    frameStream(client)
    return { receiving: false }
  },
}))

let host: HTMLDivElement
let root: ReturnType<typeof createRoot>

beforeEach(() => {
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe() {}
      disconnect() {}
    },
  )
  host = document.body.appendChild(document.createElement('div'))
  root = createRoot(host)
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
  localStorage.clear()
  vi.unstubAllGlobals()
})

const failed: StageState = { kind: 'failed', reason: 'stopped', detail: null }

describe('engine picture', () => {
  it('retries from the card', () => {
    const retry = vi.fn()
    act(() =>
      root.render(
        <EnginePicture client={null} state={failed} onRetry={retry} viewId="v" scenePath="s" />,
      ),
    )
    const button = [...host.querySelectorAll('button')].find((b) => b.textContent === 'Retry')
    act(() => button!.click())
    expect(retry).toHaveBeenCalledOnce()
    expect(host.querySelector('canvas')).not.toBeNull()
  })

  it('subscribes to nothing without a client', () => {
    act(() =>
      root.render(
        <EnginePicture client={null} state={failed} onRetry={() => {}} viewId="v" scenePath="s" />,
      ),
    )
    expect(frameStream.mock.calls.every(([client]) => client === null)).toBe(true)
  })
})

/** A picture that can be orbited, with `Home` at [9, 9, 9] and the camera put at [1, 1, 1]. */
function picture(props: Partial<EnginePictureProps> = {}) {
  const camera = createRef<ViewCamera>()
  act(() =>
    root.render(
      <>
        <div id="elsewhere" tabIndex={0} />
        <EnginePicture
          client={null}
          state={{ kind: 'starting' }}
          onRetry={() => {}}
          viewId="v"
          scenePath="s"
          homePose={() => ({ translation: [9, 9, 9], rotation: [0, 0, 0] })}
          controlsRef={camera}
          {...props}
        />
      </>,
    ),
  )
  act(() => camera.current!.goToPose({ translation: [1, 1, 1], rotation: [0, 0, 0] }))
  return {
    camera: () => camera.current!,
    canvas: host.querySelector('canvas')!,
    wrapper: host.querySelector('canvas')!.parentElement!,
  }
}

const send = (target: EventTarget, event: Event) => {
  act(() => {
    target.dispatchEvent(event)
  })
  return event
}
const press = (target: EventTarget, code: string) =>
  send(target, new KeyboardEvent('keydown', { code, bubbles: true, cancelable: true }))

describe('the camera of a picture', () => {
  const capture = vi.fn()
  beforeEach(() => {
    capture.mockClear()
    Element.prototype.setPointerCapture = capture
    Element.prototype.hasPointerCapture = () => false
  })

  const pointerDown = () =>
    new PointerEvent('pointerdown', { bubbles: true, cancelable: true, button: 0, buttons: 1 })
  const wheel = () => new WheelEvent('wheel', { bubbles: true, cancelable: true, deltaY: 100 })
  const menu = () => new MouseEvent('contextmenu', { bubbles: true, cancelable: true })

  it('leaves the pointer to a popup opened from over the picture', () => {
    const popup = createPortal(<div id="popup" />, document.body)
    const t = picture({ children: popup })
    const inPopup = document.getElementById('popup')!
    const before = t.camera().pose
    send(inPopup, pointerDown())
    send(inPopup, wheel())
    expect(send(inPopup, menu()).defaultPrevented).toBe(false)
    expect(capture).not.toHaveBeenCalled()
    expect(t.camera().pose).toEqual(before)

    send(t.canvas, wheel())
    expect(t.camera().pose).not.toEqual(before)
    expect(send(t.canvas, menu()).defaultPrevented).toBe(true)
  })

  it('takes the focus with a press, so that its keys work', () => {
    const t = picture()
    act(() => document.getElementById('elsewhere')!.focus())
    send(t.canvas, pointerDown())
    expect(capture).toHaveBeenCalled()
    expect(document.activeElement).toBe(t.wrapper)
    press(t.wrapper, 'Home')
    expect(t.camera().pose.translation).toEqual([9, 9, 9])
  })

  it('takes a key pressed with the focus nowhere', () => {
    const t = picture()
    press(document.body, 'Home')
    expect(t.camera().pose.translation).toEqual([9, 9, 9])
  })

  it('leaves a key that belongs to something else', () => {
    const t = picture()
    const elsewhere = document.getElementById('elsewhere')!
    press(elsewhere, 'Home')

    const handled = (event: Event) => event.preventDefault()
    document.body.addEventListener('keydown', handled)
    press(document.body, 'Home')
    document.body.removeEventListener('keydown', handled)

    const popup = document.body.appendChild(document.createElement('div'))
    popup.setAttribute('role', 'menu')
    press(document.body, 'Home')
    popup.remove()

    expect(t.camera().pose.translation).toEqual([1, 1, 1])
  })

  it('has no game camera to switch to', () => {
    const t = picture()
    press(document.body, 'KeyG')
    expect(t.camera().mode).toBe('view')
  })

  it('says in plain words that the camera could not be moved', async () => {
    const client = {
      call: () => Promise.reject(new Error('socket closed')),
    } as unknown as ProtocolClient
    picture({ client })
    await act(async () => {})
    const alert = host.querySelector('[role="alert"]')!
    expect(alert.querySelector('span')!.textContent).toBe('The camera could not be moved.')
    expect(alert.querySelector('details pre')!.textContent).toContain('socket closed')
  })
})

describe('useStage', () => {
  function liveSession() {
    const listening = {
      slot: 'model' as const,
      phase: 'listening' as const,
      url: 'ws://stage',
      scene: 'C:/g/a.yaml',
      message: null,
      code: null,
      listener: null,
    }
    return createStageSession({
      slot: 'model',
      host: {
        available: true,
        status: () => Promise.resolve(listening),
        start: () => Promise.resolve(listening),
        restart: () => Promise.resolve(listening),
        stop: () => Promise.resolve(),
        watchStatus: () => Promise.resolve(() => {}),
        addScenes: () => Promise.resolve(),
      },
      createClient: () =>
        ({
          connect: () => Promise.resolve({}),
          call: () => Promise.resolve({}),
          onClose: () => () => {},
          close: () => {},
        }) as unknown as ProtocolClient,
    })
  }

  const tick = () => act(() => new Promise<void>((done) => setTimeout(done, 5)))

  it('never shows a picture the connection of another one', async () => {
    const session = liveSession()
    session.lease('C:/g/a.yaml')
    const seen: Record<string, (ProtocolClient | null)[]> = {}
    function Probe({ name, scene }: { name: string; scene: string }) {
      const { client } = useStage(session, scene)
      ;(seen[name] ??= []).push(client)
      return null
    }
    const last = (name: string) => seen[name]!.at(-1)!

    act(() => root.render(<Probe key="a" name="a" scene="C:/g/a.yaml" />))
    await tick()
    const first = last('a')
    expect(first).not.toBeNull()

    act(() => root.render(<Probe key="b" name="b" scene="C:/g/a.yaml" />))
    await tick()
    expect(seen.b).not.toContain(first)
    const second = last('b')
    expect(second).not.toBeNull()

    act(() => root.render(<Probe key="b" name="b2" scene="C:/g/night.yaml" />))
    await tick()
    expect(seen.b2).not.toContain(second)
    expect(last('b2')).not.toBeNull()
  })

  it('detaches when it unmounts', () => {
    const detach = vi.fn()
    const session = {
      attach: vi.fn(() => ({ detach, getState: () => failed })),
      getState: () => failed,
      watch: () => () => {},
    } as unknown as StageSession
    function Probe() {
      useStage(session, 'stage.yaml')
      return null
    }
    act(() => root.render(<Probe />))
    expect(session.attach).toHaveBeenCalledExactlyOnceWith('stage.yaml')
    expect(detach).not.toHaveBeenCalled()
    act(() => root.render(null))
    expect(detach).toHaveBeenCalledOnce()
  })
})
