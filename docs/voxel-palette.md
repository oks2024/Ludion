---
description: The voxel palette, inline or a shared file — hex or linear colours, ramps, materials, tint, rain
---

# Voxel palette

**Scope:** the `palette:` and `ramps:` of a `kind: voxel` or `kind: assembly` document. The rest of the file is
`ludion docs voxel-format` and `ludion docs voxel-assemblies`; a `kind: part` has no palette of its own.

## Format

`palette` maps a **single glyph** to an entry. Each entry requires `color` and may add `roughness` (`[0, 1]`,
absent → `1.0`), `metallic` (`[0, 1]`, absent → `0.0`), `emissive` (an HDR intensity multiplier on the entry's own
`color`, `>= 0`, absent → `0.0`) — the same fields and ranges as `Mesh`'s (`ludion docs materials`) — and `porosity`.

`color` is spelled one of two ways:

- **Hex:** `"#rrggbb"` or `"#rrggbbaa"`, any case, as a colour picker shows it. RGB is sRGB, decoded to linear light
  inside; alpha is linear `byte / 255`. **Quote it** — an unquoted `#` starts a YAML comment, and `#rgb` is refused.
- **Four numbers** `[r, g, b, a]`, one per line: **linear** light, the convention of `Mesh.color`; finite, normally
  `0.0..=1.0`. `0.5` is a much lighter grey than `#808080`.

The canonical writer keeps each entry's spelling (hex lowercased, `ff` alpha dropped).

`ramps` is optional: a list of dark-to-light glyph strings, each naming at least two distinct palette glyphs. It
records which glyphs shade one another; the mesher does not read it.

A complete model, copyable verbatim:

```yaml
format: 1
kind: voxel
name: lantern
size:
  - 1
  - 4
  - 1
palette:
  D:
    color: "#4a3020"
  E:
    color: "#ffd080"
    emissive: 4.5
  T:
    color: "#edcb89"
    metallic: 1.0
    roughness: 0.25
  W:
    color: "#8a6040"
    roughness: 0.8
ramps:
  - DW
slices:
  -
    - "D"
  -
    - "W"
  -
    - "E"
  -
    - "T"
```

An entry that authors *any* material field owns its material entirely for every quad drawn in that glyph's color —
it does not blend with the `Mesh` component's fields. Glyphs must be unique. `check-scene` reports each violation
with a JSON Pointer: a malformed `color` is `L1113` (`L1137` in an assembly), a bad value or ramp `L1114` (`L1138`).

The canonical writer sorts entries by glyph and, within an entry, writes `color` first then the authored optional
fields alphabetically; an absent field stays absent, so re-emitting a model (or letting the editor round-trip it)
yields a stable, minimal diff whatever order you typed the keys in.

`--set /palette/W/color=#3a7bd5` (and `--sweep`) on `render --model` tries a colour without touching the file.

## One palette, many models

A voxel model or an assembly can take its colours from a `kind: palette` file, the document sprites share
(`ludion docs sprite-format`), in place of its own glyph map:

```yaml
palette:
  from: smith.palette.yaml
  overrides:
    W:
      color: "#5c3820"
      roughness: 0.55
```

- `from` is relative to the folder of the model or assembly. A scene refuses a `from` that leaves the project
  (`L1321`). A file that is missing, broken or not a palette is `L1147` at `/palette/from`.
- `overrides` is optional. An entry **replaces** the shared glyph's whole entry, material fields included, or adds a
  glyph. Nothing else may sit beside `from` and `overrides`.
- The file's `ramps` are inherited. A model that writes its own `ramps` replaces the whole list.
- A shared entry may hold `emissive`, and also `metallic`, `roughness` and `porosity`, which sprites ignore.
- `--set`, `--sweep` and `--swatch` address inherited glyphs and ramps as if they were written in the model.

No command writes the shared file. What each writer does with the include:

| Command | What it writes |
| --- | --- |
| `voxel apply` | keeps `from` |
| `voxel upscale` | keeps `from` when the result stays in the model's folder, else writes the colours in |
| `voxel new --palette-from` | writes the colours into the new model |
| `voxel from-json` | keeps what the script wrote |
| `render --model` | nothing in your files |

`voxel from-json --validate` refuses an include (`L1147`): it has no folder to resolve `from` in. Use
`--check <model>` or `--out <model>`.

Worked example: `examples/gallery/voxels/smith.palette.yaml`, shared by `anvil.voxel.yaml` and `hammer.voxel.yaml`
beside it.

## Swatch: what a colour will look like

`ludion render --model <doc> --swatch` (voxel or assembly; `--set`, `--rig` and `--out` work; needs a GPU) writes
`<name>.swatch.png` and prints a table. For the lantern above:

```
ramp 0 "DW"     authored   lit       shaded
  D             #4a3020    #836352   #563f35
  W             #8a6040    #ba987e   #8f715e
(no ramp)
  E             #ffd080    #fdf7ea   #fbf4e6   emissive 4.5
  T             #edcb89    #b4a589   #a49477
lit = front face, shaded = back face, flat panel, default studio, AgX
```

`authored` is the palette's colour (`~` = the file's floats are only near that hex); `lit` and `shaded` are the
pixels the model sheet shows on a flat face turned to the studio's sun and on one turned away. Every ramp is listed
in order, then the other glyphs. The panel is flat, so these are clean values: **creases on a real model read
darker**, and bloom from an `emissive` neighbour brighter. Numbers come from this machine's GPU.

To try a whole ramp, `--swatch --set /ramps/0/lightness=0.05`, then copy the `authored` column into the file.

## Gotchas

- **The float note.** Numbers copied from a colour picker and typed as floats come out much lighter. For float colours
  with a channel between 0 and 1, `check-scene` and `voxel from-json` print a note — not a warning — with both
  readings:

  ```
    note: 1 palette colour is a linear float; `B` [0.6, 0.4, 0.2] looks like "#cbaa7c" before lighting. If you meant those numbers as a colour picker shows them, write `color: "#996633"`
  ```
- **`Mesh.color` still tints.** Each face is shaded `palette_color × Mesh.color × light`, so a white
  `Mesh.color` (`[1, 1, 1, 1]`) shows the palette unchanged and a colored one washes the whole model.
  Material is different: `Mesh.roughness`/`metallic`/`emissive` are inert on a voxel model the moment
  any one palette entry authors any material field — color always tints, material never blends across
  the two surfaces.
- **Rain wets every palette.** Under a `Rain` (`ludion docs weather`) a voxel model's exposed faces darken
  and gloss by the palette entry's `porosity` (`[0, 1]`, default 0.5). Authoring `porosity` alone makes the entry
  author a material, so `Mesh.roughness`/`metallic`/`emissive`/`porosity` go inert like they do for any material field.

## Next

Which values to aim at is `ludion docs voxel-craft`, and you judge them under the light the model
will be seen in — `--rig` (`ludion docs voxel-sheets`). The plain sheet's studio lifts dark colors
well above what a night scene shows: a sun-facing face of linear gray `0.05` / `0.2` / `0.5` reads
about `115` / `170` / `205` out of 255.
