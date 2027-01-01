import { useEffect, useRef } from 'react'
import { Button, Spinner } from '../../workspace/ui/index.ts'
import { Details } from './Details.tsx'
import type { FolderReport } from './host.ts'
import { folderScreen, type FolderAction } from './model.ts'
import styles from './FolderProblem.module.css'

export interface FolderProblemProps {
  report: Exclude<FolderReport, { kind: 'project' }>
  /** The folder being opened. */
  opening: string | null
  onBack(): void
  onOpen(dir: string): void
  onCheckAgain(): void
  onChoose(): void
  onMakeHere(dir: string): void
}

export function FolderProblem(props: FolderProblemProps) {
  const { report, opening } = props
  const screen = folderScreen(report)
  const root = useRef<HTMLDivElement>(null)
  const waiting = opening !== null ? 'A project is opening.' : undefined

  useEffect(() => {
    root.current?.querySelector<HTMLElement>('[data-offers] button')?.focus()
  }, [report.dir, report.kind])

  const run: Record<FolderAction, () => void> = {
    openAbove: () => {
      if (report.kind === 'notProject' && report.above) props.onOpen(report.above.dir)
    },
    makeHere: () => props.onMakeHere(report.dir),
    checkAgain: props.onCheckAgain,
    choose: props.onChoose,
  }
  // With projects to pick from, their rows are the main offer.
  const rows = screen.found.length > 0
  return (
    <div ref={root} className={styles.problem}>
      <div className={styles.back}>
        <Button variant="ghost" icon="chevron-left" onClick={props.onBack}>
          Back to projects
        </Button>
      </div>
      <h2 className={styles.title}>{screen.title}</h2>
      <div className={styles.folder}>{report.dir}</div>
      <p className={styles.text}>{screen.text}</p>
      {rows && (
        <ul className={styles.found} data-offers>
          {screen.found.map((found) => (
            <li key={found.dir} className={styles.row}>
              <span className={styles.what}>
                <strong>{found.name}</strong>
                <span className={styles.dir}>{found.dir}</span>
              </span>
              {opening === found.dir && <Spinner label={`Opening ${found.name}`} />}
              <Button
                aria-label={`Open ${found.name}`}
                disabledReason={waiting}
                onClick={() => props.onOpen(found.dir)}
              >
                Open
              </Button>
            </li>
          ))}
        </ul>
      )}
      {screen.more && <p className={styles.text}>{screen.more}</p>}
      <div className={styles.actions} data-offers={rows ? undefined : true}>
        {screen.actions.map(({ action, label }, index) => (
          <Button
            key={action}
            variant={index === 0 && !rows ? 'primary' : 'plain'}
            disabledReason={waiting}
            onClick={run[action]}
          >
            {label}
          </Button>
        ))}
      </div>
      {screen.details && <Details text={[screen.details]} />}
    </div>
  )
}
