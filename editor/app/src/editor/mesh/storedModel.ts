// The Models view's last selection, kept so that switching views (which unmounts it) does not lose
// what stands on the stage. Stored as `<kind>:<relPath>`.

/** The key predates the view's name; renaming it would lose the selection a user has stored. */
export const MODEL_KEY = 'ludion.editor.sculptModel';

export interface StageModel {
  readonly kind: 'mesh' | 'character';
  /** Relative to `meshesRoot`. */
  readonly relPath: string;
}

export function readStoredModel(): StageModel | null {
  let stored: string | null = null;
  try {
    stored = localStorage.getItem(MODEL_KEY);
  } catch {
    return null;
  }
  if (stored === null) {
    return null;
  }
  const cut = stored.indexOf(':');
  const kind = cut < 0 ? '' : stored.slice(0, cut);
  // Anything else, a bare path included, names a model this view cannot stage.
  return kind === 'mesh' || kind === 'character' ? { kind, relPath: stored.slice(cut + 1) } : null;
}
