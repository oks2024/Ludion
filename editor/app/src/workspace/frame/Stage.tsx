// The middle of the window: the document in front, or what stands in for it.

import { useState } from 'react'
import { toDiagnostic } from '../../viewer/diagnostic'
import { Notices } from '../notices/Notices.tsx'
import { SlotBoundary } from '../Slot.tsx'
import { services } from '../services.ts'
import { documentsStore, type DocumentTab } from '../store/documents.ts'
import { useSession } from '../store/session.ts'
import { Button, EmptyState } from '../ui/index.ts'
import { windowServices } from '../windowServices.ts'
import type { Centre } from './centre.ts'
import type { Hosted } from './Workspace.tsx'
import styles from './Stage.module.css'

function Document({ tab }: { tab: DocumentTab }) {
  if (tab.status === 'failed') {
    return (
      <EmptyState
        icon="warning"
        title={`${tab.title} could not be opened.`}
        text={tab.error}
        action={{ label: 'Retry', run: () => void documentsStore.getState().retry(tab.id) }}
      />
    )
  }
  const { module, model } = tab
  if (module === undefined || model === undefined) return null
  const { Main, Toolbar } = module
  return (
    <SlotBoundary key={tab.id} name={tab.title}>
      {Toolbar && (
        <div className={styles.toolbar}>
          <Toolbar model={model} />
        </div>
      )}
      <div className={styles.main}>
        <Main model={model} />
      </div>
    </SlotBoundary>
  )
}

function GameLine({ line }: { line: 'stopped' | 'disconnected' }) {
  const error = useSession((s) => s.connectError)
  const url = useSession((s) => s.url)
  const [busy, setBusy] = useState(false)
  const stopped = line === 'stopped'
  const act = async () => {
    setBusy(true)
    try {
      await (stopped ? windowServices().runGame() : windowServices().connect(url))
    } catch (problem) {
      services().report(toDiagnostic(problem))
    } finally {
      setBusy(false)
    }
  }
  return (
    <div className={styles.line} role="status">
      <span>
        {stopped ? 'The game is not running.' : 'Not connected to the game.'}
        {!stopped && error !== null && <span className={styles.why}> {error}</span>}
      </span>
      <Button
        variant="primary"
        disabledReason={busy ? 'One moment.' : undefined}
        onClick={() => void act()}
      >
        {stopped ? 'Run the game' : 'Connect again'}
      </Button>
    </div>
  )
}

export function Stage({
  centre,
  tab,
  session,
  hosted,
}: {
  centre: Exclude<Centre, { kind: 'start' }>
  tab: DocumentTab | undefined
  session: boolean
  hosted: Hosted
}) {
  const { Build, RebuildHint } = hosted
  return (
    <main className={styles.stage}>
      {session && (
        <SlotBoundary name="The rebuild hint">
          <RebuildHint />
        </SlotBoundary>
      )}
      <SlotBoundary name="The messages">
        <Notices />
      </SlotBoundary>
      <div className={styles.picture} data-object-keys={centre.kind === 'document' || undefined}>
        {centre.kind === 'document' && tab !== undefined && <Document tab={tab} />}
        {centre.kind === 'empty' && (
          <EmptyState icon="scene" title="No scene is open." text="Open one from File or from Assets." />
        )}
        {centre.kind === 'build' && (
          <>
            <div className={styles.main}>
              <SlotBoundary name="The build view">
                <Build />
              </SlotBoundary>
            </div>
            {centre.line !== null && <GameLine line={centre.line} />}
          </>
        )}
        <span className={styles.live} aria-hidden="true" />
      </div>
    </main>
  )
}
