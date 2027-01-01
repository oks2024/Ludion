// The start screen: recent projects, open a folder, new project. It takes props only, so that
// either editor window can host it.

import { open as openFolderDialog } from '@tauri-apps/plugin-dialog'
import { useCallback, useEffect, useRef, useState, type FormEvent } from 'react'
import {
  Button,
  currentPlatform,
  Dialog,
  EmptyState,
  isTyping,
  matchesShortcut,
  Spinner,
} from '../../workspace/ui/index.ts'
import { nextCard } from '../../workspace/ui/listKeys.ts'
import { isPopupOpen } from '../../workspace/ui/openPopup.ts'
import { BuildNote } from './BuildNote.tsx'
import { Details } from './Details.tsx'
import { FolderProblem } from './FolderProblem.tsx'
import { inspectFolder, type FolderReport, type MadeProject, type RecentProject } from './host.ts'
import { buildNote, pastedFolder, placeText } from './model.ts'
import { NewProject } from './NewProject.tsx'
import { ProjectCard } from './ProjectCard.tsx'
import { useReadiness } from './useReadiness.ts'
import { useRecents } from './useRecents.ts'
import { useRemoval } from './useRemoval.ts'
import styles from './StartScreen.module.css'

export interface StartScreenProps {
  /** Opens a folder already found to be a project. Rejects with a text to show. */
  open(dir: string): Promise<void>
  /** A folder to answer for at once: a launch argument that is not a project. */
  folder?: string
}

interface Failure {
  title: string
  text?: string
  details: string
}

type Problem = Exclude<FolderReport, { kind: 'project' }>

function reasonText(reason: unknown): string {
  return reason instanceof Error ? reason.message : String(reason)
}

const NOT_A_PATH = 'That is not a folder path. Paste the whole path of one folder.'

export function StartScreen({ open, folder }: StartScreenProps) {
  const { list, notices, dismiss, error, answers, answer, accept, reload } = useRecents()
  const [failure, setFailure] = useState<Failure | null>(null)
  const removalFailed = useCallback(
    (details: string) =>
      setFailure({ title: 'The project could not be removed from this list.', details }),
    [],
  )
  const removal = useRemoval(accept, removalFailed)
  const note = buildNote(useReadiness())
  const [problem, setProblem] = useState<Problem | null>(null)
  const [opening, setOpening] = useState<string | null>(null)
  const [making, setMaking] = useState<{ place?: string } | null>(null)
  const [warned, setWarned] = useState<MadeProject | null>(null)
  const [path, setPath] = useState('')
  const [hint, setHint] = useState<string | null>(null)
  const [active, setActive] = useState(0)
  const [offers, setOffers] = useState<string | null>(null)
  const busy = useRef(false)
  const picking = useRef(false)
  const alive = useRef(true)
  const grid = useRef<HTMLUListElement>(null)
  const field = useRef<HTMLInputElement>(null)
  const wantCard = useRef<number | null>(folder === undefined ? 0 : null)

  const cards = (list?.projects ?? []).filter((project) => !removal.hidden(project.path))
  const current = Math.min(active, Math.max(0, cards.length - 1))

  useEffect(() => {
    alive.current = true
    return () => {
      alive.current = false
    }
  }, [])

  const cardButtons = () => [...(grid.current?.querySelectorAll<HTMLElement>('[data-card]') ?? [])]

  useEffect(() => {
    if (wantCard.current === null) return
    const buttons = cardButtons()
    if (buttons.length === 0) {
      // A list that turns out empty asks for no card later.
      if (list && !problem) wantCard.current = null
      return
    }
    // A list that answers late takes the focus from nothing else.
    const focused = document.activeElement
    if (focused === null || focused === document.body) {
      buttons[Math.min(wantCard.current, buttons.length - 1)].focus()
    }
    wantCard.current = null
  })

  /** Asks about a folder and opens it when it is a project; else says what it is. */
  const check = async (dir: string, from?: 'card' | 'made') => {
    const made = from === 'made'
    if (busy.current) return
    busy.current = true
    setOpening(dir)
    setFailure(null)
    setHint(null)
    setOffers(null)
    const failed = (reason: unknown) => {
      if (!alive.current) return
      setProblem(null)
      setFailure(
        made
          ? {
              title: 'The project was made, but it could not be opened.',
              text: `It is in ${dir}`,
              details: reasonText(reason),
            }
          : {
              title: 'The project could not be opened.',
              text: reasonText(reason).split('\n')[0],
              details: reasonText(reason),
            },
      )
    }
    try {
      const report = await inspectFolder(dir)
      if (!alive.current) return
      answer(dir, { report })
      if (report.kind === 'project') {
        removal.restore(dir)
        removal.restore(report.dir)
        // A forget of this folder under another spelling must not follow the opening.
        await removal.settle()
        if (!alive.current) return
        await open(report.dir)
      } else if (report.kind === 'missing' && from === 'card') {
        setOffers(dir)
      } else {
        setProblem(report)
      }
    } catch (reason) {
      failed(reason)
    } finally {
      busy.current = false
      if (alive.current) {
        setOpening(null)
        if (made) void reload()
      }
    }
  }

  useEffect(() => {
    if (folder !== undefined) void check(folder)
    // Only a new folder asks again.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [folder])

  const pick = async () => {
    if (busy.current || picking.current) return
    picking.current = true
    try {
      const beside = cards[0]?.path.replace(/[\\/][^\\/]*$/, '')
      const chosen = await openFolderDialog({
        directory: true,
        multiple: false,
        defaultPath: problem?.dir ?? beside,
      })
      if (typeof chosen === 'string' && alive.current) await check(chosen)
    } catch (reason) {
      setFailure({ title: 'The folder window could not be opened.', details: reasonText(reason) })
    } finally {
      picking.current = false
    }
  }

  const newProject = (place?: string) => {
    if (!busy.current) setMaking({ place })
  }

  const made = (result: MadeProject) => {
    setMaking(null)
    setProblem(null)
    if (result.warning) setWarned(result)
    else void check(result.dir, 'made')
  }

  const openWarned = () => {
    const dir = warned!.dir
    setWarned(null)
    void check(dir, 'made')
  }

  const back = () => {
    setProblem(null)
    wantCard.current = current
  }

  const remove = (index: number) => {
    if (busy.current || !cards[index]) return
    removal.remove(cards[index])
    const next = Math.max(0, Math.min(index, cards.length - 2))
    setActive(next)
    // After a menu has given the focus back to the card that is gone.
    setTimeout(() => cardButtons()[next]?.focus(), 0)
  }

  const copy = (project: RecentProject) => {
    navigator.clipboard.writeText(project.path).catch((reason) => {
      setFailure({ title: 'The folder could not be copied.', details: reasonText(reason) })
    })
  }

  const submitPath = (text: string) => {
    const dir = pastedFolder(text)
    if (dir === null) setHint(text.trim() === '' ? 'Paste a folder first.' : NOT_A_PATH)
    else void check(dir)
  }

  const onSubmit = (event: FormEvent) => {
    event.preventDefault()
    submitPath(path)
  }

  /** True while a dialog or a menu lies over the screen, its own or the window's. */
  const covered = () => making !== null || warned !== null || isPopupOpen(document)

  const onKeyDown = (event: KeyboardEvent) => {
    if (event.defaultPrevented || covered()) return
    const take = (run: () => void) => {
      event.preventDefault()
      if (!event.repeat) run()
    }
    if (matchesShortcut(event, 'Mod+O')) return take(() => void pick())
    if (matchesShortcut(event, 'Mod+N')) return take(() => newProject())
    if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return
    if (problem) {
      if (event.key === 'Escape') take(back)
      return
    }
    if (isTyping(event.target)) return
    const target = event.target as Element
    const buttons = cardButtons()
    const slot = target.closest?.('[data-slot]')
    const index = cards.findIndex((card) => card.path === slot?.getAttribute('data-slot'))
    const onCard = target.hasAttribute?.('data-card')
    if (index >= 0) {
      const removes =
        event.key === 'Delete' || (currentPlatform() === 'macos' && event.key === 'Backspace')
      if (removes) return take(() => remove(index))
      if (onCard && event.key === 'Enter') return take(() => void check(cards[index].path, 'card'))
    }
    if (!onCard && target !== document.body) return
    const columns = grid.current
      ? getComputedStyle(grid.current).gridTemplateColumns.split(' ').length
      : 1
    const next = nextCard(event.key, onCard ? index : -1, buttons.length, columns, 3)
    if (next === null) return
    event.preventDefault()
    buttons[next].focus()
    buttons[next].scrollIntoView?.({ block: 'nearest' })
  }

  const onPaste = (event: ClipboardEvent) => {
    if (covered() || isTyping(event.target)) return
    const text = event.clipboardData?.getData('text') ?? ''
    if (text.trim() === '') return
    event.preventDefault()
    setPath(text.trim())
    field.current?.focus()
    submitPath(text)
  }

  const handlers = useRef({ onKeyDown, onPaste })
  useEffect(() => {
    handlers.current = { onKeyDown, onPaste }
  })
  useEffect(() => {
    const key = (event: KeyboardEvent) => handlers.current.onKeyDown(event)
    const paste = (event: ClipboardEvent) => handlers.current.onPaste(event)
    window.addEventListener('keydown', key, true)
    window.addEventListener('paste', paste, true)
    return () => {
      window.removeEventListener('keydown', key, true)
      window.removeEventListener('paste', paste, true)
    }
  }, [])

  const now = Date.now()
  const waiting = opening === null ? undefined : 'A project is opening.'
  const onCards = cards.some((card) => card.path === opening)
  const shownFailure =
    failure ??
    (error === null
      ? null
      : {
          title: 'The list of recent projects could not be read.',
          text: 'You can still open a folder or make a project.',
          details: error,
        })

  return (
    <div className={`ws ${styles.start}`}>
      <div className={styles.column}>
        <header className={styles.head}>
          <h1>Projects</h1>
          <Button icon="folder" disabledReason={waiting} onClick={() => void pick()}>
            Open folder
          </Button>
          <Button
            variant="primary"
            icon="plus"
            disabledReason={waiting}
            onClick={() => newProject()}
          >
            New project
          </Button>
        </header>

        {note && <BuildNote note={note} />}

        {shownFailure && (
          <div className={styles.failure} role="alert">
            <strong>{shownFailure.title}</strong>
            {shownFailure.text && <span>{shownFailure.text}</span>}
            <Details text={[shownFailure.details]} />
          </div>
        )}
        {notices.map((notice) => (
          <div key={notice} className={`${styles.removed} ${styles.notice}`} role="status">
            <span>{notice}</span>
            <Button size="small" onClick={() => dismiss(notice)}>
              Dismiss
            </Button>
          </div>
        ))}
        {removal.pending.map((project) => (
          <div key={project.path} className={styles.removed} role="status">
            <span>Removed {project.name} from this list.</span>
            <Button size="small" onClick={() => removal.restore(project.path)}>
              Undo
            </Button>
          </div>
        ))}

        {problem ? (
          <FolderProblem
            report={problem}
            opening={opening}
            onBack={back}
            onOpen={(dir) => void check(dir)}
            onCheckAgain={() => void check(problem.dir)}
            onChoose={() => void pick()}
            onMakeHere={newProject}
          />
        ) : cards.length > 0 ? (
          <ul ref={grid} className={styles.grid} aria-label="Recent projects">
            {cards.map((project, index) => (
              <ProjectCard
                key={project.path}
                project={project}
                answer={answers[project.path]}
                now={now}
                active={index === current}
                busy={opening === null ? undefined : opening === project.path ? 'this' : 'other'}
                offers={offers === project.path}
                onActive={() => setActive(index)}
                onPress={() => void check(project.path, 'card')}
                onRemove={() => remove(index)}
                onCopy={() => copy(project)}
                onOpenFolder={() => void pick()}
              />
            ))}
          </ul>
        ) : (
          // A list that never loaded is unknown, not empty.
          list && (
            <div className={styles.empty}>
              <EmptyState
                icon="folder"
                title="No projects yet"
                text="Make a new one, or open a folder that holds a project."
                action={{ label: 'New project', run: () => newProject() }}
              />
            </div>
          )
        )}

        {opening !== null && !onCards && (
          <div className={styles.opening} role="status">
            <Spinner />
            Opening {placeText(`${opening}/x`, 60)}
          </div>
        )}

        <form className={styles.paste} onSubmit={onSubmit}>
          <label htmlFor="start-path">Or paste a folder here</label>
          <input
            id="start-path"
            ref={field}
            value={path}
            spellCheck={false}
            autoComplete="off"
            onChange={(event) => {
              setPath(event.target.value)
              setHint(null)
            }}
          />
          <Button type="submit">Open</Button>
          {hint && (
            <span className={styles.hint} role="status">
              {hint}
            </span>
          )}
        </form>
      </div>

      {making && (
        <NewProject
          place={making.place}
          note={note}
          onClose={() => setMaking(null)}
          onMade={made}
        />
      )}
      <Dialog
        open={warned !== null}
        title="The project was made"
        onClose={openWarned}
        actions={[{ label: 'Open project', kind: 'primary', run: openWarned }]}
      >
        {warned?.warning}
      </Dialog>
    </div>
  )
}
