---
description: Declaring and registering components, drift safety, and the core scene/render component table
---

# Components

**Scope:** Declaring your own components, registering them, and keeping them safe across a `ludion dev` reload — plus the built-in components that place, light, and frame a scene. The UI and effect/content components are split into `ludion docs components-ui` and `ludion docs components-fx`; systems that read any of these are systems, the file syntax is scene-format.

A component is a plain struct deriving `Serialize`, `Deserialize`, `schemars::JsonSchema` and `Clone`
(the first three are *your* dependencies — the facade does not re-export the derive macros).
Registering requires `Clone`: a checkpoint copies each component column. No `impl Component`: any such
struct qualifies via a blanket impl.

```rust
use serde::{Deserialize, Serialize};
use schemars::JsonSchema;

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
pub struct Ball {
    #[serde(default)]
    pub velocity: [f32; 2],
}
```

Register each on top of the built-ins (see `register` in `src/lib.rs`); a name/type collision is an
`L0005` diagnostic at build, never a silent overwrite.

## Built-in components: scene and render

Your game composes what is drawn from these; game logic lives in your own components. Fields and
defaults (from `crates/ludion-components/src/lib.rs`):

| Component | Fields (default) |
|---|---|
| `Transform` | `translation: [f32;3]` (`[0,0,0]`), `rotation: [f32;3]` Euler XYZ **degrees** (`[0,0,0]`), `scale: [f32;3]` (`[1,1,1]`) — local to its `Parent` when it has one (`ludion docs hierarchy`) |
| `Mesh` | `shape` (`cube`) — a primitive `cube\|plane\|sphere`, a mesh asset `{ asset: "meshes/rock.mesh.yaml" }`, a voxel model `{ voxel: "voxels/lantern.voxel.yaml" }`, or an assembly `{ assembly: "models/player.assembly.yaml" }`, whose parts are voxel, or skinned when the document has `mesh:` (paths relative to the content root, or to the prefab file inside a `kind: prefab`; an assembly's part files resolve relative to the assembly document, and one entity draws every part); `color: [f32;4]` (white; RGB `>=0`, alpha `0..=1`: `L1263`); `roughness: f32` (`1.0`), `metallic: f32` (`0.0`), `emissive: f32` (`0.0`), `porosity` (absent = `0.5`, `0..=1`: how far rain darkens it, not inherited) — inert on a mesh that authors its own material (a voxel or assembly palette); `flash: f32` (`0.0`) / `flash_color: [f32;3]` (white) are the same hit-flash pair `Sprite` carries; `wrap: f32` (`0.0`, `0..=1`) / `scatter_color: [f32;3]` (white, `>=0`: `L1263`) soften direct-light diffuse across the terminator, `0` render-identical (`ludion docs materials`). `clear_coat: f32` (`0.0`, `0..=1`) / `clear_coat_roughness: f32` (`0.05`, `0..=1`, inert at coat `0`) lay a clear reflective layer over any mesh, also one that authors its own material, not inherited (`ludion docs materials`). `rim` (absent) / `{ color: [f32;3] (white, `>=0`: `L1263`), strength: f32 (`1.0`, `>=0`), power: f32 (`3.0`, `>0`) }` adds an unlit view-angle edge, inherited down `Parent` (`ludion docs materials`). `medium: f32` (`1.0`, `0..=1`: `L1014`) scales the fog medium on this mesh's pixels, inherited down `Parent` (`ludion docs atmosphere`). `blend` (absent = opaque) / `alpha` / `additive` draws the mesh seen through, sorted per entity in `transparents`; `color`'s alpha is the opacity, not inherited (`ludion docs materials`). `lit: bool` (`true`) — `false` draws a blended mesh unlit (albedo + emissive + rim + flash, no light or reflection), ignored with `L2361` on a mesh that draws opaque (`ludion docs materials`). `blend_depth` (`none`) / `nearest` blends only a blended mesh's front surface, an assembly as one figure; it costs a depth copy per entity, and `L2362` on a mesh that draws opaque (`ludion docs materials`). A world `Tween` animates `color`, `flash` and `emissive` (`ludion docs world-tweens`). See `ludion docs voxel-format`, `ludion docs materials` |
| `SkinBone` | `skin: EntityId` — the skinned mesh entity (a `Mesh` `shape: asset` naming a document with `joints:`), `bone: String` — one of its joint names. A part carrying `SkinBone` and no authored `Transform` spawns at `skin`'s world transform times `bone`'s rest model transform (a non-uniform `skin` scale under a rotated bone shears, which a TRS `Transform` cannot hold — author a uniform skin scale); an authored `Transform` wins outright. Four diagnostics refuse a bad link: the named entity not a skinned mesh (`L1194`), `bone` naming no joint of it (`L1195`), two parts naming the same `(skin, bone)` (`L1196`), and `skin` also carrying an `Animation` — one pose source per skin (`L1197`). The part is the bone's pose source, every frame: `extract` sets the named joint's bone-palette entry from the part's live world transform each frame it draws; a joint no part names keeps its rest pose relative to its parent. Render-only — a runtime-bad link degrades silently to rest rather than erroring. When `skin` is removed, a save writes the part without `SkinBone` (a prefab instance of such parts is saved unpacked), also when a file wrote it |
| `PointLight` | `color: [f32;3]` (white, `>=0`: `L1263`), `intensity: f32` (`1.0`, `>=0`), `range: f32` (`10.0`, `>0`), `cast_shadows: bool` (`false`), `shadow_bias: f32` (`0.02`, `>=0`: `L1014`), `shadow_near: f32` (`0.05`, `(0, range)`: `L1312`), `shadow_distance: f32` (absent: no limit, `>0`: `L1322`), `shadow_fade: f32` (`0`, `0..=shadow_distance`: `L1322`), `scatter: f32` (`0`, `>=0`: `L1014`; in-scatter into the medium: `ludion docs atmosphere`) — position from the `Transform`; a scene may place any number, and what that costs is `ludion docs lighting --section "Point lights: place as many as the look needs"`; shadows: `ludion docs local-shadows` |
| `SpotLight` | `color: [f32;3]` (white, `>=0`: `L1263`), `intensity: f32` (`1.0`, `>=0`), `range: f32` (`10.0`, `>0`), `direction: [f32;3]` (`[0,-1,0]`, world-space, normalized at extract), `inner_angle`/`outer_angle: f32` (`20`/`30` half-angles in degrees, `[0,90)`, inner `<=` outer: `L1272`) — a point light times a smooth cone; `cast_shadows`/`shadow_bias`/`shadow_near`/`shadow_distance`/`shadow_fade`/`scatter` as on `PointLight` (`ludion docs local-shadows`); position from the `Transform`, no GI; see `ludion docs lighting --section "Spot lights: a cone, and the pool it throws"` |
| `LightExposure` | `points: [[f32;3]]` (`[[0,0,0]]`, 1–16 entity-local offsets, finite: `L4250`), `facing` (`omni` or `{ normal: [x,y,z] }`, world-space, non-zero), `combine` (`max`/`mean`), `occluder_layers: [string]` (absent: static colliders only) — sim-only; `light_exposure_update` reads it into `LightExposureResults`; see `ludion docs light-exposure` |
| `DirectionalLight` | `direction: [f32;3]` (`[-0.3,-1.0,-0.2]`, normalized at extract, non-zero+finite: `L1123`), `color: [f32;3]` (white, `>=0`: `L1263`), `intensity: f32` (`1.0`, `>=0`), `shadow_extent: f32` (`40.0`, `>0`), `shadow_near: f32` (`1.0`) below `shadow_far: f32` (`200.0`) (`L1123`), `shadow_bias: f32` (`0.05`, `>=0`, world units at a 2048² map), `angular_radius: f32` (`0.0`°, `[0,45]`: `L1282`, specular disc and soft-shadow penumbra), `cascades: u32` (absent, `1..=4`: `L1014`), `shadow_distance: f32` (`100.0`, `>0`: `L1014`), `cascade_splits: [f32]` (absent, `cascades-1` ascending in `(0,1)`: `L1123`; cascades: `ludion docs sun-cascades`) — the "sun"; see `ludion docs lighting --section "Sun and shadows"` |
| `Environment` | `sky_zenith`/`sky_horizon`/`sky_ground: [f32;3]` (a dim night gradient), `sun_disc_size: f32` (`0.0`° = none), `sun_disc_intensity: f32` (`1.0`), `ambient: [f32;3]` (`[0,0,0]`, a flat floor under the IBL), `ibl_intensity: f32` (`1.0`), `clouds: Clouds` (absent = none; `ludion docs clouds`), `stars: Stars` / `nebula: Nebula` (absent = none; `ludion docs environment`) — opt-in sky + image-based lighting + the ambient term (*lighting*); absent, the pipeline is byte-identical without it. See `ludion docs environment` |
| `SkyBody` | `direction: [f32;3]` (`[0,0.3,-1]`), `angular_size_deg: f32` (`2.0`°, `(0, 90]`), `shading` (`emissive`/`lit`), `colors: [[f32;3];2]` (`[[1,1,1],[0.25,0.25,0.25]]`), `rim: {color, width}` (absent = none; white, `0.1`), `follows_light: bool` (`false`) — a disc at infinity in the sky (sun, moon, planet), drawing only; needs an `Environment`; 8 at most. `L1347`-`L1350`. See `ludion docs sky-bodies` |
| `PostProcess` | 34 fields in six groups — bloom/exposure/tonemap/dither, the colour grade, the participating medium (fog *and* light shafts), ambient occlusion, and the lens (depth of field, vignette, film emulation), and `motion_blur` (`ludion docs motion-blur`). The opt-in *imaging* singleton (what the post stack does to the rendered image, as against `Environment`'s lighting); absent — or empty as `PostProcess: {}` — the pipeline is byte-identical without it. See `ludion docs post-processing` |
| `Camera` | `projection` — `perspective` with `fov_y_deg`, or `orthographic` with `height` plus `pixel_snap: bool` (`false`; `true` rounds the view height to a whole texel-to-pixel scale and each sprite centre onto the atlas texel grid, so crisp art stops shimmering under motion — extract-only, the world hash never moves); default 60° perspective. `near: f32` (`0.1`, `> 0`: `L1014`) below `far: f32` (`1000.0`) (`L1264`), `layers: [name, …]` (absent draws every layer; `ludion docs render-views`) |
| `Parent` | `Parent(EntityId)` — the entity's `Transform` is local to this parent; the composed world pose is derived, never stored. Despawning a parent despawns its subtree. A rigid or static solver collider under a `Parent` is refused (`L1221`/`L1222`). `ludion docs hierarchy` |
| `ParentJoint` | `joint: String` — with a `Parent` that is a skinned mesh or an `assembly`, the entity's `Transform` is local to that joint (an assembly's part pivot): sim reads compose the rest pose, the draw its posed pose. No `Parent` or any other parent `L1318`, an unknown joint or part `L1319`. `ludion docs character-sockets`, `ludion docs voxel-assemblies` |
| `Visibility` | `visible: bool` (`true`), `cast_shadows: bool` (`true`) — both omitted at their defaults, so absent means visible and casting. `visible: false` removes the entity and its `Parent`/`ParentJoint` descendants from every pass (beauty, prepasses, sun and local shadow maps, drop-shadow occlusion, decals, probe captures, ground markers, particles, volleys, text, sprites); its lights emit nothing. `cast_shadows: false` keeps it on screen but out of every shadow map; `visible: false` always wins. Folds by AND down `Parent`: a hidden ancestor always wins. Colliders, cameras, sun, `Environment`, `GiVolume`, audio and UI are unaffected; the static GI bake ignores it. Hashed on sim entities. `ludion docs presentation` |
| `CameraOffset` | `translation: [f32;3]` (`[0,0,0]`, camera-local, +z back), `rotation_deg: [f32;3]` (`[0,0,0]`, Euler XYZ), `fov_delta: f32` (`0`, perspective only, clamped to 1–179°) — all omitted at their defaults. A presentation entity's offset of the rendered camera; never hashed, never moves the rig, the listener or `WorldHash`. Non-finite `L1332`, on a sim entity `L1333`, a second `L1334`, a clamped `fov_delta` `L1335`. `ludion docs camera` |
| `Viewmodel` | marker (`Viewmodel: {}`; any field is `L1014`). Draws a mesh as a first-person viewmodel: own projection, a depth slice in front of the world, no clipping into walls. Inherited down `Parent`/`ParentJoint` by OR (unlike `Visibility`'s AND). Author it on `presentation: true` entities under the first-person camera so it stays out of `WorldHash`; on a sim entity it is hashed. Render-only. Casts no world shadow. No single perspective first-person `CameraRig` camera: draws as a world mesh, `L1336`. `ludion docs viewmodel` |
| `ViewmodelLens` | `fov_y_deg: f32` (`55`, 1–179), `near: f32` (`0.01`, > 0), `depth_slice: f32` (`0.01`, in (0, 0.5]) — all omitted at their defaults; `ViewmodelLens: {}` is the default. Optional on the camera entity; absent means the defaults. Independent of the gameplay `fov_y_deg`, `CameraOffset.fov_delta` and the late latch. Hashed on a sim camera (constant config). On an entity without `Camera` `L1337`; out of range `L1338`. |
| `Static` | Marker, no fields (`Static: {}`; an extra field is `L1014`): a renderable that does not move. Eligible: a `Mesh` with a primitive shape, an unskinned `asset`, a `voxel` model, or a `MeshGrid`, mirrored placements included. Not eligible (`L1341`, the entity takes the dynamic path): a skinned `asset`, `assembly` (voxel or skinned) or `assembly_part` shapes, `SkinBone`, `ParentJoint`, `Viewmodel`, `Sprite`, `ParticleEmitter`, `Text`, `Decal`, a light, `GroundMarker`, `Volley`, `PatternPlayer`; also an entity posed every frame, by its prefab root's `Animation` (runtime only) or under an ancestor carrying `ParentJoint` or `SkinBone`. A `Static` with no renderable is a transform group: it is never reported and lets its `Static` children stay static. Every `Parent` ancestor must be `Static` too, else `L1342`. Writes are legal and the entity is re-placed; one written on 30 consecutive sim frames is reported once (`L1343`). Hashed on sim entities. A map kit's `static: true` emits it. |
| `SpatialVolume` | `shape` (`sphere: { radius: 0.5 }` or `aabb: { half_extents: [0.5, 0.5, 0.5] }`), `layers: u32` (`1`) — both default when absent. Files the entity into the `Index3d` broadphase at its world translation when a game schedules `spatial3d::rebuild`; rotation and scale ignored, hashed as ordinary config. Non-positive or non-finite size, or `layers: 0`, `L1339`. `ludion docs spatial-3d` |
| `NavAgent` | `target` (`[0,0,0]`, the game writes it each tick), `speed` (`4`), `flying` (`false`), `arrive_radius` (`0.5`), `separation_radius` (`0.75`), `separation_strength` (`2`), `separation_neighbors` (`4`, at most 16), `neighbor_layers` (all bits; the `Index3d` mask separation reads, `0` is off), `class` (`""`, the `NavConfig.classes` entry it walks; empty is the first), `avoidance` (absent; `{radius, horizon_s: 1.5, max_neighbors: 6, priority: 0}` swaps separation for ORCA; a flyer must give `radius`, `L1528`; see `ludion docs nav`), and for flyers only (`L1529` on a walker) `behaviour` (`seek`; `arrive`, `pursue`, `flee`, `evade`, `orbit`), `target_entity` (none), `turn_rate_deg` (none, > 0), with `slow_radius` (`4`), `orbit_radius` (`4`), `orbit_sense` (`ccw`; `cw`) — all default when absent; see `ludion docs nav-flyers`. Read by the `nav_steer` system, scheduled after `nav_update`: a walker follows the shared flow field, a flyer follows its `behaviour`, both add separation. A negative or non-finite field, or `separation_neighbors` above 16, `L1340`. |
| `NavSteering` | `velocity` (`[0,0,0]`) — the desired velocity `nav_steer` writes for a `NavAgent` each tick; the game's mover applies it. Also engine-written: `steered`, and a chasing flyer's `tracked` target and `tracked_at` pose. |
| `ThrustMotor` | a kinematic body moved by thrust, drag, grip and turn rates (`move_thrust`). Fields, defaults and codes: `ludion docs thrust-motor`. |
| `ThrustMotorState` | the move the position was too coarse to hold; engine-written, hashed. |
| `MotorLean` | a child pivot of a `ThrustMotor` that rolls and pitches with it: `ludion docs thrust-motor-pivot`. |
| `MotorLeanState` | the pivot's angles and last velocity; engine-written, hashed. |
| `CoverRest` | a movable body's rest on a cover layer: settled pose, last pose, time counted, `settled`; engine-written by `cover_update`, hashed. See `ludion docs cover-places`. |
| `CoverHolder` | an agent's claim on a cover spot: write `want`; `cover_update` writes `held`, `refused` or `lost` with a reason, the spot and where to stand; hashed. See `ludion docs cover-places`. |
| `NavGoal` | `at` (`[0,0,0]`), `replan` (`on_change`; or `never`) — where a `NavAgent` routes to; its presence makes `nav_steer` plan a route and ignore `target`. `at` finite (`L1521`). |
| `NavRoute` | `goal`, `waypoints`, `index`, `status` (`planning`/`following`/`arrived`/`unreachable`/`at_link`/`at_blocker`), `partial`, `cost`, `links` (waypoints where a link traversal starts), `link` (the `NavLink` waited at), `blockers` (waypoints whose next leg enters an `interact` blocker), `blocker` (the `NavBlocker` waited at) — the route `nav_steer` plans for a `NavGoal` agent; engine-written, hashed. Finite, `index <= waypoints`, `links`, `blockers < waypoints` (`L1520`). |
| `NavLink` | `from`, `to` (`[0,0,0]`; the entity's frame), `bidirectional` (`true`), `kind` (`""`, free text), `cost` (`0`; metres added), `enabled` (`true`), `snap_radius` (`0.75`), `classes` (`[]`; the agent classes allowed to cross, empty is all) — an off-mesh edge routed agents plan across; a walker stops `at_link` until `nav_link_done`. Finite ends, `cost >= 0`, `snap_radius > 0`, no empty `classes` entry (`L1526`). See `ludion docs nav`. |
| `NavBlocker` | `shape` (`{box: {half_extents}}`, default `[0.5,0.5,0.5]`), `mode` (`block`/`cost`/`interact`), `cost` (`0`; metres), `classes` (`[]`; empty is all), `enabled` (`true`) — a dynamic nav obstacle overlaid on the class grids each `nav_update`; a routed walker stops `at_blocker` before an `interact` region until it is disabled or becomes `cost`. Positive finite half-extents, `cost >= 0`, no empty `classes` entry (`L1527`). See `ludion docs nav`. |
| `NavObstacle` | `radius` (`0.5`; metres), `enabled` (`true`) — a non-agent moving body that agents with `NavAgent.avoidance` yield to; its velocity is its last-step motion, read from its pose by `nav_steer`. `radius` finite and above 0 (`L1528`). See `ludion docs nav`. |
| `NavObstacleState` | `position`, `velocity` (zero) — the pose and motion `nav_steer` read from a `NavObstacle`; engine-written, hashed. |
| `PatrolFollower` | `route` (`""`, a `kind: patrol` path; inert), `start` (`0`), `paused` (`false`), `resume` (`nearest`; or `next`, `last`) — a guard `patrol_update` walks through its stops as `NavGoal` legs; needs a `NavAgent`. `route` absolute or with `..`, `L1524`. See `ludion docs patrol`. |
| `PatrolState` | `point`, `forward` (`true`), `phase` (`walking`; `stopped`, `paused`, `done`), `stop_left`, `stop_elapsed`, `look_deg`, `arrived` — written by `patrol_update`, hashed. Negative or non-finite timers, `L1525`. |
| `PrefabInstance` | `{ source, part, root }` — which prefab file a part was spawned from, its name in the prefab, and the instance's first part (`root`, remapped on load and restore). Written by `spawn_prefab`, `prefab.spawn` and scene instance entries, never authored. `ludion docs prefabs` |
| `Fade` | `fade: f32` (`1.0`, `[0,1]`), `height_min: f32` (`-f32::MAX`) — per-instance occlusion dither; render-only, game-policy-driven; a mesh without one takes its nearest ancestor's. Beauty only: shadows and lights ignore it; to hide, use `Visibility`. See `ludion docs environment --section "Occlusion fade: dither, top-fade, cutaway"` |
| `GiVolume` | `cell_size: f32` (`0.5`, `>0`), `probe_spacing: f32` (`1.0`, `>0`), `normal_bias: f32` (`0.25`, `>=0`), `sky_visibility: f32` (`1.0`, `[0,1]`), `bounce: f32` (`0.0`, `>=0`, UI travel `[0,2]`) — opt-in baked sky-visibility volume attenuating indirect light only; absent, the pipeline is byte-identical without it. See `ludion docs global-illumination` |
| `GiDynamic` | *(no fields, authored `GiDynamic: {}`)* — opt-in per-entity marker for what a system moves: its `PointLight`/`SpotLight` is injected fresh each frame instead of baked, its `Mesh` neither occludes the probe rays nor deposits into the voxelization; absent, the entity feeds the static bake exactly as before the marker existed. See `ludion docs global-illumination` |
| `ReflectionProbe` | `shape`, `blend`, `priority` — a captured reflection volume. See `ludion docs reflection-probes` |
| `Residue` | *(no fields, authored `Residue: {}`)* — opt-in per-entity marker for state that stays with its **scene** rather than travelling with the player: the components are captured when a switch leaves the scene and re-applied when the run returns to it this session (identity is the entity's `name:`; an unnamed one respawns). Absent, the scene is rebuilt from its text on every visit, exactly as before the marker existed. The runnable pattern is `crates/ludion/examples/scene_residue.rs` |
| `GroundMarker` | `shape` (`{ type: disc, radius: 1.0 }`) — `type: disc { radius }`, `type: segment { length, width }` (local +X is the segment's length axis) `type: wedge { half_angle_deg, outer_radius, inner_radius, fill, grid_spacing, inner_half_angle_deg?, outer_profile? }` (a wireframe vision cone, apex at the origin facing +X; `L2113` if undrawable) or `type: ring { radius, thickness, fill, dashes }` (`L2340`); optional `inner_color` and `style` (`L2341`); `color: [f32;4]` (`[1,1,1,1]`) — linear RGBA, HDR-capable (RGB `>=0`, alpha `0..=1`: `L1263`). An analytic, SDF-rendered ground telegraph, alpha-blended after opaque meshes and before sprites; optional `layer: i16` places it among them instead. Every shape dimension must be strictly positive and finite (`L2106`). See `ludion docs ground-telegraphs` |
| `GroundMarkerClip` | `height` (`1.6`, finite), `bins` (`96`, 8–512), `layers` / `partial_layers: [string]` (empty: every layer / none), `partial_alpha` (`0.35`, `[0,1]`), `dynamic` (`false`: static colliders only, cached) — beside a `GroundMarker` disc, ring or wedge; extract casts a visibility profile through physics and the renderer clips the marker by it (render-only, never hashed); `L2342`/`L2343`; see `ludion docs ground-telegraphs` |
| `OccludedSilhouette` | `color` (`[1,1,1,0.55]`, each `[0,1]`), `outline: {px (2, (0,8] at 1080p), alpha (1)}` (absent: none), `inner_outline: {px, alpha}` (absent: none), `pattern: {kind: scanlines \| hatch, period (4, [2,64] at 1080p), duty (0.5, (0,1))}` (absent: solid fill, screen-anchored), `film` (`true`; `false` fades vignette and grain under the silhouette), `when` (`hidden` \| `always`), `bias` (`0.05`, ≥ 0) — tints and outlines the entity's meshes where cover hides them, inherited down `Parent`; render-only, absent is byte-identical; at most 8 distinct styles per frame; `L2350`/`L2351`/`L2352`; see `ludion docs occluded-silhouette` |
| `Rain` | `intensity` (`1`, `[0,1]`), `density` (`1.5`/m³, `(0,16]`), `radius` (`16`, `[2,64]`), `height` (`[-6,14]`, span ≤ 64), `cell` (`4`, `[1,8]`), `fall_speed` (`[7,9]`), `wind` (`[x,0,z]`, ≤ 20), `gust`, `drop_width`, `streak`, `color`, `lit`, `medium`, `occlusion`, `wetness` (`1`), `ripples` (`1`, `[0,2]`: rings on wet ground and coat decals), `splashes` (`1`, `[0,2]`: rings and droplets on exposed tops), `seed` — a singleton field of world-anchored streaks around the camera, game-timed, at most 65,536 streaks; render-only, absent is byte-identical; `L2380`–`L2382`; see `ludion docs weather` |
| `RainOccluder` | `occludes` (`true`) — whether this entity's opaque meshes write the rain occlusion map; `{}` makes a non-caster occlude, `false` exempts a caster; the nearest on the entity or a `Parent` ancestor wins; `L2383` on a blended mesh; see `ludion docs weather` |
| `RenderView` | `name` (required, unique, not empty), `size` (`[256,256]`, each axis `16..=2048`), `enabled` (`true`), `order` (`0`), `layers` (absent draws `[default]`) — beside a `Camera`, renders that camera into a texture that `UiRect.view: <name>` shows; at most 4 enabled views; render-only, absent is byte-identical; `L2370`–`L2375`; see `ludion docs render-views` |
| `RenderLayers` | `layers: [name, …]` (required, at least one, each non-empty and unique) — puts the entity and its `Parent` descendants without their own in those layers (none: `default`); `Camera.layers` and `RenderView.layers` choose what each image draws; render-only; `L2375`; see `ludion docs render-views` |
| `DropShadow` | `shape` (`{ type: disc, radius: 0.5 }`), `opacity` (`0.6`), `softness` (`0.5`), `max_distance` (`20.0`), `fade_distance` (`4.0`) — a projected contact shadow on the first surface straight below the entity, drawn after opaque meshes. Shape dimensions `> 0` (`L2106`), opacity and softness in `0..=1` (`L1014`), distances positive with `fade_distance <= max_distance` (`L2110`). See `ludion docs drop-shadow` |
| `Decal` | `size` (`[1,1,1]`) — the box in metres, `x` by `z` the footprint and `y` the projection depth, times the entity's world scale; `base_color_texture`, `normal_texture`, `metallic_roughness_texture` (absent) — `{ path, wrap?, scale? }` maps (`wrap` `repeat`/`clamp`/`mirror`; `scale` is the normal map's strength); `uv_rect` (`[0,0,1,1]`); `color` (`[1,1,1,1]`) — HDR tint (`L1263`); `opacity` (`1.0`), `ripples` (`1.0`, `0..=2`, `coat` only: scales the rain's ripples), `roughness` (absent: the receiver's own), `metallic` (`0.0`) in `0..=1` (`L1014`); `blend` (`alpha`, or `multiply`/`add`/`coat`); `angle_fade` (`[60, 80]`) degrees with `0 <= start <= end <= 90` (`L2112`); `layer` (`0`); `receivers` (`all`, or `hierarchy`). An oriented box projecting along its local −Y through the `Parent` hierarchy; every field is omitted from the text at its default, so `Decal: {}` is the whole component. `size` elements `> 0` (`L2106`). Full semantics: `ludion docs decals` |

The screen-space UI primitives (`UiRect`, `UiText`, `UiList`) and world `Text` are
`ludion docs components-ui`. The content and effect components (`Sprite`, `Tilemap`,
`ParticleEmitter`, `Volley`, `PatternPlayer`, `Animation`, `AudioEmitter`) are
`ludion docs components-fx`.

A camera's pose comes from its entity's `Transform` (it looks down local −Z). Exactly one main `Camera` (one
without a `RenderView`) is expected — two is `L2101`; zero uses a default framing.

**Framing a shot from the CLI** — `ludion render --scene examples/gallery/post-full.yaml --look-at 0,1,-4
--azimuth -15 --pitch 30 --distance 12 --out target/framed.png` orbits the scene's root camera around the
target and sets `PostProcess.focus_distance` to the distance. Azimuth is degrees about +Y from +Z (0 puts the
camera on the target's +Z side), pitch degrees looking down, `--fov` the vertical field of view; an omitted
angle or distance is read off the scene camera, so `--look-at` alone reproduces its view. It expands into
echoed `--set` overrides (an explicit `--set` wins) and needs no JSON pointers; in Git Bash a remaining
`--set /…` needs `MSYS_NO_PATHCONV=1`. A follow camera builds its `Transform` from `ludion::math::Orbit` and
writes `PostProcess.focus_distance = orbit.distance`. A `CameraRig` on the camera writes its `Transform` instead (`ludion docs camera`).

**Calibrating a `PointLight`** — the falloff math, the gallery scenes' reference `intensity`/`range`
values — is `ludion docs lighting --section "Point lights: place as many as the look needs"`.

**Ground telegraphs (`GroundMarker`)** — shape/color format, draw order, and the bloom interaction —
is `ludion docs ground-telegraphs`.

**Projected contact shadow (`DropShadow`)** — the first-surface rule, the footprint and the fade — is `ludion docs drop-shadow`.

## Keep components drift-safe

`ludion dev`'s reload loop (`ludion docs dev-loop`) recompiles your game, snapshots the running world,
restarts the process on the new code, and restores the snapshot — so every restore is a *migration*:
the document was serialized against the previous build's component shape and is deserialized against
this one's. A field you just added is simply absent from that document. If the field has
`#[serde(default)]`, it fills in and the rest of the component's data survives untouched. If it
doesn't, the whole component fails to deserialize and gets dropped (loudly, with a migration report)
— losing data that had nothing to do with the new field.

The rule: **give every field on every component `#[serde(default)]`** (as `Ball` above does, or back
the component with a `Default` impl and a matching `Deserialize`), so the component can always be
built from an empty object `{}` — the worst case, where every field it has is one the saved document
never carried.

`ludion new` scaffolds this as a real, enforced test: `tests/drift.rs` calls
`ludion_testkit::assert_components_drift_safe(&<game>::registry())`, which panics naming the offending
component and field the moment you forget the annotation, instead of letting it surface later as an
opaque failure mid-reload. (Exempt: identity/link components like the built-in `Parent` — a required
entity reference has no safe empty value, so weakening it to a default would silently manufacture a
link to a real entity rather than fail loudly; that is worse than the problem this discipline
prevents.) Engine components with required fields and no honest default (`Formation`, `NavGroup`,
`Trail`, …) are seeded engine-side in the probe, so registering an engine module needs no seeds from
you; your own components default their own fields.

## Holding an entity reference or an asset path

A field that names another entity, or a file under the content root, needs a marker the engine can
see. Both are in `ludion::prelude`:

```rust
#[derive(Serialize, Deserialize, JsonSchema, Clone)]
struct Leash {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<EntityRefSchema>")]
    holder: Option<EntityId>,
    #[schemars(with = "AssetPathSchema")]
    #[serde(default)]
    rope: String,
}
```

`EntityRefSchema` is a reference that must not name its own carrier, `EntityRefSelfSchema` one that
may. Write `Option<…>` for an optional one. A marked entity reference gets the range check at scene
load (`L1017`), the dangling check and remap at `scene.save` (`L1018`), and the remap when entities
carry across a scene switch; a marked asset path gets the content-root confinement. A list, map or
tuple of references is refused at registration with `L1392`: hold each in its own field, or wrap a
list (`Vec<T>`) or a string-keyed map (`BTreeMap<String, V>`) of elements holding references in
`#[schemars(with = "EntityRefCollection<Vec<T>>")]`. Every element then follows the same per-site
rules as a single field; make the element's reference `Option<EntityRefSchema>` so a despawned
target nulls that element on save or carry instead of refusing the save. A tuple is never allowed.
`ludion new` scaffolds a second test beside the drift one, `assert_entity_refs_marked`, which panics
naming any field shaped like an entity id that is left unmarked.

## Next

- `ludion docs components-ui` — `UiRect`/`UiText`/`UiList`/`Text`: the screen-space and world-text components.
- `ludion docs components-fx` — `Sprite`/`Tilemap`/`ParticleEmitter`/`Volley`/`PatternPlayer`/`PathFollower`/`Animation`/`AudioEmitter`: content and effect components.
- `ludion docs motor` — `CharacterMotor`/`SurfaceVelocity`; `ludion docs lane` — `LaneConstraint`; `ludion docs camera` — `CameraRig`.
- `ludion docs ai` — `Mind`/`Group`/`GroupMember`: agent state machines and squads (a game registers its own machine).
- `ludion docs formations` — `Formation`/`FormationSlot`/`FormationState`: opt-in unit formations.
- `ludion docs target-assist` — `TargetAssist`/`TargetAssistInput`/`TargetAssistState`: opt-in per-hero target help.
- `ludion docs systems` — the system contract and the determinism rules.
- `ludion docs scene-format` — the strict-YAML scene document.
- `ludion docs materials` — the three material scalars.
- `ludion docs lighting` — the sun and its shadow map, `PointLight` calibration, and the `SpotLight` cone; `ludion docs local-shadows` — their opt-in shadows; `ludion docs sun-cascades` — the sun's camera-fitted cascades.
- `ludion docs global-illumination` — the baked `GiVolume` sky-visibility volume.
- `ludion docs ground-telegraphs` — the `GroundMarker` disc/segment/wedge ground telegraph.
- `ludion docs drop-shadow` — the `DropShadow` projected contact shadow.
- `ludion docs dev-loop` — the live reload loop.
