// The one gate of the window: `App` installs it with its dialog, and whatever would run something of
// a project asks `ensureTrusted` first.

import { invoke } from '@tauri-apps/api/core';
import { useEffect, useRef } from 'react';
import { dropRefusals } from '../terminal/drawerState';
import type { ChoiceBroker } from './choice';
import { resolveProjectDir } from './projectDir';
import { createTrustGate, NOT_TRUSTED, type EnsureTrusted } from './trust';

/** Set once this window profile has handed its recent projects over. The recents live in the same
 *  storage, so clearing it loses both. */
const HANDED_OVER_KEY = 'ludion.editor.recentProjectsHandedOver';

/** Whether this is the one time to hand them over. Marked before the call, whatever comes of it: a
 *  later run would take over projects refused since. A mark that cannot be kept hands nothing. */
function firstHandOver(): boolean {
  try {
    if (localStorage.getItem(HANDED_OVER_KEY) !== null) {
      return false;
    }
    localStorage.setItem(HANDED_OVER_KEY, '1');
    return true;
  } catch {
    return false;
  }
}

let gate: EnsureTrusted | null = null;
/** The hand-over of the projects opened before there was a list; nothing is asked until it ends. */
let adopted: Promise<unknown> = Promise.resolve();

/** `createTrustGate`'s gate; with none installed, nothing is trusted. A yes takes the folder's
 *  refusal off the terminal panel, wherever it was asked from. */
export const ensureTrusted: EnsureTrusted = async (dir, level, stillWanted) => {
  await adopted;
  if (gate === null) {
    return { ok: false, why: NOT_TRUSTED };
  }
  const outcome = await gate(dir, level, stillWanted);
  if (outcome.ok || outcome.trusted) {
    dropRefusals(dir);
  }
  return outcome;
};

export function useTrust({
  choose,
  notify,
  repoRoot,
  stored,
}: {
  readonly choose: ChoiceBroker['choose'];
  readonly notify: (notice: string) => void;
  /** `null` until the host has answered. */
  readonly repoRoot: string | null;
  /** The recent projects and the current one, as stored. A launch argument is not among them. */
  readonly stored: readonly string[];
}): void {
  useEffect(() => {
    gate = createTrustGate({
      check: (dir) => invoke('project_trust', { dir }),
      trust: (dir, seen) => invoke('trust_project', { dir, seen }),
      choose,
      notify,
    });
    return () => {
      gate = null;
    };
  }, [choose, notify]);

  const handedOver = useRef(false);
  useEffect(() => {
    if (repoRoot === null || handedOver.current) {
      return;
    }
    handedOver.current = true;
    // An empty list still makes the host's list, so nothing is taken over later.
    const dirs = firstHandOver() ? stored.map((dir) => resolveProjectDir(dir, repoRoot)).filter((dir) => dir !== '') : [];
    adopted = invoke('adopt_recent_projects', { dirs }).catch((err: unknown) => {
      console.warn(`adopt_recent_projects failed: ${String(err)}`);
    });
  }, [repoRoot, stored]);
}
