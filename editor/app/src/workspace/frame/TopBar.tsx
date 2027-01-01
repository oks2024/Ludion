// The title row: the project and the file on the left, Play in the middle, search and the window on
// the right. Its empty parts drag the window.

import { useCommand } from '../commands/useCommand.ts'
import { useProject } from '../store/project.ts'
import { IconButton } from '../ui/index.ts'
import { FileMenu } from './FileMenu.tsx'
import { PanelButtons } from './PanelButtons.tsx'
import { ProjectMenu } from './ProjectMenu.tsx'
import { SaveState } from './SaveState.tsx'
import { SearchButton } from './SearchButton.tsx'
import { Transport } from './Transport.tsx'
import { WindowButtons } from './WindowButtons.tsx'
import styles from './TopBar.module.css'

function History({ id }: { id: 'edit.undo' | 'edit.redo' }) {
  const command = useCommand(id)
  return (
    <IconButton
      icon={id === 'edit.undo' ? 'undo' : 'redo'}
      label={command.title}
      shortcut={command.shortcut}
      disabledReason={command.reason}
      onClick={command.run}
    />
  )
}

export function TopBar() {
  const open = useProject((s) => s.projectDir() !== '')
  return (
    <header className={styles.title}>
      <div className={styles.start}>
        <span className={styles.mark} />
        {open && (
          <>
            <ProjectMenu />
            <FileMenu />
            <History id="edit.undo" />
            <History id="edit.redo" />
            <SaveState />
          </>
        )}
      </div>
      <div className={styles.middle}>{open && <Transport />}</div>
      <div className={styles.end}>
        {open && (
          <>
            <SearchButton />
            <PanelButtons />
          </>
        )}
        <WindowButtons />
      </div>
    </header>
  )
}
