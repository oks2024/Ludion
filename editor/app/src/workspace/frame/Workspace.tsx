// The window: its parts around the document in front.

import { useEffect, useRef, type ComponentType } from 'react'
import { installShortcuts } from '../commands/dispatch.ts'
import { ShortcutsDialog } from '../menus/ShortcutsDialog.tsx'
import { ObjectList } from '../objects/ObjectList.tsx'
import { useObjectsPoll } from '../objects/objectsStore.ts'
import { Palette } from '../palette/Palette.tsx'
import type { PanelDef } from '../panels/contract.ts'
import { PANELS } from '../panels/panels.ts'
import { SlotBoundary } from '../Slot.tsx'
import { useDocuments } from '../store/documents.ts'
import { PANEL_LIMITS, panelsStore, usePanels, type PanelSide } from '../store/panels.ts'
import { useProject } from '../store/project.ts'
import { selectInPlay, useSession } from '../store/session.ts'
import { Splitter, Toaster } from '../ui/index.ts'
import { BottomPanels } from './BottomPanels.tsx'
import { decideCentre, hasSession } from './centre.ts'
import { ConnectDialog } from './ConnectDialog.tsx'
import { DocumentTabs } from './DocumentTabs.tsx'
import { fitLayout } from './layout.ts'
import { Stage } from './Stage.tsx'
import { TopBar } from './TopBar.tsx'
import { useWindowSize } from './useWindowSize.ts'
import styles from './Workspace.module.css'

export interface Hosted {
  readonly Start: ComponentType
  readonly Build: ComponentType
  readonly RebuildHint: ComponentType
}

const VARIABLE: Record<PanelSide, string> = { left: '--left', right: '--right', bottom: '--bottom' }

const LABEL: Record<PanelSide, string> = {
  left: 'Resize the left panel',
  right: 'Resize the right panel',
  bottom: 'Resize the bottom panel',
}

function Body({ hosted, panels }: { hosted: Hosted; panels: readonly PanelDef[] }) {
  const projectOpen = useProject((s) => s.projectDir() !== '')
  const connection = useSession((s) => s.connection)
  const reconnecting = useSession((s) => s.reconnect.kind === 'reconnecting')
  const game = useSession((s) => s.gameStatus.phase)
  const tab = useDocuments((s) => s.tabs.find((t) => t.id === s.activeId))
  const viewport = useWindowSize()
  const grid = useRef<HTMLDivElement>(null)

  const leftWidth = usePanels((s) => s.leftWidth)
  const rightWidth = usePanels((s) => s.rightWidth)
  const bottomHeight = usePanels((s) => s.bottomHeight)
  const leftHidden = usePanels((s) => s.leftHidden)
  const rightHidden = usePanels((s) => s.rightHidden)
  const bottomHidden = usePanels((s) => s.bottomHidden)

  const centre = decideCentre({
    projectOpen,
    connection,
    reconnecting,
    game,
    tab: tab === undefined ? 'none' : tab.kind.single ? 'single' : 'asset',
  })

  if (centre.kind === 'start') {
    return (
      <div className={styles.start}>
        <TopBar />
        <div className={styles.startBody}>
          <SlotBoundary name="The start screen">
            <hosted.Start />
          </SlotBoundary>
        </div>
      </div>
    )
  }

  const layout = fitLayout({
    ...viewport,
    sizes: { left: leftWidth, right: rightWidth, bottom: bottomHeight },
    hidden: { left: leftHidden, right: rightHidden, bottom: bottomHidden },
  })

  // A drag writes the grid's variable and nothing else, so that no part renders until it is let go.
  const splitter = (side: PanelSide) => (
    <Splitter
      label={LABEL[side]}
      className={styles[`${side}Grip`]}
      orientation={side === 'bottom' ? 'horizontal' : 'vertical'}
      size={layout[side]}
      min={PANEL_LIMITS[side].min}
      max={layout.max[side]}
      defaultSize={PANEL_LIMITS[side].initial}
      invert={side !== 'left'}
      onChange={(size) => grid.current!.style.setProperty(VARIABLE[side], `${size}px`)}
      onCommit={(size) => panelsStore.getState().resize(side, size)}
    />
  )

  const module = tab?.status === 'ready' ? tab.module : undefined
  const Side = module?.Side
  const Inspector = module?.Inspector

  return (
    <div
      ref={grid}
      className={styles.grid}
      style={{
        ['--left' as string]: `${layout.left}px`,
        ['--right' as string]: `${layout.right}px`,
        ['--bottom' as string]: `${layout.bottom}px`,
      }}
    >
      <TopBar />
      <div className={styles.tabs}>
        <DocumentTabs />
      </div>
      {layout.left > 0 && (
        <aside className={styles.left} aria-label="Left panel">
          <SlotBoundary key={Side ? tab!.id : 'objects'} name="The left panel">
            {Side ? <Side model={tab!.model} /> : <ObjectList />}
          </SlotBoundary>
          {splitter('left')}
        </aside>
      )}
      <div className={styles.view}>
        <Stage centre={centre} tab={tab} session={hasSession({ connection, reconnecting })} hosted={hosted} />
      </div>
      {layout.right > 0 && (
        <aside className={styles.right} aria-label="Right panel">
          {splitter('right')}
          <SlotBoundary key={Inspector ? tab!.id : 'column'} name="The right panel">
            {Inspector && <Inspector model={tab!.model} />}
          </SlotBoundary>
        </aside>
      )}
      <section className={styles.bottom} aria-label="Bottom panel">
        {!bottomHidden && splitter('bottom')}
        <BottomPanels panels={panels} />
      </section>
    </div>
  )
}

export function Workspace({ hosted, panels = PANELS }: { hosted: Hosted; panels?: readonly PanelDef[] }) {
  const live = useSession(selectInPlay)
  useObjectsPoll()
  useEffect(() => installShortcuts(window), [])
  // On the root element, so that popups follow.
  useEffect(() => {
    if (!live) return
    document.documentElement.dataset.mode = 'live'
    return () => {
      delete document.documentElement.dataset.mode
    }
  }, [live])

  return (
    <div className={`ws ${styles.window}`}>
      <Body hosted={hosted} panels={panels} />
      <SlotBoundary name="The search">
        <Palette />
      </SlotBoundary>
      <SlotBoundary name="The shortcuts list">
        <ShortcutsDialog />
      </SlotBoundary>
      <ConnectDialog />
      <Toaster />
    </div>
  )
}
