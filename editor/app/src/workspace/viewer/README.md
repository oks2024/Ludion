# Viewer parts

Three parts every viewer shares. `example.tsx` is a whole viewer built from them; the code below is
copied from it, and `readme.test.ts` fails when it drifts.

| Part | File | What it does |
|---|---|---|
| Stage session | `stageSession.ts` | One preview engine per slot (`stageFor('model')`, `stageFor('effects')`). |
| Engine picture | `EnginePicture.tsx`, `useStage.ts` | The engine's frames, the view camera and the card that says why there is no picture. |
| Transport bar | `TransportBar.tsx`, `transportClock.ts` | Play, step, speed, time, frame strip or time bar. |

## The document model holds the lease

A tab in the background is unmounted while its document model lives on. The model takes the lease in
its constructor and releases it in `dispose`, so the engine runs while the tab is open. The engine
stops 30 s after the last release.

<!-- from example.tsx -->
```tsx
  constructor(stage: StageSession, projectDir: string) {
    this.projectDir = projectDir
    this.scene = stageScenePath(projectDir, 'neutral')
    this.lease = stage.lease(this.scene)
  }

  dispose(): void {
    this.lease.release()
  }
```

## `Main` attaches, and stages its subject at each new client

`useStage(session, scene)` connects while `Main` is mounted and says which stage scene the picture
needs. The latest attachment decides it, not the latest lease: another scene of the same folder is
loaded on a new connection, another folder restarts the engine, and a hidden tab's lease changes
nothing on screen. Every connection starts from the scene as its file has it, running at normal speed
with no debug drawing or debug view, so whatever the viewer shows is put there again whenever
`client` changes. The viewer's work lives in its document model:
losing the engine loses nothing.

<!-- from example.tsx -->
```tsx
  const stage = useStage(session, model.scene)
  const { client } = stage

  // A new client is a clean stage, so the subject goes on it again.
  useEffect(() => {
    if (client === null) return
    void model.show(client).catch((error: unknown) => console.error(error))
  }, [client, model])
```

## The picture and the transport

<!-- from example.tsx -->
```tsx
      <EnginePicture
        client={client}
        state={stage.state}
        onRetry={stage.retry}
        onAddScenes={() => stage.addScenes(model.projectDir)}
        viewId="example"
        scenePath="model-stage"
        label="Turning model"
      />
      <TransportBar clock={model.clock} label="One turn" />
```

- The picture takes a client, not a slot, so any connection can be shown.
- The camera takes a key only when the focus is on the picture or nowhere, no popup is open and
  nobody has handled the press; `G` is not taken.
- `viewId` and `scenePath` name the place where the camera's position is remembered. A stage has
  nothing to pick, so a plain left drag orbits (`plainLeftOrbits`).
- `controlsRef` receives the `ViewCamera`: presets (`goToPose`), `frameSelection`, `goHome`.
- `children` are drawn over the picture. A click on a button, input or `[data-no-camera]` there does
  not move the camera.
- `TransportBar` draws any `TransportClock`. `createLocalClock` is one that keeps time itself; call
  `setRange` when the clip changes. Give `frames` for a frame strip, `marks` for events on the time
  bar, and `disabledReason` to disable it with the reason as a tooltip.
- Both need an ancestor with the class `ws`, which carries the kit's base styles.

## A clip on a stage

`createPlayheadClock` (`playheadClock.ts`) is a `TransportClock` whose time the engine shows. Give it
the client's `call`, the entity, the clip with its length and frame step, and `rate`, the clip
seconds per engine tick. Call `start()` once at each new client and `dispose()` when the clip or the
client goes. `start()` never rejects: a failure is reported through `onError`, and Play tries again.
The engine stays paused, also during play.

Use it only on a stage. On an object of a game these writes would be real edits: unsaved work that a
save would put in the scene file.
