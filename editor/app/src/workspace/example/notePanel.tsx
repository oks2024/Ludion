// A bottom panel: the files that are not saved yet.

import { useSyncExternalStore } from 'react'
import { unsavedList } from '../../shell/unsaved'
import type { PanelDef } from '../panels/contract.ts'

const watchUnsaved = unsavedList.subscribe.bind(unsavedList)
const entries = () => unsavedList.entries()

function NotePanel() {
  const unsaved = useSyncExternalStore(watchUnsaved, entries)
  if (unsaved.length === 0) return <p>Everything is saved.</p>
  return (
    <ul aria-label="Not saved yet">
      {unsaved.map((entry) => (
        <li key={entry.key}>{entry.label}</li>
      ))}
    </ul>
  )
}

export const notePanel: PanelDef = {
  id: 'unsaved',
  title: 'Not saved yet',
  icon: 'warning',
  load: async () => ({ default: NotePanel }),
  useBadge: () => useSyncExternalStore(watchUnsaved, entries).length || null,
}
