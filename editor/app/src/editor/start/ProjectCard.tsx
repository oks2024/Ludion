import {
  Button,
  ContextMenu,
  Icon,
  IconButton,
  Menu,
  Spinner,
  type MenuEntry,
} from '../../workspace/ui/index.ts'
import type { RecentProject } from './host.ts'
import { openedText, placeText } from './model.ts'
import type { CardAnswer } from './useRecents.ts'
import styles from './ProjectCard.module.css'

export interface ProjectCardProps {
  project: RecentProject
  answer: CardAnswer | undefined
  now: number
  /** The card the Tab key reaches. */
  active: boolean
  /** `this` while this project opens, `other` while another one does. */
  busy: 'this' | 'other' | undefined
  /** Shows what to do about a folder that was not found. */
  offers: boolean
  onActive(): void
  onPress(): void
  onRemove(): void
  onCopy(): void
  onOpenFolder(): void
}

export function ProjectCard(props: ProjectCardProps) {
  const { project, answer, busy, offers } = props
  const kind = answer?.report?.kind
  const missing = kind === 'missing'
  const flawed = kind !== undefined && kind !== 'project' && !missing
  const waiting = busy ? 'A project is opening.' : undefined
  const items: MenuEntry[] = [
    { kind: 'item', label: 'Open', icon: 'folder', run: props.onPress, disabledReason: waiting },
    { kind: 'item', label: 'Copy folder', icon: 'copy', run: props.onCopy },
    { kind: 'separator' },
    {
      kind: 'item',
      label: 'Remove from this list',
      icon: 'trash',
      run: props.onRemove,
      disabledReason: waiting,
    },
  ]
  const tabIndex = props.active ? 0 : -1
  return (
    <li
      className={styles.slot}
      data-slot={project.path}
      data-missing={missing || undefined}
      data-waiting={busy === 'other' || undefined}
    >
      <ContextMenu items={items}>
        <button
          type="button"
          className={styles.card}
          data-card
          tabIndex={tabIndex}
          title={project.path}
          aria-busy={busy === 'this'}
          aria-disabled={busy === 'other'}
          onFocus={props.onActive}
          onClick={props.onPress}
        >
          <span className={styles.picture}>
            {answer?.picture ? (
              <img src={answer.picture} alt="" />
            ) : (
              busy !== 'this' && <Icon name="image" size={24} />
            )}
            {busy === 'this' && (
              <span className={styles.spinner}>
                <Spinner label={`Opening ${project.name}`} />
              </span>
            )}
          </span>
          <span className={styles.name}>
            {flawed && (
              <span className={styles.warning} role="img" aria-label="Needs attention">
                <Icon name="warning" />
              </span>
            )}
            <span>{project.name}</span>
          </span>
          {missing ? (
            <span className={styles.quiet}>
              Not found. It was moved, deleted, or its drive is not connected.
            </span>
          ) : (
            <>
              <span className={styles.line}>{placeText(project.path)}</span>
              <span className={styles.line}>{openedText(project.opened, props.now)}</span>
            </>
          )}
        </button>
      </ContextMenu>
      <span className={styles.more}>
        <Menu
          items={items}
          align="end"
          trigger={
            <IconButton icon="dots" label={`More for ${project.name}`} tabIndex={tabIndex} />
          }
        />
      </span>
      {missing && offers && (
        <div className={styles.offers}>
          <Button size="small" onClick={props.onRemove}>
            Remove from this list
          </Button>
          <Button size="small" onClick={props.onOpenFolder}>
            Open folder
          </Button>
        </div>
      )}
    </li>
  )
}
