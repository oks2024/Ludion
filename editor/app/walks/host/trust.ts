// `src-tauri/src/trust.rs` with the answer already given: the walk's project is trusted, and no list
// is read or written.

import type { Commands, HostContext } from './context.ts';

export function trustCommands(_ctx: HostContext): Commands {
  const report = ({ dir }: { dir?: unknown }) => ({
    state: 'trusted',
    path: String(dir),
    files: [],
    seen: 'walk',
    problem: null,
    notice: null,
    shownBefore: false,
  });
  return {
    project_trust: report,
    trust_project: report,
    adopt_recent_projects: () => true,
  };
}
