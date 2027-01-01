// What can be done with the selected objects, and the keys that work on the picture.

import { entityKey, type HierarchyRow } from '../../editor/hierarchy'
import type { InstanceOp } from '../../editor/prefab-actions'
import { baseToOpen, inheritedFrom } from '../../editor/scene-base'
import { toDiagnostic } from '../../viewer/diagnostic'
import { sceneControls, type SceneTool } from '../frame/sceneControls.ts'
import { hiddenStore, hide, showAll } from '../objects/hidden.ts'
import { listStore } from '../objects/listState.ts'
import { editRefusal, runObjectOp } from '../objects/objectOps.ts'
import { objectsStore } from '../objects/objectsStore.ts'
import { REFUSED, instanceName, moveRefusal, topMost } from '../objects/tree.ts'
import { services } from '../services.ts'
import type { AppState } from '../store/appState.ts'
import { clipboardStore } from '../store/clipboard.ts'
import type { EntityId } from '../store/types.ts'
import { currentPlatform } from '../ui/shortcut.ts'
import type { EditorCommand } from './contract.ts'
import { sceneInFront } from './target.ts'

type Definition = Omit<EditorCommand, 'when' | 'reason'> & {
  /** Why the command cannot run, or null. */
  refuse(s: AppState): string | null
}

function command({ refuse, ...rest }: Definition): EditorCommand {
  return { ...rest, where: 'objects', when: (s) => refuse(s) === null, reason: (s) => refuse(s) ?? '' }
}

const NOT_OPEN = 'Open the scene to use this.'

const rows = (): readonly HierarchyRow[] => objectsStore.getState().rows

const rowOf = (id: EntityId) => rows().find((r) => entityKey(r.entity) === entityKey(id))

const inherited = (s: AppState, id: EntityId) => inheritedFrom(s.scene.base, id) !== null

const noSelection = (s: AppState): string | null => {
  if (s.session.client === null || !sceneInFront(s)) return NOT_OPEN
  return s.selection.ids.length === 0 ? 'Select an object first.' : null
}

/** The selection can be changed: Edit, something selected, nothing of a base scene. */
const editSelection = (s: AppState): string | null =>
  editRefusal(s) ??
  noSelection(s) ??
  (s.selection.ids.some((id) => inherited(s, id)) ? REFUSED.inherited : null)

const rename = command({
  id: 'object.rename',
  title: 'Rename',
  group: 'Edit',
  shortcut: 'F2',
  refuse: (s) => {
    const why = editSelection(s)
    if (why !== null) return why
    if (s.selection.ids.length > 1) return 'Select one object to rename it.'
    return rowOf(s.selection.ids[0]!)?.prefab != null ? REFUSED.partName : null
  },
  run: (s) => {
    if (s.panels.leftHidden) s.panels.toggle('left')
    listStore.setState({ renaming: entityKey(s.selection.ids[0]!), query: '' })
  },
})

const duplicate = command({
  id: 'object.duplicate',
  title: 'Duplicate',
  group: 'Edit',
  icon: 'copy',
  shortcut: 'Mod+D',
  refuse: editSelection,
  run: async (s) => void (await runObjectOp((ops) => ops.duplicate(s.selection.ids))),
})

const copy = command({
  id: 'object.copy',
  title: 'Copy',
  group: 'Edit',
  shortcut: 'Mod+C',
  refuse: noSelection,
  run: (s) => {
    clipboardStore.setState({ copied: { epoch: s.scene.epoch, ids: s.selection.ids } })
  },
})

const paste = command({
  id: 'object.paste',
  title: 'Paste',
  group: 'Edit',
  shortcut: 'Mod+V',
  refuse: (s) =>
    editRefusal(s) ??
    (clipboardStore.getState().copied?.epoch === s.scene.epoch ? null : 'Copy an object first.'),
  run: async () => {
    const there = new Set(rows().map((r) => entityKey(r.entity)))
    const ids = (clipboardStore.getState().copied?.ids ?? []).filter((id) => there.has(entityKey(id)))
    if (ids.length === 0) {
      services().report(toDiagnostic(new Error('The copied object no longer exists.')))
      return
    }
    await runObjectOp((ops) => ops.duplicate(ids))
  },
})

const group = command({
  id: 'object.group',
  title: 'Put in a group',
  group: 'Edit',
  shortcut: 'Mod+G',
  refuse: (s) =>
    editSelection(s) ??
    moveRefusal(rows(), topMost(rows(), s.selection.ids), null, (id) => inherited(s, id)),
  run: async (s) => void (await runObjectOp((ops) => ops.group(s.selection.ids, 'group'))),
})

const topLevel = command({
  id: 'object.topLevel',
  title: 'Move to top level',
  group: 'Edit',
  refuse: (s) => {
    const why =
      editSelection(s) ??
      moveRefusal(rows(), topMost(rows(), s.selection.ids), null, (id) => inherited(s, id))
    if (why !== null) return why
    const under = s.selection.ids.some((id) => rowOf(id)?.parent != null)
    return under ? null : 'It is on the top level already.'
  },
  run: async (s) => void (await runObjectOp((ops) => ops.setParent(s.selection.ids, null))),
})

const remove = command({
  id: 'object.delete',
  title: 'Delete',
  group: 'Edit',
  icon: 'trash',
  shortcut: currentPlatform() === 'macos' ? ['Delete', 'Backspace'] : 'Delete',
  refuse: editSelection,
  run: async (s) => void (await runObjectOp((ops) => ops.remove(s.selection.ids))),
})

const selectAll = command({
  id: 'select.all',
  title: 'Select all',
  group: 'Edit',
  shortcut: 'Mod+A',
  refuse: (s) => {
    if (s.session.client === null || !sceneInFront(s)) return NOT_OPEN
    return rows().length === 0 ? 'There is nothing to select.' : null
  },
  run: (s) => s.selection.select(rows().map((r) => r.entity)),
})

const noPicture = (s: AppState): string | null =>
  sceneInFront(s) && sceneControls() !== null ? null : NOT_OPEN

const frame = command({
  id: 'object.frame',
  title: 'Frame in view',
  group: 'View',
  shortcut: 'F',
  refuse: noPicture,
  run: () => sceneControls()?.frameSelection(),
})

const tool = (id: SceneTool, title: string, shortcut: string): EditorCommand =>
  command({
    id: `tool.${id}`,
    title,
    group: 'Tools',
    icon: id,
    shortcut,
    refuse: noPicture,
    checked: () => sceneControls()?.tool() === id,
    run: () => sceneControls()?.setTool(id),
  })

const goHome = command({
  id: 'camera.home',
  title: 'Go to the start view',
  group: 'View',
  shortcut: 'Home',
  refuse: noPicture,
  run: () => sceneControls()?.goHome(),
})

const toggleCamera = command({
  id: 'camera.toggle',
  title: 'Switch between game camera and free view',
  group: 'View',
  icon: 'camera',
  shortcut: 'G',
  refuse: noPicture,
  run: () => sceneControls()?.toggleCamera(),
})

/** The prefab link of the primary object, when its instance can be changed. */
const link = (s: AppState) => {
  const primary = s.selection.ids.at(-1)
  return primary === undefined ? null : (rowOf(primary)?.prefab ?? null)
}

const prefabRefusal = (s: AppState): string | null =>
  editSelection(s) ?? (link(s) === null ? 'Select part of a prefab first.' : null)

export async function runPrefab(op: InstanceOp, id: EntityId, pointer?: string): Promise<void> {
  await runObjectOp((ops) => ops.prefab(op, id, pointer))
}

const prefabCommand = (op: InstanceOp, title: string): EditorCommand =>
  command({
    id: `prefab.${op}`,
    title,
    group: 'Edit',
    icon: 'prefab',
    refuse: prefabRefusal,
    run: async (s) => {
      const prefab = link(s)
      if (prefab === null) return
      if (op === 'apply') {
        const name = instanceName(rows(), prefab.root)
        const answer = await services().choose({
          title: 'Apply to prefab',
          message: `Write ${name}'s changes into ${prefab.source}? This cannot be undone.`,
          buttons: [
            { id: 'apply', label: 'Apply' },
            { id: 'cancel', label: 'Cancel' },
          ],
          cancel: 'cancel',
        })
        if (answer !== 'apply') return
      }
      await runPrefab(op, s.selection.ids.at(-1)!)
    },
  })

const openBase = command({
  id: 'prefab.openBase',
  title: 'Open base scene',
  group: 'File',
  refuse: (s) => {
    if (s.session.client === null || !sceneInFront(s)) return NOT_OPEN
    return s.scene.base === null ? 'This scene has no base scene.' : null
  },
  run: async (s) => {
    const path = baseToOpen(s.scene.base!, s.selection.ids.at(-1) ?? null)
    if (await services().confirmLeave('scene')) await services().loadScene(path)
  },
})

export const OBJECT_COMMANDS: readonly EditorCommand[] = [
  frame,
  rename,
  duplicate,
  copy,
  paste,
  group,
  topLevel,
  remove,
  selectAll,
  tool('move', 'Move tool', 'W'),
  tool('rotate', 'Rotate tool', 'E'),
  tool('scale', 'Scale tool', 'R'),
  goHome,
  toggleCamera,
  prefabCommand('apply', 'Apply to prefab'),
  prefabCommand('revert', 'Revert to prefab'),
  prefabCommand('unpack', 'Unpack prefab'),
  openBase,
]

const cannotHide = 'Hiding is not available yet.'

/** Join `OBJECT_COMMANDS` once the engine can hide. */
export const HIDE_COMMANDS: readonly EditorCommand[] = [
  command({
    id: 'object.hide',
    title: 'Hide',
    group: 'View',
    icon: 'eye-off',
    refuse: (s) => (hiddenStore.getState().send === null ? cannotHide : noSelection(s)),
    run: (s) => hide(s.selection.ids),
  }),
  command({
    id: 'view.showAll',
    title: 'Show all',
    group: 'View',
    icon: 'eye',
    refuse: () => {
      const { send, ids } = hiddenStore.getState()
      if (send === null) return cannotHide
      return ids.length === 0 ? 'Nothing is hidden.' : null
    },
    run: () => showAll(),
  }),
]
