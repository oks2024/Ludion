import type { ResponseBody } from '@ludion/protocol';
import { describe, expect, it } from 'vitest';
import { baseToOpen, canEditSelection, inheritedFrom, parseSceneBase } from './scene-base';
import type { EntityId } from './undo';

const E = (index: number, generation = 0): EntityId => ({ index, generation });
const describeBody = (sceneBase: unknown): ResponseBody =>
  ({ kind: 'engine_description', description: sceneBase === undefined ? {} : { scene_base: sceneBase } }) as unknown as ResponseBody;

const based = {
  scene: 'scenes/level.yaml',
  base: 'town.yaml',
  layers: ['scenes/town.yaml', 'scenes/world.yaml'],
  inherited: [
    { entity: { index: 1, generation: 0 }, layer: 0 },
    { entity: { index: 2, generation: 0 }, layer: 1 },
  ],
};

describe('parseSceneBase', () => {
  it('is null when the section is absent or the body is another kind', () => {
    expect(parseSceneBase(describeBody(undefined))).toBeNull();
    expect(parseSceneBase({ kind: 'query_result', entities: [] } as unknown as ResponseBody)).toBeNull();
  });

  it('reads a well-formed section, chained layers included', () => {
    const sb = parseSceneBase(describeBody(based))!;
    expect(sb.scene).toBe('scenes/level.yaml');
    expect(sb.base).toBe('town.yaml');
    expect(sb.layers).toEqual(['scenes/town.yaml', 'scenes/world.yaml']);
    expect([...sb.inherited]).toEqual([
      ['1:0', 0],
      ['2:0', 1],
    ]);
  });

  it('skips malformed entries and out-of-range layers', () => {
    const sb = parseSceneBase(
      describeBody({
        ...based,
        inherited: [
          null,
          { entity: { index: 'x', generation: 0 }, layer: 0 },
          { entity: { index: 3, generation: 0 }, layer: 2 },
          { entity: { index: 4, generation: 0 }, layer: -1 },
          { entity: { index: 5, generation: 0 } },
          { entity: { index: 6, generation: 1 }, layer: 0 },
        ],
      }),
    )!;
    expect([...sb.inherited]).toEqual([['6:1', 0]]);
  });

  it('is null for an unusable section', () => {
    expect(parseSceneBase(describeBody({ ...based, layers: [] }))).toBeNull();
    expect(parseSceneBase(describeBody({ ...based, layers: [1] }))).toBeNull();
    expect(parseSceneBase(describeBody({ scene: 's' }))).toBeNull();
  });
});

describe('inheritedFrom / baseToOpen', () => {
  const sb = parseSceneBase(describeBody(based))!;

  it('names the authoring layer of an inherited entity, null for own or no base', () => {
    expect(inheritedFrom(sb, E(1))).toBe('scenes/town.yaml');
    expect(inheritedFrom(sb, E(2))).toBe('scenes/world.yaml');
    expect(inheritedFrom(sb, E(9))).toBeNull();
    expect(inheritedFrom(sb, E(1, 1))).toBeNull();
    expect(inheritedFrom(sb, null)).toBeNull();
    expect(inheritedFrom(null, E(1))).toBeNull();
  });

  it("opens the entity's layer, else the direct base", () => {
    expect(baseToOpen(sb, E(2))).toBe('scenes/world.yaml');
    expect(baseToOpen(sb, E(9))).toBe('scenes/town.yaml');
    expect(baseToOpen(sb, null)).toBe('scenes/town.yaml');
  });
});

describe('canEditSelection (App destroy and duplicate guard)', () => {
  const sb = parseSceneBase(describeBody(based))!;

  it('refuses an inherited selection', () => {
    expect(canEditSelection(sb, [E(1)])).toBe(false);
  });

  it('refuses a mixed selection', () => {
    expect(canEditSelection(sb, [E(9), E(2)])).toBe(false);
  });

  it('allows an own selection', () => {
    expect(canEditSelection(sb, [E(9)])).toBe(true);
  });

  it('allows anything in an unbased scene, but not an empty selection', () => {
    expect(canEditSelection(null, [E(1)])).toBe(true);
    expect(canEditSelection(sb, [])).toBe(false);
  });
});
