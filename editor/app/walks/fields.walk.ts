// Looking at a field changes nothing, one slider step changes one number, and an edit of a pattern
// keeps its comments, can be undone and survives a file that cannot be read.

import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { walk, type Walk } from './harness/walk.ts';

const PATTERN = `format: 1
kind: pattern
name: walk
bullets:
  # the small ones
  needle:
    hit_radius: 0.12
    life: 240
timeline:
  # the opening
  - at: 0
    bullet: needle
    speed: 4.0
loop: 120
`;

function check(ok: boolean, message: string): void {
  if (!ok) throw new Error(message);
}

const dirty = (w: Walk) => w.page.locator('.sessionbar .dirty-dot').count();

walk('fields', { project: 'basic' }, async (w) => {
  mkdirSync(join(w.projectDir, 'scenes', 'patterns'), { recursive: true });
  writeFileSync(join(w.projectDir, 'scenes', 'patterns', 'walk.yaml'), PATTERN);

  await w.openProject();
  const before = w.readFile('scenes/main.yaml');
  await w.click('Edit');
  const crate = w.page.locator('.hierarchy .tree-row', { hasText: 'crate' });
  await w.click(crate);
  await w.click('Scenes');
  await w.click(w.page.getByText('main.yaml'));
  await w.page.getByText('Select an object to see its properties.').waitFor();
  await w.click(crate);

  const mesh = w.page.locator('.inspector .card', { has: w.page.locator('.card-title', { hasText: 'Mesh' }) });
  await mesh.waitFor();
  const shown = await w.page.locator('.inspector').evaluate((root) =>
    [...root.querySelectorAll<HTMLInputElement | HTMLButtonElement>('input.field-input, button.field-readout')].map(
      (element) => (element instanceof HTMLInputElement ? element.value : (element.textContent ?? '')),
    ),
  );
  check(shown.includes('0.85'), `the crate's red should read 0.85: ${shown.join(' ')}`);
  const noisy = shown.filter((text) => /\.\d{8,}/.test(text));
  check(noisy.length === 0, `numbers with f32 noise: ${noisy.join(' ')}`);
  await w.shot('fields');

  // Every field and every track is entered and left.
  const controls = w.page.locator('.inspector input.field-input, .inspector input[type="range"]');
  const count = await controls.count();
  for (let i = 0; i < count; i += 1) {
    await controls.nth(i).focus();
    await controls.nth(i).blur();
  }
  check((await dirty(w)) === 0, 'looking at the fields marked the scene unsaved');
  check(w.readFile('scenes/main.yaml') === before, 'looking at the fields changed the file');

  const roughness = mesh.locator('.field', { has: w.page.locator('.field-label', { hasText: 'roughness' }) });
  await roughness.locator('input[type="range"]').press('ArrowLeft');
  await w.until('the unsaved mark', async () => (await dirty(w)) === 1);
  await w.click('Save');
  const after = await w.until('the saved file', () => {
    const text = w.readFile('scenes/main.yaml');
    return text !== before && text;
  });
  const old = before.split('\n');
  const changed = after.split('\n').flatMap((line, i) => (line === old[i] ? [] : [`${old[i]?.trim()} -> ${line.trim()}`]));
  check(
    after.split('\n').length === old.length && changed.length === 1 && changed[0].startsWith('roughness: 1.0 ->'),
    `one slider step should change one number:\n${changed.join('\n')}`,
  );

  // The pattern form.
  await w.click('Effects');
  await w.click(w.page.getByRole('tab', { name: /Pattern/ }));
  const form = w.page.locator('.fx-pattern');
  await form.locator('option', { hasText: 'walk' }).waitFor({ state: 'attached' });
  await form.locator('select.fx-doc-pick').selectOption({ label: 'walk' });
  const name = form.getByLabel('name of needle');
  await name.waitFor();
  await w.shot('pattern');
  const file = () => w.readFile('scenes/patterns/walk.yaml');

  await w.type(name, 'spike');
  await w.until('the renamed bullet', () => file().includes('bullet: spike'));
  check(file() === PATTERN.replaceAll('needle', 'spike'), `a rename changed more than the name:\n${file()}`);

  await w.click(form.getByTitle('remove spike'));
  await form.getByText('1 timeline entry uses spike').waitFor();
  await w.shot('asks');
  await w.click('Keep it');
  await w.click(form.getByRole('button', { name: 'Undo' }));
  await w.until('the undone rename', () => file() === PATTERN);
  await w.shot('undone');

  // Ctrl+Z in the form undoes the file, not the scene.
  const saved = w.readFile('scenes/main.yaml');
  await w.type(name, 'spike');
  await w.until('the renamed bullet', () => file().includes('bullet: spike'));
  await form.getByRole('button', { name: 'Rescan' }).press('Control+z');
  await w.until('the undone rename', () => file() === PATTERN);
  check(w.readFile('scenes/main.yaml') === saved && (await dirty(w)) === 0, 'Ctrl+Z reached the scene');

  // A file that cannot be read stays open, says why, and can be tried again.
  const broken = join(w.projectDir, 'scenes', 'patterns', 'broken.yaml');
  writeFileSync(broken, 'kind: pattern\nname: [unclosed\n');
  w.expectRefusal(/This pattern cannot be read/);
  w.expectRefusal(/patterns\/broken\.yaml/);
  await w.click('Rescan');
  await form.locator('option', { hasText: 'broken' }).waitFor({ state: 'attached' });
  await form.locator('select.fx-doc-pick').selectOption({ label: 'broken' });
  await form.getByText('This pattern cannot be read.').waitFor();
  await w.shot('broken');
  // The engine refuses the file in its own time: mended sooner, it never reads the broken one.
  await w.page.locator('[role="alert"]', { hasText: /patterns\/broken\.yaml/ }).first().waitFor();
  writeFileSync(broken, PATTERN.replace('name: walk', 'name: mended'));
  await w.click('Try again');
  await form.getByLabel('name of needle').waitFor();
});
