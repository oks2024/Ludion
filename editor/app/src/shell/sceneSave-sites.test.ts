// Class gate: only `sceneSave.ts` sends `scene.save`, so no exit can write a played world unasked.

import { readFileSync, readdirSync } from 'node:fs';
import { extname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const APP_SRC_DIR = fileURLToPath(new URL('../', import.meta.url));
const SAVE_COMMAND = /method:\s*["'`]scene\.save["'`]/;

describe('scene.save sites', () => {
  it('only shell/sceneSave.ts builds the command', () => {
    const offenders = readdirSync(APP_SRC_DIR, { recursive: true })
      .filter((entry) => ['.ts', '.tsx'].includes(extname(entry)))
      .map((entry) => entry.split('\\').join('/'))
      .filter((path) => !path.endsWith('.d.ts') && !path.includes('.test.') && path !== 'shell/sceneSave.ts')
      .filter((path) => SAVE_COMMAND.test(readFileSync(join(APP_SRC_DIR, path)).toString()));
    expect(offenders).toEqual([]);
  });
});
