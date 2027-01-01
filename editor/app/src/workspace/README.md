# The editor window

Everything the window shows is here. Each part is one contract and one list file: write the part,
add it to its list, done. There is no registration by import.

## Map

| Path | Holds |
|---|---|
| `store/` | The state, one store per file, usable outside React. `appState.ts` is all of them at once |
| `services.ts` | What talks to the engine, and the one edit lock's `edit`, behind `EditorServices` |
| `assets.ts` | `AssetRef`, a file of the project, and the plain name of each kind |
| `documents/` | What a viewer implements, the list of viewers, a document over one text file |
| `panels/`, `inspector/`, `world/` | Bottom panels, Inspector sections, World tab sections |
| `commands/` | Menu, palette and keyboard actions |
| `Slot.tsx` | Loads a part and keeps its failure inside it |
| `ui/` | The controls: use them, not plain HTML |
| `example/` | One working part of each sort. `example.test.tsx` walks a document from open to close |

## I want to add a viewer

A viewer is a `DocumentKind` (small, always loaded) whose `load` brings a `DocumentModule`. Add the
kind to `DOCUMENT_KINDS` in `documents/kinds.ts`, with `load: () => import('./sprite/module')`.

<!-- from example/noteDocument.tsx -->
```tsx
export function createNoteKind(files: NoteFiles = {}): DocumentKind {
  return {
    id: 'note',
    label: 'Note',
    icon: 'code',
    opens: { kinds: ['note'] },
    load: async () => noteModule(files),
  }
}
```

The module makes one model per open tab and draws it. The model is a plain object that holds all
that must survive: the file, the undo history, the playhead, the selection. A hidden tab is
unmounted; its model stays until the tab closes. `setShown` says when to stop polls and clocks.

<!-- from example/noteDocument.tsx -->
```tsx
function noteModule({ io, drafts }: NoteFiles): DocumentModule<NoteModel> {
  return {
    createModel: (asset, host) => {
      // The history lives in the model, so that it outlives the viewer.
      const past: string[] = []
      const future: string[] = []
      const tell = () =>
        host.setHistory({
          undo: past.length > 0 ? 'Typing' : null,
          redo: future.length > 0 ? 'Typing' : null,
        })
      const file = createFileModel<string>({
        path: `${projectStore.getState().projectDir()}/${asset.file}`,
        host,
        parse: (text) => text,
        source: (text) => text,
        io,
        drafts,
        // The history was made over another text: undoing into it would drop the new one.
        onReplaced: () => {
          past.length = 0
          future.length = 0
          tell()
        },
      })
      /** Whether the file took the change: it refuses one over a text it cannot read. */
      const change = (next: string): string | null => {
        const before = file.getSnapshot().doc
        file.edit(next)
        return file.getSnapshot().doc === next ? before : null
      }
      const move = (from: string[], to: string[]) => {
        const next = from.at(-1)
        const before = next === undefined ? null : change(next)
        if (before === null) return
        from.pop()
        to.push(before)
        tell()
      }
      return {
        ...file,
        edit: (next) => {
          const before = change(next)
          if (before === null) return
          past.push(before)
          future.length = 0
          tell()
        },
        undo: () => move(past, future),
        redo: () => move(future, past),
      }
    },
    Main: NoteMain,
  }
}
```

`Main` gets the model and reads it with `useSyncExternalStore(model.watch, model.getSnapshot)`.

A `single` kind has one tab, which another asset takes over. `beforeOpen` runs before that, and may
run although the person then keeps the old tab: nothing in it may throw work away.

For a text file, build the model on `createFileModel` (`documents/fileModel.ts`): it reads, notices
changes made outside, marks the tab, and writes **only when the person saves**. `edit(next)` changes
the document in memory. Never write the file on a timer, on hide, on close or on exit. The snapshot
says what to show:

- `restored`: the document was opened with edits that were never saved.
- `phase === 'conflict'`: the file changed outside; offer `reload` and `keepMine`.
- `deleted`: the file is gone from the disk; offer `keepMine`, after which a save writes it again.

`onReplaced` says that the disk replaced the document (an outside change, Reload, Discard): clear
your own undo history there. `afterWrite` starts once the file is written and is not waited for.

For undo, give the model `undo` and `redo` and call `host.setHistory({ undo, redo })` with the
labels whenever they change (null: nothing). The Edit commands then act on the document while its
tab is in front, in Play too.

A model without `createFileModel` calls `host.setUnsaved(true, how)` from the first edit, so that
every exit asks, and `host.setUnsaved(false)` once it is saved. `how` is the function that throws
the edits away, or `{ listedAs: key }` when `unsavedList` has them already. A tab that edits several
things marks each as a `part`, the third argument (`createFileModel` takes it as an option).

A save without an answer for 10 seconds is given up, and the person can try again. A `dispose`
that takes more than 2 seconds is reported and left behind. A given-up write can still land:
your `save` must not let an older write land after a newer one (`createFileModel` queues them).

## I want to add a bottom panel

Add a `PanelDef` to `PANELS` in `panels/panels.ts`. The component takes no props: it reads the
stores. `useBadge` is a hook. Only the panel in front is mounted, so what must survive lives
outside React.

<!-- from example/notePanel.tsx -->
```tsx
export const notePanel: PanelDef = {
  id: 'unsaved',
  title: 'Not saved yet',
  icon: 'warning',
  load: async () => ({ default: NotePanel }),
  useBadge: () => useSyncExternalStore(watchUnsaved, entries).length || null,
}
```

## I want to add an Inspector section

Add an `InspectorSection` to `INSPECTOR_SECTIONS` in `inspector/sections.ts`. `component` names what
it edits (`null`: the whole object), `replaces` hides that component's standard form. A section
never writes to the engine: it calls `edit.preview` while a value is dragged or typed, then
`edit.commit` once, or `edit.cancel` to give it up, so that undo and editing several objects work.

`value` is the primary object's, `values` each object's own, in the order of `target.entities`.
`preview` and `commit` give every object the same value. Where the objects differ inside the edited
part (one axis of a vector, an optional part one of them lacks), that overwrites the rest: use
`previewEach` and `commitEach` with one value per object, `undefined` to leave one alone.

<!-- from example/noteSection.tsx -->
```tsx
function NoteSection({ value, mixed, edit }: SectionProps) {
  const text = (value as { text?: string } | undefined)?.text ?? ''
  /** What is being typed; null when nothing is. A ref, because blur can follow Escape at once. */
  const typed = useRef<string | null>(null)
  const [draft, setDraft] = useState<string | null>(null)
  const show = (next: string | null) => {
    typed.current = next
    setDraft(next)
  }
  const commit = () => {
    if (typed.current === null) return
    edit.commit('/text', typed.current)
    show(null)
  }
  return (
    <input
      aria-label="Note text"
      value={draft ?? (mixed.has('/text') ? '' : text)}
      placeholder={mixed.has('/text') ? 'Several values' : undefined}
      onChange={(event) => {
        show(event.target.value)
        edit.preview('/text', event.target.value)
      }}
      onBlur={commit}
      onKeyDown={(event) => {
        if (event.key === 'Enter') commit()
        if (event.key === 'Escape' && typed.current !== null) {
          show(null)
          edit.cancel()
        }
      }}
    />
  )
}

export const noteSection: InspectorSection = {
  id: 'note',
  title: 'Note',
  icon: 'code',
  order: 100,
  component: 'Note',
  replaces: true,
  load: async () => ({ default: NoteSection }),
}
```

The host mounts a section anew for every target, with `sectionKey(target, component)` and the
section's id as its React key, so a value typed for one object cannot reach another. Its `edit`
belongs to that target, and the host cancels an open preview when the section unmounts.

A World tab section is the same with the same props: add a `WorldSection` to `WORLD_SECTIONS` in
`world/sections.ts`. Its `compare.neutral` gives the fields that switch the effect off; a comparison
never removes the component.

## I want to add a command

Add an `EditorCommand` to the file of its group in `commands/` (`commands.ts` joins them). Give a
`reason` for every state in which `when` is false. Two commands may share a shortcut only when they
are never available together; `commands.test.ts` checks it. Buttons show a command with
`useCommand(id)`.

<!-- from example/noteCommand.ts -->
```ts
export const noteCommand: EditorCommand = {
  id: 'note.count',
  title: 'Count selected objects',
  group: 'Tools',
  shortcut: 'Mod+Shift+K',
  when: (s) => s.selection.ids.length > 0,
  reason: () => 'Select an object first.',
  run: (s) => {
    services().report({ code: null, message: `${s.selection.ids.length} selected`, help: null })
  },
}
```

## Who may call what

- `scene.dispatch` belongs to the shell's controller, because Play must hear of each edit. Everybody
  else calls `services().markEdited()` or `services().record(entries)`.
- `session.setMode` is the one writer of `mode`.
- A change that takes several calls runs in `services().edit(run)`: one at a time, and undo, redo,
  Save, Play and leaving wait for it. Every call inside goes through `answered`
  (`store/answered.ts`), and `run` calls neither `edit` nor one of those.
- Reach the engine through `services()`. A store holds state and synchronous actions only.
- Ask with `services().choose`, report a problem with `services().report`. Text on screen is plain
  English and says what to do next.
- Unsaved work has one list, `unsavedList` (`shell/unsaved.ts`): every exit reads it.

## Traps

- Tests outside this folder scan all of `src/`. A store is watched with `watch(store, fn)`
  (`store/watch.ts`), and `unsavedList` with `unsavedList.subscribe.bind(unsavedList)`: a direct
  member call of `subscribe` fails the stream-subscription gate.
- Read and write JSON with `parseWire` and `stringifyWire` (`protocol/wireJson.ts`).
- Never write a scene-save or component-set command literal, a cast to `Command`, or a protocol
  client that skips the edit gate.
- Browser storage goes through `store/storage.ts`: tests run without it.
- No enums and no constructor parameter properties (`erasableSyntaxOnly`).
