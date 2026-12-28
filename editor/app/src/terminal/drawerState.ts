// What the terminal drawer knows of each view, outside the component: one drawer serves every view
// and can be unmounted, while a spawn takes as long as a build. Its outcome has to reach the view
// that asked for it, whatever is on screen by then. Plain, so it is unit-tested.

export interface DrawerView {
  /** A spawn is under way. */
  readonly building: boolean;
  readonly error: string | null;
  /** The tab on screen. */
  readonly activeId: string | null;
  /** Non-null while the human is choosing a model for a spawn that hasn't happened yet. */
  readonly pending: { readonly replaceId?: string } | null;
}

const IDLE: DrawerView = { building: false, error: null, activeId: null, pending: null };

const views = new Map<string, DrawerView>();
const listeners = new Set<() => void>();

/** The view's state; the same object until it changes. */
export function drawerView(viewId: string): DrawerView {
  return views.get(viewId) ?? IDLE;
}

export function updateDrawerView(viewId: string, patch: Partial<DrawerView>): void {
  views.set(viewId, { ...drawerView(viewId), ...patch });
  for (const listener of listeners) {
    listener();
  }
}

export function subscribeDrawer(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** Run one spawn for the view, unless one is under way. `spawn` resolves to the new tab's id, and
 *  a rejection is the view's error. */
export async function spawnForView(viewId: string, spawn: () => Promise<string>): Promise<void> {
  if (drawerView(viewId).building) {
    return;
  }
  updateDrawerView(viewId, { building: true, error: null });
  try {
    const activeId = await spawn();
    updateDrawerView(viewId, { building: false, activeId, pending: null });
  } catch (err) {
    updateDrawerView(viewId, { building: false, error: err instanceof Error ? err.message : String(err) });
  }
}
