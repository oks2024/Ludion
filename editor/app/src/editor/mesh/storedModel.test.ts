import { afterEach, describe, expect, it, vi } from 'vitest';
import { MODEL_KEY, readStoredModel } from './storedModel';

function stored(value: string | null) {
  vi.stubGlobal('localStorage', { getItem: (key: string) => (key === MODEL_KEY ? value : null) });
  return readStoredModel();
}

afterEach(() => vi.unstubAllGlobals());

describe('the stored choice', () => {
  it('brings back a mesh and a character', () => {
    expect(stored('mesh:meshes/a.mesh.yaml')).toEqual({ kind: 'mesh', relPath: 'meshes/a.mesh.yaml' });
    expect(stored('character:hero.assembly.yaml')).toEqual({ kind: 'character', relPath: 'hero.assembly.yaml' });
    expect(stored(null)).toBeNull();
  });

  // Both forms are still in users' storage from when the view listed sculpts.
  it('selects nothing for a stored sculpt, prefixed or bare', () => {
    expect(stored('sculpt:a.sculpt.yaml')).toBeNull();
    expect(stored('a.sculpt.yaml')).toBeNull();
  });
});
