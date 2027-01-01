import { walk } from './harness/walk.ts';

walk('list-assets', { project: 'basic' }, async (w) => {
  await w.openProject();
  await w.click('Models');
  await w.page.getByText('crystal', { exact: true }).waitFor();
  await w.page.getByText('glass-pane', { exact: true }).waitFor();
  await w.until('the model stage to serve', () => w.stageUrl('model'), 20_000);
  // The stage stands with its placeholder cube; picking a mesh must change the picture.
  const before = await w.look();
  await w.click('crystal');
  if (before !== null) {
    await w.until('the mesh on the stage', async () => !(await w.look())!.equals(before));
  }
  await w.shot('models');
});
