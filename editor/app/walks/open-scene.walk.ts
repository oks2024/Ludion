import { walk } from './harness/walk.ts';

walk('open-scene', { project: 'basic' }, async (w) => {
  await w.openProject();
  const names = w.page.locator('.hierarchy .tree-row .name');
  await w.until('the object list', async () => (await names.count()) === 5);
  const shown = (await names.allTextContents()).join(' ');
  if (shown !== 'camera ground crate pillar lamp') throw new Error(`the object list shows: ${shown}`);
  const mode = w.page.locator('.sessionbar .segmented button.active');
  await w.until('the editor to open in Edit', async () => (await mode.textContent()) === 'Edit');
  await w.picture();
  await w.shot('opened');
});
