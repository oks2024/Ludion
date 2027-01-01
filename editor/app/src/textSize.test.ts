// Text in `index.css` is 11 px or more. A smaller size is only for a rule that draws a mark.

import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

/** Carets, dots and glyphs: nothing here is read as text. */
const MARKS = [
  '.scene-picker-caret',
  '.tree-root .caret',
  '.tree-row .flag.override',
  '.tree-row.vx-dir .caret',
  '.ad-caret',
  '.drag-ghost .glyph',
];

/** The selectors of the rules that set a size under 11 px. */
function smallRules(css: string): string[] {
  const rules = css.replace(/\/\*[\s\S]*?\*\//g, '').matchAll(/([^{}]+)\{([^{}]*)\}/g);
  const small = (body: string): boolean =>
    [...body.matchAll(/(?:^|[;\s])font(?:-size)?\s*:([^;]*)/g)].some((declaration) =>
      [...declaration[1]!.matchAll(/(\d+(?:\.\d+)?)px/g)].some((size) => Number(size[1]) < 11),
    );
  return [...rules].filter((rule) => small(rule[2]!)).map((rule) => rule[1]!.trim().replace(/\s+/g, ' '));
}

describe('the text sizes of index.css', () => {
  it('sees a small size, in either form', () => {
    expect(smallRules('.a { font-size: 10.5px; } .b { font: 600 9px mono; } .c { font-size: 11px; }')).toEqual(['.a', '.b']);
  });

  it('has no rule under 11 px but those that draw a mark', () => {
    const css = readFileSync(fileURLToPath(new URL('./index.css', import.meta.url)), 'utf8');
    expect(smallRules(css)).toEqual(MARKS);
  });
});
