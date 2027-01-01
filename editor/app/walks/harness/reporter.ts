// One line a walk, and the whole message of each failure.

import type { Reporter, TestCase, TestModule } from 'vitest/node';
import { SLOW_MS } from './limits.ts';

export default class WalkReporter implements Reporter {
  #passed = 0;
  #failed = 0;
  #skipped = 0;

  onTestCaseResult(test: TestCase): void {
    const result = test.result();
    const duration = test.diagnostic()?.duration ?? 0;
    const seconds = (duration / 1000).toFixed(1);
    if (result.state === 'passed') {
      this.#passed += 1;
      console.log(`ok    ${test.name} (${seconds} s)${duration > SLOW_MS ? ' slow' : ''}`);
    } else if (result.state === 'skipped') {
      this.#skipped += 1;
      console.log(`skip  ${test.name} (needs a picture)`);
    } else if (result.state === 'failed') {
      this.#failed += 1;
      console.log(`FAIL  ${test.name} (${seconds} s)\n${result.errors.map((e) => e.message).join('\n')}\n`);
    }
  }

  onTestRunEnd(modules: readonly TestModule[], errors: readonly { message: string; stack?: string }[]): void {
    const broken = modules.flatMap((module) => module.errors().map((e) => `FAIL  ${module.moduleId}\n${e.stack ?? e.message}`));
    for (const line of [...broken, ...errors.map((e) => `FAIL  ${e.stack ?? e.message}`)]) console.log(line);
    this.#failed += broken.length + errors.length;
    console.log(`walks: ${this.#passed} passed, ${this.#failed} failed, ${this.#skipped} skipped`);
  }
}
