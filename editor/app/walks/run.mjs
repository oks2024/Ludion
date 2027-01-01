// `node editor/app/walks/run.mjs [name…]`: runs the walks, all or those whose file name matches.
// See README.md.

import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { findBrowser } from './harness/browser.mjs';

const app = fileURLToPath(new URL('../', import.meta.url));

function skip(why) {
  console.log(`walks skipped: ${why}`);
  process.exit(0);
}

const binary = process.env.LUDION_BIN;
if (!binary) skip('LUDION_BIN is not set (it names the built `ludion`)');
if (!existsSync(binary)) {
  console.error(`walks: LUDION_BIN names no file: ${binary}`);
  process.exit(1);
}
if (findBrowser() === null) skip('no Chrome or Edge on this machine (LUDION_BROWSER names one)');

const vitest = join(dirname(createRequire(join(app, 'package.json')).resolve('vitest/package.json')), 'vitest.mjs');
const child = spawn(process.execPath, [vitest, 'run', '--config', 'walks/vitest.config.ts', ...process.argv.slice(2)], {
  cwd: app,
  stdio: 'inherit',
  env: { ...process.env, LUDION_BIN: resolve(binary) },
});
for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) process.on(signal, () => child.kill(signal));
child.on('exit', (code) => process.exit(code ?? 1));
