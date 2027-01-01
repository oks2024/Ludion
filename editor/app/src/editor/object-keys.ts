// The keys that act on the selected object: Delete (Backspace on macOS) and Ctrl/Cmd+D.

import { useEffect, useRef } from 'react';
import { isTextEditingTarget } from '../viewer/keymap';

export type ObjectAction = 'delete' | 'duplicate';

/** The views that show the scene's selection. */
export const SCENE_VIEWS: ReadonlySet<string> = new Set(['level-designer', 'game-designer', 'lighter', 'art-director']);

export function isMac(): boolean {
  return typeof navigator !== 'undefined' && /Mac/.test(navigator.platform);
}

type Press = Pick<KeyboardEvent, 'key' | 'ctrlKey' | 'metaKey' | 'altKey' | 'shiftKey' | 'repeat' | 'defaultPrevented' | 'target'>;

/** What `press` asks for, or `null`: never while typing, on a held key or a key already taken. */
export function objectKeyAction(press: Press, mac: boolean): ObjectAction | null {
  if (press.defaultPrevented || press.repeat || press.altKey || press.shiftKey || isTextEditingTarget(press.target)) {
    return null;
  }
  const command = mac ? press.metaKey : press.ctrlKey;
  if (command) {
    return press.key.toLowerCase() === 'd' ? 'duplicate' : null;
  }
  if (press.ctrlKey || press.metaKey) {
    return null;
  }
  return press.key === 'Delete' || (mac && press.key === 'Backspace') ? 'delete' : null;
}

let pointerHeld = false;
if (typeof window !== 'undefined') {
  const note = (event: Event): void => {
    pointerHeld = event.type === 'pointerdown' || (event.type === 'pointermove' && (event as PointerEvent).buttons !== 0);
  };
  for (const type of ['pointerdown', 'pointermove', 'pointerup', 'pointercancel', 'blur']) {
    window.addEventListener(type, note, true);
  }
}

/** Whether an editing key would act under the user's hands: during a drag, which an undo or a delete
 *  would cross, or with the project or scene list open. */
export function keysHeldBack(): boolean {
  return pointerHeld || document.querySelector('.project-switcher-popover, .scene-picker-popover') !== null;
}

export function useObjectKeys(enabled: boolean, onDelete: () => void, onDuplicate: () => void): void {
  const actions = useRef({ delete: onDelete, duplicate: onDuplicate });
  actions.current = { delete: onDelete, duplicate: onDuplicate };
  useEffect(() => {
    if (!enabled) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent): void => {
      const action = objectKeyAction(event, isMac());
      if (action !== null) {
        event.preventDefault();
        if (!keysHeldBack()) actions.current[action]();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [enabled]);
}
