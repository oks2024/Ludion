// What can be done to the selected objects' components, for the menus, the palette and the keys.

import type { EditorCommand } from '../commands/contract.ts'
import type { AppState } from '../store/appState.ts'
import { showToast } from '../ui/index.ts'
import { planAddCollider } from './actions.ts'
import { applyFresh, UNREACHABLE, type Run } from './applyPlan.ts'
import { describeComponent } from './catalogue.ts'
import { copyComponent, planPasteComponent, takeClip } from './clipboard.ts'
import { copyAndSay, fixedReason } from './componentMenu.ts'
import { quoted, type PlanContext } from './plan.ts'

export interface ComponentHost {
  context(): Promise<PlanContext>
  /** `scene.load` as it is now, which the selected ids belong to. */
  load(): string
  readonly run: Run
  /** Opens the Add component popup. */
  openAdd(): void
  /** The component whose card has the user's attention. */
  card(): string | null
  added?(component: string): void
}

export function componentCommands(host: ComponentHost): readonly EditorCommand[] {
  const noSelection = 'Select an object first.'
  const editable = (s: AppState) => s.selection.ids.length > 0 && s.session.mode === 'edit'
  const why = (s: AppState) => (s.selection.ids.length === 0 ? noSelection : 'Stop Play first.')
  // One after another, so that a paste finds what the copy before it put; a command asked for
  // again before it has run is a key held down.
  const pending = new Set<string>()
  let last = Promise.resolve()
  const queued = (id: string, action: () => Promise<void>) => {
    if (pending.has(id)) return last
    pending.add(id)
    last = last
      .then(action)
      .catch(() => void showToast({ message: UNREACHABLE, error: true }))
      .finally(() => pending.delete(id))
    return last
  }

  return [
    {
      id: 'component.add',
      title: 'Add component',
      group: 'Create',
      icon: 'plus',
      when: editable,
      reason: why,
      run: () => host.openAdd(),
    },
    {
      id: 'component.addCollider',
      title: 'Add Collider',
      group: 'Create',
      when: editable,
      reason: why,
      run: (s) => {
        const ids = s.selection.ids
        const load = host.load()
        return queued('component.addCollider', async () => {
          const done = await applyFresh(host.context, load, (ctx) => planAddCollider(ctx, ids), host.run)
          if (done) host.added?.('Collider')
        })
      },
    },
    {
      id: 'component.copy',
      title: 'Copy component',
      group: 'Edit',
      icon: 'copy',
      when: (s) => s.selection.ids.length > 0 && host.card() !== null,
      reason: (s) => (s.selection.ids.length === 0 ? noSelection : "Click a component's card first."),
      run: (s) => {
        const component = host.card()
        const primary = s.selection.ids.at(-1)
        return queued('component.copy', async () => {
          if (component === null || primary === undefined) return
          const ctx = await host.context()
          const title = describeComponent(component, ctx.schemas[component]).title
          const fixed = fixedReason(ctx, component, 'copied')
          const clip = copyComponent(ctx, primary, component)
          if (fixed !== undefined) showToast({ message: fixed, error: true })
          else if (clip === null) {
            showToast({ message: `The selected object has no ${quoted(title)} to copy.`, error: true })
          } else await copyAndSay(clip, title)
        })
      },
    },
    {
      id: 'component.paste',
      title: 'Paste component',
      group: 'Edit',
      when: editable,
      reason: why,
      run: (s) => {
        const ids = s.selection.ids
        const load = host.load()
        return queued('component.paste', async () => {
          const clip = await takeClip()
          if ('refused' in clip) return void showToast({ message: clip.refused, error: true })
          if (clip.kind !== 'ludion-component') {
            return void showToast({ message: 'Whole objects were copied; copy a component first.', error: true })
          }
          await applyFresh(
            host.context,
            load,
            (ctx) => {
              const fixed = fixedReason(ctx, clip.component, 'pasted')
              return fixed === undefined ? planPasteComponent(ctx, clip, ids) : { refused: fixed }
            },
            host.run,
          )
        })
      },
    },
  ]
}
