// What one Ctrl+Z or Ctrl+Y does and what the app must then do about it. The caller only applies it.

import { type DiagnosticView, diagnosticText, toDiagnostic } from '../viewer/diagnostic';
import { loadEntityRefs, type EntityRefIndex } from './entityRefs';
import { type CallFn, HISTORY_CUT, type Remap, type UndoHistory, executeUndo, stepDiagnostic } from './undo';

export interface UndoStepReport {
  /** False on an empty stack: nothing to show or change. */
  readonly stepped: boolean;
  readonly diagnostic: DiagnosticView | null;
  /** The world changed, so the scene is unsaved, whether or not the step succeeded. */
  readonly edited: boolean;
  /** Respawned ids, for the selection and for later writes. */
  readonly remaps: readonly Remap[];
  readonly refs: EntityRefIndex;
}

export async function runUndoStep(history: UndoHistory, step: typeof executeUndo, call: CallFn): Promise<UndoStepReport> {
  const nothing: UndoStepReport = { stepped: false, diagnostic: null, edited: false, remaps: [], refs: new Map() };
  if (history.entityRefs === null) {
    try {
      const facts = await loadEntityRefs(call);
      history.setEntityRefs(facts.refs, facts.fields);
    } catch (err) {
      return { ...nothing, stepped: true, diagnostic: toDiagnostic(err) };
    }
  }
  const refs = history.entityRefs ?? nothing.refs;
  const result = await step(history, call);
  if (result === null) {
    return step === executeUndo && history.isCut
      ? { ...nothing, stepped: true, diagnostic: { code: null, message: HISTORY_CUT, help: null } }
      : nothing;
  }
  return {
    stepped: true,
    diagnostic: stepDiagnostic(result),
    edited: result.ok ? result.idle !== true : result.landed === true,
    remaps: result.remaps ?? [],
    refs,
  };
}

/**
 * The banner of undo steps asked for while others are still running. Each step would otherwise replace
 * what the one before it said, so theirs are shown together, each text once.
 */
export function createStepBanner() {
  let pending = 0;
  const said = new Map<string, DiagnosticView>();
  return {
    asked(): void {
      if (pending === 0) said.clear();
      pending += 1;
    },
    /** What to show now; `undefined` (a step that was dropped, or had nothing to do) leaves the banner. */
    finished(diagnostic: DiagnosticView | null | undefined): DiagnosticView | null | undefined {
      pending -= 1;
      if (diagnostic === undefined) return undefined;
      if (diagnostic !== null) said.set(diagnosticText(diagnostic), diagnostic);
      if (said.size <= 1) return said.values().next().value ?? null;
      return { code: null, message: [...said.keys()].join(' '), help: null };
    },
  };
}
