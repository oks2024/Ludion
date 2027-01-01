// The object list of the left column: a tree of everything in the scene.

import { useVirtualizer, defaultRangeExtractor } from '@tanstack/react-virtual'
import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type MouseEvent,
} from 'react'
import { entityKey, type HierarchyRow } from '../../editor/hierarchy'
import { inheritedFrom } from '../../editor/scene-base'
import { runCommand } from '../commands/dispatch.ts'
import { OBJECT_COMMANDS } from '../commands/object.ts'
import type { AssetRef } from '../assets.ts'
import { getAppState, watchAppState } from '../store/appState.ts'
import { useProject } from '../store/project.ts'
import { useScene } from '../store/scene.ts'
import { selectionStore, useSelection } from '../store/selection.ts'
import { useSession } from '../store/session.ts'
import { Button } from '../ui/Button.tsx'
import { ContextMenu } from '../ui/ContextMenu.tsx'
import { cx } from '../ui/cx.ts'
import { Menu } from '../ui/Menu.tsx'
import type { MenuEntry } from '../ui/menuModel.ts'
import { SearchBox } from '../ui/SearchBox.tsx'
import { currentPlatform } from '../ui/shortcut.ts'
import { windowServices } from '../windowServices.ts'
import { hiddenRows, hide, show, useHidden } from './hidden.ts'
import { fold, listStore, openFolds, setFolds, useList } from './listState.ts'
import { addMenu, objectMenu } from './menus.ts'
import { runObjectOp } from './objectOps.ts'
import { objectsStore, useObjects } from './objectsStore.ts'
import { PLAIN } from './objectType.ts'
import { ObjectRow, ROW_HEIGHT } from './ObjectRow.tsx'
import styles from './ObjectList.module.css'
import {
  foldsOver,
  keyAction,
  rangeBetween,
  visibleRows,
  type ListRow,
} from './tree.ts'
import { useRowDrag } from './useRowDrag.ts'

const NOTHING: ReadonlySet<string> = new Set()

const renameCommand = OBJECT_COMMANDS.find((c) => c.id === 'object.rename')!
const openBaseCommand = OBJECT_COMMANDS.find((c) => c.id === 'prefab.openBase')!

/** Keys the window's commands keep while the list has the focus. */
const COMMAND_LETTERS = /^[efgrw]$/i

const fileName = (path: string) => path.split('/').pop() ?? path

const fieldName = (pointer: string) => pointer.split('/').filter(Boolean).join(' › ')

export function ObjectList() {
  const open = useSession((s) => s.client !== null)
  useCopyGuard()
  return open ? <Tree /> : null
}

/** Text selected on the page is copied by the browser, not taken by the shortcut. */
function useCopyGuard(): void {
  useEffect(() => {
    const guard = (event: globalThis.KeyboardEvent) => {
      const copies = (event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'c'
      if (copies && (window.getSelection()?.toString() ?? '') !== '') {
        event.stopImmediatePropagation()
      }
    }
    window.addEventListener('keydown', guard, true)
    return () => window.removeEventListener('keydown', guard, true)
  }, [])
}

function Tree() {
  const rows = useObjects((s) => s.rows)
  const types = useObjects((s) => s.types)
  const overrides = useObjects((s) => s.overrides)
  const loaded = useObjects((s) => s.loaded)
  const projectDir = useProject((s) => s.projectDir())
  const collapsed = useList((s) => s.collapsed)
  const query = useList((s) => s.query)
  const active = useList((s) => s.active)
  const renaming = useList((s) => s.renaming)
  const base = useScene((s) => s.base)
  const primary = useSelection((s) => s.ids.at(-1))
  const hiddenKeys = useHidden((s) => s.keys)
  const canHide = useHidden((s) => s.send !== null)

  const scene = useScene((s) => s.work.savePath)
  const epoch = useScene((s) => s.epoch)
  const rowsEpoch = useObjects((s) => s.epoch)
  const rowsProject = useObjects((s) => s.projectDir)
  useLayoutEffect(() => {
    if (rows.length === 0 || rowsEpoch !== epoch || rowsProject !== projectDir) return
    openFolds({ projectDir, scene, epoch }, rows)
  }, [rows, rowsEpoch, rowsProject, projectDir, scene, epoch])

  const visible = useMemo(
    () => visibleRows(rows, { collapsed: collapsed ?? NOTHING, query, overrides }),
    [rows, collapsed, query, overrides],
  )
  const greyed = useMemo(() => hiddenRows(rows, hiddenKeys), [rows, hiddenKeys])

  const scroller = useRef<HTMLDivElement>(null)
  const id = useId()
  const renamingAt = renaming === null ? -1 : visible.findIndex((row) => row.key === renaming)
  const virtual = useVirtualizer({
    count: visible.length,
    getScrollElement: () => scroller.current,
    estimateSize: () => ROW_HEIGHT,
    getItemKey: (index) => visible[index]!.key,
    overscan: 8,
    // A name being typed stays mounted, wherever the list is scrolled to.
    rangeExtractor: (range) => {
      const indexes = defaultRangeExtractor(range)
      if (renamingAt < 0 || indexes.includes(renamingAt)) return indexes
      return [...indexes, renamingAt].sort((a, b) => a - b)
    },
  })
  const { drag, start, dragged } = useRowDrag(scroller, visible)

  // A selection made elsewhere is shown once: when it changes, or when its row first appears.
  const seen = useRef<string | null>(null)
  const toShow = useRef<string | null>(null)
  useLayoutEffect(() => {
    const key = primary === undefined ? null : entityKey(primary)
    if (seen.current !== key) {
      seen.current = key
      toShow.current = key
    }
    if (toShow.current === null || primary === undefined || collapsed === null) return
    if (!rows.some((r) => entityKey(r.entity) === toShow.current)) return
    const shut = foldsOver(rows, primary).filter((k) => collapsed.has(k))
    if (shut.length > 0) {
      setFolds(new Set([...collapsed].filter((k) => !shut.includes(k))))
      return
    }
    const index = visible.findIndex((row) => entityKey(row.entity) === toShow.current)
    toShow.current = null
    if (index < 0) return
    listStore.setState({ active: visible[index]!.key, anchor: visible[index]!.key })
    virtual.scrollToIndex(index)
  }, [primary, rows, visible, collapsed, virtual])

  // A name is typed into its row, so the row is brought out, or the rename is given up.
  useLayoutEffect(() => {
    if (renaming === null || collapsed === null || !loaded) return
    const row = rows.find((r) => entityKey(r.entity) === renaming)
    const shut = row === undefined ? [] : foldsOver(rows, row.entity).filter((k) => collapsed.has(k))
    if (shut.length > 0) {
      setFolds(new Set([...collapsed].filter((k) => !shut.includes(k))))
    } else if (renamingAt < 0) {
      listStore.setState({ renaming: null })
    }
  }, [renaming, renamingAt, rows, collapsed, loaded])

  useEffect(() => {
    if (renamingAt >= 0) virtual.scrollToIndex(renamingAt)
  }, [renamingAt, virtual])

  /** A choice made in the list needs no scrolling to. */
  const choose = (row: ListRow, how: { toggle?: boolean; range?: boolean }) => {
    const selection = selectionStore.getState()
    const { anchor } = listStore.getState()
    if (how.range) {
      selection.select(rangeBetween(visible, anchor ?? row.key, row.key))
    } else if (how.toggle) {
      selection.toggle(row.entity)
    } else {
      selection.select([row.entity])
    }
    listStore.setState({ active: row.key, ...(!how.range && { anchor: row.key }) })
    const now = selectionStore.getState().ids.at(-1)
    seen.current = now === undefined ? null : entityKey(now)
    toShow.current = null
  }

  const rowAt = (target: EventTarget): ListRow | undefined => {
    const key = (target as Element).closest<HTMLElement>('[data-key]')?.dataset.key
    return key === undefined ? undefined : visible.find((row) => row.key === key)
  }
  const within = (target: EventTarget, selector: string) =>
    (target as Element).closest(selector) !== null

  const toggles = (event: { ctrlKey: boolean; metaKey: boolean }) =>
    currentPlatform() === 'macos' ? event.metaKey : event.ctrlKey

  const onClick = (event: MouseEvent) => {
    const row = rowAt(event.target)
    if (row === undefined || within(event.target, 'input') || dragged.current) return
    if (within(event.target, '[data-fold]')) {
      if (query === '') fold(row.key, row.open)
    } else if (within(event.target, '[data-eye]')) {
      void (greyed.has(entityKey(row.entity)) ? show([row.entity]) : hide([row.entity]))
    } else {
      choose(row, { toggle: toggles(event), range: event.shiftKey })
    }
  }

  const onKeyDown = (event: KeyboardEvent) => {
    if (event.target !== event.currentTarget || event.altKey) return
    const index = visible.findIndex((row) => row.key === active)
    const row = visible[index]
    const mod = toggles(event)
    if (event.key === ' ' || event.key === 'Enter') {
      if (row === undefined) return
      event.preventDefault()
      choose(row, { toggle: mod })
      return
    }
    const arrow = event.key === 'ArrowUp' || event.key === 'ArrowDown'
    if ((mod && !arrow) || COMMAND_LETTERS.test(event.key)) return
    const page = Math.max(1, Math.floor(event.currentTarget.clientHeight / ROW_HEIGHT) - 1)
    const action = keyAction(event.key, visible, index, page)
    if (action.kind === 'none') return
    event.preventDefault()
    if (action.kind !== 'move') {
      if (query === '') fold(action.key, action.kind === 'fold')
      return
    }
    const next = visible[action.index]!
    if (mod) listStore.setState({ active: next.key })
    else choose(next, { range: event.shiftKey && event.key.length > 1 })
    virtual.scrollToIndex(action.index)
  }

  const renamed = useCallback((name: string | null) => {
    const { renaming } = listStore.getState()
    if (renaming === null) return
    listStore.setState({ renaming: null })
    scroller.current?.focus()
    // The object the rename started on, whatever is selected by now.
    const row = objectsStore.getState().rows.find((r) => entityKey(r.entity) === renaming)
    if (name !== null && row !== undefined) {
      void runObjectOp((ops) => ops.rename(row.entity, name))
    }
  }, [])

  const [menu, watchMenu] = useOpenMenu(objectMenu)
  const empty =
    loaded && rows.length === 0
      ? 'This scene is empty. Add an object to start.'
      : query !== '' && visible.length === 0
        ? 'No object matches.'
        : null
  const items = virtual.getVirtualItems()

  return (
    <section
      className={cx(styles.panel, drag !== null && styles.dragging)}
      aria-label="Hierarchy"
      data-object-keys
    >
      <header className={styles.head}>
        <h2 className={styles.title}>Hierarchy</h2>
        <AddButton />
      </header>
      <SearchBox
        className={styles.search}
        label="Find an object"
        value={query}
        onChange={(next) => listStore.setState({ query: next })}
        onKeyDown={(event) => {
          if (event.key !== 'ArrowDown') return
          event.preventDefault()
          scroller.current?.focus()
        }}
      />
      {base !== null && (
        <div className={styles.base}>
          <span>Built on {fileName(base.base)}</span>
          <Button
            variant="ghost"
            size="small"
            onClick={() => void runCommand(openBaseCommand)}
          >
            Open
          </Button>
        </div>
      )}
      <ContextMenu items={menu} onOpenChange={watchMenu}>
        <div
          ref={scroller}
          className={styles.scroller}
          role="tree"
          tabIndex={0}
          aria-label="Objects"
          aria-multiselectable="true"
          aria-activedescendant={
            items.some((item) => visible[item.index]?.key === active)
              ? `${id}-${active}`
              : undefined
          }
          data-drop={drag?.drop.kind === 'top' ? 'top' : undefined}
          onClick={onClick}
          onDoubleClick={(event) => {
            const row = rowAt(event.target)
            if (row === undefined || within(event.target, '[data-fold], [data-eye], input')) return
            if (renameCommand.when(getAppState())) void runCommand(renameCommand)
          }}
          onPointerDown={(event) => {
            const row = rowAt(event.target)
            if (row !== undefined && !within(event.target, '[data-fold], [data-eye], input')) {
              start(event, row)
            }
          }}
          onContextMenuCapture={(event) => {
            const row = rowAt(event.target)
            if (row === undefined) return
            if (!selectionStore.getState().keys.has(entityKey(row.entity))) choose(row, {})
            else listStore.setState({ active: row.key })
          }}
          onKeyDown={onKeyDown}
        >
          {empty !== null && <p className={styles.empty}>{empty}</p>}
          <div className={styles.space} style={{ height: virtual.getTotalSize() }}>
            {items.map((item) => {
              const row = visible[item.index]!
              const key = entityKey(row.entity)
              const layer = inheritedFrom(base, row.entity)
              const drop = drag?.drop
              const status = row.instance?.status
              const type = row.instance ? undefined : (types.get(key) ?? PLAIN)
              return (
                <ObjectRow
                  key={row.key}
                  id={`${id}-${row.key}`}
                  rowKey={row.key}
                  index={row.entity.index}
                  generation={row.entity.generation}
                  top={item.start}
                  depth={row.depth}
                  name={row.name}
                  icon={type?.icon ?? 'prefab'}
                  title={
                    layer !== null
                      ? `From ${fileName(layer)}. Edit it there.`
                      : row.instance?.source
                  }
                  children_={row.children}
                  open={row.open}
                  active={row.key === active}
                  renaming={row.key === renaming}
                  parts={row.instance?.parts}
                  warning={warningOf(row, rows)}
                  removed={
                    status && status.removed.length > 0
                      ? `Removed parts: ${status.removed.join(', ')}`
                      : undefined
                  }
                  moved={status?.placementDiffers}
                  changed={
                    row.overridden
                      ? `Changed from the prefab: ${(overrides.parts.get(key) ?? []).map(fieldName).join(', ')}`
                      : undefined
                  }
                  inherited={layer !== null}
                  drop={
                    drop && (drop.kind === 'on' || drop.kind === 'refused') && drop.key === row.key
                      ? drop.kind
                      : undefined
                  }
                  hidden={greyed.get(key)}
                  canHide={canHide}
                  onRenamed={renamed}
                />
              )
            })}
          </div>
        </div>
      </ContextMenu>
      <Foot total={rows.length} />
      {drag !== null && (
        <div className={styles.ghost} style={{ left: drag.x + 12, top: drag.y + 12 }}>
          <span>{drag.label}</span>
          {drag.drop.kind === 'refused' && (
            <span className={styles.reason}>{drag.drop.reason}</span>
          )}
        </div>
      )}
    </section>
  )
}

function warningOf(row: ListRow, rows: readonly HierarchyRow[]): string | undefined {
  if (row.dangling && rows.length > 0) {
    return 'Its parent is missing. Move it to the top level before saving.'
  }
  if (row.cyclic) return 'Its parents form a loop. Move it to the top level.'
  return row.instance?.status?.diagnostic?.message
}

/** The entries of a menu, made again with each change of the state while it is open. */
function useOpenMenu(
  build: () => MenuEntry[],
): [MenuEntry[], (open: boolean) => void] {
  const [open, setOpen] = useState(false)
  // Kept while the menu closes, so that it does not empty in front of the eye.
  const [items, setItems] = useState<MenuEntry[]>([])
  useEffect(() => {
    if (!open) return
    const update = () => setItems(build())
    update()
    return watchAppState(update)
  }, [open, build])
  return [items, setOpen]
}

function AddButton() {
  const [assets, setAssets] = useState<readonly AssetRef[]>([])
  const build = useCallback(() => addMenu(assets), [assets])
  const [items, watchMenu] = useOpenMenu(build)
  const asked = useRef(0)
  return (
    <Menu
      align="end"
      items={items}
      onOpenChange={(open) => {
        watchMenu(open)
        if (!open) return
        const run = ++asked.current
        setAssets([])
        void windowServices()
          .listAssets()
          .then((found) => {
            if (asked.current === run) setAssets(found)
          })
          .catch(() => {})
      }}
      trigger={
        <Button size="small" icon="plus">
          Add
        </Button>
      }
    />
  )
}

function Foot({ total }: { total: number }) {
  const selected = useSelection((s) => s.ids.length)
  return (
    <footer className={styles.foot}>
      {selected > 1 ? `${selected} selected` : `${total} ${total === 1 ? 'object' : 'objects'}`}
    </footer>
  )
}
