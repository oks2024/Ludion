// The menu of a component's card.

import type { EntityId } from '../../editor/undo'
import { showToast, type MenuEntry, type MenuItem } from '../ui/index.ts'
import { planRemove } from './actions.ts'
import { applyFresh, RELOADED, UNREACHABLE, type Run } from './applyPlan.ts'
import { describeComponent } from './catalogue.ts'
import { copyComponent, planPasteComponent, putClip, type Clip, type ComponentClip } from './clipboard.ts'
import { findObject, isRefusal, quoted, type PlanContext, type Planned } from './plan.ts'

export interface ComponentMenuInput {
  readonly ctx: PlanContext
  readonly component: string
  /** The selected objects; the last is the primary one, which Copy reads. */
  readonly targets: readonly EntityId[]
  /** What `takeClip` read when the menu was opened. */
  readonly clip: Clip | { refused: string } | null
  readonly run: Run
  /** Read again at the click: the menu may have stayed open. */
  readonly context: () => Promise<PlanContext>
  /** Why nothing may be changed just now, as in Play. */
  readonly disabledReason?: string
  readonly reset?: { readonly run: () => void; readonly reason?: string }
}

export async function copyAndSay(clip: ComponentClip, title: string): Promise<void> {
  await putClip(clip)
  showToast({ message: `Copied ${quoted(title)}.` })
}

/** Why a component is not copied, pasted or removed by hand. */
export function fixedReason(ctx: PlanContext, component: string, done: string): string | undefined {
  const { title, engineWritten } = describeComponent(component, ctx.schemas[component])
  if (component === 'PrefabInstance') {
    return `${quoted(title)} links the object to its prefab, so it cannot be ${done} here.`
  }
  return engineWritten ? `The engine writes ${quoted(title)} itself, so it cannot be ${done}.` : undefined
}

export function componentMenu(input: ComponentMenuInput): MenuEntry[] {
  const { ctx, component, targets, clip, run, context, disabledReason: locked, reset } = input
  const title = describeComponent(component, ctx.schemas[component]).title
  const has = (at: PlanContext, entity: EntityId, name: string) =>
    findObject(at, entity)?.components[name] !== undefined
  const primary = targets.at(-1)
  const copied = primary === undefined ? null : copyComponent(ctx, primary, component)
  const held = clip !== null && 'kind' in clip && clip.kind === 'ludion-component' ? clip : null
  // A damaged or foreign clip says so itself.
  const unread = clip !== null && 'refused' in clip ? clip.refused : undefined

  /** `plan` is read once to say why not, and again at the click. */
  const item = (label: string, plan: (at: PlanContext) => Planned, fixed?: string): MenuItem => {
    const now = plan(ctx)
    const reason = locked ?? fixed ?? (isRefusal(now) ? now.refused : undefined)
    const hint = isRefusal(now) ? '' : now.notes.join(' ')
    return {
      kind: 'item',
      label,
      ...(reason !== undefined ? { disabledReason: reason } : hint === '' ? {} : { hint }),
      run: () => void applyFresh(context, ctx.scene.load, plan, run),
    }
  }

  const values = (at: PlanContext): Planned =>
    held?.component === component
      ? planPasteComponent(at, held, targets.filter((t) => has(at, t, component)))
      : { refused: unread ?? `Copy ${quoted(title)} first.` }

  const fresh = (at: PlanContext): Planned => {
    if (held === null) return { refused: unread ?? 'Copy a component first.' }
    const name = describeComponent(held.component, at.schemas[held.component]).title
    const lacking = targets.filter((t) => !has(at, t, held.component))
    return lacking.length === 0
      ? { refused: `There is already ${quoted(name)} here; use Paste values on its card.` }
      : planPasteComponent(at, held, lacking)
  }

  const resetReason =
    locked ?? (reset === undefined ? 'Reset is not available for this component.' : reset.reason)
  const resetNow = async () => {
    try {
      if ((await context()).scene.load === ctx.scene.load) reset?.run()
      else showToast({ message: RELOADED, error: true })
    } catch {
      showToast({ message: UNREACHABLE, error: true })
    }
  }
  const uncopyable = fixedReason(ctx, component, 'copied')
  const copyReason = uncopyable ?? (copied === null ? `The selected object has no ${quoted(title)} to copy.` : undefined)
  const pastedFixed =
    fixedReason(ctx, component, 'pasted') ??
    (held === null ? undefined : fixedReason(ctx, held.component, 'pasted'))

  return [
    {
      kind: 'item',
      label: 'Reset to default',
      ...(resetReason === undefined ? {} : { disabledReason: resetReason }),
      run: () => void resetNow(),
    },
    { kind: 'separator' },
    {
      kind: 'item',
      label: 'Copy component',
      icon: 'copy',
      ...(copyReason === undefined ? {} : { disabledReason: copyReason }),
      run: () => {
        if (copied !== null) void copyAndSay(copied, title)
      },
    },
    item('Paste values', values),
    item('Paste as new component', fresh, pastedFixed),
    { kind: 'separator' },
    {
      ...item('Remove component', (at) => planRemove(at, component, targets), fixedReason(ctx, component, 'removed')),
      icon: 'trash',
      danger: true,
    },
  ]
}
