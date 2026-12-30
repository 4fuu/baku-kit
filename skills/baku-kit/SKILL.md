---
name: baku-kit
description: "Builds and refines editable 3D assets with the Baku Kit bk CLI and Baku runtime. Use for mechanical animation, procedural modeling, mesh edits, PBR materials, UVs, texture baking, validation, studio renders, live viewer review, script generation, GLB import/export, LOD and collision meshes, or delivery packages."
---

# Baku Kit

Use `bk` from a shell to build and refine editable 3D assets. You plan the work, judge previews and decide what to change. Run `bk --help` and `bk <command> --help` first; the installed CLI is the source of truth. Task contracts live in `docs/modeling.md`, `docs/geometry.md`, `docs/pattern.md`, `docs/parts.md`, `docs/mesh.md`, `docs/picking.md`, `docs/material.md`, `docs/uv.md`, `docs/validation.md`, `docs/codegen.md`, `docs/render.md`, `docs/studio.md`, `docs/delivery.md`, `docs/basecolor.md`, `docs/normal.md`, `docs/ao.md`, and `docs/optimize.md`.

## Start from the brief

1. Check the brief and any supplied files first. If the user wants to start from scratch, begin immediately.
2. If the source is unclear, ask once whether the user has relevant models, textures or animations. These can come from external AI tools the user chooses independently. Baku Kit does not call external AI providers, manage their credentials, run an internal agent loop or require MCP.
3. Import available `.glb` files with `bk import PATH --labels '{"<id-or-name>":"Label"}'` and set or change labels with `bk label '{"<id-or-name>":"Label"}'` by part ID or object name. Check scale, texture channels, skeleton compatibility and frame rate as applicable, and fill only the gaps.
4. If no assets are available, build the geometry, procedural materials or painted textures, rig and keyframes needed for the brief.
5. For an animation brief with only text or still images, include a short request for a reference video in the same optional asset question. Explain that a clip shows timing, pauses and weight shifts that a still image cannot. The user can share an existing clip or generate one with a tool of their choice; if they have none, hand-key the motion from the brief.

## Sessions, inspection, and errors

- Run `bk doctor` first to verify the Baku 0.7.5 runtime, devices, disk space and capabilities. Headless CPU rendering was tested on Linux x64 and macOS ARM64 without a desktop or MCP server; check GPU availability separately.
- Use named sessions so separate shells reconnect to the same live scene (`--session NAME`, or `bk session use NAME`). Only `session open` and `session reset` start sessions. `session save PATH` writes a durable `.blend`; snapshots and background jobs are temporary. Output paths and `bk run` scripts must stay outside Baku Kit internal state (`$BK_HOME` scenes, runtime, locks, session) or fail with `RESERVED_PATH`.
- `bk snapshot save|diff|restore` guards risky edits. After a snapshot restore or other out-of-band change, inspect the scene and run `bk sync` when history is stale.
- Use `bk --json` and read returned paths instead of printing mesh buffers. Exit codes: 0 ok, 1 failure, 2 usage, 3 not found, 5 state or conflict, 6 post step failed after commit, 7 timeout or uncertain write. On exit 6 the edit committed; retry only the post step. On exit 7 do not replay: check `bk history` and `bk inspect`, confirm the session is idle, and reconcile a pending request with `bk sync --reconcile REQUEST_ID`.
- `bk inspect` reports evaluated geometry, dimensions in metres, parent IDs, geometry fingerprints and issue samples. Require `complete: true` and empty `duplicate_ids` before relying on bounds.

## Generate and edit parts

- `bk chair` generates `BK_Chair` from parameters; `bk backrest ANGLE` changes only its hinge. `bk chair --rebuild-as NAME` creates a branch from recorded chair and backrest parameters without copying freeform edits.
- `bk geometry`, `bk pattern`, and `bk parts` create and manipulate parametric parts, arrays/scatter copies, part copies/splits/merges/replacements and local library components. `bk parts library list` is read-only; other successful writes publish history revisions.
- Use `bk select TARGET --selection JSON` (read-only) and `bk edit ACTION TARGET OPTIONS` for base-mesh work. Get exact IDs from `bk inspect`, preview selections first, and inspect after each edit. Selection and edits use base-mesh data, not evaluated modifiers; action-specific guards are in `docs/mesh.md`.
- On GPU-less Linux, `bk edit remesh` needs `libvulkan1` and `mesa-vulkan-drivers` for Mesa software Vulkan.
- `bk picking preview|pick|box|selection` is read-only and binds picks to the latest successful preview state per session. Re-run `preview` after camera, geometry, branch, undo or recovery changes; stale states fail with `STALE_PICK`, and section previews are not pickable.

## Materials, UVs, and validation

- `bk material create|update|assign|inspect PART [OPTIONS]` manages PBR slots, textures, presets and procedural effects. Use read-only `inspect` to find slots. Specify `slot` and `faces` for writes: `create` appends a slot, while `update` edits an existing one. Structural changes can fail with `BINDING_CONFLICT` on hand-edited graphs. Resetting with a preset replaces the graph. Procedural effects may not survive GLB export.
- `bk uv seams|unwrap|pack|report PART [OPTIONS]` marks seams, unwraps, packs or reports UVs. `report` is read-only; authoring operations publish revisions through the normal history transaction. Omit the options object for defaults, pack with a pixel margin after unwrapping, and check the report for overlaps/density. `bk uv` never bakes images.
- `bk validate [CHECK] [OPTIONS]` is read-only scene validation or `preview_repair`. `ok: true` only means the command ran; read `data.passed` and individual checks. Wall thickness is deterministic sampled screening, not a continuous proof. `preview_repair` never changes the live scene.

## Studio renders

- `bk studio FILE.glb --out DIR --mode review|final` reopens the GLB in an isolated CPU Cycles session, writes `<out>/<mode>/renders/*.png` and `<out>/<mode>/render.json`, and refuses an existing mode path. Review defaults to `512` px / 8 samples (bounds up to 1024 px / 16 samples); final defaults to `1024` px / 32 samples and enforces a minimum `1024` px / 16 samples. Use `--views`, `--turntable N`, `--lens`, `--dof-fstop`/`--focus`, `--lighting three_point|studio`, `--hdri PATH` and `--transparent-background`. General renders allow transparent materials; the fixed product delivery capture uses its separate single-target opaque-only rig (`docs/studio.md`).

## Delivery, baking, and optimization

- `bk deliver OUT [--profile mobile|web|game|print|film|product] [--branch NAME | --revision REV] [--expect-sequence N]` freezes the live session or a committed snapshot and publishes a new package directory only after all internal checks pass. Omitting `--profile` builds the default dual GLB + STL package (includes print single-shell rules); explicit profiles narrow artifacts and checks. Existing output paths and protected overlaps fail; `--check-report` is rejected and external pass reports are never accepted. Print wall checks are sampled, game derives LOD1 and an independent collision GLB and blocks on `NO_REDUCTION`, product requires one visible opaque mesh, and film publishes only the editable freeze. Report the returned profile, checks, losses and unmeasured/skipped items.
- `bk bake OUT --params JSON|@FILE|- [--branch NAME | --revision REV] [--expect-sequence N]` runs `op: "basecolor"`, `"normal"` or `"ao"` and publishes `freeze/`, `<op>.png` and `bake.json` to a new directory. Params match the direct script contract except `output` is forbidden. Bake targets must be static meshes without modifiers or shape keys; AO and normal require flat-shaded meshes, and normal also requires a flat-shaded source. Base color bakes a Principled Base Color constant or direct explicit-UV image texture; normal is high-to-low projection requiring `source_part`, `cage_extrusion` and `max_ray_distance` in metres (`green_channel` `pos_y`/`neg_y`, `projection_engine` `bvh`/`naive`); AO is self-occlusion only requiring `distance` in metres, `samples` and `seed` with no `source_part`. Output PNGs are CPU Cycles; inspect `bake.json` and the returned checks rather than assuming success from exit 0 alone.
- `bk asset-copy PARENT --out NEW --params JSON|@FILE|-` makes an independent verified copy from an embedded, self-contained, extension-free GLB and never modifies the parent. `kind` is `repack_png` or `merge_materials` for `.glb` outputs, or `convert_basis` for a geometry-only `.json` artifact. Do not send `action`, `parent`, `artifact` or `out` in params. `merge_materials` requires `closed_asset: true` and explicit `merge_groups` of original material indices and only merges anonymous, equal records; `repack_png` accepts optional `targets` and replaces only supported 8-bit non-interlaced PNGs when they strictly shrink; `convert_basis` uses signed `left`/`up`/`front` axes (not `right`) plus `unit` or `meters_per_unit` and rejects reflections. A skipped operation publishes nothing.
- Game optimization is built into `bk deliver --profile game`; standalone `scripts/optimize.js` `derive`/`verify` actions are diagnostics on disposable `.blend` copies. Collision output is a simplified static triangle-mesh candidate, not a solid, watertight, convex or rigid-body proxy. First-sample optimizer and asset-copy limits are in `docs/optimize.md`.

## Preview, review, and export

- `bk preview --view ...` renders fixed-camera views and a contact sheet; `bk compare` compares branches, revisions, snapshots or a reference image under one locked camera and framing.
- `bk viewer --port 7400` serves the loopback viewer; forward the port in a sandbox. Refresh follows published edits. If an edit committed but preview failed, use `bk viewer --refresh` instead of repeating the edit.
- `bk render --path PATH` needs a scene camera and uses CPU Cycles by default. For background jobs, check `bk job status|wait`; an accepted job is not complete and jobs do not survive session shutdown.
- `bk motion @clip.json` replaces the whole mechanical clip. Bind top-level parts by ID or exact name in a metre scene. For example, `{"fps":24,"frames":25,"tracks":[{"part":"Door","kind":"hinge","axis":"Z","pivot":[0,0,0],"limits":[-90,0],"keys":[[1,0],[25,-90]],"followers":["Handle"]}]}` rotates a door and handle in degrees. For a `rail`, omit `pivot` and use metres. Frame 1 is time zero. Check the hinge, followers and travel at intermediate frames in the viewer.
- `bk export PATH` exports `MESH` and non-instanced `EMPTY` hierarchies in metres. Save the editable `.blend` and motion JSON separately. Reimport a baked mechanical GLB into an empty metre scene to verify timing and poses. Use static assets for `bk studio` and coordinate conversion.

## History, codegen, and trusted runs

- `bk history` reports the branch, head, sequence, pending requests and ancestry. `bk undo`, `bk branch`, `bk switch` move between revisions and branches; pass `--expect-sequence N` to reject stale writes.
- `bk codegen VARIANT --out PATH [--force]` resolves committed history read-only. It emits only supported recorded operations; native gaps take precedence over the whitelist, imports and unsupported kinds are omitted with taint, and unproven labels are skipped. A pure-import or empty history writes no file. `--out` must be a new or regular `.js` file, final symlinks fail even with `--force`, and existing files need `--force`. Hand edits are never reverse-synchronized.
- `bk run FILE [--set name=value]...` executes an existing regular script outside those internal paths, with the file directory as root and one-run params overrides. Success records a non-replayable `script` revision; a thrown script rolls back and publishes none; uncertain writes leave a pending request. Generated scripts enforce parameter kinds and units; handwritten scripts are arbitrary trusted code with no parameter contract.
- `bk script` and direct `ba` calls bypass history. After out-of-band changes run `bk inspect` and `bk sync`; change detection is not exhaustive, so do not rely on `UNTRACKED_CHANGES` alone.

## Example

Use fresh session names and close each session when finished.

```sh
bk --session chair session reset
bk --session chair chair --seat-width 0.44
bk --session chair backrest 20
bk --session chair select baku-kit/chair/v1/object/seat.cushion
bk --session chair edit transform baku-kit/chair/v1/object/seat.cushion '{"translate":[0,0,0.02]}'
bk --session chair inspect
bk --session chair history
bk --session chair export chair.glb
bk studio chair.glb --out shots --views front,isometric
bk --session chair deliver delivery-web --profile web
bk --session chair session close
```

## Phase 4 rigging, animation and physics

All Phase 4 commands run on the pinned Baku 0.7.5 runtime in metre scenes. Run `bk <command> --help` for exact flags and pass options as JSON, `@FILE` or `-`.

- `bk rig <action> [OPTIONS]` (`template`, `edit_bones`, `ik_fk`, `grip_driver`, read-only `inspect`/`measure`): build mirrored arm rigs, edit rest bones/joints/names, switch IK/FK without wrist jumps and install grip drivers with limits. IK chains must be unkeyed three-bone chains without competing constraints.
- `bk skin <action> [OPTIONS]` (`generate`, `mirror`, `transfer`, `set_weights`, `normalize`, `limit`, read-only `inspect`/`audit`): generate and transfer weights and audit unbound or bad influences during `elbow_bend` and `squat` poses. Prefer deterministic `method: "segment"`.
- `bk pose <action> [OPTIONS]` and `bk keyframe <action> [OPTIONS]` manage saved body poses (`library_save`, `library_list`, `library_load`, `apply`, `reset_body`, `reset_expression`) and facial keyframes (`shape_keys`, `blend`, `gaze_mouth`, `bones`). `reset_expression` never touches body channels and `reset_body` never touches shape-key or gaze animation data. Use `tracks`/`keys` to persist keyframes (direct `shape_keys` values without keying last only until the next frame change or reload).
- `bk clip <action> [OPTIONS]` edits curves/keys (`curves`), `trim`, `loop`, `blend`, `retarget` and `block_poses`; read-only `measure` and `foot_slide` inspect pose paths and ground-contact sliding. Character GLBs exported with `bk export` open directly in the dual-clip viewer (`?clips=1&left=A.glb&right=B.glb`) and `viewer/scripts/clip-report.mjs`. Reference videos are only visual guides for hand-keyed poses (`block_poses`); Baku Kit never performs automatic motion extraction.
- `bk sim <action> [OPTIONS]` (`setup`, `bake`, `bake_all`, read-only `inspect`, `verify`, `replay`, `gate`) bakes rigid-body, soft-body and cloth (pin/sewing/wind/collider) simulations. Always bake before final render or delivery: `bk render` and `bk deliver` block unbaked (`UNBAKED_SIMULATION`) and stale (`STALE_SIMULATION_CACHE`) simulations. Stale caches are refused even when Blender still reports `is_baked: true`; changing a collider, pin weight, wind or gravity invalidates the stored input fingerprint. Rebake after changing colliders or physics parameters.
- `bk export` on character scenes (`bk_clip_kind: "character"` with `bk_clips`) merges body, face shape-key and gaze/aux actions into named clips and verifies every channel's frame count, timing and skeleton in the GLB binary before atomically replacing the destination. `bk import` into an empty metre scene rebuilds the skeleton, skin, shape-key curves and clips; deleting an action or track makes export/import fail with a clear error instead of publishing a partial clip.
- `bk anim-deliver OUT [--clips NAME,...]` bakes constraints and simulations on a copy, renders a small CPU Cycles sequence and publishes `manifest.json`, `web/clips.glb` and `sequence/*.png`. Its manifest separates `editable_controls`, `baked_motion` and `render_only`, and the source `.blend` controls stay editable after reopening.
- Code generation (`bk codegen`) includes supported `material` and `motion` operations in addition to geometry/edit/chair operations. Unsupported parameters (external texture files, procedural `pattern`/`effects` in `material`, imported-source `motion` targets, `rig`/`keyframe` on ungenerated rigs, native gaps) are omitted and their dependent steps skipped with `dependency_blocked`; they are never replaced by synthesized code.
