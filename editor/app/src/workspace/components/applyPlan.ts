// Runs an action that has no popup of its own, and says how it went.

import { showToast } from '../ui/index.ts'
import { isRefusal, type Plan, type PlanContext, type Planned } from './plan.ts'
import type { RunResult } from './runPlan.ts'

export type Run = (plan: Plan) => Promise<RunResult>

export const RELOADED =
  'The scene was loaded again since this was chosen, so nothing was changed. Select the object again, then retry.'
export const UNREACHABLE = 'That did not work. Check that the engine is still running, then try again.'

/** Resolves to whether it was done. */
export async function applyPlan(planned: Planned, run: Run): Promise<boolean> {
  if (isRefusal(planned)) {
    showToast({ message: planned.refused, error: true })
    return false
  }
  let result: RunResult
  try {
    result = await run(planned)
  } catch {
    showToast({ message: UNREACHABLE, error: true })
    return false
  }
  if (!result.ok) {
    const { detail } = result
    showToast({
      message: result.message,
      error: true,
      action: { label: 'Details', run: () => showToast({ message: detail, error: true }) },
    })
    return false
  }
  if (result.notes.length > 0) showToast({ message: result.notes.join(' ') })
  return true
}

/** Plans against what is there now, and only in the scene load `load` the ids were taken in. */
export async function applyFresh(
  context: () => Promise<PlanContext>,
  load: string,
  plan: (ctx: PlanContext) => Planned,
  run: Run,
): Promise<boolean> {
  let planned: Planned
  try {
    const ctx = await context()
    planned = ctx.scene.load === load ? plan(ctx) : { refused: RELOADED }
  } catch {
    planned = { refused: UNREACHABLE }
  }
  return applyPlan(planned, run)
}
