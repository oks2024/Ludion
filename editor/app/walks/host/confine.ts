// `src-tauri/src/confine.rs`: which paths the host reads and writes, with its refusals word for word.

import { existsSync, lstatSync, readFileSync, realpathSync } from 'node:fs';
import { dirname, isAbsolute, join, relative, sep } from 'node:path';
import type { HostContext } from './context.ts';
import { readProject } from './project.ts';

const real = (path: string): string => realpathSync.native(path);

function within(path: string, root: string): boolean {
  const rel = relative(root.toLowerCase(), path.toLowerCase());
  return rel === '' || (rel !== '..' && !rel.startsWith(`..${sep}`) && !isAbsolute(rel));
}

function nearestExisting(path: string): string | null {
  for (let at = path; ; at = dirname(at)) {
    if (lstatSync(at, { throwIfNoEntry: false }) !== undefined) return at;
    if (dirname(at) === at) return null;
  }
}

function isProject(dir: string): boolean {
  if (!existsSync(join(dir, 'ludion.toml'))) return false;
  try {
    readProject(dir);
    return true;
  } catch {
    return false;
  }
}

export function check(ctx: HostContext, path: string): void {
  if (path === '' || path.includes('\0') || !isAbsolute(path)) {
    throw `\`${path}\` is not an absolute path; the editor host resolves nothing against its own working directory.`;
  }
  if (path.split(/[/\\]/).includes('..')) {
    throw `\`${path}\` climbs with \`..\`; pass the resolved absolute path.`;
  }
  const outside = `\`${path}\` is outside the engine checkout and every Ludion project: the editor host only reads and writes under the repo (\`${ctx.repoRoot}\`) or a directory holding a ludion.toml.`;
  const existing = nearestExisting(path);
  if (existing === null) throw outside;
  let canonical: string;
  try {
    canonical = real(existing);
  } catch {
    throw outside;
  }
  if (within(canonical, real(ctx.repoRoot))) return;
  for (let dir = canonical; ; dir = dirname(dir)) {
    if (isProject(dir)) return;
    if (dirname(dir) === dir) throw outside;
  }
}

/** {@link check}, and the walk's own rule: it writes only inside its project copy. */
export function checkWrite(ctx: HostContext, path: string): void {
  check(ctx, path);
  const existing = nearestExisting(path);
  if (existing === null || !within(real(existing), real(ctx.projectDir))) {
    ctx.fail(`the editor tried to write outside the walk's project: ${path}`);
    throw `\`${path}\` is outside this walk's project; nothing was written.`;
  }
}

export const readText = (path: string): string => {
  try {
    return new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(readFileSync(path));
  } catch (error) {
    throw String((error as Error).message);
  }
};
