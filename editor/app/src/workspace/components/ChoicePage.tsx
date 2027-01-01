import { useEffect, useRef, type KeyboardEvent, type ReactNode } from 'react'
import type { EntityId } from '../../editor/undo'
import { Button, parseNumber } from '../ui/index.ts'
import styles from './AddComponent.module.css'
import type { Choice } from './startValue.ts'

/** The shapes of the asset and object pickers. */
export interface AssetChoiceProps {
  readonly label: string
  readonly kinds: readonly string[]
  readonly value: string | null
  readonly onChange: (value: string | null) => void
}

export interface ObjectChoiceProps {
  readonly label: string
  readonly value: EntityId | null
  readonly onChange: (value: EntityId | null) => void
}

export interface ChoiceRenderers {
  readonly renderAssetChoice: (props: AssetChoiceProps) => ReactNode
  readonly renderObjectChoice: (props: ObjectChoiceProps) => ReactNode
}

const ASSET_KINDS = new Set(['sound', 'terrain', 'path', 'patrol', 'pattern'])

function labelOf(pointer: string): string {
  const word = pointer.split('/').filter((part) => !/^\d+$/.test(part)).at(-1) ?? 'value'
  const one = word === 'layers' ? 'layer' : word
  return one.charAt(0).toUpperCase() + one.slice(1)
}

export interface ChoicePageProps extends ChoiceRenderers {
  title: string
  choices: readonly Choice[]
  /** What was chosen or typed, by pointer. */
  values: Readonly<Record<string, unknown>>
  onChoose: (pointer: string, value: unknown) => void
  /** Why Add cannot run yet. */
  missing: string | undefined
  onAdd: () => void
  onBack: () => void
}

export function ChoicePage({ title, choices, values, onChoose, missing, onAdd, onBack, ...render }: ChoicePageProps) {
  const body = useRef<HTMLDivElement>(null)
  useEffect(() => {
    body.current?.querySelector<HTMLElement>('input, button')?.focus()
  }, [])

  const control = (choice: Choice) => {
    const label = labelOf(choice.pointer)
    const value = values[choice.pointer]
    const onChange = (next: unknown) => onChoose(choice.pointer, next ?? undefined)
    // A picker gives the focus back to its own button, where Enter opens it again.
    const onPick = (next: unknown) => {
      onChange(next)
      if (next != null && choices.every((c) => c === choice || values[c.pointer] !== undefined)) {
        setTimeout(() => body.current?.querySelector<HTMLElement>('[data-page-add]')?.focus(), 50)
      }
    }
    if (choice.kind === 'object') {
      return render.renderObjectChoice({ label, value: (value as EntityId | undefined) ?? null, onChange: onPick })
    }
    if (ASSET_KINDS.has(choice.kind)) {
      return render.renderAssetChoice({
        label,
        kinds: [choice.kind],
        value: (value as string | undefined) ?? null,
        onChange: onPick,
      })
    }
    const number = choice.kind === 'number'
    return (
      <input
        className={styles.input}
        aria-label={label}
        inputMode={number ? 'decimal' : 'text'}
        defaultValue={value === undefined ? '' : String(value)}
        onChange={(event) => {
          const text = event.target.value.trim()
          const parsed = number ? parseNumber(text) : text
          onChange(parsed === '' ? null : parsed)
        }}
      />
    )
  }

  // Bubbling, so that a field has taken its own Enter first.
  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== 'Enter') return
    // A held key must not press what it has just brought up.
    if (event.repeat) return event.preventDefault()
    const target = event.target as HTMLElement
    // A picker's popup is elsewhere in the page, and its keys are its own.
    if (!event.currentTarget.contains(target) || target.closest('button')) return
    if (missing !== undefined) return
    event.preventDefault()
    onAdd()
  }

  return (
    <div ref={body} className={styles.page} onKeyDown={onKeyDown}>
      <h3 className={styles.pageTitle}>{title}</h3>
      {choices.map((choice) => (
        <div key={choice.pointer} className={styles.choice}>
          <p className={styles.ask}>{choice.ask}</p>
          {control(choice)}
        </div>
      ))}
      <div className={styles.buttons}>
        <Button variant="ghost" onClick={onBack}>
          Back
        </Button>
        <Button variant="primary" data-page-add disabledReason={missing} onClick={onAdd}>
          Add
        </Button>
      </div>
    </div>
  )
}
