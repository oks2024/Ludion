import { useDocuments } from '../store/documents.ts'
import { useDirty, useScene } from '../store/scene.ts'
import { useSession } from '../store/session.ts'
import { Tooltip } from '../ui/index.ts'
import { saveState } from './saveState.ts'
import styles from './SaveState.module.css'

export function SaveState() {
  const tab = useDocuments((s) => s.tabs.find((t) => t.id === s.activeId))
  const session = useSession((s) => s.client !== null)
  const savePath = useScene((s) => s.work.savePath)
  const generator = useScene((s) => s.generator)
  const saving = useScene((s) => [...s.work.sent.values()].some((sent) => sent.upTo > s.work.cleared))
  const dirty = useDirty()

  const state = saveState({
    document: tab !== undefined && !tab.kind.single ? tab : null,
    scene: { session, savePath, generator, dirty, saving },
  })
  if (state === null) return null
  return (
    <Tooltip text={state.tooltip}>
      <span className={styles.state} data-tone={state.tone} role="status">
        {state.text}
      </span>
    </Tooltip>
  )
}
