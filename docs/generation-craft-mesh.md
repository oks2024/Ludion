---
description: The image-to-mesh reduction order, the textured bake graph, and the four-view loop
---

# Generation craft: mesh

**Scope:** the mesh half of `ludion docs generation-craft`, split out at 11.3 KB — the reduction
order a raw decode needs before `gen accept` can import it, what the textured bake graph produces
and how its outputs land as `Mesh` document texture maps, and the four-view loop that conditions a
run on an authored rough form. The prompt/seed/image craft that composes with an accepted reference
stays in `ludion docs generation-craft`; the accept step itself
(the directory `--out`, the `origin:` splice) is
`ludion docs generation-runs`; what the produced maps mean to the renderer is `ludion docs materials`.

Every number below is marked **measured** (read off a run on the reference box — a 24 GB card) or
**convention**, the same rule as the parent topic.

## The density rule: remesh, then decimate

**This is the one measured craft rule of the mesh half.** A raw mesh decode is enormous and not
clean: ≈22.5 M faces with ≈219 k non-manifold edges. Feeding that straight to `DecimateMesh`
**shatters** it. Measured on one subject, all from the same run:

| chain | faces | components | boundary edges | non-manifold edges |
|---|---:|---:|---:|---:|
| raw decode | 22 545 666 | — | 225 449 (0.67 %) | 219 310 |
| `DecimateMesh` 20 000 straight off the raw decode | 12 409 | **456** | **11 717 (47.9 %)** | 19 |
| `RemeshMesh` 256 **then** `DecimateMesh` 5 000 | **4 962** | **9** | 48 (0.64 %) | **0** |

Half the edges of the decimate-only mesh are boundary edges across 456 components — loose triangle
sheets, not a solid. The remeshed one is closed but for 48 edges and has no non-manifold edge at all.
`DecimateMesh` also **undershoots badly on messy input**: 12 409 faces against a 20 000 target, where
it lands on 4 962 against 5 000 after a remesh.

So: **`RemeshMesh` (256, drop small components) before `DecimateMesh`, always.** The reduction pass
costs ≈21 s (measured), which is nothing against the decode it follows. This is the graph's job, not
Ludion's: the reduction nodes sit where the mesh already is, and no decimator is written on our side.

**The UDF remesh can leave an inverted inner shell that `drop_small_components` does not catch**
(measured: 128 faces of negative volume inside the plinth, on the same subject as the table above).
`drop_inverted_components: true` on `RemeshMesh` removes it and returns the face budget to the real
surface; the committed `trellis2-img2mesh.json` workflow sets it.

## The textured mesh graph

The committed `trellis2-img2mesh.json` (TRELLIS.2) takes the accepted reference image through decode,
remesh/decimate, UV unwrap and a texture bake, in that fixed order — **reduce → unwrap → bake**
(measured): the texture bake refuses a mesh with no UVs, so unwrap must follow reduction, and the
dense decode cannot be dropped once the mesh is remeshed, because both the texture decode and the
bake's reference mesh still need it.

**A full textured run is expensive; re-baking after it is not** (measured): the chain runs cold in
299 s at 15.7 GB peak, but once the samplers have run, resubmitting the same graph with only the
reduction or bake inputs changed costs 76 s — ComfyUI caches every upstream node whose inputs did not
change. Iterate `RemeshMesh`/`DecimateMesh` targets and bake sizes against that cheaper number, not
the full 299 s.

**Measured result at `RemeshMesh` 256 → `DecimateMesh` 5 000 (qem):** 4 977 triangles, 1 component,
55 boundary edges; 4 643 glTF vertices, which is 2 326 unique positions plus UV-seam duplicates — the
unwrap roughly doubles the vertex count the mesh's own geometry has. Set a `DecimateMesh` target with
that doubling in mind when a vertex count matters, not the triangle count alone.

**The bake is three nodes packed into one glTF material by `Apply Texture`:** `Bake Texture` (base
colour, metallic and roughness), `Bake Normal Map`, and `Bake Occlusion`. **Tangents and normals are
only written into the GLB when the normal map is connected** (measured) — an untextured or
normal-less bake produces a mesh the importer reads with faceted normals and no tangent frame, same
as any other mesh without `TANGENT`. Occlusion, roughness and metallic arrive from the bake packed in
one image (R/G/B channels), so the importer lands `occlusion_texture` and `metallic_roughness_texture`
pointing at the **same** committed file.

**The texture model's metallic channel is not zero on a stone subject** (measured, the idol): 0 for
≥ 75 % of texels, but > 0.5 on 14.3 % of them. An accepted mesh is ordinary content from that moment
on — the fix is lowering the `Mesh` document's own scalar `metallic` factor (which multiplies the
map), not a regeneration.

**Baked AO at the upstream template's ray length (0.71) is bimodal on an enclosed subject** (measured:
≈25 % of texels fully black on the idol); the node's own default is 0.5, and the committed workflow's
0.71 is a template value worth revisiting per subject rather than trusting blind.

**A TRELLIS.2 subject arrives facing +Z** (measured, the idol): the model sheet's `FRONT -Z` cell
and `iso` cells show its **back**, and the face is in the `BACK +Z` cell. Read the sheet by what is in the cells, not
by their labels, or rotate the mesh's own `Transform` once and for all after accepting it — an
accepted mesh is ordinary content.

**An accepted mesh is megabytes, and every one needs its own size-allowlist pair** (measured, the
idol at `DecimateMesh` 5 000): ≈1.2 MB of canonical vertex text for the `.mesh.yaml`, plus three
1024² maps at ≈0.8–1.3 MB each. Both lines go into `scripts/size-allowlist.txt` with the reason
spelled out — the text is the decimate target's cost, the maps are the bake extent's — because the
size gate's 1 MiB line exists to catch an asset nobody meant to commit, and a generated mesh is
exactly the kind of asset that has to be meant.

**Texture extent is a recipe override, not a workflow edit:** `Unwrap UVs`, `Bake Texture` and
`Bake Normal Map` each take a size. Three 2048² maps are ≈ 9 MB of PNG once content-hashed and
committed, which is why the idol recipe bakes at 1024.

## The multi-view loop: conditioning on an authored form

`Pixal3DMultiViewConditioning` takes four optional square views — `front`, `left`, `back`, `right`,
a 90° orbit at elevation 0 — plus one `fov` in degrees, and the committed
`pixal3d-multiview.json` binds them to four `LoadImage` nodes a recipe fills from `images:`. This is
the path that makes a generated mesh **directable**: the silhouette is the brief, not a prompt.

**Render the four views from a stage scene, not from `render --model`**, which fits each view on its
own and so does not hold one scale. Keep a `stage.yaml` beside the mesh: a camera, the subject and an
even sky (no sun, so no side is shaded), every list in block style.

```yaml
format: 1
entities:
  - name: camera
    components:
      Camera:
        near: 0.05
      Transform: {}
  - name: subject
    components:
      Mesh:
        shape:
          asset: meshes/mesh-0.mesh.yaml
      Transform: {}
  - name: sky
    components:
      Environment:
        sky_zenith:
          - 0.6
          - 0.6
          - 0.6
        sky_horizon:
          - 0.55
          - 0.55
          - 0.55
        sky_ground:
          - 0.35
          - 0.35
          - 0.35
        ibl_intensity: 1.8
```

`--look-at` is the centre of the mesh's box (`0,0,0` for a centred import, `0,<h/2>,0` for a mesh
standing on the origin) and `--distance` is **2.874 × half the box diagonal**, the same in all four:

```
ludion render --scene stage.yaml --look-at 0,0,0 --azimuth 180 --pitch 0 --distance 2.07 --fov 45 --width 1024 --height 1024 --out front.png
ludion render --scene stage.yaml --look-at 0,0,0 --azimuth 270 --pitch 0 --distance 2.07 --fov 45 --width 1024 --height 1024 --out left.png
ludion render --scene stage.yaml --look-at 0,0,0 --azimuth 0 --pitch 0 --distance 2.07 --fov 45 --width 1024 --height 1024 --out back.png
ludion render --scene stage.yaml --look-at 0,0,0 --azimuth 90 --pitch 0 --distance 2.07 --fov 45 --width 1024 --height 1024 --out right.png
```

Azimuth 180 looks at the −Z face, 270 from −X, 90 from +X. That is for a subject facing −Z; for one
facing +Z (a TRELLIS.2 mesh), add 180° to all four.

**The graph then applies one fixed crop and a mask** (measured, and the committed workflow's
shape):

1. **One `ImageCrop` rect, identical for all four views, centred on the image centre.** The render's
   principal point *is* the orbit centre, and cropping a pinhole image about its principal point
   yields a valid pinhole image with a narrower field — which is why one fixed rect keeps the four
   views a consistent rig. A per-view `ImageCropToMask` does **not**: it re-crops to each view's own
   mask bounding box, normalizing the scale per view, and the conditioning's own tooltip asks for
   "the same scale in every view".
2. **Size the rect so the widest silhouette spans `rect ÷ 1.1`.** Derive it per subject from one
   probe render: render one view, read the subject's pixel extents, take the largest across the four.
   The committed workflow is 1024² renders, a 760 rect at (132, 132).
3. **Then `fov = 2·atan(tan(fov_y/2) · rect / width)`** — 34.16° for that rect, which is what the
   committed recipe's `Conditioning` node carries. The crop and the `fov` are **one fact in two
   inputs**: change either and change both.
4. **Mask onto black.** BiRefNet `RemoveBackground` → `ImageCompositeMasked` over a black
   `EmptyImage` removes the background in one step.
   **Measured:** the alpha route (`InvertMask` — `JoinImageWithAlpha` inverts its mask — feeding a
   4-channel image the conditioning premultiplies) produced a mesh within 2 vertices of the composite
   route. Prefer the composite: fewer nodes, and its output is an image you can look at.

**Measured, and the finding that matters: four-view conditioning reconstructs a silhouette, it does
not invent surface.** What comes back has no more detail than what went in, and usually less. On
a 22-part authored creature the reconstruction is recognisable — four legs, tail, horned
head, every axis within 17 % of the authored box — but lumpy and softened. On a five-primitive smooth
head blank it failed: the first run collapsed to a solid of revolution of the side silhouette, and
sharpening the blank until every feature cleared its neighbours in profile recovered the horns and
the brow ridge and still lost the muzzle. **So the blank has to state the form in profile as well as
head-on, and buying a form this way buys geometry, not detail.**

**`VaeDecodeStructureTrellis2` at `resolution: "64"` is not a tuning knob, it is a different budget**
(measured, same graph and subject): the upsample sampler goes from ≈1 s to **≈85 s per step**, so a
12-step stage is 17 minutes instead of 12 seconds, and the whole run goes from ≈80 s to over 20 min.
Reach for it only when a feature is provably being lost to the structure grid, never as a default.

## Rules

- **A generated mesh is credited "Built with DINOv3".** Both mesh generators condition on Meta's
  DINOv3 encoder. In the Ludion repository an accepted mesh gets a line in `THIRD-PARTY-NOTICES.md`,
  beside the licence copy; a game that ships one carries the phrase in its credits or about screen.

## Next

- `ludion docs generation-craft` — the image half: prompts, seeds, image-to-image.
- `ludion docs generation-runs` — `gen accept`'s mesh path, provenance.
- `ludion docs materials` — what the baked maps mean to the renderer.
