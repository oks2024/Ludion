import { open as openFolderDialog } from '@tauri-apps/plugin-dialog'
import { useEffect, useRef, useState, type FormEvent } from 'react'
import { Button, Dialog } from '../../workspace/ui/index.ts'
import { BuildNote } from './BuildNote.tsx'
import { Details } from './Details.tsx'
import { newProjectPlace, projectNew, type MadeProject, type StartProblem } from './host.ts'
import { folderName, joinPath, type BuildNoteText } from './model.ts'
import styles from './NewProject.module.css'

export interface NewProjectProps {
  /** The folder to make the project in; the host proposes one without it. */
  place?: string
  note: BuildNoteText | null
  onClose(): void
  onMade(made: MadeProject): void
}

function asProblem(reason: unknown): StartProblem {
  if (typeof reason === 'object' && reason !== null && 'title' in reason) {
    return reason as StartProblem
  }
  return {
    kind: 'other',
    title: 'The project could not be made.',
    advice: 'Look at the details, then try again.',
    details: String(reason),
  }
}

const NEEDS_LETTER = 'The name needs a letter from a to z or a digit.'

export function NewProject(props: NewProjectProps) {
  const [name, setName] = useState('')
  const [place, setPlace] = useState(props.place ?? '')
  const [busy, setBusy] = useState(false)
  const [problem, setProblem] = useState<StartProblem | null>(null)
  const nameField = useRef<HTMLInputElement>(null)
  const making = useRef(false)
  const choosing = useRef(false)
  const folder = folderName(name)
  const unusable = folder === '' && name.trim() !== ''
  const reason =
    folder === ''
      ? unusable
        ? NEEDS_LETTER
        : 'Give the project a name.'
      : place === ''
        ? 'Choose a place for the project with Change.'
        : undefined

  useEffect(() => {
    if (props.place !== undefined) return
    let current = true
    newProjectPlace().then(
      // A place chosen meanwhile stays.
      (proposed) => current && setPlace((chosen) => chosen || proposed.dir),
      () => {},
    )
    return () => {
      current = false
    }
  }, [props.place])

  useEffect(() => {
    if (problem?.kind === 'name' || problem?.kind === 'exists') nameField.current?.focus()
  }, [problem])

  const create = async () => {
    if (making.current || reason) return
    making.current = true
    setBusy(true)
    setProblem(null)
    try {
      props.onMade(await projectNew(folder, place))
    } catch (failure) {
      setProblem(asProblem(failure))
    } finally {
      making.current = false
      setBusy(false)
    }
  }

  const change = async () => {
    if (choosing.current) return
    choosing.current = true
    try {
      const chosen = await openFolderDialog({
        directory: true,
        multiple: false,
        defaultPath: place || undefined,
      })
      if (typeof chosen === 'string') setPlace(chosen)
    } catch (failure) {
      setProblem({
        kind: 'place',
        title: 'The folder window could not be opened.',
        advice: 'Try again.',
        details: String(failure),
      })
    } finally {
      choosing.current = false
    }
  }

  const submit = (event: FormEvent) => {
    event.preventDefault()
    void create()
  }

  return (
    <Dialog
      open
      title="New project"
      onClose={props.onClose}
      busy={busy ? 'Making the project. The first time can take a few minutes.' : undefined}
      actions={[
        { label: 'Cancel', run: props.onClose },
        { label: 'Create', kind: 'primary', run: () => void create(), disabledReason: reason },
      ]}
    >
      <form className={styles.form} onSubmit={submit}>
        <label className={styles.field}>
          <span>Name</span>
          <input
            ref={nameField}
            autoFocus
            value={name}
            readOnly={busy}
            spellCheck={false}
            autoComplete="off"
            onChange={(event) => setName(event.target.value)}
          />
        </label>
        <div className={styles.field}>
          <span>Place</span>
          <div className={styles.place}>
            <span className={styles.path}>{place || 'No folder chosen yet'}</span>
            <Button
              size="small"
              aria-label="Change the place"
              disabledReason={busy ? 'The project is being made.' : undefined}
              onClick={() => void change()}
            >
              Change
            </Button>
          </div>
        </div>
        <p className={styles.result}>
          {unusable
            ? NEEDS_LETTER
            : folder && place
              ? `Makes the folder ${joinPath(place, folder)}`
              : ' '}
        </p>
        <button type="submit" hidden />
      </form>
      {problem && (
        <div className={styles.problem} role="alert">
          <strong>{problem.title}</strong>
          <span>{problem.advice}</span>
          {problem.details && <Details text={[problem.details]} />}
        </div>
      )}
      {props.note && <BuildNote note={props.note} />}
    </Dialog>
  )
}
