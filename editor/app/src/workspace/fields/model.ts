// A component's schema and values, as a tree of controls.

import { niceStep } from '../../viewer/slider.ts'
import { fresh, chosenValue } from './fresh.ts'
import { helpFor } from './help.ts'
import { labelFor } from './labels.ts'
import { at, join, same } from './pointer.ts'
import { applyTexts } from './texts.ts'
import { branches, chosenName, isRecord, nonNull, resolve, typeOf, variantNames, type Branch, type Schema } from './schema.ts'
import type { Unit, ValueSource } from './wire.ts'

export interface NodeBase {
  /** JSON Pointer into the component; `''` is the whole value. */
  readonly pointer: string
  readonly label: string
  readonly help: string | null
  readonly unit?: Unit
  readonly heading?: string
  /** The engine writes this value: fold it away. */
  readonly engineWritten: boolean
  /** The value the primary object shows; the default where it has none; `undefined`: not set. */
  readonly value: unknown
  /** What leaving it out means; `undefined`: nothing is known. */
  readonly defaultValue: unknown
  /** Some selected object differs from the default. */
  readonly changed: boolean
  /** The selected objects differ. */
  readonly mixed: boolean
  /** The key may be left out of its object. */
  readonly removable: boolean
}

export interface Range {
  /** Slider travel. */
  readonly min: number
  readonly max: number
}

export interface NumberInfo {
  readonly integer: boolean
  /** A 64-bit integer: read the box with `parseNumberDraft(draft, true, true)`. */
  readonly wide: boolean
  /** `null`: no slider, only a box. */
  readonly range: Range | null
  /** The engine refuses a value outside these. */
  readonly hardMin: number | null
  readonly hardMax: number | null
  /** The value must be above `hardMin`, not equal to it. */
  readonly exclusiveMin: boolean
  readonly step: number
}

export interface Option {
  readonly value: string
  readonly label: string
  readonly help: string | null
  /** What choosing it writes at the node's pointer. */
  readonly write: unknown
  /** Where `write` needs an object to point at before it can be written. */
  readonly needs?: string
}

export type FieldNode =
  | (NodeBase & NumberInfo & { readonly kind: 'number' })
  | (NodeBase & NumberInfo & {
      readonly kind: 'vector'
      readonly element: 'number' | 'switch'
      readonly size: number
      readonly axes: readonly string[]
      /** Per axis: the selected objects differ. */
      readonly mixedAxes: readonly boolean[]
    })
  | (NodeBase & { readonly kind: 'colour'; readonly alpha: boolean })
  | (NodeBase & { readonly kind: 'switch' })
  | (NodeBase & { readonly kind: 'choice'; readonly options: readonly Option[] })
  | (NodeBase & { readonly kind: 'text'; readonly nullable: boolean })
  | (NodeBase & { readonly kind: 'asset'; readonly nullable: boolean; readonly assetKinds: readonly string[] })
  | (NodeBase & { readonly kind: 'object'; readonly nullable: boolean; readonly allowSelf: boolean })
  | (NodeBase & { readonly kind: 'name'; readonly nullable: boolean; readonly source: ValueSource })
  | (NodeBase & {
      readonly kind: 'variant'
      readonly options: readonly Option[]
      /** The primary object's alternative; `null` when it has none. */
      readonly chosen: string | null
      /** The settings of `chosen`; empty while the objects differ in it. */
      readonly fields: readonly FieldNode[]
    })
  | (NodeBase & { readonly kind: 'group'; readonly fields: readonly FieldNode[] })
  | (NodeBase & {
      readonly kind: 'optional'
      readonly present: boolean
      /** Some selected objects have it and others do not: its fields cannot be edited. */
      readonly partly: boolean
      readonly inner: FieldNode | null
      /** What switching it on writes; `undefined`: the user must give it. */
      readonly enabled: unknown
    })
  | (NodeBase & {
      readonly kind: 'list'
      readonly items: readonly FieldNode[]
      /** The list's length cannot change. */
      readonly fixed: boolean
      /** A new item; `undefined`: the user must give it (an object to point at). */
      readonly newItem: unknown
    })
  | (NodeBase & {
      readonly kind: 'map'
      readonly entries: readonly { readonly key: string; readonly node: FieldNode }[]
      readonly newEntry: unknown
    })
  | (NodeBase & { readonly kind: 'raw' })

export type NodeKind = FieldNode['kind']

/** Units that a name states, for a schema that does not give `x-unit`. */
const ENDINGS: readonly (readonly [string, Unit])[] = [
  ['_deg_s', 'deg/s'], ['_deg', 'deg'], ['_m', 'm'], ['_ticks', 'ticks'], ['_px', 'px'], ['_hz', 'hz'], ['_s', 's'],
]
const IN_DEGREES = /\bin \**degrees\b(?!\** per)/i

const COLOUR_NAME = /(^|_)(color|colors|tint)$|^sky_(zenith|horizon|ground)$|^(ambient|background|fill|selected_fill|inner|outer)$/

interface Context {
  readonly root: unknown
  /** For the label table; `''` for a schema that is no component. */
  readonly component: string
  readonly pointer: string
  /** The property name, which unit, colour and asset kind fall back on. */
  readonly key: string
  readonly owner: string
  readonly label: string
  /** One per selected object; `undefined` where it has no value. */
  readonly values: readonly unknown[]
  readonly inheritedDefault: unknown
  readonly required: boolean
  readonly engineWritten: boolean
  readonly unit?: Unit
  readonly source?: ValueSource
  readonly assetKinds?: readonly string[]
  /** List items and map entries start from their own schema's default. */
  readonly element?: boolean
}

function assetKindsFor(ctx: Context, description: unknown): readonly string[] {
  const { key, owner } = ctx
  // The engine's own descriptions name the kind of file a path leads to.
  const stated = typeof description === 'string' ? /\bkind: ([a-z][\w-]*)/.exec(description)?.[1] : undefined
  if (stated !== undefined) return [stated]
  if (key === 'sound') return ['sound']
  if (key === 'atlas') return ['atlas']
  if (key === 'asset') return ['mesh']
  if (key === 'voxel' || key === 'assembly' || key === 'pattern') return [key]
  if (key === 'texture' || key.endsWith('_texture')) return ['image', 'texture']
  if (key === 'route') return ['patrol']
  if (key === 'path') {
    if (owner === 'mesh') return ['mesh']
    if (owner === 'lut') return ['lut']
    if (owner.endsWith('texture')) return ['image', 'texture']
    return ['path']
  }
  return []
}

function base(schema: Schema, ctx: Context, unit: Unit | undefined): NodeBase {
  const own = schema.default
  const declared = ctx.inheritedDefault !== undefined && !ctx.element ? ctx.inheritedDefault : own
  const defaultValue = declared === undefined && nonNull(schema, ctx.root) !== null ? null : declared
  const effective = ctx.values.map((v) => (v === undefined ? defaultValue : v))
  const changed =
    defaultValue === undefined
      ? !ctx.required && ctx.values.some((v) => v !== undefined)
      : effective.some((v) => !same(v, defaultValue))
  return {
    pointer: ctx.pointer,
    label: ctx.label,
    help: helpFor(schema.description),
    unit,
    heading: ctx.pointer !== '' && typeof schema['x-group'] === 'string' ? schema['x-group'] : undefined,
    engineWritten: ctx.engineWritten || schema['x-engine-written'] === true,
    value: effective[0],
    defaultValue,
    changed,
    mixed: effective.some((v) => !same(v, effective[0])),
    removable: !ctx.required && ctx.pointer !== '',
  }
}

function numberInfo(travel: Schema, bounds: Schema): NumberInfo {
  const integer = typeOf(bounds) === 'integer'
  const hardMin = (bounds.minimum ?? bounds.exclusiveMinimum ?? null) as number | null
  const hardMax = (bounds.maximum ?? bounds.exclusiveMaximum ?? null) as number | null
  const ui = travel['x-ui-range'] as readonly [number, number] | undefined
  const range =
    ui !== undefined
      ? { min: ui[0], max: ui[1] }
      : bounds.minimum !== undefined && typeof bounds.maximum === 'number' && hardMin! < bounds.maximum
        ? { min: hardMin!, max: bounds.maximum }
        : null
  // A width-of-type bound is no slider travel.
  const usable = range !== null && range.max - range.min <= 10_000 ? range : null
  return {
    integer,
    wide: bounds.format === 'uint64' || bounds.format === 'int64',
    range: usable,
    hardMin,
    hardMax,
    exclusiveMin: bounds.exclusiveMinimum !== undefined,
    step: usable !== null ? niceStep(usable.min, usable.max, integer) : integer ? 1 : 0.1,
  }
}

/** Where `write` lacks a required object to point at, which only the user can name. */
function missingObject(branch: Branch, write: unknown, root: unknown): string | undefined {
  if (branch.form !== 'wrapped' && branch.form !== 'tagged') return undefined
  const wrapped = branch.form === 'wrapped'
  const schema = resolve(branch.schema, root)
  const held = wrapped && isRecord(write) ? write[branch.key] : write
  const within = wrapped ? join('', branch.key) : ''
  if ('x-entity-ref' in schema) return isRecord(held) && 'index' in held ? undefined : within
  const required = Array.isArray(schema.required) ? (schema.required as string[]) : []
  const properties = isRecord(schema.properties) ? schema.properties : {}
  const key = required.find(
    (k) => 'x-entity-ref' in resolve(properties[k], root) && !(isRecord(held) && k in held),
  )
  return key === undefined ? undefined : join(within, key)
}

function options(list: readonly Branch[], root: unknown): Option[] {
  return variantNames(list).map((name) => {
    const branch = list.find((b) => b.key === name)!
    const label = branch.form === 'plain' ? (name === 'string' ? 'Name' : 'Number') : labelFor(name)
    const write = chosenValue(branch, root)
    return { value: name, label, help: helpFor(branch.description), write, needs: missingObject(branch, write, root) }
  })
}

/** Options kept only so that old files load are offered where one already uses them. */
function offered(list: readonly Branch[], root: unknown, chosen: string | null): Option[] {
  const old = new Set(list.filter((b) => b.description?.includes('backward compatibility')).map((b) => b.key))
  return options(list, root).filter((o) => o.value === chosen || !old.has(o.value))
}

/** The controls for the settings of the chosen alternative. */
function variantFields(list: readonly Branch[], name: string, ctx: Context, here: NodeBase): FieldNode[] {
  // Serde may write a variant bare or with settings; the form with settings describes them.
  const branch = list.find((b) => b.key === name && b.form !== 'unit')
  if (branch === undefined) return []
  if (branch.form === 'plain') {
    return [node(branch.schema, { ...ctx, inheritedDefault: undefined, element: true })]
  }
  const inside = branch.form === 'wrapped'
  const pointer = inside ? join(ctx.pointer, name) : ctx.pointer
  const values = inside ? ctx.values.map((v) => (isRecord(v) ? v[name] : undefined)) : ctx.values
  const inheritedDefault = inside && isRecord(here.defaultValue) ? here.defaultValue[name] : undefined
  const child: Context = { ...ctx, pointer, key: name, owner: ctx.key, values, inheritedDefault, element: false }
  const schema = resolve(branch.schema, ctx.root)
  if (isRecord(schema.properties)) {
    return properties(schema, { ...child, owner: name }, inside ? undefined : 'type')
  }
  if (typeOf(schema) === 'object' && !isRecord(schema.additionalProperties)) return []
  return [node(branch.schema, { ...child, label: labelFor(name), required: true })]
}

function properties(schema: Schema, ctx: Context, skip?: string): FieldNode[] {
  const required = Array.isArray(schema.required) ? schema.required : []
  return Object.entries(schema.properties as Record<string, unknown>)
    .filter(([key]) => key !== skip)
    .map(([key, property]) =>
      node(property, {
        ...ctx,
        pointer: join(ctx.pointer, key),
        key,
        owner: ctx.key,
        label: labelFor(key, ctx.pointer === '' ? ctx.component : undefined),
        values: ctx.values.map((v) => (isRecord(v) ? v[key] : undefined)),
        inheritedDefault: isRecord(ctx.inheritedDefault) ? ctx.inheritedDefault[key] : undefined,
        required: required.includes(key),
        unit: undefined,
        source: undefined,
        assetKinds: undefined,
        element: false,
      }),
    )
}

const AXES = ['X', 'Y', 'Z', 'W']

/** X, Y, Z, unless the two are the ends of a range or a width and height, or the three a colour. */
function axisNames(size: number, description: string, pointer: string): readonly string[] {
  if (size === 2 && /\[(min, max|lo, hi|low, high|start, end|near, far)\]/.test(description)) return ['From', 'To']
  if (size === 2 && /\[width, height\]|width and height/i.test(description)) return ['Width', 'Height']
  if (size === 3 && /\/(lift|gamma|gain)$/.test(pointer)) return ['R', 'G', 'B']
  return AXES.slice(0, size)
}

function node(raw: unknown, outer: Context): FieldNode {
  const schema = resolve(raw, outer.root)
  const ending = ENDINGS.find(([e]) => outer.key.endsWith(e))?.[1]
  const unit = schema['x-unit'] ?? outer.unit ?? ending ?? (IN_DEGREES.test(String(schema.description)) ? 'deg' : undefined)
  const ctx: Context = {
    ...outer,
    unit,
    source: schema['x-values'] ?? outer.source,
    assetKinds: schema['x-asset-kind'] ?? outer.assetKinds,
    engineWritten: outer.engineWritten || schema['x-engine-written'] === true,
  }
  const inner = nonNull(schema, ctx.root)
  const type = typeOf(inner ?? schema)
  const entity = (schema as Record<string, unknown>)['x-entity-ref']
  const numeric = type === 'number' || type === 'integer'
  const shared = base(schema, ctx, numeric || type === 'array' ? unit : undefined)
  const nullable = inner !== null

  if (isRecord(entity)) {
    return { ...shared, kind: 'object', nullable, allowSelf: entity.allow_self === true }
  }
  if (inner !== null) {
    if ('x-asset-path' in inner) {
      return { ...shared, kind: 'asset', nullable, assetKinds: ctx.assetKinds ?? assetKindsFor(ctx, schema.description) }
    }
    if (type === 'string' && branches(inner, ctx.root) === null) {
      return ctx.source !== undefined && ctx.source !== 'free'
        ? { ...shared, kind: 'name', nullable, source: ctx.source }
        : { ...shared, kind: 'text', nullable }
    }
    const has = (v: unknown) => v !== null && v !== undefined
    const shown = ctx.values.map((v) => (v === undefined ? shared.defaultValue : v))
    const present = shown.some(has)
    // The fields of a part only some have are those of the objects that have it.
    const partly = present && !shown.every(has)
    const first = shown.find(has)
    const within: Context = {
      ...ctx,
      values: ctx.values.map((v, i) => (has(shown[i]) ? (v ?? undefined) : first)),
      inheritedDefault: undefined,
      element: true,
    }
    return {
      ...shared,
      kind: 'optional',
      present,
      partly,
      inner: present ? node(inner, within) : null,
      enabled: fresh(inner, ctx.root, ctx.key, ctx.owner),
    }
  }

  const list = branches(schema, ctx.root)
  if (list !== null) {
    if (list.every((b) => b.form === 'unit')) {
      return { ...shared, kind: 'choice', options: offered(list, ctx.root, chosenName(list, shared.value)) }
    }
    const chosen = chosenName(list, shared.value)
    const differ = ctx.values.some((v) => chosenName(list, v === undefined ? shared.defaultValue : v) !== chosen)
    return {
      ...shared,
      kind: 'variant',
      options: offered(list, ctx.root, chosen),
      chosen,
      fields: chosen === null || differ ? [] : variantFields(list, chosen, ctx, shared),
    }
  }

  if ('x-asset-path' in schema) {
    return { ...shared, kind: 'asset', nullable, assetKinds: ctx.assetKinds ?? assetKindsFor(ctx, schema.description) }
  }

  switch (type) {
    case 'boolean':
      return { ...shared, kind: 'switch' }
    case 'integer':
    case 'number':
      return { ...shared, kind: 'number', ...numberInfo(schema, schema) }
    case 'string':
      return ctx.source !== undefined && ctx.source !== 'free'
        ? { ...shared, kind: 'name', nullable, source: ctx.source }
        : { ...shared, kind: 'text', nullable }
    case 'object': {
      if (isRecord(schema.additionalProperties)) {
        const entry = schema.additionalProperties
        const keys = [...new Set(ctx.values.flatMap((v) => (isRecord(v) ? Object.keys(v) : [])))]
        const first = isRecord(shared.value) ? shared.value : {}
        return {
          ...shared,
          kind: 'map',
          entries: keys
            .filter((key) => key in first)
            .map((key) => ({
              key,
              node: node(entry, {
                ...ctx,
                pointer: join(ctx.pointer, key),
                owner: ctx.key,
                label: key,
                values: ctx.values.map((v) => (isRecord(v) ? v[key] : undefined)),
                inheritedDefault: undefined,
                required: true,
                element: true,
              }),
            })),
          newEntry: fresh(entry, ctx.root, '', ctx.key),
        }
      }
      const fields = isRecord(schema.properties) ? properties(schema, { ...ctx, inheritedDefault: shared.defaultValue }) : []
      return { ...shared, kind: 'group', fields }
    }
    case 'array': {
      const items = resolve(schema.items, ctx.root)
      const size = schema.minItems
      const fixed = typeof size === 'number' && size === schema.maxItems
      const element = typeOf(items)
      if (fixed && size <= 4 && (element === 'number' || element === 'integer' || element === 'boolean') && !Array.isArray(items.type)) {
        const colour = size >= 3 && element === 'number' && (unit === 'color' || (unit === undefined && COLOUR_NAME.test(ctx.key)))
        if (colour) return { ...shared, unit: 'color', kind: 'colour', alpha: size === 4 }
        const arrays = ctx.values.map((v) => (v === undefined ? shared.defaultValue : v))
        return {
          ...shared,
          kind: 'vector',
          element: element === 'boolean' ? 'switch' : 'number',
          size,
          axes: axisNames(size, String(schema.description ?? ''), ctx.pointer),
          mixedAxes: AXES.slice(0, size).map((_, i) =>
            arrays.some((a) => !same(at(a, `/${i}`), at(arrays[0], `/${i}`))),
          ),
          ...numberInfo(schema, items),
        }
      }
      const held = Array.isArray(shared.value) ? shared.value : []
      return {
        ...shared,
        kind: 'list',
        fixed,
        items: held.map((_, i) =>
          node(schema.items, {
            ...ctx,
            pointer: join(ctx.pointer, i),
            owner: ctx.key,
            label: `${i + 1}`,
            values: ctx.values.map((v) => (Array.isArray(v) ? v[i] : held[i])),
            inheritedDefault: undefined,
            required: true,
            element: true,
          }),
        ),
        newItem: fresh(schema.items, ctx.root, '', ctx.key),
      }
    }
    default:
      return { ...shared, kind: 'raw' }
  }
}

export interface ComponentInfo {
  readonly group?: string
  readonly engineWritten: boolean
}

export function componentInfo(schema: unknown): ComponentInfo {
  const own = isRecord(schema) ? (schema as Schema) : {}
  return { group: own['x-group'], engineWritten: own['x-engine-written'] === true }
}

/** A document's envelope, which validation owns and a form never offers. */
const ENVELOPE = new Set(['format', 'kind'])

/**
 * The controls for any JSON Schema and its values: a component, or a whole document. `values` holds
 * one value per selected object, the primary one first. A schema that is not a struct (`Name`)
 * gives one node at `''`. `component` picks the component's own words for a few fields.
 */
export function deriveForm(schema: unknown, values: readonly unknown[], component = ''): FieldNode[] {
  const own = resolve(schema, schema)
  const held = values.length === 0 ? [undefined] : values
  const context: Context = {
    root: schema,
    component,
    pointer: '',
    key: '',
    owner: '',
    label: labelFor(component),
    values: held,
    inheritedDefault: undefined,
    required: true,
    engineWritten: own['x-engine-written'] === true,
  }
  const entity = (own as Record<string, unknown>)['x-entity-ref']
  const words = (nodes: FieldNode[]) => applyTexts(nodes, component)
  if (!isRecord(own.properties) || isRecord(entity)) {
    // The root's description says what the component is, not what this one field is.
    const plain: Record<string, unknown> = { ...own }
    delete plain['x-group']
    return words([node(plain, context)])
  }
  const fields = properties(own, context)
  // A key the schema lacks (an older engine's schema) must not vanish.
  const first = isRecord(held[0]) ? held[0] : {}
  for (const key of Object.keys(first)) {
    if (!(key in own.properties) && !(component === '' && ENVELOPE.has(key))) {
      fields.push({
        ...base({}, { ...context, pointer: join('', key), label: labelFor(key), values: [first[key]] }, undefined),
        kind: 'raw',
      })
    }
  }
  return words(fields)
}

/** The nodes directly inside `node`. */
export function childrenOf(node: FieldNode): readonly FieldNode[] {
  switch (node.kind) {
    case 'group':
    case 'variant':
      return node.fields
    case 'list':
      return node.items
    case 'map':
      return node.entries.map((e) => e.node)
    case 'optional':
      return node.inner === null ? [] : [node.inner]
    default:
      return []
  }
}
