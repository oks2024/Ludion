import { Popover } from '@base-ui/react/popover'
import { useEffect, useRef, useState } from 'react'
import { eyedropperStore } from '../pickers/eyedropper.ts'
import type { EntityId } from '../../editor/undo'
import { Button, showToast, Spinner } from '../ui/index.ts'
import { useLayerClass } from '../ui/layer.ts'
import styles from './AddComponent.module.css'
import { choicesFor, planAdd } from './actions.ts'
import { AddList } from './AddList.tsx'
import { addSections, type AddRow } from './addRows.ts'
import { RELOADED, UNREACHABLE, type Run } from './applyPlan.ts'
import { describeComponent } from './catalogue.ts'
import { ChoicePage, type ChoiceRenderers } from './ChoicePage.tsx'
import { entityKey, findObject, goneReason, isRefusal, objectsText, quoted, type PlanContext } from './plan.ts'

export interface AddComponentProps extends ChoiceRenderers {
  /** The selected objects. */
  targets: readonly EntityId[]
  context: () => Promise<PlanContext>
  run: Run
  /** For the host to unfold and scroll to the new card. */
  onAdded?: (component: string) => void
  /** With `onOpenChange`, lets a command open the popup. */
  open?: boolean
  onOpenChange?: (open: boolean) => void
  /** Why nothing may be added just now, as in Play. */
  disabledReason?: string
}

interface Failure {
  message: string
  detail?: string
}

export function AddComponent(props: AddComponentProps) {
  const { targets, open: controlled, onOpenChange } = props
  const [own, setOwn] = useState(false)
  const wanted = controlled ?? own
  const open = wanted && targets.length > 0
  const running = useRef(false)
  const setOpen = (next: boolean) => {
    // A failure must have somewhere to be shown.
    if (running.current) return
    setOwn(next)
    onOpenChange?.(next)
  }
  const layer = useLayerClass()
  // Not left to come back with the next selection.
  useEffect(() => {
    if (!wanted || targets.length > 0) return
    setOwn(false)
    onOpenChange?.(false)
  }, [wanted, targets.length])

  return (
    <Popover.Root
      open={open}
      onOpenChange={(next, details) => {
        // While an object is being picked in the view, a press there is not a press outside.
        const picking = eyedropperStore.getState().request !== null
        if (!next && picking && (details.reason === 'outside-press' || details.reason === 'focus-out')) return
        setOpen(next)
      }}
    >
      <Popover.Trigger
        render={
          <Button
            icon="plus"
            className={styles.trigger}
            disabledReason={props.disabledReason ?? (targets.length === 0 ? 'Select an object first.' : undefined)}
            onKeyDown={(event) => {
              if (event.repeat) event.preventDefault()
            }}
          />
        }
      >
        Add component
      </Popover.Trigger>
      <Popover.Portal>
        <Popover.Positioner className={layer} side="top" sideOffset={4} collisionPadding={8}>
          <Popover.Popup className={`ws ${styles.popup}`} aria-label="Add component">
            <AddBody
              {...props}
              running={running}
              close={() => {
                setOwn(false)
                onOpenChange?.(false)
              }}
            />
          </Popover.Popup>
        </Popover.Positioner>
      </Popover.Portal>
    </Popover.Root>
  )
}

/** Mounted with the popup, so that each opening starts afresh. */
function AddBody({
  targets,
  context,
  run,
  onAdded,
  renderAssetChoice,
  renderObjectChoice,
  disabledReason,
  running,
  close,
}: AddComponentProps & { running: { current: boolean }; close: () => void }) {
  const [ctx, setCtx] = useState<PlanContext | null>(null)
  const [query, setQuery] = useState('')
  const [picked, setPicked] = useState<string | null>(null)
  const [values, setValues] = useState<Record<string, unknown>>({})
  // Read by an Enter that a field has only just answered.
  const chosen = useRef(values)
  const [busy, setBusy] = useState(false)
  const [failure, setFailure] = useState<Failure | null>(null)
  const [details, setDetails] = useState(false)

  const mounted = useRef(true)
  useEffect(() => {
    mounted.current = true
    return () => {
      mounted.current = false
    }
  }, [])
  const locked = useRef(disabledReason)
  locked.current = disabledReason

  const fail = (message: string, error?: unknown) => {
    // With the popup gone, a toast is all there is.
    if (!mounted.current) return void showToast({ message, error: true })
    setDetails(false)
    setFailure({ message, ...(error === undefined ? {} : { detail: String(error) }) })
  }
  const returning = useRef(false)
  const drop = () => {
    returning.current = true
    chosen.current = {}
    setValues({})
    setPicked(null)
  }

  // The scene load the selected ids belong to.
  const takenIn = useRef<string | null>(null)
  const selected = targets.map(entityKey).join()
  useEffect(() => {
    let stale = false
    context().then(
      (next) => {
        if (stale) return
        if (takenIn.current !== null && takenIn.current !== next.scene.load) drop()
        takenIn.current = next.scene.load
        setCtx(next)
      },
      (error) => {
        if (!stale) fail('The scene could not be read. Close this and try again.', error)
      },
    )
    return () => {
      stale = true
    }
  }, [selected])

  const add = async (component: string) => {
    if (running.current) return
    if (locked.current !== undefined) return fail(locked.current)
    running.current = true
    setBusy(true)
    setFailure(null)
    try {
      const fresh = await context()
      if (fresh.scene.load !== takenIn.current) {
        if (mounted.current) drop()
        return fail(RELOADED)
      }
      const planned = planAdd(fresh, component, targets, { choices: chosen.current })
      if (isRefusal(planned)) return fail(planned.refused)
      const result = await run(planned)
      if (!result.ok) {
        const title = quoted(describeComponent(component, fresh.schemas[component]).title)
        const lacking = targets.filter((t) => findObject(fresh, t)?.components[component] === undefined)
        const after = result.restored
          ? 'Nothing was changed.'
          : 'Some of it could not be put back: press Undo, then check the scene before you save.'
        return fail(`${title} could not be added to ${objectsText(fresh, lacking)}. ${after}`, result.detail)
      }
      running.current = false
      if (mounted.current) close()
      onAdded?.(component)
      if (result.notes.length > 0) showToast({ message: result.notes.join(' ') })
    } catch (error) {
      fail(UNREACHABLE, error)
    } finally {
      running.current = false
      setBusy(false)
    }
  }

  const choose = (row: AddRow) => {
    if (row.refused !== undefined || running.current) return
    chosen.current = {}
    setValues({})
    setFailure(null)
    if (choicesFor(row.name).length > 0) setPicked(row.name)
    else void add(row.name)
  }

  const choices = picked === null ? [] : choicesFor(picked)
  const missing = disabledReason ?? choices.find((c) => chosen.current[c.pointer] === undefined)?.ask
  const gone = ctx === null ? undefined : goneReason(ctx, targets)
  const sections = ctx === null || gone !== undefined ? [] : addSections(ctx, targets, query, disabledReason)

  return (
    <>
      {picked === null || ctx === null ? (
        <AddList
          refocus={returning.current}
          query={query}
          onQuery={setQuery}
          sections={sections}
          onChoose={choose}
          empty={
            ctx !== null ? (
              <p className={styles.none}>{gone ?? 'Nothing matches. Try a simpler word, such as light or sound.'}</p>
            ) : (
              failure === null && <Spinner />
            )
          }
        />
      ) : (
        <ChoicePage
          title={describeComponent(picked, ctx.schemas[picked]).title}
          choices={choices}
          values={values}
          onChoose={(pointer, value) => {
            chosen.current = { ...chosen.current, [pointer]: value }
            setValues(chosen.current)
          }}
          missing={missing}
          onAdd={() => void add(picked)}
          onBack={() => {
            returning.current = true
            setFailure(null)
            setPicked(null)
          }}
          renderAssetChoice={renderAssetChoice}
          renderObjectChoice={renderObjectChoice}
        />
      )}
      {busy && <Spinner />}
      {failure && (
        <div className={styles.failure} role="alert">
          <p>{failure.message}</p>
          {failure.detail !== undefined && (
            <Button variant="ghost" size="small" aria-expanded={details} onClick={() => setDetails(!details)}>
              Details
            </Button>
          )}
          {details && <pre className={styles.detail}>{failure.detail}</pre>}
        </div>
      )}
    </>
  )
}
