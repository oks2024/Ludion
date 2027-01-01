// The gizmo's snap steps, kept across the viewport being unmounted and the editor being closed.

import { useEffect, useState, type Dispatch, type SetStateAction } from 'react';
import type { SnapSettings } from '../editor/gizmo/drag';
import { formatSnapSetting, parseSnapSetting, SNAP_SETTING_KEY } from '../editor/gizmo/snapSetting';

export function useSnapSetting(): [SnapSettings, Dispatch<SetStateAction<SnapSettings>>] {
  const [snap, setSnap] = useState<SnapSettings>(() => {
    try {
      return parseSnapSetting(window.localStorage.getItem(SNAP_SETTING_KEY));
    } catch {
      return parseSnapSetting(null); // Storage denied: everything off.
    }
  });
  useEffect(() => {
    try {
      window.localStorage.setItem(SNAP_SETTING_KEY, formatSnapSetting(snap));
    } catch {
      // Storage denied: the setting lasts as long as the viewport.
    }
  }, [snap]);
  return [snap, setSnap];
}
