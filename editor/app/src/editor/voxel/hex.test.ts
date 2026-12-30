import { describe, expect, it } from 'vitest';
import { paletteEntry, parseVoxelDoc, type PaletteEntry, type VoxelDoc } from './doc';
import { addGlyph, setPaletteColor, type VoxelEditResult } from './edit';
import { colorControl, hexToLinear } from './palette';
import { entryRgba, swatchCss, swatchHex, swatchTitle } from './swatch';

const MIXED = `format: 1
kind: voxel
name: mixed
size:
  - 1
  - 1
  - 1
palette:
  A:
    color: "#A0522D"
    roughness: 0.5
  "#":
    color: "#6e7bff80"
  c:
    color:
      - 0.1
      - 0.2
      - 0.3
      - 1.0
ramps:
  - "A#c"
slices:
  -
    - "A"
`;

const ALL_HEX = `palette:
  A:
    color: "#101010"
  C:
    color: "#303030"
`;

function entry(doc: VoxelDoc, glyph: string): PaletteEntry {
  const found = paletteEntry(doc, glyph);
  expect(found, `no \`${glyph}\` entry`).not.toBeNull();
  return found as PaletteEntry;
}

function sourceOf(result: VoxelEditResult): string {
  if (!result.ok) {
    throw new Error(`${result.error.reason}: ${result.error.message}`);
  }
  return result.edit.source;
}

/** The picker's three channels for `hex`, alpha untouched. */
function picked(hex: string): [number, number, number, null] {
  const rgb = hexToLinear(hex) as readonly [number, number, number];
  return [rgb[0], rgb[1], rgb[2], null];
}

describe('hex colours', () => {
  const doc = parseVoxelDoc(MIXED);

  it('reads a hex entry beside float entries and `ramps`', () => {
    expect(doc.palette.map((e) => e.glyph)).toEqual(['A', '#', 'c']);
    expect(entry(doc, 'A').color).toEqual([]);
    expect(entry(doc, 'c').hex).toBeNull();
    expect(entry(doc, 'c').color).toHaveLength(4);
    expect(swatchHex(entryRgba(entry(doc, 'A')))).toBe('#a0522d');
    expect(swatchHex(entryRgba(entry(doc, '#')))).toBe('#6e7bff');
    expect(entryRgba(entry(doc, '#'))[3]).toBe(128 / 255);
    expect(colorControl(entry(doc, 'A'))).toEqual({ editable: true, hex: '#a0522d' });
    expect(swatchTitle(entry(doc, 'A'))).toBe('A · #A0522D · roughness 0.5');
  });

  it('keeps every byte through hexToLinear and setPaletteColor', () => {
    for (let level = 0; level < 256; level += 1) {
      const hex = `#${level.toString(16).padStart(2, '0').repeat(3)}`;
      expect(sourceOf(setPaletteColor(doc, 'A', picked(hex)))).toBe(MIXED.replace('#A0522D', hex));
    }
  });

  it('keeps the alpha digits of an eight-digit entry', () => {
    expect(sourceOf(setPaletteColor(doc, '#', picked('#112233')))).toBe(MIXED.replace('#6e7bff80', '#11223380'));
  });

  it('leaves the authored case alone when no byte changes', () => {
    expect(sourceOf(setPaletteColor(doc, 'A', picked('#a0522d')))).toBe(MIXED);
  });

  it('changes only the edited token of a float entry', () => {
    expect(sourceOf(setPaletteColor(doc, 'c', [0.4, null, null, null]))).toBe(MIXED.replace('- 0.1\n', '- 0.4\n'));
  });

  it('refuses a component outside 0..1', () => {
    for (const value of [1.5, -0.1, Number.NaN]) {
      expect(setPaletteColor(doc, 'A', [value])).toMatchObject({ ok: false, error: { reason: 'bad-number' } });
    }
  });

  it('adds a hex glyph to an all-hex palette', () => {
    const added = sourceOf(addGlyph(parseVoxelDoc(ALL_HEX), { glyph: 'B', color: [1, 0, 0, 1] }));
    expect(added).toBe(ALL_HEX.replace('  C:', '  B:\n    color: "#ff0000"\n  C:'));
  });

  it('appends inside the palette when `ramps` follows it', () => {
    const source = `${ALL_HEX}ramps:\n- "AC"\n`;
    const added = sourceOf(addGlyph(parseVoxelDoc(source), { glyph: 'D', color: [1, 1, 1, 0.5] }));
    expect(added).toBe(source.replace('ramps:', '  D:\n    color: "#ffffff80"\nramps:'));
  });

  it('shows a malformed hex as a neutral swatch and never rewrites it', () => {
    const source = 'palette:\n  A:\n    color: "#12"\n';
    const bad = parseVoxelDoc(source);
    expect(() => swatchCss(entryRgba(entry(bad, 'A')))).not.toThrow();
    expect(entryRgba(entry(bad, 'A'))).toEqual([0.2, 0.2, 0.2, 1]);
    expect(colorControl(entry(bad, 'A')).editable).toBe(false);
    expect(setPaletteColor(bad, 'A', [1, 1, 1, null]).ok).toBe(false);
  });
});
