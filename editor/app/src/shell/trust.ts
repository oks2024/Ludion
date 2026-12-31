// The question before anything of a project runs. The host keeps the list of projects the human said
// yes to and refuses the others (`src-tauri/src/trust.rs`); this asks, and records the answer
// there. Pure: the host calls and the dialog arrive as arguments.

import type { ChoiceRequest } from './choice';

/** `trust::TrustReport`. */
export interface TrustReport {
  readonly state: 'trusted' | 'unknown' | 'agentFilesChanged';
  /** The project folder, to show. */
  readonly path: string;
  /** The agent files there are, from the project folder. */
  readonly files: readonly string[];
  /** Stands for the files and their contents; a yes hands it back. */
  readonly seen: string;
  /** Why the agent files cannot be compared: then no yes opens an agent terminal. */
  readonly problem: string | null;
  /** Why a yes holds only until the editor closes. */
  readonly notice: string | null;
  /** Whether agent files were shown for this project before. */
  readonly shownBefore: boolean;
}

/** `build`: the game and the Generation verbs. `agent`: a terminal as well. */
export type TrustLevel = 'build' | 'agent';

export type TrustOutcome =
  | { readonly ok: true }
  /** `trusted`: the folder is trusted all the same, and only what asked has gone. */
  | { readonly ok: false; readonly why: string; readonly trusted?: true };

export const NOT_TRUSTED = "This project isn't trusted: nothing of it runs.";
export const AGENT_DECLINED = 'The agent settings of this project were not accepted: no terminal was opened.';
const MOVED_ON = 'Another project was opened before the answer: nothing was started.';

/** The fragment of every refusal of the host (`trust.rs`); keep the two in step. */
const REFUSAL = 'is not trusted to run';

export function isTrustRefusal(err: unknown): boolean {
  const text = typeof err === 'string' ? err : err instanceof Error ? err.message : '';
  return text.includes(REFUSAL);
}

/** A file that alone says what claude or opencode do. */
const SETTINGS = /^(\.\.\/)*((\.opencode\/)?(opencode\.jsonc?|tui\.jsonc?)|\.mcp\.json|\.claude\/settings(\.local)?\.json)$/i;
/** The folder a file of one of the trees is counted under. */
const TREE = /^((?:\.\.\/)*(?:\.claude\/[^/]+|\.agents\/skills|\.opencode(?:\/[^/]+(?=\/))?))\//;

/** A name or path of the project, unable to add a line to the question or turn its text round. */
function shown(text: string): string {
  return text.replace(/[\p{Cc}\p{Zl}\p{Zp}\p{Bidi_Control}]/gu, '\ufffd');
}

/** Plugins run by themselves; skills are only read. */
function rank(folder: string): number {
  return /\.opencode\/plugins?$/.test(folder) ? 0 : /skills?$/.test(folder) ? 2 : 1;
}

/** Every settings file by name first, then every other link and file, so that none hides among
 *  many; then one line a folder. */
function names(files: readonly string[]): string {
  const settings: string[] = [];
  const single: string[] = [];
  const folders = new Map<string, number>();
  for (const file of files) {
    const link = file.indexOf(' -> ');
    const folder = TREE.exec(file)?.[1];
    if (SETTINGS.test(link < 0 ? file : file.slice(0, link))) {
      settings.push(file);
    } else if (link >= 0 || folder === undefined) {
      single.push(file);
    } else {
      folders.set(folder, (folders.get(folder) ?? 0) + 1);
    }
  }
  const counted = [...folders]
    .sort(([a], [b]) => rank(a) - rank(b))
    .map(([folder, count]) => `${folder} (${count} ${count === 1 ? 'file' : 'files'})`);
  return [...settings, ...single, ...counted].map(shown).join('\n');
}

const NO = 'no';
const YES = 'yes';

/** "Run this project?", asked of a project the list does not have. */
export function runQuestion(report: TrustReport): ChoiceRequest {
  const lines = [
    shown(report.path),
    '',
    'Running a project builds and starts its code on this computer. Say yes only if you trust where it comes from.',
  ];
  if (report.files.length > 0) {
    lines.push('', 'It also has settings that claude or opencode would use:', names(report.files));
  }
  if (report.problem !== null) {
    lines.push('', `No agent terminal will open: ${shown(report.problem)}.`);
  }
  return {
    title: 'Run this project?',
    message: lines.join('\n'),
    buttons: [
      { id: NO, label: "Don't run" },
      { id: YES, label: 'Trust and run' },
    ],
    cancel: NO,
  };
}

/** Asked before a terminal of a trusted project whose agent files are not the ones shown. */
export function agentQuestion(report: TrustReport): ChoiceRequest {
  return {
    title: report.shownBefore
      ? 'The agent settings of this project have changed'
      : 'This project has settings for claude or opencode',
    message: [shown(report.path), '', report.files.length > 0 ? names(report.files) : 'None are left.'].join('\n'),
    buttons: [
      { id: NO, label: "Don't open" },
      { id: YES, label: 'Trust and open' },
    ],
    cancel: NO,
  };
}

export interface TrustDeps {
  readonly check: (dir: string) => Promise<TrustReport>;
  readonly trust: (dir: string, seen: string) => Promise<TrustReport>;
  /** The button pressed, or null when another question is open. */
  readonly choose: (request: ChoiceRequest) => Promise<string | null>;
  readonly notify: (notice: string) => void;
}

export type EnsureTrusted = (
  dir: string,
  level: TrustLevel,
  /** Whether what asked still wants `dir`, read after the answer. */
  stillWanted?: () => boolean,
) => Promise<TrustOutcome>;

/** Ask only what the host would refuse, once: a no, or a question that could not be shown, is
 *  asked again only when something asks for the project again. */
export function createTrustGate(deps: TrustDeps): EnsureTrusted {
  const enough = (report: TrustReport, level: TrustLevel): boolean =>
    report.state === 'trusted' || (level === 'build' && report.state !== 'unknown');
  return async (dir, level, stillWanted = () => true) => {
    const declined = { ok: false, why: NOT_TRUSTED } as const;
    let report = await deps.check(dir);
    if (!enough(report, level)) {
      const unknown = report.state === 'unknown';
      if (!unknown && report.problem !== null) {
        return { ok: false, why: `No agent terminal opens: ${report.problem}.` };
      }
      const answer = await deps.choose(unknown ? runQuestion(report) : agentQuestion(report));
      if (answer !== YES) {
        return unknown ? declined : { ok: false, why: AGENT_DECLINED };
      }
      report = await deps.trust(dir, report.seen);
      if (report.notice !== null) {
        deps.notify(report.notice);
      }
      if (!enough(report, level)) {
        const why =
          report.problem !== null
            ? `No agent terminal opens: ${report.problem}.`
            : 'The project changed while the question was open: ask again.';
        return { ok: false, why };
      }
    }
    return stillWanted() ? { ok: true } : { ok: false, why: MOVED_ON, trusted: true };
  };
}
