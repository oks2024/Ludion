// One slot's build state, kept current. `null` until the host answers, and always in the plain
// browser page, which has no host.

import { useEffect, useState } from 'react';
import type { StageSlot } from '../../shell/host';
import { isTauri } from '../../shell/tauri';
import { onBuildState, stageBuildState, type BuildState } from './host';

export interface ReceivedBuild {
  readonly state: BuildState;
  /** `Date.now()` when it arrived: `elapsedMs` counts on from here. */
  readonly receivedAt: number;
}

export function useBuildState(slot: StageSlot): ReceivedBuild | null {
  const [build, setBuild] = useState<ReceivedBuild | null>(null);
  useEffect(() => {
    setBuild(null);
    if (!isTauri()) {
      return;
    }
    let cancelled = false;
    let unlisten: (() => void) | null = null;
    // The newest run taken so far, outside React so that the late answer can be compared with it.
    let run = -1;
    const take = (state: BuildState): void => {
      run = state.run;
      setBuild({ state, receivedAt: Date.now() });
    };
    void onBuildState(slot, (state) => {
      if (!cancelled && state.run >= run) {
        take(state);
      }
    }).then((off) => {
      if (cancelled) {
        off();
        return;
      }
      unlisten = off;
      // A host that cannot answer leaves the events to speak.
      stageBuildState(slot).then(
        (answer) => {
          // An event of the same run is newer than the answer.
          if (!cancelled && answer.run > run) {
            take(answer);
          }
        },
        () => {},
      );
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [slot]);
  return build;
}
