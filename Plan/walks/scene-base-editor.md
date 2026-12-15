# Walk: a based scene in the editor

Purpose: check that the editor treats the entities a scene inherits from its `base:` as read-only,
says where they come from, and opens the base on request. Dark theme only — the editor has one
theme.

## Setup

1. Make a scratch project outside the repository: a directory with a `ludion.toml` whose
   `default_scene` is `scenes/scene-base-variant.yaml`, and `scenes/` holding copies of
   `examples/gallery/staged/scene-base.yaml` and `scene-base-variant.yaml` (the variant owns `crate`
   and `ball`, and inherits the camera, sun, sky, grade and ground).
2. `node scripts/editor.mjs <scratch-dir>`.

Screenshots, where taken, are named `NN-<slug>.png` after the step.

## Steps

1. **Level Designer hierarchy.** Open the Level Designer.
   **Expected:** inherited rows carry a `base` tag; `crate` and `ball` do not; the root shows
   `base: scene-base.yaml` and an **Open base** button.
2. **Select an inherited entity** (the sun, or the ground).
   **Expected:** the inspector is read-only with "Inherited from `scene-base.yaml`", no gizmo in the
   viewport, Destroy disabled, no parent picker.
3. **Drag an own entity onto an inherited row** in the hierarchy.
   **Expected:** refused; the hierarchy is unchanged.
4. **Move `crate`, press Ctrl+S.**
   **Expected:** the derived file changes only in `crate`'s translation; `scene-base.yaml` is
   untouched.
5. **Edit `scene-base.yaml` on disk** (for example the sun's colour) with an unsaved own edit
   pending.
   **Expected:** no reload; the log banner shows `L1859`. Save the own edit, then save the base
   again: the change appears.
6. **Lighter view.**
   **Expected:** the Sun card is read-only, with "Inherited from `scene-base.yaml`" and **Open
   base**; the GI card is locked the same way if the volume is inherited; the Rebake lever still
   works.
7. **Open base from the inspector** with unsaved own edits.
   **Expected:** the discard prompt; accepting it loads the base, nothing is tagged, its entities
   are editable.
8. **A plain scene** (no `base:`): load any scene without one.
   **Expected:** no `base` tag, note or Open base anywhere, in the Level Designer or the Lighter.

No screenshots accompany this walk yet; they are taken at the human sitting.
