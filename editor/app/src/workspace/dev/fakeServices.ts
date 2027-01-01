// Both service interfaces over the fake engine, moving the stores as the product's shell does.

import type { Command, ResponseBody } from '@ludion/protocol'
import { mutationToEntries } from '../../editor/mutations'
import { executeRedo, executeUndo } from '../../editor/undo'
import { runUndoStep } from '../../editor/undoStep'
import type { ProtocolClient } from '../../protocol/client'
import type { ChoiceRequest } from '../../shell/choice'
import type { SceneEntry } from '../../shell/sceneList'
import { INITIAL_SESSION } from '../../shell/session'
import { unsavedList } from '../../shell/unsaved'
import type { AssetRef } from '../assets.ts'
import type { EditorServices } from '../services.ts'
import { documentsStore } from '../store/documents.ts'
import { editLock } from '../store/editLock.ts'
import { panelsStore } from '../store/panels.ts'
import { projectStore } from '../store/project.ts'
import { sceneStore, selectDirty } from '../store/scene.ts'
import { selectionStore } from '../store/selection.ts'
import { sessionStore } from '../store/session.ts'
import { undoStore } from '../store/undo.ts'
import { showToast } from '../ui/toasts.ts'
import type { WindowServices } from '../windowServices.ts'
import type { FakeEngine } from './fakeEngine.ts'
import { SAMPLE_ASSETS } from './sampleAssets.ts'

export const PROJECT_DIR = 'C:/Projects/blacksmith-demo'
export const SCENE_PATH = 'scenes/courtyard.yaml'
const URL = 'ws://127.0.0.1:9411'

const PROJECTS = [
  { path: PROJECT_DIR, name: 'Blacksmith demo' },
  { path: 'C:/Projects/space-shooter', name: 'Space shooter' },
  { path: 'C:/Projects/sokoban', name: 'Sokoban' },
]

const wait = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms))

const say = (message: string): void => void showToast({ message })

export function openSampleProject(engine: FakeEngine, dir: string): void {
  const name = PROJECTS.find((p) => p.path === dir)?.name ?? 'Blacksmith demo'
  void projectStore.getState().commit(dir)
  projectStore.getState().setInfo({ dir, name, defaultScene: SCENE_PATH })
  panelsStore.getState().open(dir)
  sceneStore.setState({
    work: { ...INITIAL_SESSION, url: URL, savePath: SCENE_PATH },
    generator: { kind: 'none' },
    entityCount: engine.entities().length,
  })
  sessionStore.getState().set({
    client: engine as unknown as ProtocolClient,
    url: URL,
    hello: { engine_version: '0.0.0-dev', protocol_version: 1, schema_hash: '0000000000000000' },
    connection: 'connected',
    connectError: null,
  })
  sessionStore.getState().setMode('edit')
}

export function createFakeServices(
  engine: FakeEngine,
  choose: (request: ChoiceRequest) => Promise<string | null>,
): { editor: EditorServices; window: WindowServices } {
  const dispatch = sceneStore.getState().dispatch
  const markEdited = () => dispatch({ type: 'edit' })
  let saves = 0

  /** A step waits its turn, so that it undoes what the edit before it records. */
  const step = (run: typeof executeUndo) => {
    const { epoch } = sceneStore.getState()
    return editLock.turn(async () => {
      if (sceneStore.getState().epoch !== epoch || sessionStore.getState().mode !== 'edit') return
      await apply(run)
    })
  }

  const apply = async (run: typeof executeUndo) => {
    const report = await runUndoStep(undoStore.getState().history, run, engine.call)
    undoStore.getState().sync()
    for (const { from, to } of report.remaps) selectionStore.getState().remap(from, to)
    if (report.edited) markEdited()
    sessionStore.getState().setNotice('undo', report.diagnostic)
  }

  const switchMode = async (mode: 'play' | 'edit') => {
    sessionStore.getState().set({ playBusy: true })
    await wait(100)
    sessionStore.getState().setMode(mode)
    sessionStore.getState().set({ playBusy: false, playHeld: false })
  }

  const confirmLeave: EditorServices['confirmLeave'] = async (exit) => {
    await editLock.idle()
    // A tab's own question came first; leaving a view loses nothing else.
    if (exit === 'view' || (!selectDirty(sceneStore.getState()) && unsavedList.entries().length === 0)) {
      return true
    }
    const answer = await choose({
      title: 'Leave without saving?',
      message: 'Your changes are lost if you leave.',
      buttons: [
        { id: 'leave', label: 'Leave' },
        { id: 'cancel', label: 'Cancel' },
      ],
      cancel: 'cancel',
    })
    return answer === 'leave'
  }

  const saveScene: EditorServices['saveScene'] = async () => {
    await editLock.idle()
    const id = ++saves
    dispatch({ type: 'sent', id, path: SCENE_PATH })
    await wait(300)
    dispatch({ type: 'saved', id })
    return { kind: 'saved', body: { kind: 'saved' } as unknown as ResponseBody, frame: null }
  }

  const editor: EditorServices = {
    edit: (run) => editLock.turn(run),
    play: async () => {
      await editLock.idle()
      await switchMode('play')
    },
    stop: async () => {
      await editLock.idle()
      await switchMode('edit')
      return 'back'
    },
    undo: () => step(executeUndo),
    redo: () => step(executeRedo),
    saveScene,
    loadScene: async (path) => {
      await editLock.idle()
      sceneStore.setState({ work: { ...INITIAL_SESSION, url: URL, savePath: path } })
      undoStore.getState().clear()
      selectionStore.getState().clear()
    },
    record: (entries) => {
      undoStore.getState().pushGroup(entries)
      markEdited()
    },
    markEdited,
    confirmLeave,
    choose,
    report: (problem) =>
      void showToast({
        message: problem.help ? `${problem.message} ${problem.help}` : problem.message,
        error: true,
      }),
  }

  const leaveProject = async () => {
    if (!(await confirmLeave('switch'))) return false
    await documentsStore.getState().closeAll()
    return true
  }

  const window: WindowServices = {
    openProject: async (dir) => {
      if (await leaveProject()) openSampleProject(engine, dir)
    },
    showStart: async () => {
      if (!(await leaveProject())) return
      projectStore.setState({ storedDir: '', info: null })
      panelsStore.getState().open('')
      sessionStore.getState().set({ client: null, connection: 'idle' })
    },
    recentProjects: async () => PROJECTS,
    pickProjectFolder: async () => PROJECTS[1]!.path,
    listScenes: async (): Promise<readonly SceneEntry[]> => [
      { relPath: SCENE_PATH, marks: { stage: false, generated: false } },
      { relPath: 'scenes/gatehouse.yaml', marks: { stage: false, generated: true } },
      { relPath: 'scenes/model-stage.yaml', marks: { stage: true, generated: false } },
    ],
    listAssets: async (): Promise<readonly AssetRef[]> => SAMPLE_ASSETS,
    runGame: async () => {
      openSampleProject(engine, projectStore.getState().projectDir() || PROJECT_DIR)
    },
    connect: async (url) => {
      if (!(await confirmLeave('disconnect'))) return
      sessionStore.getState().set({ url, connection: 'connected', connectError: null })
      say(`Connected to ${url}.`)
    },
    disconnect: async () => {
      if (await confirmLeave('disconnect')) {
        sessionStore.getState().set({ connection: 'idle', client: null })
      }
    },
    retryConnection: () => say('Connecting again.'),
    reloadScene: async () => say('The scene was loaded again.'),
  }

  return { editor, window }
}

/** What the engine's answer to `command` adds to the scene's undo history. */
export async function edit(engine: FakeEngine, services: EditorServices, command: Command) {
  services.record(mutationToEntries({ command, body: await engine.call(command) }))
}
