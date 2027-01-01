// The row of open documents: activate, close, reorder by dragging, and a list when they do not fit.

import { useEffect, useLayoutEffect, useRef, useState, type PointerEvent } from 'react'
import { kindLabel } from '../assets.ts'
import { revealStore } from '../panels/assets/reveal.ts'
import { documentsStore, useDocuments, type DocumentTab } from '../store/documents.ts'
import { panelsStore } from '../store/panels.ts'
import { useDirty } from '../store/scene.ts'
import { ContextMenu, Icon, IconButton, Menu, Spinner, type MenuEntry } from '../ui/index.ts'
import { moveId, orderTabs, tabOrderStore, useTabOrder } from './tabOrder.ts'
import styles from './DocumentTabs.module.css'

const DRAG_AFTER_PX = 4

/** Each close asks for itself; a Cancel stops the rest. */
async function closeEach(ids: readonly string[]) {
  for (const id of ids) {
    if (!(await documentsStore.getState().closeTab(id))) return
  }
}

const closable = (tabs: readonly DocumentTab[]) => tabs.filter((t) => !t.kind.single).map((t) => t.id)

function showInAssets(tab: DocumentTab) {
  const panels = panelsStore.getState()
  panels.setBottomPanel('assets')
  if (panels.bottomHidden) panels.toggle('bottom')
  revealStore.setState({ file: tab.asset.file })
}

function menuOf(tab: DocumentTab, tabs: readonly DocumentTab[]): MenuEntry[] {
  const others = closable(tabs).filter((id) => id !== tab.id)
  return [
    {
      kind: 'item',
      label: 'Close',
      shortcut: 'Mod+W',
      disabledReason: tab.kind.single ? 'This tab stays open.' : undefined,
      run: () => void closeEach([tab.id]),
    },
    {
      kind: 'item',
      label: 'Close others',
      disabledReason: others.length === 0 ? 'There is no other tab to close.' : undefined,
      run: () => void closeEach(others),
    },
    {
      kind: 'item',
      label: 'Close all',
      disabledReason: closable(tabs).length === 0 ? 'There is no tab to close.' : undefined,
      run: () => void closeEach(closable(tabs)),
    },
    { kind: 'separator' },
    { kind: 'item', label: 'Show in Assets', icon: 'folder', run: () => showInAssets(tab) },
  ]
}

/** Follows a press on a tab: past 4 px the tab moves with the pointer, and Escape puts it back. */
function startDrag(event: PointerEvent, id: string, row: HTMLElement, done: (moved: boolean) => void) {
  const from = event.clientX
  const before = tabOrderStore.getState().order
  let moved = false

  const move = (e: globalThis.PointerEvent) => {
    if (!moved && Math.abs(e.clientX - from) <= DRAG_AFTER_PX) return
    moved = true
    const others = [...row.querySelectorAll<HTMLElement>('[data-tab]')].filter(
      (element) => element.dataset.tab !== id,
    )
    const to = others.filter((element) => {
      const box = element.getBoundingClientRect()
      return box.left + box.width / 2 < e.clientX
    }).length
    const ids = orderTabs(documentsStore.getState().tabs, tabOrderStore.getState().order).map((t) => t.id)
    tabOrderStore.setState({ order: moveId(ids, id, to) })
  }
  const end = () => {
    window.removeEventListener('pointermove', move)
    window.removeEventListener('pointerup', end)
    window.removeEventListener('pointercancel', cancel)
    window.removeEventListener('keydown', key, true)
    done(moved)
  }
  const cancel = () => {
    tabOrderStore.setState({ order: before })
    end()
  }
  const key = (e: KeyboardEvent) => {
    if (e.key !== 'Escape') return
    e.preventDefault()
    e.stopPropagation()
    cancel()
  }
  window.addEventListener('pointermove', move)
  window.addEventListener('pointerup', end)
  window.addEventListener('pointercancel', cancel)
  window.addEventListener('keydown', key, true)
}

function Tab({ tab, tabs, active }: { tab: DocumentTab; tabs: readonly DocumentTab[]; active: boolean }) {
  const dirty = useDirty()
  const dragged = useRef(false)
  const unsaved = tab.unsaved || (tab.kind.single === true && dirty)
  const { activate, closeTab } = documentsStore.getState()

  return (
    <ContextMenu items={menuOf(tab, tabs)}>
      <div
        role="tab"
        tabIndex={0}
        aria-selected={active}
        className={styles.tab}
        data-tab={tab.id}
        title={`${kindLabel(tab.asset.kind)}: ${tab.asset.file}`}
        onPointerDown={(event) => {
          if (event.button !== 0 || (event.target as Element).closest('button')) return
          dragged.current = false
          startDrag(event, tab.id, event.currentTarget.parentElement!, (moved) => {
            dragged.current = moved
          })
        }}
        onClick={() => {
          if (!dragged.current) activate(tab.id)
        }}
        onKeyDown={(event) => {
          if (event.target !== event.currentTarget) return
          if (event.key === 'Enter' || event.key === ' ') {
            event.preventDefault()
            activate(tab.id)
          }
        }}
        // A middle press would otherwise start the page's scroll mode.
        onMouseDown={(event) => event.button === 1 && event.preventDefault()}
        onAuxClick={(event) => {
          if (event.button === 1 && !tab.kind.single) void closeTab(tab.id)
        }}
      >
        {tab.status === 'loading' ? (
          <Spinner label={`Opening ${tab.title}`} />
        ) : (
          <Icon name={tab.status === 'failed' ? 'warning' : tab.kind.icon} />
        )}
        <span className={styles.name}>{tab.title}</span>
        {unsaved && <span className={styles.dot} role="img" aria-label="Unsaved changes" />}
        {!tab.kind.single && (
          <button
            type="button"
            className={styles.close}
            aria-label={`Close ${tab.title}`}
            onClick={(event) => {
              event.stopPropagation()
              void closeTab(tab.id)
            }}
          >
            <Icon name="close" size={12} />
          </button>
        )}
      </div>
    </ContextMenu>
  )
}

export function DocumentTabs() {
  const documents = useDocuments((s) => s.tabs)
  const activeId = useDocuments((s) => s.activeId)
  const tabs = orderTabs(documents, useTabOrder())
  const row = useRef<HTMLDivElement>(null)
  const [overflows, setOverflows] = useState(false)

  useLayoutEffect(() => {
    const element = row.current!
    const measure = () => setOverflows(element.scrollWidth > element.clientWidth + 1)
    measure()
    if (typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(measure)
    observer.observe(element)
    return () => observer.disconnect()
  }, [documents])

  useEffect(() => {
    const active = row.current?.querySelector('[aria-selected="true"]')
    active?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' })
  }, [activeId, overflows])

  return (
    <div className={styles.bar}>
      <div
        ref={row}
        className={styles.row}
        role="tablist"
        aria-label="Open documents"
        onWheel={(event) => {
          event.currentTarget.scrollLeft += event.deltaY
        }}
      >
        {tabs.map((tab) => (
          <Tab key={tab.id} tab={tab} tabs={tabs} active={tab.id === activeId} />
        ))}
      </div>
      {overflows && (
        <Menu
          align="end"
          items={tabs.map((tab) => ({
            kind: 'item',
            label: tab.title,
            icon: tab.id === activeId ? 'check' : tab.kind.icon,
            run: () => documentsStore.getState().activate(tab.id),
          }))}
          trigger={<IconButton icon="chevron-down" label="All tabs" className={styles.all} />}
        />
      )}
    </div>
  )
}
