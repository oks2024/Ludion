// The engine a `*.live.test.ts` runs against. The suites run when `LUDION_BIN` names the binary,
// which `check.mjs` sets for its `vitest-live` step; a plain test run skips them, so it neither holds
// `ludion.exe` open against a relink nor judges a stale build. To run them by hand, from `editor/app`:
//   cargo build -p ludion-cli
//   LUDION_BIN="$PWD/../../target/debug/ludion" LUDION_FORBID_GPU=1 npx vitest run live.test
// (on Windows, `ludion.exe`). The engine serves without a GPU. Unset, a suite is skipped and says
// why; with it set, an engine that does not start is a failure.

import { spawn, type ChildProcess } from 'node:child_process';
import { existsSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterEach } from 'vitest';

// `process` is a Node global not in this project's DOM-oriented lib types.
const proc = (globalThis as unknown as { process: { env: Record<string, string | undefined> } })
  .process;
export const repo = fileURLToPath(new URL('../../../../', import.meta.url));
const binary = proc.env.LUDION_BIN ?? '';

export type Served = { url: string; child: ChildProcess };

// The step runs beside clippy and the test build, so no short limit decides; each wait ends early.
export const SLOW_MS = 60_000;

// A test that times out never reaches its `finally`, so what is still alive is killed after each
// test.
const children = new Set<ChildProcess>();
// SIGKILL: the engine catches the default SIGTERM, which a stuck one never gets to act on.
const kill = (child: ChildProcess): boolean => child.kill('SIGKILL');
afterEach(() => {
  for (const child of children) kill(child);
});

/** Serves `scene` on an OS-chosen port; rejects with the child's output if it never listens. */
export function serve(scene: string, { paused }: { readonly paused: boolean }): Promise<Served> {
  const args = ['serve', '--scene', scene, '--addr', '127.0.0.1:0', ...(paused ? ['--paused'] : [])];
  const child = spawn(binary, args);
  children.add(child);
  child.on('exit', () => children.delete(child));
  return new Promise((resolve, reject) => {
    let out = '';
    const fail = (why: string): void => {
      clearTimeout(timer);
      kill(child);
      reject(new Error(`ludion serve ${why}:\n${out}`));
    };
    const timer = setTimeout(() => fail('did not listen within 60 s'), 60_000);
    child.stderr?.on('data', (chunk) => (out += String(chunk)));
    child.stdout?.on('data', (chunk) => {
      out += String(chunk);
      const url = /^listening on (ws:\/\/\S+)/m.exec(out)?.[1];
      if (url === undefined) return;
      clearTimeout(timer);
      resolve({ url, child });
    });
    child.on('error', (error) => fail(error.message));
    child.on('exit', (code) => fail(`exited with ${code}`));
  });
}

/** A save's result, reason and error included, as the message of an assertion on it. */
export const said = (result: object): string =>
  Object.entries(result)
    .map(([key, value]) => `${key}: ${String(value)}`)
    .join(', ');

/** Why a live suite is skipped, or `null`; throws when `LUDION_BIN` is set and no engine starts. */
export async function engineUnavailable(): Promise<string | null> {
  if (binary === '') {
    return 'LUDION_BIN is not set';
  }
  if (!existsSync(binary)) {
    throw new Error(`LUDION_BIN names no file: ${binary}`);
  }
  (await serve(join(repo, 'examples', 'gallery', 'camera-rig.yaml'), { paused: true })).child.kill();
  return null;
}
