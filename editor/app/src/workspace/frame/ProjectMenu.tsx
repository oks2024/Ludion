import { useState } from 'react'
import { normalizePath, sameProjectPath } from '../../shell/projectDir'
import { toDiagnostic } from '../../viewer/diagnostic'
import { useCommand } from '../commands/useCommand.ts'
import { services } from '../services.ts'
import { useProject } from '../store/project.ts'
import { Button, Icon, Menu, type MenuEntry } from '../ui/index.ts'
import { windowServices } from '../windowServices.ts'
import styles from './ProjectMenu.module.css'

type Projects = Awaited<ReturnType<ReturnType<typeof windowServices>['recentProjects']>>

export function ProjectMenu() {
  const dir = useProject((s) => s.projectDir())
  const named = useProject((s) => (s.info !== null && 'name' in s.info ? s.info.name : null))
  const name = named ?? normalizePath(dir).split('/').at(-1) ?? ''
  const [recents, setRecents] = useState<Projects>([])
  const all = useCommand('project.all')
  const folder = useCommand('project.open')
  const report = (error: unknown) => services().report(toDiagnostic(error))

  const items: MenuEntry[] = [
    { kind: 'item', label: all.title, run: all.run },
    { kind: 'separator' },
    ...recents.map(
      (project): MenuEntry => ({
        kind: 'item',
        label: project.name,
        icon: sameProjectPath(project.path, dir) ? 'check' : 'folder',
        run: () => {
          if (!sameProjectPath(project.path, dir)) {
            windowServices().openProject(project.path).catch(report)
          }
        },
      }),
    ),
    { kind: 'separator' },
    { kind: 'item', label: folder.title, shortcut: folder.shortcut, run: folder.run },
  ]

  return (
    <Menu
      items={items}
      onOpenChange={(open) => {
        if (open) windowServices().recentProjects().then(setRecents, report)
      }}
      trigger={
        <Button variant="ghost" className={styles.project}>
          <span className={styles.name}>{name}</span>
          <Icon name="chevron-down" size={14} />
        </Button>
      }
    />
  )
}
