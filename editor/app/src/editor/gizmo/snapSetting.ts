// The snap steps as remembered text, so they outlive the viewport being unmounted.

import type { SnapSettings } from './drag';

export const SNAP_SETTING_KEY = 'ludion.editor.snap';

export function formatSnapSetting(snap: SnapSettings): string {
  return JSON.stringify(snap);
}

/** Every channel that was not stored as a positive number is off. */
export function parseSnapSetting(text: string | null): SnapSettings {
  let stored: Partial<Record<keyof SnapSettings, unknown>> = {};
  try {
    stored = (JSON.parse(text ?? 'null') as typeof stored | null) ?? {};
  } catch {
    // Unreadable text is the same as none.
  }
  const step = (v: unknown) => (typeof v === 'number' && Number.isFinite(v) && v > 0 ? v : 0);
  return { translateStep: step(stored.translateStep), rotateStepDeg: step(stored.rotateStepDeg), scaleStep: step(stored.scaleStep) };
}
