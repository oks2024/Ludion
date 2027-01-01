import { walk, type Walk } from './harness/walk.ts';

type Xyz = [number, number, number];

/** The box's entity and its screen rect's centre, as a point of the page. */
async function onScreen(w: Walk, name: string) {
  const listed = (await w.query({ method: 'query.entities', params: { filter: ['Name'], include: ['Name'] } })) as unknown as {
    entities: { entity: { index: number; generation: number }; components: { Name: string } }[];
  };
  const entity = listed.entities.find((e) => e.components.Name === name)!.entity;
  const bounds = (await w.query({ method: 'render.bounds', params: { camera: 'scene' } })) as unknown as {
    entities: { entity: { index: number }; screen_rect: { x: number; y: number; w: number; h: number } }[];
  };
  const rect = bounds.entities.find((e) => e.entity.index === entity.index)!.screen_rect;
  const canvas = w.page.locator('canvas.viewport-canvas');
  const box = (await canvas.boundingBox())!;
  const width = await canvas.evaluate((c) => (c as HTMLCanvasElement).width);
  const scale = box.width / width;
  return { entity, x: box.x + (rect.x + rect.w / 2) * scale, y: box.y + (rect.y + rect.h / 2) * scale };
}

walk('pick-drag', { project: 'pick', needsPicture: true }, async (w) => {
  await w.openProject();
  await w.click('Edit');
  await w.picture();
  const selected = w.page.locator('.hierarchy .tree-row.selected');
  const picked = (name: string) =>
    w.until(`${name} to be selected`, async () => (await selected.count()) === 1 && (await selected.innerText()).includes(name));

  const box = await onScreen(w, 'small-box');
  // A double-click stays on the box it selected.
  await w.page.mouse.dblclick(box.x, box.y);
  await picked('small-box');
  await w.page.waitForTimeout(500);
  await picked('small-box');
  const gizmo = w.page.locator('svg.viewport-gizmo');
  await gizmo.waitFor();
  await w.shot('box');
  // The same spot again: the one behind, though the gizmo's handles stand under the pointer.
  await w.page.mouse.click(box.x, box.y);
  await picked('floor');
  await w.shot('floor');
  await w.page.mouse.click(box.x, box.y);
  await picked('small-box');

  const position = async (): Promise<Xyz> => {
    const reply = (await w.query({ method: 'component.get', params: { entity: box.entity, component: 'Transform' } })) as unknown as {
      value: { translation: Xyz };
    };
    return reply.value.translation;
  };
  // The red arm, grabbed near its tip, clear of the plane handles.
  const arm = gizmo.locator('line[stroke="#e5484d"]');
  const grab = async () => {
    const at = await arm.evaluate((line) => {
      const l = line as SVGLineElement;
      const point = new DOMPoint(l.x1.baseVal.value * 0.15 + l.x2.baseVal.value * 0.85, l.y1.baseVal.value * 0.15 + l.y2.baseVal.value * 0.85);
      const page = point.matrixTransform(l.getScreenCTM()!);
      return { x: page.x, y: page.y };
    });
    await w.page.mouse.move(at.x, at.y);
    await w.page.mouse.down();
    return at;
  };

  const before = await position();
  const at = await grab();
  await w.page.mouse.move(at.x + 1, at.y);
  await w.page.mouse.up();
  await picked('small-box');
  const pressed = await position();
  if (pressed.join() !== before.join()) throw new Error(`a short press moved the box to ${pressed}`);
  if ((await w.page.locator('.sessionbar .dirty-dot').count()) !== 0) throw new Error('a short press marked the scene unsaved');

  const from = await grab();
  await w.page.mouse.move(from.x + 90, from.y, { steps: 8 });
  await w.page.mouse.up();
  await w.until('the box to move along x only', async () => {
    const now = await position();
    return now[0] > before[0] + 0.2 && now[1] === before[1] && now[2] === before[2];
  });
  const outline = w.page.locator('.viewport-selection');
  await w.until('the outline to follow the box', async () => ((await outline.boundingBox())?.x ?? 0) > box.x);
  await w.shot('dragged');
  await w.click('Undo');
  await w.until('undo to put it back', async () => (await position()).join() === before.join());
});
