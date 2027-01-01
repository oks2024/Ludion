import { describe, expect, it } from 'vitest';
import { compareField, fieldFacts } from './fieldDiff';

const facts = new Map([
  ['gain', { default: 1, f32: false }],
  ['lux', { f32: true }],
]);
const compare = (a: unknown, b: unknown, field = 'x') => compareField(a, b, facts, field);

describe('compareField', () => {
  it('reads an f32 widened by the engine as the number that was written', () => {
    expect(compare(0.1, 0.10000000149011612)).toBe('same');
    expect(compare([1, { y: 0.1 }], [1, { y: 0.10000000149011612 }])).toBe('same');
    expect(compare(0.1, 0.2)).toBe('different');
  });

  it('compares integers exactly, past f32 and past a double', () => {
    expect(compare(16777216, 16777217)).toBe('different');
    expect(compare(9007199254740993n, 9007199254740993n)).toBe('same');
    expect(compare(9007199254740993n, 9007199254740992n)).toBe('different');
    expect(compare(9007199254740993n, 1.5)).toBe('different');
  });

  it('reads a whole number in an f32 field as that f32, and only there', () => {
    expect(compare(16777217, 16777216, 'lux')).toBe('same');
    expect(compare([16777217], [16777216], 'lux')).toBe('same');
    expect(compare(100000000000000000000n, 1e20, 'lux')).toBe('same');
    expect(compare(16777217, 16777216, 'count')).toBe('different');
    expect(compare(100000000000000000000n, 1e20, 'count')).toBe('different');
  });

  it('reads NaN as NaN', () => {
    expect(compare(NaN, NaN)).toBe('same');
    expect(compare(NaN, 1)).toBe('different');
  });

  it('reads -0 as 0', () => {
    expect(compare(-0, 0)).toBe('same');
  });

  it('reads a field left out as its default, and cannot judge one that has none', () => {
    expect(compare(undefined, 1, 'gain')).toBe('same');
    expect(compare(2, undefined, 'gain')).toBe('different');
    expect(compare(undefined, 1, 'rate')).toBe('unknown');
    expect(compare(undefined, undefined, 'rate')).toBe('same');
  });

  it('cannot judge a nested key one side leaves out, as the engine fills them in', () => {
    expect(compare({ path: 'a', window: 3 }, { path: 'a' })).toBe('unknown');
    expect(compare({ path: 'a', window: 3 }, { path: 'b' })).toBe('different');
    expect(compare([{ a: 1 }], [{}])).toBe('unknown');
  });

  it('tells apart values with other variants, lengths or types', () => {
    expect(compare({ track: {} }, { chase: {} })).toBe('different');
    expect(compare([1], [1, 2])).toBe('different');
    expect(compare(null, 0)).toBe('different');
    expect(compare('a', 'a')).toBe('same');
  });
});

describe('fieldFacts', () => {
  it('takes the top-level defaults of each component', () => {
    const description = {
      components: {
        Emitter: { properties: { gain: { default: 1 }, rate: { type: 'number' }, loop: { default: null } } },
        Name: { type: 'string' },
      },
    };
    expect([...fieldFacts(description).get('Emitter')!]).toEqual([
      ['gain', { default: 1, f32: false }],
      ['rate', { f32: false }],
      ['loop', { default: null, f32: false }],
    ]);
    expect(fieldFacts({}).size).toBe(0);
  });

  it('finds the fields whose every number is an f32, through local refs', () => {
    const float = { type: 'number', format: 'float' };
    const description = {
      components: {
        C: {
          properties: {
            plain: float,
            array: { type: 'array', items: float },
            referred: { $ref: '#/$defs/Shape' },
            optional: { anyOf: [{ $ref: '#/$defs/Shape' }, { type: 'null' }] },
            double: { type: 'number', format: 'double' },
            integer: { type: 'integer', format: 'uint32' },
            mixed: { $ref: '#/$defs/Mixed' },
            text: { type: 'string' },
          },
          $defs: {
            Shape: { oneOf: [{ type: 'object', properties: { radius: float, next: { $ref: '#/$defs/Shape' } } }] },
            Mixed: { type: 'object', properties: { at: float, seed: { type: 'integer', format: 'uint64' } } },
          },
        },
      },
    };
    const f32 = [...fieldFacts(description).get('C')!].filter(([, fact]) => fact.f32).map(([name]) => name);
    expect(f32).toEqual(['plain', 'array', 'referred', 'optional']);
  });
});
