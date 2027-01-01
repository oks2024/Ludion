import { useRef, useState } from 'react'
import { sameScenePath, type SceneEntry } from '../../shell/sceneList'
import { toDiagnostic } from '../../viewer/diagnostic'
import { useCommand } from '../commands/useCommand.ts'
import { services } from '../services.ts'
import { useProject } from '../store/project.ts'
import { useScene } from '../store/scene.ts'
import { useSession } from '../store/session.ts'
import { Button, Menu, type MenuEntry } from '../ui/index.ts'
import { windowServices } from '../windowServices.ts'

const report = (error: unknown) => services().report(toDiagnostic(error))

async function loadScene(path: string) {
  if (await services().confirmLeave('scene')) await services().loadScene(path)
}

type Answer = { readonly project: string } & (
  | { readonly scenes: readonly SceneEntry[] }
  | { readonly failure: string }
)

export function FileMenu() {
  const project = useProject((s) => s.projectDir())
  /** What the last answer said, and for which project. */
  const [answer, setAnswer] = useState<Answer | null>(null)
  const asked = useRef(0)
  const current = useScene((s) => s.work.savePath)
  const connected = useSession((s) => s.connection === 'connected')
  const save = useCommand('file.save')
  const close = useCommand('tab.close')

  const list = () => {
    const run = ++asked.current
    windowServices()
      .listScenes()
      .then(
        (scenes) => run === asked.current && setAnswer({ project, scenes }),
        (error) =>
          run === asked.current && setAnswer({ project, failure: toDiagnostic(error).message }),
      )
  }
  const known = answer?.project === project ? answer : null
  const failure = known !== null && 'failure' in known ? known.failure : null
  const scenes = known !== null && 'scenes' in known ? known.scenes : null

  const sceneItems: MenuEntry[] = failure !== null
    ? [
        {
          kind: 'item',
          label: 'The scenes could not be listed',
          hint: failure,
          disabledReason: failure,
          run: () => {},
        },
        { kind: 'item', label: 'Try again', run: list },
      ]
    : scenes === null
      ? [{ kind: 'item', label: 'Looking for scenes...', disabledReason: 'One moment.', run: () => {} }]
      : scenes.length === 0
        ? [{ kind: 'item', label: 'No scene yet', disabledReason: 'This project has none.', run: () => {} }]
        : scenes.map((scene) => {
            const open = sameScenePath(scene.relPath, current)
            const tags = [scene.marks.stage && 'stage', scene.marks.generated && 'generated']
            return {
              kind: 'item',
              label: scene.relPath.replace(/^scenes\//, '').replace(/\.yaml$/, ''),
              icon: open ? 'check' : 'scene',
              hint: tags.filter(Boolean).join(', ') || undefined,
              run: () => {
                if (!open) loadScene(scene.relPath).catch(report)
              },
            }
          })

  const items: MenuEntry[] = [
    {
      kind: 'submenu',
      label: 'Open scene',
      icon: 'scene',
      disabledReason: connected ? undefined : 'Connect to the game first.',
      items: sceneItems,
    },
    { kind: 'separator' },
    {
      kind: 'item',
      label: save.title,
      shortcut: save.shortcut,
      disabledReason: save.reason,
      run: save.run,
    },
    {
      kind: 'item',
      label: close.title,
      icon: 'close',
      shortcut: close.shortcut,
      disabledReason: close.reason,
      run: close.run,
    },
  ]

  return (
    <Menu
      items={items}
      onOpenChange={(open) => {
        if (open) list()
      }}
      trigger={<Button variant="ghost">File</Button>}
    />
  )
}
