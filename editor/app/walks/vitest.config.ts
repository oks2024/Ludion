import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vitest/config';

export default defineConfig({
  root: fileURLToPath(new URL('../', import.meta.url)),
  test: {
    environment: 'node',
    include: ['walks/**/*.walk.ts'],
    globalSetup: ['walks/harness/setup.ts'],
    reporters: ['./walks/harness/reporter.ts'],
    // Each walk has a browser and an engine of its own.
    pool: 'forks',
    maxWorkers: 4,
    passWithNoTests: false,
  },
});
