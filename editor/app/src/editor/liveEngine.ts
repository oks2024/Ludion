// The engine a `*.live.test.ts` runs against. The suites are opt-in: they run only when `LUDION_BIN`
// names the binary, so a plain test run neither holds `ludion.exe` open against a relink, nor judges
// a stale build, nor adds engines to the GPU's load. To run them, from `editor/app`:
//   cargo build -p ludion-cli
//   LUDION_BIN="$PWD/../../target/debug/ludion" npx vitest run live.test
// Unset, or with no GPU adapter, a suite is skipped and says why; naming a missing file fails.

import { spawn, type ChildProcess } from 'node:child_process';
import { existsSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

// `process` is a Node global not in this project's DOM-oriented lib types.
const proc = (globalThis as unknown as { process: { env: Record<string, string | undefined> } })
  .process;
export const repo = fileURLToPath(new URL('../../../../', import.meta.url));
const binary = proc.env.LUDION_BIN ?? '';

export type Served = { url: string; child: ChildProcess };

/** Serves `scene` on an OS-chosen port; rejects with the child's output if it never listens. */
export function serve(scene: string, { paused }: { readonly paused: boolean }): Promise<Served> {
  const args = ['serve', '--scene', scene, '--addr', '127.0.0.1:0', ...(paused ? ['--paused'] : [])];
  const child = spawn(binary, args);
  return new Promise((resolve, reject) => {
    let out = '';
    const fail = (why: string): void => {
      clearTimeout(timer);
      child.kill();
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

/** Why a live suite cannot run, or `null`. `L2003` is the one failure that skips; any other is left
 *  for the tests to report. */
export async function engineUnavailable(): Promise<string | null> {
  if (binary === '') {
    return 'LUDION_BIN is not set';
  }
  if (!existsSync(binary)) {
    throw new Error(`LUDION_BIN names no file: ${binary}`);
  }
  try {
    (await serve(join(repo, 'examples', 'gallery', 'camera-rig.yaml'), { paused: true })).child.kill();
  } catch (error) {
    if (String(error).includes('L2003')) return 'no GPU adapter (L2003)';
  }
  return null;
}
