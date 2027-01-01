// The component catalogue, Add and Remove, collider fitting and copy and paste. A view builds a
// `PlanContext`, asks for a plan, shows its refusal, and hands it to `runPlan`, whose notes are the
// ones to show.
//
// The join must supply:
// - `scene.load`: a new value at every scene load, so that a paste never trusts an old entity id.
// - `scene.physics`: `'unknown'` until the blocks were read.
// - `record(entries, label, settings)`: one undo step of both. Undo inverts the entries, then sends
//   `scene.settings` with `settings.previous`; redo sends `settings.next`, then redoes the entries.
// - `settings`: `scene.settings`, once the engine has it.

export { catalogueOf, describeComponent, CATALOGUE, GROUPS, type CatalogueRow, type Group } from './catalogue.ts'
export { searchComponents } from './search.ts'
export { missingFor, conflictFor, NEEDS, CONFLICTS, PRECONDITIONS, NEEDS_PHYSICS, type Need } from './needs.ts'
export { startValue, withChoice, type Choice, type StartValue } from './startValue.ts'
export { fitCollider, type Fit, type FitInput } from './fitCollider.ts'
export { planAdd, planAddCollider, planRemove, choicesFor, type AddOptions } from './actions.ts'
export {
  copyComponent,
  copyObjects,
  planPasteComponent,
  planPasteObjects,
  readClip,
  writeClip,
  putClip,
  takeClip,
  type Clip,
  type ComponentClip,
  type ObjectsClip,
  type SystemClipboard,
} from './clipboard.ts'
export { runPlan, type RunDeps, type RunResult, type SettingsChange } from './runPlan.ts'
export {
  isRefusal,
  type Bounds,
  type ObjectFacts,
  type Plan,
  type PlanContext,
  type PlanOp,
  type Planned,
  type Refusal,
  type SceneFacts,
  type SizeFacts,
} from './plan.ts'
export type { EditOp, SceneSettings } from './wire.ts'
export { AddComponent, type AddComponentProps } from './AddComponent.tsx'
export type { AssetChoiceProps, ObjectChoiceProps, ChoiceRenderers } from './ChoicePage.tsx'
export { applyPlan, type Run } from './applyPlan.ts'
export { componentMenu, type ComponentMenuInput } from './componentMenu.ts'
export { componentCommands, type ComponentHost } from './componentCommands.ts'
