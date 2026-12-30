---
description: Making a detailed voxel model: size, materials, parts, shading, and the looking loop
---

# Detailed voxel models

**Scope:** the way from an idea to a finished model that is seen close, or is a centrepiece. Write it as a committed
script. The library and its rules are `ludion docs voxel-generation`; colours are `ludion docs voxel-palette`;
render flags are `ludion docs voxel-sheets`; the text checks are `ludion docs voxel-authoring`.

The worked example is `examples/voxel-gen/smith.voxel.gen.mjs`, in the engine checkout: a dwarf blacksmith at his
anvil, 80 × 80 × 60 cells, 58876 filled, 13907 quads, 674 lines. Read it whole.

```
node examples/voxel-gen/smith.voxel.gen.mjs examples/voxel-gen/smith.voxel.json
ludion voxel from-json --in examples/voxel-gen/smith.voxel.json --out examples/voxel-gen/smith.voxel.yaml
```

## When to go detailed

When the camera gives the model enough pixels per cell for one cell to show. Work that out for your game's camera
first: `ludion docs voxel-craft` has the method and a measured gameplay case. A model about 100 pixels tall in game
wants few large forms, not this topic.

## Order of work

1. **References and one line of silhouette.** "A wide dwarf, hammer raised on one side, anvil on the other."
2. **Grid size, from the smallest thing that must survive.** On the smith: an eye is 3 × 3 cells, a rune 3 × 4, the
   belt buckle 13 × 8 with a 9 × 6 emblem on it, a fist about 8 × 8 × 8, the head 18 wide. A face of 18 cells is why
   the grid is 80. Over 64³ cells `L1115` warns; `budgetExempt: true` in `emit` is your explicit call.
3. **Materials first.** One ramp per substance, before any shape (`new Materials`).
4. **One function per part, ground up.** Base, stump, anvil, boots, torso, apron, arms, head, beard. Each later part
   overwrites what it covers, so overlap freely. End with `assertConnected(grid)`.
5. **`shade(grid, m)`** once, after all the shapes.
6. **Deliberate single cells last**: firelight, sparks, a glint. A cell set to a non-middle step keeps it through
   `shade`.

## What makes it look detailed

- **A ramp per material.** Skin, shirt, leather, iron, steel, hair each have their own steps. The beard's five tones
  are picked by hand: groove, shadow, body, crest, moustache light.
- **Tone functions for grain, folds and strands.** The shirt folds are one `fill` on the shirt glyph whose `tone` is
  a sine of the angle round the body: the shape does not change. Hair strands pick groove, shadow or body from
  `frac(angle * 4.6 + 0.3 * sin(y * 0.4))`.
- **Stamps for patterns.** `grid.stamp` draws small rows of text on a surface: four runes on the anvil, the buckle
  emblem, the horseshoe on the stump.
- **A regular rhythm.** The plaits use `(y - abs(dx) + …) % period`, whole numbers only, so every lobe is the same
  45-degree V. Uneven steps read as noise.
- **Value contrast between neighbours.** The tongs are thin and almost black (`s('iron', 1)`) against the pale
  anvil face, with daylight under the lower jaw.
- **An asymmetric pose.** Hammer raised at +x, tongs and anvil at −x, one boot forward, both pupils looking at the
  bar.
- **One glow, with firelight painted near it.** The hot bar is emissive, white to dull red. A last loop moves cells
  that face it one ramp step up, and puts embers on the iron just under it. No new colours.

## The looking loop, cheapest first

1. **Text, no GPU.** Catches a wrong face, a strap in the wrong place, a broken pattern.
   ```
   ludion check-scene examples/voxel-gen/smith.voxel.yaml --elevation front --region 36,50,0:56,66,59 --by-ramp
   ```
   The face, one glyph per material: eyes, pupils, nose and brow plate can be read. From the front, **+X is on the
   left**.
2. **Swatch, once, when the palette is first chosen.** Catches a colour that renders paler or darker than meant.
   ```
   ludion render --model examples/voxel-gen/smith.voxel.yaml --swatch
   ```
3. **The sheet.** Catches the silhouette, the sides you never think about, values that merge.
   ```
   ludion render --model examples/voxel-gen/smith.voxel.yaml
   ```
4. **Close up on the face and hands.** Catches single wrong cells and buried detail. Units are grid cells.
   ```
   ludion render --model examples/voxel-gen/smith.voxel.yaml --focus 46,57,27:22 --azimuth 215 --pitch 10
   ludion render --model examples/voxel-gen/smith.voxel.yaml --focus 67,60,32:20 --azimuth 215 --pitch 10
   ```

Budget: in the one test we ran, two agents each built a smith of about 80 cells a side with 8 renders. It was one run
each, so it is a hint and not a rule.

## Traps

- **+X is on the viewer's left** from the front. Front is row `z = 0`.
- **A stamp with an even width or height centres on a half cell.** The anvil runes are 4 tall, so they are placed at
  `y = 25.5`.
- **The `hard` shade preset bands on curved parts.** Give cloth, skin, leather and round hoops `preset: 'soft'`.
- **Numbers from a colour picker typed as floats come out pale.** Floats are linear light. Write hex
  (`ludion docs voxel-palette`).
- **Machines may disagree on math.** `+ - * /` and `Math.sqrt` are exact everywhere. `Math.hypot` is not, and the
  shape library never uses it; write `Math.sqrt(x*x + y*y)`. Trigonometry and `**` are not guaranteed either, and
  `grid.set` rounds to the nearest cell: do not let such a result decide a cell exactly on a `.5` or on a threshold.
  Never `Math.random`: use `mulberry32`. A model that does not regenerate byte for byte fails the `voxel-drift` gate.

## A short complete generator

A gauntlet holding a crystal on a plinth: ramped materials, a blended limb, a stamp, `shade`. It shows the parts of
the method, not the density of the smith. Save it as `relic.voxel.gen.mjs` in a folder two levels below the engine
root; in a scaffolded project the imports go through the engine link (`ludion docs voxel-generation`).

```js
import { Grid, assertConnected, emit } from '../../scripts/voxel/grid.mjs';
import { blend, capsule, rod } from '../../scripts/voxel/shapes.mjs';
import { Materials, shade } from '../../scripts/voxel/shade.mjs';

const m = new Materials({
  stone: { hex: '#6a6966', roughness: 0.9 },
  iron: { hex: '#4a4e58', steps: 5, metallic: 0.6, roughness: 0.38 },
  gold: { hex: '#b58027', metallic: 0.6, roughness: 0.38 },
  leather: { hex: '#5c3b21', steps: 5, preset: 'soft', roughness: 0.9 },
  glow: { hex: '#43d6c4', steps: 1, emissive: 0.7 },
  deep: { hex: '#14786f', steps: 1, emissive: 0.35 },
});
const g = m.glyph;
const grid = new Grid(32, 44, 32);

// Ground up: a plinth of offset blocks, then each part over the one before.
const joint = (x, y, z) => (y % 3 === 2 || (x + z + (y < 3 ? 0 : 4)) % 8 === 0 ? -1 : 0);
grid.box([5, 0, 5], [26, 5, 26], g.stone, { tone: joint });
grid.box([4, 6, 4], [27, 7, 27], g.stone);
grid.stamp(['..#..', '.###.', '##.##', '.###.', '..#..'], { '#': g.gold }, { at: [15, 3, 0] });

// A limb: two tapered capsules melted together, with folds in the sleeve.
const limb = blend(3, capsule([17, 8, 19], [12, 18, 18], 6, 4.5), capsule([12, 18, 18], [16, 27, 15], 4.5, 3));
grid.fill(limb, g.leather, { tone: (x, y) => ((y + (x >> 1)) % 5 === 0 ? -1 : 0) });
grid.fill(rod([13, 20, 17.4], [15.4, 25.5, 15.6], 4.8), g.iron);
for (const [a, b] of [[[13, 20, 17.4], [13.4, 21, 17]], [[15, 24.6, 15.9], [15.4, 25.5, 15.6]]]) grid.fill(rod(a, b, 5.4), g.gold);
// A crystal shard, then a fist closed round its lower end.
const gem = (x, y, z) => Math.abs(x - 16) + Math.abs(y - 37) * 0.45 + Math.abs(z - 14) - 4.2;
grid.fill(gem, (x, y, z) => ((x > 16) !== (z > 14) ? g.deep : g.glow));
grid.fill(capsule([15, 28, 15], [17, 31, 15], 4.4, 4.4), g.iron);
// Four fingers across the front, with a dark groove between them.
for (let y = 25; y <= 34; y++) {
  const groove = (y - 25) % 3 === 2;
  grid.box([12, y, groove ? 11 : 9], [19, y, 12], groove ? m.step('iron', 0) : g.iron);
  if (!groove) grid.set(19, y, 9, m.step('gold', 2)); // a stud on each knuckle
}
grid.fill(capsule([21, 27, 12], [17, 35, 9], 1.7, 1.4), g.leather); // the thumb, over the fingers

shade(grid, m);
assertConnected(grid);
emit({ grid, name: 'relic', scale: 0.05, generatedFrom: 'relic.voxel.gen.mjs', palette: m.palette, ramps: m.ramps, out: process.argv[2] });
```

```
node relic.voxel.gen.mjs relic.voxel.json
ludion voxel from-json --in relic.voxel.json --out relic.voxel.yaml
ludion render --model relic.voxel.yaml
```

## Next

- `ludion docs voxel-generation` — `grid.mjs`, the free-placed shapes, `Materials` and `shade`, the drift gate.
- `ludion docs voxel-palette` — hex and float colours, ramps, shared palette files, the swatch.
- `ludion docs voxel-sheets` — every `render --model` flag.
- `ludion docs voxel-authoring` — the `check-scene` text views.
