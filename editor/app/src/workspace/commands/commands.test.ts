import { describe, expect, it, vi } from 'vitest'
import type { DocumentKind, DocumentModel } from '../documents/contract.ts'
import { noteCommand } from '../example/noteCommand.ts'
import { installServices, type EditorServices } from '../services.ts'
import type { AppState } from '../store/appState.ts'
import { createDocuments, type DocumentTab } from '../store/documents.ts'
import { createPanelsStore } from '../store/panels.ts'
import { createProjectStore } from '../store/project.ts'
import { createSceneStore } from '../store/scene.ts'
import { createSelectionStore } from '../store/selection.ts'
import { createSessionStore } from '../store/session.ts'
import { createUndoStore } from '../store/undo.ts'
import { matchesShortcut, type Platform } from '../ui/shortcut.ts'
import { COMMANDS } from './commands.ts'
import { HIDE_COMMANDS, OBJECT_COMMANDS } from './object.ts'
import { shortcutsOf, type EditorCommand } from './contract.ts'
import { clashes, resolveKey, type KeyPress } from './dispatch.ts'

interface Setup {
  readonly mode?: 'edit' | 'play'
  readonly connected?: boolean
  readonly selected?: boolean
  readonly front?: 'nothing' | 'scene' | 'document' | 'viewer'
  readonly history?: boolean
  readonly pictureHasKeys?: boolean
  readonly playHeld?: boolean
}

function tab(front: 'scene' | 'document' | 'viewer', history: boolean): DocumentTab {
  const model: DocumentModel = {
    dispose: () => {},
    ...(front === 'document' && {
      save: async () => ({ saved: true as const }),
      undo: () => {},
      redo: () => {},
    }),
  }
  const kind = { id: front, ...(front === 'scene' && { single: true }) } as unknown as DocumentKind
  return {
    id: front,
    kind,
    asset: { file: front, kind: front, name: front },
    title: front,
    status: 'ready',
    model,
    unsaved: false,
    undoLabel: history ? 'Edit' : null,
    redoLabel: history ? 'Edit' : null,
    saving: false,
    closing: false,
  }
}

function state(setup: Setup = {}): AppState {
  const session = createSessionStore()
  const selection = createSelectionStore()
  const undo = createUndoStore()
  const documents = createDocuments([])
  session.getState().setMode(setup.mode ?? 'edit')
  session.getState().set({
    connection: (setup.connected ?? true) ? 'connected' : 'idle',
    pictureHasKeys: setup.pictureHasKeys ?? false,
    playHeld: setup.playHeld ?? false,
  })
  if (setup.selected) selection.getState().select([{ index: 1, generation: 0 }])
  if (setup.history) {
    undo.setState({ canUndo: true, canRedo: true })
  }
  const front = setup.front ?? 'scene'
  if (front !== 'nothing') documents.setState({ tabs: [tab(front, setup.history ?? false)], activeId: front })
  return {
    session: session.getState(),
    project: createProjectStore().getState(),
    scene: createSceneStore().getState(),
    selection: selection.getState(),
    undo: undo.getState(),
    documents: documents.getState(),
    panels: createPanelsStore().getState(),
  }
}

const either = [false, true]
const MATRIX: AppState[] = (['edit', 'play'] as const).flatMap((mode) =>
  either.flatMap((connected) =>
    either.flatMap((selected) =>
      (['nothing', 'scene', 'document', 'viewer'] as const).flatMap((front) =>
        either.flatMap((history) =>
          either.map((playHeld) => state({ mode, connected, selected, front, history, playHeld })),
        ),
      ),
    ),
  ),
)

const PLATFORMS: Platform[] = ['windows', 'macos']

const press = (key: string, over: Partial<KeyPress> = {}): KeyPress => ({
  key,
  code: '',
  ctrlKey: false,
  metaKey: false,
  shiftKey: false,
  altKey: false,
  defaultPrevented: false,
  repeat: false,
  typing: false,
  inModal: false,
  ...over,
})

const ran = (event: KeyPress, s: AppState, platform: Platform = 'windows') => {
  const resolution = resolveKey(event, s, COMMANDS, platform)
  return resolution.kind === 'run' ? resolution.command.id : resolution.kind
}

describe('the commands', () => {
  it('have unique ids', () => {
    expect(new Set(COMMANDS.map((c) => c.id)).size).toBe(COMMANDS.length)
  })

  it('have shortcuts that parse', () => {
    for (const shortcut of COMMANDS.flatMap(shortcutsOf)) {
      const parts = shortcut.split('+')
      const key = parts.pop()!
      expect(parts.filter((p) => !['Mod', 'Ctrl', 'Alt', 'Shift'].includes(p))).toEqual([])
      const event = press(key.length === 1 && parts.includes('Shift') ? key.toUpperCase() : key, {
        ctrlKey: parts.includes('Mod') || parts.includes('Ctrl'),
        shiftKey: parts.includes('Shift'),
        altKey: parts.includes('Alt'),
      })
      expect(matchesShortcut(event, shortcut, 'windows'), shortcut).toBe(true)
    }
  })

  it('give no symbol a modifier, which many keyboards cannot type', () => {
    const hard = /(^|\+)(Mod|Ctrl|Alt|Shift)\+([^a-z0-9]|\+)$/i
    expect(COMMANDS.flatMap(shortcutsOf).filter((s) => hard.test(s))).toEqual([])
  })

  it('give a typed character the key before a command that only sits on it', () => {
    const command = (id: string, shortcut: string): EditorCommand => ({
      id,
      title: id,
      group: 'View',
      shortcut,
      when: () => true,
      run: () => {},
    })
    const both = [command('six', '6'), command('minus', '-')]
    // The AZERTY minus key is the one QWERTY calls 6.
    const hit = resolveKey(press('-', { code: 'Digit6' }), MATRIX[0]!, both, 'windows')
    expect(hit.kind === 'run' && hit.command.id).toBe('minus')
    const alone = resolveKey(press('-', { code: 'Digit6' }), MATRIX[0]!, [both[0]!], 'windows')
    expect(alone.kind === 'run' && alone.command.id).toBe('six')
  })

  it('fire from a text field only for Save and the palette', () => {
    expect(COMMANDS.filter((c) => c.whileTyping).map((c) => c.id)).toEqual(['file.save', 'palette.open'])
  })

  it('never have two available on one shortcut', () => {
    for (const platform of PLATFORMS) {
      expect(clashes([...COMMANDS, noteCommand], MATRIX, platform)).toEqual([])
    }
  })

  it('have a clash between made-up commands caught', () => {
    for (const shortcut of ['F2', 'Delete', 'Mod+D', 'W', 'E', 'R', 'F']) {
      const made = (id: string, when: EditorCommand['when']): EditorCommand => ({
        id,
        title: id,
        group: 'Edit',
        shortcut,
        when,
        run: () => {},
      })
      const always = made('a', () => true)
      expect(clashes([always, made('b', (s) => s.selection.ids.length > 0)], MATRIX, 'windows')).toHaveLength(1)
      expect(
        clashes(
          [made('a', (s) => s.session.mode === 'edit'), made('b', (s) => s.session.mode === 'play')],
          MATRIX,
          'macos',
        ),
      ).toEqual([])
    }
  })

  it('give a reason whenever they are not available', () => {
    for (const s of MATRIX) {
      for (const command of COMMANDS) {
        if (!command.when(s)) expect(command.reason?.(s), command.id).toBeTruthy()
      }
    }
  })
})

describe('play.toggle', () => {
  it('offers Stop while the world from before Play is held', async () => {
    const toggle = COMMANDS.find((c) => c.id === 'play.toggle')!
    const title = toggle.title as (s: AppState) => string
    expect(title(state())).toBe('Play')
    expect(title(state({ mode: 'play' }))).toBe('Stop')
    const held = state({ playHeld: true })
    expect(title(held)).toBe('Stop')
    const stop = vi.fn(async () => 'back' as const)
    const play = vi.fn(async () => {})
    const uninstall = installServices({ stop, play } as unknown as EditorServices)
    await toggle.run(held)
    uninstall()
    expect(stop).toHaveBeenCalledOnce()
    expect(play).not.toHaveBeenCalled()
  })
})

describe('resolveKey', () => {
  const ready = state({ history: true, selected: true })

  it('takes Ctrl on Windows and Command on macOS', () => {
    expect(ran(press('z', { ctrlKey: true }), ready)).toBe('edit.undo')
    expect(ran(press('z', { metaKey: true }), ready, 'macos')).toBe('edit.undo')
    expect(ran(press('z', { ctrlKey: true }), ready, 'macos')).toBe('none')
    expect(ran(press('Z', { ctrlKey: true, shiftKey: true }), ready)).toBe('edit.redo')
  })

  it('says why a command is not available', () => {
    expect(resolveKey(press('z', { ctrlKey: true }), state(), COMMANDS, 'windows')).toEqual({
      kind: 'unavailable',
      reason: 'There is nothing to undo.',
    })
  })

  it('leaves a press that belongs to somebody else', () => {
    const save = press('s', { ctrlKey: true })
    const undo = press('z', { ctrlKey: true })
    expect(ran({ ...undo, defaultPrevented: true }, ready)).toBe('none')
    expect(ran({ ...undo, repeat: true }, ready)).toBe('held')
    expect(ran({ ...undo, inModal: true }, ready)).toBe('held')
    expect(ran({ ...undo, typing: true }, ready)).toBe('none')
    expect(ran({ ...save, typing: true }, ready)).toBe('file.save')
    const flying = state({ pictureHasKeys: true, selected: true })
    expect(ran(press('['), flying)).toBe('none')
    expect(ran(press('Escape'), flying)).toBe('none')
    expect(ran(save, flying)).toBe('file.save')
    expect(ran(press('['), ready)).toBe('view.left')
  })

  it('keeps the browser off its Mod shortcuts also when they do not run', () => {
    const save = press('s', { ctrlKey: true })
    for (const over of [{ repeat: true }, { inModal: true }, { inModal: true, typing: true }]) {
      expect(ran({ ...save, ...over }, ready), JSON.stringify(over)).toBe('held')
    }
    // Duplicate, from a text field.
    expect(ran(press('d', { ctrlKey: true, typing: true }), ready)).toBe('held')
    // Without Mod, or not a command's, the press is the browser's.
    expect(ran(press('Escape', { inModal: true }), ready)).toBe('none')
    expect(ran(press('[', { repeat: true }), ready)).toBe('none')
    expect(ran(press('q', { ctrlKey: true, repeat: true }), ready)).toBe('none')
    expect(ran({ ...save, repeat: true, defaultPrevented: true }, ready)).toBe('none')
  })

  it('leaves a text field its undo and clipboard', () => {
    for (const key of ['a', 'c', 'v', 'x', 'y', 'z', 'Z']) {
      const over = { ctrlKey: true, typing: true, shiftKey: key === 'Z' }
      expect(ran(press(key, over), ready), key).toBe('none')
      expect(ran(press(key, { ...over, repeat: true }), ready), key).toBe('none')
    }
  })

  it('holds a key by its position only when no command has its character', () => {
    const command = (id: string, shortcut: string): EditorCommand => ({
      id,
      title: id,
      group: 'View',
      shortcut,
      when: () => true,
      run: () => {},
    })
    const minus = press('-', { code: 'Digit6', repeat: true })
    const onDigit = command('six', 'Mod+6')
    const held = { ...minus, ctrlKey: true }
    expect(resolveKey(held, ready, [onDigit], 'windows').kind).toBe('held')
    expect(resolveKey(held, ready, [onDigit, command('minus', 'Mod+-')], 'windows').kind).toBe('held')
    expect(resolveKey(minus, ready, [onDigit, command('minus', '-')], 'windows').kind).toBe('none')
  })
})

describe('the object keys', () => {
  it('belong to every command on objects and to no other', () => {
    const ids = [...OBJECT_COMMANDS, ...HIDE_COMMANDS].map((c) => c.id)
    expect(ids).toEqual([
      'object.frame',
      'object.rename',
      'object.duplicate',
      'object.copy',
      'object.paste',
      'object.group',
      'object.topLevel',
      'object.delete',
      'select.all',
      'tool.move',
      'tool.rotate',
      'tool.scale',
      'camera.home',
      'camera.toggle',
      'prefab.apply',
      'prefab.revert',
      'prefab.unpack',
      'prefab.openBase',
      'object.hide',
      'view.showAll',
    ])
    const marked = [...COMMANDS, ...HIDE_COMMANDS].filter((c) => c.where === 'objects')
    expect(marked.map((c) => c.id)).toEqual(ids)
  })

  it('do nothing to objects from another part', () => {
    const ready = state({ selected: true })
    for (const [key, over] of [
      ['Delete', {}],
      ['F2', {}],
      ['d', { ctrlKey: true }],
      ['a', { ctrlKey: true }],
    ] as const) {
      // On the object list or the picture the press is the command's: it runs, or says why not.
      expect(['none', 'held'], key).not.toContain(ran(press(key, over), ready))
      expect(['none', 'held'], key).toContain(ran(press(key, { ...over, elsewhere: true }), ready))
    }
    // Text selected there is the browser's to copy and paste.
    expect(ran(press('c', { ctrlKey: true, elsewhere: true }), ready)).toBe('none')
    expect(ran(press('v', { ctrlKey: true, elsewhere: true }), ready)).toBe('none')
    // Save and Undo work from everywhere.
    expect(ran(press('s', { ctrlKey: true, elsewhere: true }), ready)).toBe('file.save')
  })
})
