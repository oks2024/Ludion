import { walk } from './harness/walk.ts';

walk('edit-save', { project: 'basic' }, async (w) => {
  await w.openProject();
  const before = w.readFile('scenes/main.yaml');
  await w.click('Edit');
  const crate = w.page.locator('.hierarchy .tree-row', { hasText: 'crate' });
  await w.click(crate);
  // Save stays off after an attach until the editor knows which file the world is. The load drops
  // the selection when the engine announces it, so the crate is picked again after that.
  await w.click('Scenes');
  await w.click(w.page.getByText('main.yaml'));
  await w.page.getByText('Select an entity to inspect its components.').waitFor();
  await w.click(crate);
  const x = w.page
    .locator('.inspector .card', { has: w.page.locator('.card-title', { hasText: 'Transform' }) })
    .locator('.field', { has: w.page.locator('.field-label', { hasText: 'translation' }) })
    .locator('input')
    .first();
  const shows = (value: string) => w.until(`x to show ${value}`, async () => (await x.inputValue()) === value);

  await shows('-1.5');
  await w.type(x, '-2.5');
  await shows('-2.5');
  await w.click('Undo');
  await shows('-1.5');
  await w.click('Redo');
  await shows('-2.5');
  await w.picture();
  await w.shot('edited');
  await w.click('Save');

  const after = await w.until('the saved file', () => {
    const text = w.readFile('scenes/main.yaml');
    return text !== before && text;
  });
  const old = before.split('\n');
  const changed = after.split('\n').flatMap((line, i) => (line === old[i] ? [] : [`${old[i]?.trim()} -> ${line.trim()}`]));
  if (after.split('\n').length !== old.length || changed.join() !== '- -1.5 -> - -2.5') {
    throw new Error(`the save changed more than the one number:\n${changed.join('\n')}`);
  }
  await w.until('the unsaved mark to go', async () => (await w.page.locator('.sessionbar .dirty-dot').count()) === 0);
  await w.shot('saved');
});
