// Class gate for lossless component values: `JSON.parse` rounds a u64 above 2^53 and
// `JSON.stringify` throws on the bigint `parseWire` yields instead. Every `JSON` call in the app is
// listed here with why it holds no component value; anything else goes through `wireJson.ts`.

import { readdirSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const APP_SRC_DIR = fileURLToPath(new URL('../', import.meta.url));
const JSON_CALL = /\bJSON\.(parse|stringify)\(/g;
const COMMENT = /^\s*(\/\/|\*|\/\*)/;

const ALLOWED: Readonly<Record<string, { readonly calls: number; readonly why: string }>> = {
  'App.tsx': { calls: 1, why: 'recent project folders' },
  'shell/recents.ts': { calls: 1, why: 'recent project folders' },
  'terminal/opencode.ts': { calls: 1, why: 'agent settings' },
  'terminal/cache.ts': { calls: 1, why: "the agent's status line" },
  'terminal/spawnConfig.ts': { calls: 2, why: 'agent settings' },
  'protocol/client.ts': { calls: 2, why: 'the hello handshake' },
  'protocol/wireJson.ts': { calls: 5, why: 'the wire helpers themselves' },
  'perf/PerformanceView.tsx': { calls: 3, why: 'profile captures: timings and counts' },
  'views/GenerationView.tsx': { calls: 1, why: 'a generation run record' },
  'editor/camera/useViewCamera.ts': { calls: 2, why: 'the stored camera pose' },
  'editor/voxel/readout.ts': { calls: 1, why: 'voxel command output' },
  'editor/voxel/edit.ts': { calls: 1, why: 'quoting one glyph' },
  'editor/systems/devStatus.ts': { calls: 1, why: 'the dev status file' },
  'editor/gizmo/snapSetting.ts': { calls: 2, why: 'the stored snap steps' },
};

/** Every `JSON` call outside comments, per file. */
function calls(): Record<string, number> {
  const found: Record<string, number> = {};
  for (const path of readdirSync(APP_SRC_DIR, { recursive: true }).map((p) => String(p).replaceAll('\\', '/')).sort()) {
    if (!/\.tsx?$/.test(path) || /\.test\./.test(path)) continue;
    const code = readFileSync(`${APP_SRC_DIR}${path}`).toString().split('\n').filter((line) => !COMMENT.test(line));
    const count = code.join('\n').match(JSON_CALL)?.length ?? 0;
    if (count > 0) found[path] = count;
  }
  return found;
}

describe('component-value JSON sites', () => {
  it('lists every JSON call of the app with its reason', () => {
    const found = calls();
    const wrong = [...new Set([...Object.keys(found), ...Object.keys(ALLOWED)])].flatMap((path) => {
      const now = found[path] ?? 0;
      const listed = ALLOWED[path]?.calls ?? 0;
      if (now > listed) return [`${path}: use parseWire/stringifyWire, or list it here with a reason`];
      return now < listed ? [`${path}: lists ${listed} calls, has ${now}; correct the entry`] : [];
    });
    expect(wrong).toEqual([]);
  });
});
