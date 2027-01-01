// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { describe, expect, it, vi } from 'vitest';
import { AssetBrowser } from './AssetBrowser';

vi.mock('../../shell/host', () => ({
  listEditorDir: async () => [
    { relPath: 'props', name: 'props', isDir: true },
    { relPath: 'props/crate.voxel.yaml', name: 'crate.voxel.yaml', isDir: false },
    { relPath: 'props/lamp.voxel.yaml', name: 'lamp.voxel.yaml', isDir: false },
  ],
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

describe('the folder of the selected model', () => {
  it('closes on a click, stays closed on a redraw and opens again for another selection', async () => {
    const host = document.body.appendChild(document.createElement('div'));
    const root = createRoot(host);
    const draw = (selected: string) =>
      act(async () => {
        root.render(<AssetBrowser root="C:/game" ext=".voxel.yaml" selected={selected} onSelect={() => {}} />);
      });
    const files = () => host.querySelectorAll('[title$=".voxel.yaml"]').length;
    await draw('props/crate.voxel.yaml');
    expect(files()).toBe(2);
    act(() => host.querySelector<HTMLButtonElement>('[aria-expanded]')!.click());
    expect(files()).toBe(0);
    await draw('props/crate.voxel.yaml');
    expect(files()).toBe(0);
    await draw('props/lamp.voxel.yaml');
    expect(files()).toBe(2);
    act(() => root.unmount());
    host.remove();
  });
});
