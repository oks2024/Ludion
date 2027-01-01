import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { walk } from './harness/walk.ts';

const RECIPE = 'generation/recipes/lantern.gen.yaml';
const SEED = '18446744073709551615';

walk('recipe', { project: 'recipe' }, async (w) => {
  await w.openProject();
  await w.click('Generation');
  await w.click(w.page.getByText(/^lantern(\.gen\.yaml)?$/));
  const before = w.readFile(RECIPE);
  const box = (label: string) => w.page.getByLabel(label, { exact: true });
  const file = (what: string, expected: string) =>
    w.until(what, () => w.readFile(RECIPE) === expected, 5_000).catch((err: unknown) => {
      throw new Error(`${String(err)}\nexpected:\n${expected}\nfound:\n${w.readFile(RECIPE)}`);
    });

  // A look is not an edit.
  await box('Empty Latent height').focus();
  await w.page.keyboard.press('Tab');
  await w.settle();
  await file('the untouched file', before);

  const prompt = box('Positive Prompt text');
  await prompt.focus();
  await w.page.keyboard.press('Control+A');
  await prompt.pressSequentially('a knight  in red armour\nby the door ');
  await w.page.keyboard.press('Tab');
  const typed = before.replace('"a brass lantern"', '"a knight  in red armour\\nby the door "');
  await file('the typed prompt, and nothing else changed', typed);

  const seed = box('run seed');
  await seed.focus();
  await w.page.keyboard.press('Control+A');
  await seed.pressSequentially(SEED);
  await w.page.keyboard.press('Tab');
  const seeded = typed.replace('seed: 300', `seed: ${SEED}`);
  await file('the typed seed, digit for digit', seeded);

  await seed.focus();
  await w.page.keyboard.press('Control+A');
  await seed.pressSequentially('41');
  await file('the seed being typed', typed.replace('seed: 300', 'seed: 41'));
  const outside = typed.replace('seed: 300', 'seed: 500');
  writeFileSync(join(w.projectDir, RECIPE), outside);
  await w.until('the box to show the outside value', async () => (await seed.inputValue()) === '500');
  await w.page.keyboard.press('Tab');
  await w.settle();
  await file('the outside value after the blur', outside);
  // A write made by the blur would have landed before this later one.
  await box('run count').press('ArrowRight');
  await file('one more edit on top of the outside value', outside.replace('count: 8', 'count: 9'));
  await w.shot('recipe');
});
