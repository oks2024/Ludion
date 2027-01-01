import { walk } from './harness/walk.ts';

walk('list-assets', { project: 'basic' }, async (w) => {
  await w.openProject();
  await w.click('Models');
  await w.page.getByText('crystal', { exact: true }).waitFor();
  await w.page.getByText('glass-pane', { exact: true }).waitFor();
  await w.until('the model stage to serve', () => w.stageUrl('model'), 20_000);
  await w.click('crystal');
  await w.picture();
  await w.shot('models');
});
