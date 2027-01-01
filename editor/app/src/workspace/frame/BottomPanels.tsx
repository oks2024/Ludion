// The strip of the bottom panels and the one that is shown.

import { panelsStore, usePanels } from '../store/panels.ts'
import type { PanelDef } from '../panels/contract.ts'
import { Slot } from '../Slot.tsx'
import { Badge, Icon, IconButton } from '../ui/index.ts'
import styles from './BottomPanels.module.css'

const noBadge = () => null

function PanelTab({ panel, shown }: { panel: PanelDef; shown: boolean }) {
  // A registry entry never changes, so the hook it names is the same at every render.
  const count = (panel.useBadge ?? noBadge)()
  const press = () => {
    const panels = panelsStore.getState()
    if (shown) {
      panels.toggle('bottom')
      return
    }
    panels.setBottomPanel(panel.id)
    if (panels.bottomHidden) panels.toggle('bottom')
  }
  return (
    <button type="button" className={styles.tab} aria-pressed={shown} onClick={press}>
      <Icon name={panel.icon} />
      {panel.title}
      {count !== null && count > 0 && <Badge>{count}</Badge>}
    </button>
  )
}

export function BottomPanels({ panels }: { panels: readonly PanelDef[] }) {
  const hidden = usePanels((s) => s.bottomHidden)
  const wanted = usePanels((s) => s.bottomPanel)
  const active = panels.find((panel) => panel.id === wanted) ?? panels[0]
  return (
    <>
      <div className={styles.strip}>
        {panels.map((panel) => (
          <PanelTab key={panel.id} panel={panel} shown={!hidden && panel === active} />
        ))}
        <IconButton
          icon={hidden ? 'chevron-up' : 'chevron-down'}
          label={hidden ? 'Show the bottom panel' : 'Hide the bottom panel'}
          shortcut="`"
          className={styles.hide}
          onClick={() => panelsStore.getState().toggle('bottom')}
        />
      </div>
      {!hidden && active && (
        <div className={styles.body}>
          <Slot name={active.title} load={active.load} props={{}} />
        </div>
      )}
    </>
  )
}
