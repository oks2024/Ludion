// An edit of a pattern file changes the entry it names and leaves every comment above its entry.

import { describe, expect, it } from 'vitest';
import { applyDocChange, PATTERN_REFERENCES, referenceUses, schemaDefault } from './docFields';
import { PATTERN_SCHEMA } from './patternSchema';
import { docValue, moveItem, parseDoc, renameKey, renderDoc, type PatternFile } from './yamlDoc';

const SOURCE = `format: 1
kind: pattern
# one: the header
name: boss
bullets:
  # two: the needle
  needle:
    # three: its radius
    hit_radius: 0.12
    life: 240
  # four: the orb
  orb:
    life: 100
timeline:
  # five: the opening
  - at: 0
    bullet: needle
    speed: 4.0
  # six: the middle
  - at: 30
    bullet: orb
  # seven: the end
  - at: 60
    bullet: needle
loop: 240 # frames
`;

/** Each comment with the first line of content under it. */
function anchors(text: string): Record<string, string> {
  const lines = text.split('\n');
  const found: Record<string, string> = {};
  lines.forEach((line, i) => {
    const comment = line.trim();
    if (comment.startsWith('#')) {
      found[comment] = lines.slice(i + 1).find((next) => !next.trim().startsWith('#') && next.trim() !== '')!.trim();
    }
  });
  return found;
}

const BEFORE = anchors(SOURCE);

function edited(change: (doc: PatternFile) => void): string {
  const doc = parseDoc(SOURCE);
  change(doc);
  return renderDoc(doc);
}

describe('comments stay above their entries', () => {
  it('through a map key rename, first and later', () => {
    const first = edited((doc) => renameKey(doc, ['bullets'], 'needle', 'spike'));
    expect(anchors(first)).toEqual({ ...BEFORE, '# two: the needle': 'spike:' });
    const later = edited((doc) => renameKey(doc, ['bullets'], 'orb', 'ball'));
    expect(anchors(later)).toEqual({ ...BEFORE, '# four: the orb': 'ball:' });
  });

  it('through a decimal edit, which keeps the comment on the edited line', () => {
    const text = edited((doc) =>
      applyDocChange(doc, { op: 'set', path: ['bullets', 'needle', 'hit_radius'], value: 0.5 }, PATTERN_SCHEMA),
    );
    expect(text).toContain('hit_radius: 0.5');
    expect(anchors(text)).toEqual({ ...BEFORE, '# three: its radius': 'hit_radius: 0.5' });
    const loop = edited((doc) => applyDocChange(doc, { op: 'set', path: ['loop'], value: 300 }, PATTERN_SCHEMA));
    expect(loop).toContain('loop: 300 # frames');
  });

  it('through a move of the first entry and of the last', () => {
    const first = edited((doc) => moveItem(doc, ['timeline'], 0, 1));
    expect(anchors(first)).toEqual(BEFORE);
    expect(first.indexOf('# six')).toBeLessThan(first.indexOf('# five'));
    const last = edited((doc) => moveItem(doc, ['timeline'], 2, 0));
    expect(anchors(last)).toEqual(BEFORE);
    expect(last.indexOf('# seven')).toBeLessThan(last.indexOf('# five'));
  });

  it('removes only the comment of a removed first entry, of a list and of a map', () => {
    const item = edited((doc) => applyDocChange(doc, { op: 'remove', path: ['timeline', 0] }, PATTERN_SCHEMA));
    const { '# five: the opening': _five, ...rest } = BEFORE;
    expect(anchors(item)).toEqual(rest);
    const key = edited((doc) => applyDocChange(doc, { op: 'remove', path: ['bullets', 'needle'] }, PATTERN_SCHEMA));
    const { '# two: the needle': _two, '# three: its radius': _three, ...kept } = BEFORE;
    expect(anchors(key)).toEqual(kept);
  });
});

describe('a number edit', () => {
  it('does not take the spelling of the number it replaces', () => {
    const doc = parseDoc('a: 1e3\nb: 0x10\n');
    applyDocChange(doc, { op: 'set', path: ['a'], value: 2500 }, {});
    applyDocChange(doc, { op: 'set', path: ['b'], value: 17 }, {});
    expect(renderDoc(doc)).toBe('a: 2500\nb: 17\n');
  });
});

describe('a rename of a bullet', () => {
  it('renames every timeline entry that names it', () => {
    const doc = parseDoc(SOURCE);
    const change = { op: 'rename', path: ['bullets'], from: 'needle', to: 'spike' } as const;
    expect(applyDocChange(doc, change, PATTERN_SCHEMA, PATTERN_REFERENCES)).toBe(true);
    expect(renderDoc(doc)).not.toContain('bullet: needle');
    expect(renderDoc(doc).match(/bullet: spike/g)).toHaveLength(2);
  });

  it('is refused for a name in use or an empty one, changing nothing', () => {
    for (const to of ['orb', '']) {
      const doc = parseDoc(SOURCE);
      const change = { op: 'rename', path: ['bullets'], from: 'needle', to } as const;
      expect(applyDocChange(doc, change, PATTERN_SCHEMA, PATTERN_REFERENCES)).toBe(false);
      expect(renderDoc(doc)).toBe(SOURCE);
    }
  });

  it('counts the entries a removal would leave without a bullet', () => {
    const value = docValue(parseDoc(SOURCE));
    expect(referenceUses(value, PATTERN_REFERENCES, ['bullets', 'needle'])).toBe(2);
    expect(referenceUses(value, PATTERN_REFERENCES, ['timeline', 0])).toBe(0);
  });
});

describe('an omitted field', () => {
  it('has the schema default to show', () => {
    expect(schemaDefault(PATTERN_SCHEMA, ['bullets', 'x', 'size'])).toEqual([0.25, 0.25]);
    expect(schemaDefault(PATTERN_SCHEMA, ['bullets', 'x', 'hit_radius'])).toBe(0.1);
    expect(schemaDefault(PATTERN_SCHEMA, ['bullets', 'x', 'blend'])).toBe('alpha');
    expect(schemaDefault(PATTERN_SCHEMA, ['bullets', 'x', 'atlas'])).toBeUndefined();
  });

  it('writes the whole default list when one element of it is set', () => {
    const doc = parseDoc(SOURCE);
    applyDocChange(doc, { op: 'set', path: ['bullets', 'orb', 'size', 1], value: 0.5 }, PATTERN_SCHEMA);
    expect(renderDoc(doc)).toContain('    size:\n      - 0.25\n      - 0.5\n');
  });

  it('sets one element of a list that is there', () => {
    const doc = parseDoc('bullets:\n  a:\n    size:\n      - 1.0\n      - 2.0\n');
    applyDocChange(doc, { op: 'set', path: ['bullets', 'a', 'size', 0], value: 3 }, PATTERN_SCHEMA);
    expect(renderDoc(doc)).toBe('bullets:\n  a:\n    size:\n      - 3.0\n      - 2.0\n');
  });
});
