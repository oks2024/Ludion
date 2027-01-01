// The engine a `*.live.test.ts` runs against. The suites run when `LUDION_BIN` names the binary,
// which `check.mjs` sets for its `vitest-live` step; a plain test run skips them, so it neither holds
// `ludion.exe` open against a relink nor judges a stale build. To run them by hand, from `editor/app`:
//   cargo build -p ludion-cli
//   LUDION_BIN="$PWD/../../target/debug/ludion" LUDION_FORBID_GPU=1 npx vitest run live.test
// (on Windows, `ludion.exe`). The engine serves without a GPU. Unset, a suite is skipped and says
// why; with it set, an engine that does not start is a failure.

import { spawn, type ChildProcess } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, afterEach, beforeAll } from 'vitest';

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
  // `close` comes also for an engine that never started.
  child.on('close', () => children.delete(child));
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

/** A temporary folder for one suite, to be called in its `describe` body. That body runs in a
 *  skipped suite too, but hooks do not: so the path is given at once, and only hooks make, fill and
 *  remove the folder. */
export function suiteFolder(prefix: string, fill: (folder: string) => void = () => {}): string {
  const folder = join(tmpdir(), `${prefix}${crypto.randomUUID()}`);
  beforeAll(() => {
    mkdirSync(folder);
    fill(folder);
  }, SLOW_MS);
  afterAll(async () => {
    // An engine holds its files until it has really ended. One served here by a test that timed out
    // is among them.
    await Promise.all(
      [...children].map((child) => {
        const closed = new Promise((done) => child.once('close', done));
        kill(child);
        return closed;
      }),
    );
    try {
      rmSync(folder, { recursive: true, force: true, maxRetries: 10 });
    } catch (error) {
      throw new Error(`a live suite left its folder behind: ${folder}: ${String(error)}`);
    }
  }, SLOW_MS);
  return folder;
}

/** A folder for one test inside a `suiteFolder`, which removes it. */
export const testFolder = (suite: string): string => mkdtempSync(join(suite, 't-'));

/** Copies the named files and folders of `examples/gallery` into `folder`. */
export function copyGallery(folder: string, names: readonly string[]): void {
  for (const name of names) {
    cpSync(join(repo, 'examples', 'gallery', name), join(folder, name), { recursive: true });
  }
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
