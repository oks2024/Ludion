// The installed Chrome or Edge the walks drive. `LUDION_BROWSER` names another Chromium build.

import { existsSync } from 'node:fs';
import { homedir } from 'node:os';
import { delimiter, join } from 'node:path';

function candidates() {
  const env = process.env;
  if (process.platform === 'win32') {
    const roots = [env.PROGRAMFILES, env['PROGRAMFILES(X86)'], env.LOCALAPPDATA].filter(Boolean);
    return ['Google\\Chrome\\Application\\chrome.exe', 'Microsoft\\Edge\\Application\\msedge.exe'].flatMap((tail) =>
      roots.map((root) => join(root, tail)),
    );
  }
  if (process.platform === 'darwin') {
    return ['Google Chrome', 'Microsoft Edge', 'Chromium'].flatMap((app) =>
      ['/Applications', join(homedir(), 'Applications')].map((root) => `${root}/${app}.app/Contents/MacOS/${app}`),
    );
  }
  const dirs = (env.PATH ?? '').split(delimiter);
  return ['google-chrome', 'chromium', 'chromium-browser', 'microsoft-edge'].flatMap((name) =>
    dirs.map((dir) => join(dir, name)),
  );
}

/** The browser's path, or `null` when the machine has none. */
export function findBrowser() {
  const named = process.env.LUDION_BROWSER;
  if (named) return existsSync(named) ? named : null;
  return candidates().find((path) => existsSync(path)) ?? null;
}
