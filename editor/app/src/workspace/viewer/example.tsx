// A small viewer that turns the model on the model stage. Its stage is a stand-in that never starts
// an engine; a real viewer passes `stageFor('model')`.

import { useEffect, useState } from 'react'
import { stageScenePath } from '../../editor/voxel/stage.ts'
import { componentSet } from '../../protocol/commands.ts'
import type { ProtocolClient } from '../../protocol/client.ts'
import { parseHierarchy } from '../../editor/hierarchy.ts'
import { EnginePicture } from './EnginePicture.tsx'
import type { StageSession, StageState } from './stageSession.ts'
import { TransportBar } from './TransportBar.tsx'
import { createLocalClock } from './transportClock.ts'
import { useStage } from './useStage.ts'

class TurnModel {
  readonly clock = createLocalClock({ length: 4, step: 1 / 30, loops: true })
  readonly projectDir: string
  readonly scene: string
  private readonly lease: { release(): void }

  constructor(stage: StageSession, projectDir: string) {
    this.projectDir = projectDir
    this.scene = stageScenePath(projectDir, 'neutral')
    this.lease = stage.lease(this.scene)
  }

  dispose(): void {
    this.lease.release()
  }

  /** Puts the subject on the stage as the document has it now. */
  async show(client: ProtocolClient): Promise<void> {
    const body = await client.call({
      method: 'query.entities',
      params: { filter: [], include: ['Name'] },
    })
    const subject = parseHierarchy(body).find((row) => row.name === 'subject')
    if (!subject) return
    const turned = (this.clock.getState().time / 4) * 360
    await client.call(
      componentSet(subject.entity, 'Transform', {
        translation: [0, 2, 0],
        rotation: [0, turned, 0],
        scale: [1, 1, 1],
      }),
    )
  }
}

function Main({ model, session }: { model: TurnModel; session: StageSession }) {
  const stage = useStage(session, model.scene)
  const { client } = stage

  // A new client is a clean stage, so the subject goes on it again.
  useEffect(() => {
    if (client === null) return
    void model.show(client).catch((error: unknown) => console.error(error))
  }, [client, model])

  return (
    <div className="ws" style={{ display: 'flex', flexDirection: 'column', height: '100%' }}>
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
    </div>
  )
}

const STARTING: StageState = { kind: 'starting' }

const fakeStage: StageSession = {
  lease: () => ({ release() {} }),
  attach: () => ({ detach() {}, getState: () => STARTING }),
  getState: () => STARTING,
  watch: () => () => {},
  retry() {},
  addScenes: () => Promise.resolve(),
}

export function Example() {
  const [model, setModel] = useState<TurnModel | null>(null)
  // The tab's document owns the model; here this component stands in for it.
  useEffect(() => {
    const opened = new TurnModel(fakeStage, 'C:/game')
    setModel(opened)
    return () => opened.dispose()
  }, [])
  return model && <Main model={model} session={fakeStage} />
}
