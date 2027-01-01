import { describe, expect, it } from 'vitest';
import { sceneListError } from './sceneListError';

const listing = (os: string): string => `cannot list \`C:/game/scenes\`: ${os}. Expected a directory of assets.`;

describe('sceneListError', () => {
  it('names a missing folder, on Windows and elsewhere', () => {
    for (const os of [
      'The system cannot find the file specified. (os error 2)',
      'The system cannot find the path specified. (os error 3)',
      'No such file or directory (os error 2)',
    ]) {
      expect(sceneListError(listing(os))).toBe('No scenes folder in this project');
    }
  });

  it('shows every other error as it is', () => {
    const denied = listing('Access is denied. (os error 5)');
    expect(sceneListError(denied)).toBe(denied);
    expect(sceneListError('cannot list `x`: it is a file, not a directory.')).toContain('it is a file');
    expect(sceneListError(new Error('os error 32'))).toContain('os error 32');
  });
});
