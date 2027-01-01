// The whole window over a fake engine, for the dev server only: `workspace.html` is no build input.

import '../../index.css'
import { StrictMode, useSyncExternalStore } from 'react'
import { createRoot } from 'react-dom/client'
import { componentSet } from '../../protocol/commands'
import { createChoiceBroker, type ChoiceRequest } from '../../shell/choice'
import type { DocumentKind } from '../documents/contract.ts'
import { DOCUMENT_KINDS } from '../documents/kinds.ts'
import { Workspace } from '../frame/Workspace.tsx'
import { PANELS } from '../panels/panels.ts'
import { installServices } from '../services.ts'
import { documentsStore } from '../store/documents.ts'
import { panelsStore } from '../store/panels.ts'
import { projectStore } from '../store/project.ts'
import { sceneStore } from '../store/scene.ts'
import { selectionStore } from '../store/selection.ts'
import { sessionStore } from '../store/session.ts'
import { Dialog } from '../ui/index.ts'
import { installWindowServices } from '../windowServices.ts'
import { DEMO_KINDS } from './demoDocuments.tsx'
import { DEMO_PANELS } from './demoPanels.tsx'
import { createFakeEngine } from './fakeEngine.ts'
import { createFakeServices, edit, openSampleProject, PROJECT_DIR } from './fakeServices.ts'
import { SAMPLE_ASSETS } from './sampleAssets.ts'
import { courtyard, largeScene } from './sampleScene.ts'

// The store holds the product's list itself, so the demo viewers go into it.
;(DOCUMENT_KINDS as DocumentKind[]).push(...DEMO_KINDS)

const large = new URLSearchParams(location.search).get('scene') === 'large'
const engine = createFakeEngine(large ? largeScene(2000) : courtyard())

let question: ChoiceRequest | null = null
const listeners = new Set<() => void>()
const broker = createChoiceBroker((open) => {
  question = open
  listeners.forEach((listener) => listener())
})

const watchQuestion = (listener: () => void) => {
  listeners.add(listener)
  return () => void listeners.delete(listener)
}

function Question() {
  const open = useSyncExternalStore(watchQuestion, () => question)
  if (open === null) return null
  return (
    <Dialog
      open
      onClose={() => broker.answer(open.cancel)}
      title={open.title}
      actions={open.buttons.map((button) => ({
        label: button.label,
        run: () => broker.answer(button.id),
      }))}
    >
      {open.message}
    </Dialog>
  )
}

const services = createFakeServices(engine, broker.choose)
installServices(services.editor)
installWindowServices(services.window)
openSampleProject(engine, PROJECT_DIR)

const open = async (name: string) => {
  const asset = SAMPLE_ASSETS.find((a) => a.name === name)
  if (asset === undefined) throw new Error(`no sample asset "${name}"`)
  await documentsStore.getState().openAsset(asset)
}

const idOf = (name: string) => {
  const found = engine.entities().find((e) => e.components.Name === name)
  if (found === undefined) throw new Error(`no object "${name}"`)
  return found.id
}

async function firstTabs() {
  for (const name of ['courtyard', 'ship', 'guard', 'courtyard']) await open(name)
}
const ready = firstTabs()

const NOTICES: Record<string, () => void> = {
  reconnecting: () =>
    sessionStore.getState().set({
      connection: 'connecting',
      reconnect: { kind: 'reconnecting', attempt: 2, firstLostAt: Date.now() },
    }),
  disconnected: () =>
    sessionStore.getState().set({
      connection: 'error',
      client: null,
      connectError: 'Nothing answers at ws://127.0.0.1:9411.',
    }),
  building: () =>
    sessionStore.getState().set({
      connection: 'idle',
      client: null,
      gameStatus: { ...sessionStore.getState().gameStatus, phase: 'starting' },
    }),
  stopped: () => sessionStore.getState().set({ connection: 'idle', client: null }),
  readonly: () =>
    sceneStore.getState().set({ generator: { kind: 'generated', script: 'maps/courtyard.map.yaml' } }),
  error: () =>
    services.editor.report({ code: null, message: 'The file could not be written.', help: null }),
}

const dev = {
  ready,
  engine,
  async select(...names: string[]) {
    selectionStore.getState().select(names.map(idOf))
  },
  openAsset: open,
  play: () => services.editor.play(),
  async dirty() {
    const entity = idOf('crate-1')
    await edit(engine, services.editor, componentSet(entity, 'Transform', { translation: [1.5, 0.45, -4.9] }))
  },
  notice: (kind: string) => NOTICES[kind]!(),
  panel: (id: string) => {
    const state = panelsStore.getState()
    state.setBottomPanel(id)
    if (state.bottomHidden) state.toggle('bottom')
  },
  async project(dir: string | null) {
    if (dir === null) {
      await documentsStore.getState().closeAll()
      projectStore.setState({ storedDir: '', info: null })
      panelsStore.getState().open('')
      sessionStore.getState().set({ client: null, connection: 'idle' })
    } else {
      openSampleProject(engine, dir)
    }
  },
}
;(window as unknown as { dev: typeof dev }).dev = dev

const box = (name: string) => () => (
  <div style={{ display: 'grid', placeItems: 'center', height: '100%', minHeight: 32, border: '1px dashed var(--border-2)', color: 'var(--text-2)' }}>
    {name}
  </div>
)
const hosted = { Start: box('Start screen'), Build: box('Build view'), RebuildHint: () => null }
const panels = [...PANELS, ...DEMO_PANELS]

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <Workspace hosted={hosted} panels={panels} />
    <Question />
  </StrictMode>,
)
