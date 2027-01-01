// Every kit piece added, the picture still live, one edited, a parent duplicated with its child,
// deleted, undone, redone, saved and loaded again from disk.

import { ARCHETYPES } from '../src/editor/palette';
import { walk } from './harness/walk.ts';

walk('objects', { project: 'basic' }, async (w) => {
  await w.openProject();
  // Loading a scene with a probe that was never baked says so; the probe is captured at load.
  w.expectRefusal(/L1279/);
  await w.click('Edit');
  const row = (name: string) => w.page.locator('.hierarchy .tree-row').filter({ has: w.page.locator('.name', { hasText: new RegExp(`^${name}$`) }) });
  const names = async (): Promise<string[]> => {
    const body = await w.query({ method: 'query.entities', params: { filter: [], include: ['Name'] } });
    return (body as unknown as { entities: { components: { Name?: string } }[] }).entities.map((e) => e.components.Name ?? '').sort();
  };
  const count = (n: number) => w.until(`${n} objects`, async () => (await names()).length === n);
  const selected = (name: string) =>
    w.until(`${name} selected`, async () => (await w.page.locator('.hierarchy .tree-row.selected .name').allTextContents()).join() === name);
  const load = async () => {
    await w.click(w.page.locator('.scene-picker > button'));
    await w.click(w.page.locator('.scene-picker-row[title="main.yaml"]'));
  };
  // Save stays off until the editor knows which file the world is.
  await load();
  await w.page.getByText(/^Select an (object|entity)/).waitFor();
  await w.picture();

  let total = (await names()).length;
  for (const piece of ARCHETYPES) {
    await w.click(w.page.locator('.kit-tile', { hasText: new RegExp(`^${piece.label}$`) }));
    await count(++total);
    await selected(piece.name);
    // The camera is the piece that could stop the picture.
    if (piece.id === 'camera') await w.query({ method: 'render.bounds', params: {} });
  }
  await w.picture();
  await w.shot('added');

  await w.click(row('crate'));
  const x = w.page
    .locator('.inspector .card', { has: w.page.locator('.card-title', { hasText: 'Transform' }) })
    .locator('.field', { has: w.page.locator('.field-label', { hasText: 'translation' }) })
    .locator('input')
    .first();
  await w.until('the crate to show', async () => (await x.inputValue()) === '-1.5');
  await w.type(x, '-2.5');
  await w.until('the edit', async () => (await x.inputValue()) === '-2.5');

  await w.click(row('pillar'));
  await w.click(w.page.locator('.hierarchy .reparent button'));
  await w.click(w.page.getByRole('option', { name: /^crate/ }));
  await w.until('the pillar under the crate', async () => (await row('pillar').getAttribute('style'))?.includes('22px'));
  await w.click(row('crate'));
  await w.page.keyboard.press('Control+d');
  total += 2;
  await count(total);
  await selected('crate-2');
  await w.picture();
  await w.shot('duplicated');

  await w.page.keyboard.press('Delete');
  await count(total - 2);
  await w.click('Undo');
  await count(total);
  await w.click('Redo');
  await count(total - 2);
  await w.click('Undo');
  await count(total);

  await row('crate-2').click({ button: 'right' });
  await w.page.locator('.object-menu').waitFor();
  await w.shot('menu');
  await w.page.keyboard.press('Escape');

  const onScreen = await names();
  await w.click('Save');
  await w.until('the saved file', () => w.readFile('scenes/main.yaml').includes('name: crate-2'));
  await w.until('the unsaved mark to go', async () => (await w.page.locator('.sessionbar .dirty-dot').count()) === 0);
  const file = w.readFile('scenes/main.yaml');
  const saved = [...file.matchAll(/^ {2}- name: (.+)$/gm)].map((m) => m[1]!).sort();
  if (saved.join() !== onScreen.join()) throw new Error(`the file holds ${saved.join()}, the screen ${onScreen.join()}`);

  await load();
  await count(onScreen.length);
  await w.until('the same objects after the load', async () => (await names()).join() === onScreen.join());
  await w.picture();
  await w.shot('reloaded');
});
