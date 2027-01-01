// The context menu of the list and the menu of the Add button, made of the commands.

import type { HierarchyRow } from '../../editor/hierarchy'
import { entityKey } from '../../editor/hierarchy'
import { revertPartPointer } from '../../editor/prefab-actions'
import { canRevertPointer } from '../../editor/prefab-overrides'
import type { AssetRef } from '../assets.ts'
import { shortcutsOf, type EditorCommand } from '../commands/contract.ts'
import { CREATE_COMMANDS, addPrefab } from '../commands/create.ts'
import { runCommand } from '../commands/dispatch.ts'
import { HIDE_COMMANDS, OBJECT_COMMANDS, runPrefab } from '../commands/object.ts'
import { getAppState } from '../store/appState.ts'
import type { MenuEntry, MenuItem } from '../ui/menuModel.ts'
import { hiddenStore } from './hidden.ts'
import { editRefusal } from './objectOps.ts'
import { objectsStore } from './objectsStore.ts'
import { RECIPE_GROUPS } from './recipes.ts'

function item(command: EditorCommand, label?: string): MenuItem {
  const state = getAppState()
  const title = typeof command.title === 'string' ? command.title : command.title(state)
  return {
    kind: 'item',
    label: label ?? title,
    icon: command.group === 'Create' ? command.icon : undefined,
    shortcut: shortcutsOf(command)[0],
    disabledReason: command.when(state) ? undefined : command.reason?.(state),
    danger: command.id === 'object.delete',
    run: () => void runCommand(command),
  }
}

const find = (commands: readonly EditorCommand[], id: string) => commands.find((c) => c.id === id)!

const object = (id: string) => item(find(OBJECT_COMMANDS, id))

/** "Transform › translation" for `/Transform/translation`. */
const fieldName = (pointer: string): string => pointer.split('/').filter(Boolean).join(' › ')

function changedFields(row: HierarchyRow): MenuEntry {
  const { overrides } = objectsStore.getState()
  const prefab = row.prefab!
  const why = editRefusal(getAppState()) ?? undefined
  const revert = (label: string, pointer: string, reason = why): MenuItem => ({
    kind: 'item',
    label,
    disabledReason: reason,
    run: () => void runPrefab('revert', row.entity, revertPartPointer(prefab) + pointer),
  })
  const fields = overrides.parts.get(entityKey(row.entity)) ?? []
  return {
    kind: 'submenu',
    label: 'Revert changes',
    items: [
      revert('This part', ''),
      ...fields.map((pointer) =>
        revert(
          fieldName(pointer),
          pointer,
          why ??
            (canRevertPointer(pointer, row, overrides)
              ? undefined
              : "A prefab's own position is not reverted. Move it, or use Apply to prefab."),
        ),
      ),
    ],
  }
}

export function objectMenu(): MenuEntry[] {
  const state = getAppState()
  const primary = state.selection.ids.at(-1)
  const row = objectsStore
    .getState()
    .rows.find((r) => primary !== undefined && entityKey(r.entity) === entityKey(primary))
  const separator: MenuEntry = { kind: 'separator' }
  const entries: MenuEntry[] = [
    object('object.frame'),
    object('object.rename'),
    object('object.duplicate'),
    object('object.copy'),
    object('object.paste'),
  ]
  if (hiddenStore.getState().send !== null) entries.push(...HIDE_COMMANDS.map((c) => item(c)))
  entries.push(separator, object('object.group'), object('object.topLevel'))
  if (row?.prefab != null) {
    entries.push(
      separator,
      object('prefab.apply'),
      object('prefab.revert'),
      changedFields(row),
      object('prefab.unpack'),
    )
  }
  if (state.scene.base !== null) entries.push(separator, object('prefab.openBase'))
  entries.push(separator, object('object.delete'))
  return entries
}

export function addMenu(prefabs: readonly AssetRef[]): MenuEntry[] {
  const why = editRefusal(getAppState()) ?? undefined
  // The rare pieces sit one level down, or the end of the menu would be below its fold.
  const groups = RECIPE_GROUPS.flatMap(({ heading, recipes }): MenuEntry[] => {
    const items = recipes.map((r) => item(find(CREATE_COMMANDS, `create.${r.id}`), r.label))
    return heading === 'More'
      ? [{ kind: 'separator' }, { kind: 'submenu', label: heading, items }]
      : [{ kind: 'heading', label: heading }, ...items]
  })
  const placeable = prefabs.filter((a) => a.kind === 'prefab' && a.path !== undefined)
  return [
    ...groups,
    {
      kind: 'submenu',
      label: 'From assets',
      icon: 'folder',
      disabledReason: why ?? (placeable.length === 0 ? 'This project has no prefab yet.' : undefined),
      items: placeable.map((asset) => ({
        kind: 'item' as const,
        label: asset.name,
        icon: 'prefab' as const,
        run: () => void addPrefab(asset),
      })),
    },
  ]
}
