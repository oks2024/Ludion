import { useCallback, useMemo, useRef, useState, type ComponentType } from 'react'
import { Advanced } from './Advanced.tsx'
import { ErrorsContext, FormContext, type Form, type Live, type OverrideProps, type Pickers } from './context.ts'
import { Errors } from './Errors.tsx'
import { placeErrors, within, type FormError } from './errors.ts'
import { Fields } from './Fields.tsx'
import type { FieldPort } from './mixed.ts'
import { childrenOf, deriveForm, type FieldNode } from './model.ts'
import { useShared, useStableValues } from './stable.ts'
import styles from './form.module.css'

export interface SchemaFormProps {
  schema: unknown
  /** One value per selected object, the primary one first. */
  values: readonly unknown[]
  port: FieldPort
  /** The component's name, for its own words; leave out for a document. */
  component?: string
  pickers?: Pickers
  /** Ticks per second: shows tick counts as seconds. */
  tickRate?: number
  errors?: readonly FormError[]
  /** Controls of the caller's own, by pointer. */
  overrides?: Readonly<Record<string, ComponentType<OverrideProps>>>
}

const NONE: readonly FormError[] = []
const NO_PICKERS: Pickers = {}
const NO_OVERRIDES: Readonly<Record<string, ComponentType<OverrideProps>>> = {}

const said = (error: FormError) => `${error.pointer}\n${error.message}`

function index(nodes: readonly FieldNode[]): ReadonlyMap<string, readonly FieldNode[]> {
  const found = new Map<string, FieldNode[]>()
  const walk = (node: FieldNode): void => {
    found.set(node.pointer, [...(found.get(node.pointer) ?? []), node])
    childrenOf(node).forEach(walk)
  }
  nodes.forEach(walk)
  return found
}

export function SchemaForm({
  schema,
  values: given,
  port,
  component,
  pickers = NO_PICKERS,
  tickRate,
  errors = NONE,
  overrides = NO_OVERRIDES,
}: SchemaFormProps) {
  const values = useStableValues(given)
  const fields = useShared(useMemo(() => deriveForm(schema, values, component), [schema, values, component]))
  const nodes = useMemo(() => index(fields), [fields])

  // A refusal is dismissed by editing its field, and stays so while the caller goes on passing it.
  const [gone, setGone] = useState<ReadonlySet<string>>(new Set())
  const present = errors.map(said)
  if ([...gone].some((key) => !present.includes(key))) {
    setGone(new Set([...gone].filter((key) => present.includes(key))))
  }
  const placed = useShared(
    placeErrors(
      fields,
      errors.filter((e) => !gone.has(said(e))),
      (node) => node.engineWritten || node.pointer in overrides,
    ),
  )
  const refusals = useRef(errors)
  refusals.current = errors
  const edited = useCallback((pointer: string) => {
    const fixed = refusals.current.filter((e) => within(e.pointer, pointer) || within(pointer, e.pointer))
    if (fixed.length > 0) setGone((before) => new Set([...before, ...fixed.map(said)]))
  }, [])

  const live = useRef<Live>(null!)
  live.current = {
    schema,
    values,
    port,
    find: (pointer) => nodes.get(pointer) ?? [],
    edited,
    previewing: live.current?.previewing ?? false,
  }
  const form = useMemo<Form>(() => ({ live, tickRate, pickers, overrides }), [tickRate, pickers, overrides])
  return (
    <FormContext.Provider value={form}>
      <ErrorsContext.Provider value={placed}>
        <div className={`ws ${styles.form}`}>
          {/* A refusal of the whole value has no row of its own. */}
          {fields[0]?.pointer !== '' && <Errors pointer="" />}
          <Fields fields={fields} />
          <Advanced value={values[0]} several={values.length > 1} />
        </div>
      </ErrorsContext.Provider>
    </FormContext.Provider>
  )
}
