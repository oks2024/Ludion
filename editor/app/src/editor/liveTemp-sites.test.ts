// Class gate: a live suite makes its folders through `liveEngine.ts`. A suite's body runs even when
// the suite is skipped and its hooks do not, so a folder made there stays behind.

import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const APP_SRC_DIR = fileURLToPath(new URL('../', import.meta.url));
const EXCEPTIONS = ['App.live.test.tsx', 'editor/undo.live.test.ts'];

describe('live test folder sites', () => {
  it('no live test makes or copies a folder of its own', () => {
    const offenders = readdirSync(APP_SRC_DIR, { recursive: true })
      .map((entry) => entry.split('\\').join('/'))
      .filter((path) => /\.live\.test\.tsx?$/.test(path) && !EXCEPTIONS.includes(path))
      .filter((path) => /\b(mkdtempSync|cpSync)\b/.test(readFileSync(join(APP_SRC_DIR, path)).toString()));
    expect(offenders).toEqual([]);
  });
});
