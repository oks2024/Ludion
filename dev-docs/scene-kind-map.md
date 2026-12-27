---
description: kind: map/map-kit in ludion-scene: parse split, generate, drift
---

# ludion-scene: map documents

**Scope:** Changing `map.rs`. Hub and shared rules: `ludion devdocs scene-kind-documents`; map format: `ludion docs map-authoring`.

## Rules

### Map documents (`kind: map` / `kind: map-kit`)

`map.rs` compiles a glyph grid plus a marker list into a canonical `Scene` of real entities, so a big
district is a small diff instead of hundreds of hand-placed component blocks
(`Plan/map-authoring.md`). The authoring format is `ludion docs map-authoring`; this section is for
changing the module. It is a structural sibling of `mesh.rs`/`voxel.rs` — shared `yaml`/`scalar`/
envelope layers, no registry — and is **engine-generic**: the kit references only builtin components,
so the game owns the kit *content* and the engine never hardcodes a floor rule.

- `parse_map`/`parse_map_kit` check *structure* only (`L1021`, with nearest-match on unknown keys).
  Grid and kit *semantics* are `generate`'s job, mirroring the mesh/voxel parse-vs-validate split.
- `generate(map, kit, fragments, registry) -> Result<Scene, Vec<Diagnostic>>` is **pure and IO-free**:
  `fragments` arrive already parsed (the `String` is each fragment's path, for diagnostics) and the
  CLI does all file IO and kit/fragment resolution. Same inputs → byte-identical `emit()` output,
  which is the property the `map-drift` gate leans on.
  `registry` names the entity-reference fields: a fragment's references are local to it and are
  rebased past the entities emitted before it (`L1017` when dangling).
- `Scene.generated_from` comes from `MapDoc.source`, which is **not a YAML key** — the CLI sets it to
  the `.map.yaml` file name. It is the drift gate's provenance marker.
- **Emission order is fixed for diff stability**: fragments verbatim (file order, entity order) → grid
  rects and props sorted row-major by anchor cell → markers in source order. Entity names are
  coordinate-derived and validated for **global uniqueness** across all three sources (`L1025`),
  because gate anchors resolve by name.
- Variant selection is `variant_pick(seed, row, col, count)` — a splitmix64 mix, **independent per
  cell**, so an edit in one corner never reshuffles variants elsewhere.
- A map is framed by `rows` or, grid-less, `bounds: [w, h]` (`MapDoc::frame`): a `bounds` map skips
  `emit_grid` — `Grid::glyph_at` past the rows would read non-void to the base underlay — and refuses
  `base`; empty `rows` with markers is `L1023` at `/rows`. `MapGrid::new` reads the same frame. A
  merged primitive (`merge: true` or the `base` glyph) must carry a cell-sized `aabb` (`L1022`), a
  fragment may not carry `physics:`/`seed:` (`L1021`), and every generated coordinate goes through
  `f32_exact` so the writer spells it as a short `f32` decimal. `generate-map --check` drift is `L1039`.
- Diagnostics: ragged rows (`L1019`) and unknown glyph (`L1020`) are reused from `Tilemap`; then
  `L1022` (invalid kit entry or marker `variant`), `L1023` (marker out of bounds), `L1024` (unknown
  marker kind), `L1025` (name collision), `L1026` (footprint misfit). **`L1027` is registered but
  never raised here** — resolving a sibling map off disk would make the generator do IO, so it is
  `ludion map-check`'s to raise.


## Verify

```
cargo test -p ludion-scene
```
