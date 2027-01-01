// `SchemaForm` draws the form (README.md). What follows is the model under it.
//
// Readable controls from a JSON Schema and its values: a component's, or a document's. The model draws
// and writes nothing.
//
// `deriveForm(schema, values, component)` gives the tree; each node says what to draw (`kind`),
// where it writes (`pointer`) and what to mark (`changed`, `mixed`, `engineWritten`). Writes are
// `Edit { pointer, value }`, or one value per object (`values`), which `send` gives the `FieldPort`:
//
// - a value: `editAt(node.pointer, value, values, find)`, which copes with a part some object lacks;
// - one axis of a vector: `editFor(node, axis, value, values)`;
// - Reset: `resetEdit(node, values)` (a field or a group), `resetComponent(schema, values)`;
// - a choice or variant: `option.write`; an optional switched on: `node.enabled`, off: `null`;
// - a list or map: the whole new array or object at the node's pointer, new parts from
//   `newItem` / `newEntry`.
//
// Numbers are in engine units. `displayFor(node.unit, tickRate)` converts to the shown ones and
// `toWrite` back, without moving an unedited value. A slider writes `dragValue(raw, …)`, which
// rounds to three digits; a typed number is not rounded. Colours are linear: `splitColour` and
// `joinColour` give the hex box its sRGB.

export { resetComponent, resetEdit } from './changed.ts'
export { withValue } from './pointer.ts'
export { joinColour, splitColour, type Colour } from './colour.ts'
export { helpFor } from './help.ts'
export { labelFor } from './labels.ts'
export { editAt, editEach, editFor, mixedPointers, send, type Edit, type FieldPort, type Find } from './mixed.ts'
export {
  childrenOf,
  componentInfo,
  deriveForm,
  type ComponentInfo,
  type FieldNode,
  type NodeBase,
  type NodeKind,
  type NumberInfo,
  type Option,
  type Range,
} from './model.ts'
export { displayFor, toWrite, type Display } from './units.ts'
export type { Unit, ValueSource } from './wire.ts'
export { dragValue } from '../../viewer/slider.ts'
export type { EntityRef, OverrideProps, PickerProps, Pickers } from './context.ts'
export type { FormError } from './errors.ts'
export { SchemaForm, type SchemaFormProps } from './SchemaForm.tsx'
