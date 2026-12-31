// What the terminal drawer knows of each view, outside the component: one drawer serves every view
// and can be unmounted, while a spawn takes as long as a build. Its outcome has to reach the view
// that asked for it, whatever is on screen by then. Plain, so it is unit-tested.

import { NOT_TRUSTED } from '../shell/trust';

export interface DrawerError {
  readonly text: string;
  /** The project open when it was made: the panel shows it only while that one is. */
  readonly openDir: string;
  /** The folder it is about, which for the restart of an older tab is another one. */
  readonly folder: string;
}

export interface DrawerView {
  /** A spawn is under way. */
  readonly building: boolean;
  readonly error: DrawerError | null;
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

/** The error to put on screen while `projectDir` is open. */
export function shownError(view: DrawerView, projectDir: string): string | null {
  return view.error?.openDir === projectDir ? view.error.text : null;
}

/** Take the refusals of `folder` off every view: it is trusted now. Refused agent settings stay,
 *  since a yes to building does not accept them. */
export function dropRefusals(folder: string): void {
  for (const [viewId, view] of views) {
    if (view.error?.text === NOT_TRUSTED && view.error.folder === folder) {
      updateDrawerView(viewId, { error: null });
    }
  }
}

/** Run one spawn for the view, unless one is under way. `spawn` resolves to the new tab's id, and
 *  a rejection is the view's error. */
export async function spawnForView(
  viewId: string,
  where: Pick<DrawerError, 'openDir' | 'folder'>,
  spawn: () => Promise<string>,
): Promise<void> {
  if (drawerView(viewId).building) {
    return;
  }
  updateDrawerView(viewId, { building: true, error: null });
  try {
    const activeId = await spawn();
    updateDrawerView(viewId, { building: false, activeId, pending: null });
  } catch (err) {
    const text = err instanceof Error ? err.message : String(err);
    updateDrawerView(viewId, { building: false, error: { ...where, text } });
  }
}
