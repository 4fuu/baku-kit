---
name: baku-kit
description: "Builds and refines editable 3D assets with the Baku Kit bk CLI. Use for rigging, skinning, body poses, facial keyframes, mechanical or character animation, clip comparison and retargeting, cloth and physics caches, procedural modeling, mesh edits, PBR materials, UVs, baking, validation, rendering, viewer review, script generation, GLB exchange, LOD and collision meshes, or delivery packages."
---

# Baku Kit

Run `bk --help` and `bk <command> --help` for flags. For action commands use the positional JSON examples below; help does not describe their fields. Inspect the scene, make one change and check the result before continuing.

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
- `bk export PATH.glb` exports static hierarchies, mechanical motion or character clips. Keep cameras, lights and instanced empties out of the export scene. Save the editable `.blend` and any motion JSON separately. Reimport Baku Kit clips into a fresh empty metre scene to check timing and poses. Use static assets for `bk studio` and coordinate conversion.

## History, codegen, and trusted runs

- `bk history` reports the branch, head, sequence, pending requests and ancestry. `bk undo`, `bk branch`, `bk switch` move between revisions and branches; pass `--expect-sequence N` to reject stale writes.
- `bk --json codegen main --out recipe.js` takes a committed branch or revision. Check `data.written`, `data.report.status` (`complete`, `partial`, `nothing`) and `data.report.omitted` even on exit 0. Never run a pre-existing file when `written:false`. Only use `--force` to replace a regular `.js` deliberately; hand edits never flow back into history.
- For replay start empty. Supported v1 steps are chair, backrest, geometry, known labels, edit (`transform`, `bevel`, `extrude`, `mirror`, `boolean`), simple material `create`/`update`/`assign` with slot and faces, hinge/rail motion on generated roots, rig `template`/`edit_bones`, and keyframe `bones` or gaze-only `gaze_mouth` with explicit bone or Empty. Targets must come from emitted steps. Replay with `bk run recipe.js` in a clean session and compare `rig measure` at matching frames.
- Native gaps, imports, scripts, material textures/presets/effects, IK/FK, grip drivers, mouth and shape keys, named clips, skin, pose and sim edits cannot be reconstructed. Check `dependency_blocked` and `blocked_by` for skipped dependents. Even a supported motion binding blocks later static edits on that hierarchy. Keep the `.blend` for unsupported work.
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

## Rigging, skinning and poses

Use `bk COMMAND ACTION [JSON]` for `rig`, `skin`, `pose`, `keyframe`, `clip` and `sim` in an open metre scene. Pass one object inline, `@FILE` or `-` for stdin, without `action` inside. With `--json`, read query reports under `data`, edits under `data.result`. Use each command's `inspect` action to discover names. Positions are metres, Euler rotations radians unless labeled degrees, quaternions `[w,x,y,z]`.

- `bk rig template` creates mirrored arms. `bk rig edit_bones '{"renames":{"middle.R":"ring.R"},"rest_pose":{"middle.R":{"roll":0.3}}}'` uses pre-edit names; use `joints` for `head`/`tail` triples. Use `bk rig ik_fk '{"mode":"ik","frame":7}'` then `mode:"fk"` on an unkeyed upper arm, forearm and hand without competing constraints. Compare the returned wrist errors. `bk rig grip_driver '{"value":0.5}'` installs one control for `index.L` and `middle.L`. Verify with `bk rig measure '{"bones":["hand.L","index.L"],"frames":[1,7]}'` after reopening.
- Replace example names with existing objects. `bk skin generate '{"part":"Body","rig":"ArmRig","method":"segment"}'` replaces weights. `bk skin mirror '{"part":"Body","strict":true}'` mirrors local +X to −X, swapping `.L`/`.R`. `bk skin transfer '{"source":"Body","target":"Copy"}'` uses nearest vertices.
- On a biped, `bk skin audit '{"part":"Body","scenarios":["elbow_bend","squat"],"max_influences":4}'` lists unbound vertices and bad influences per scenario. For a diagnosed vertex, use `bk skin set_weights '{"part":"Body","clear":true,"assignments":[{"vertex":12,"bone":"forearm.L","weight":1}]}'` with an existing group. Run `bk skin normalize '{"part":"Body"}'`, `bk skin limit '{"part":"Body","max_influences":4}'` and audit again. Normalization cannot bind zero-weight vertices.
- `bk pose library_save '{"name":"Reach"}'` captures body channels to `$BK_HOME/pose-library` without a scene revision. Check `bk pose library_list`. Use `bk pose library_load '{"name":"Reach","mode":"keyframe","frame":7}'` to keep the active action. Default `override` suspends body playback. For inline `pose apply` pass `{"pose":...}` from `pose capture_pose`'s `data.pose`. `pose reset_expression` unbinds shape and gaze animation by default; `pose reset_body` suspends body playback but keeps shape-key and gaze actions. Check `pose inspect` and `keyframe inspect` before and after.

## Character clips and reference video

Use an existing Baku Kit character GLB or `.blend` with one rig and `bk_clips`. For practice only, run `bk run examples/synthetic-character.js` from the repository root in a separate empty session. It provides `SynthRig`, `SynthBody`, `Walk` (25 frames at 24 fps) and `Wave`. A plain rig plus bone keys does not create the clip registry. Keep mechanical `bk motion` separate.

```sh
bk clip inspect
bk keyframe bones '{"clip":"Walk","tracks":[{"bone":"forearm.L","channel":"rotation_euler","index":0,"keys":[[1,0],[13,0.4],[25,0]]}]}'
bk keyframe blend '{"clip":"Walk","weights":{"Smile":0.5},"keyframe":true,"frame":13}'
bk keyframe gaze_mouth '{"clip":"Walk","gaze":{"keys":[[1,[0,-0.8,1.55]],[25,[0.1,-0.8,1.55]]]},"mouth":{"shape_key":"MouthOpen","keys":[[1,0],[13,0.6],[25,0]]}}'
bk export fast.glb
bk clip curves '{"clip":"Walk","target_name":"Slow","ops":[{"op":"retime","target_frames":49}]}'
bk clip measure '{"clip":"Slow","bones":["foot.L"],"frames":[1,25,49],"check_loop":true}'
bk --json clip foot_slide '{"clip":"Slow","feet":["foot.L","foot.R"]}'
bk export slow.glb
```

- Key values to survive playback and reload, e.g. `bk keyframe shape_keys '{"clip":"Walk","keys":{"Smile":[[1,0],[13,0.7],[25,0]]}}'`. Frame 1 is zero seconds. Keep keys strictly increasing and within the clip. Give edits a fresh `target_name` to preserve the original. `clip trim` takes `start_frame` ≥ 2 and `end_frame`; `clip loop` takes `cycles` and `root_motion:"preserve"`; `clip blend` takes `into_clip` and `weight_keys:[[1,0],[25,1]]`. Check `measure`'s `boundary`, `inspect`'s `root_motion`, and `foot_slide`'s `data.passed`, intervals and `max_slide_m` even on exit 0.
- For reference video, mark crouch, takeoff, apex and landing times by eye. Hand-key the poses, e.g. `bk clip block_poses '{"clip":"Walk","target_name":"Jump","poses":[{"time":0,"rig_location":[0,0,-0.1]},{"time":0.25,"rig_location":[0,0,0]},{"time":0.5,"rig_location":[0,0,0.3]},{"time":0.75,"rig_location":[0,0,0]}]}'`. Add `bones:{"thigh.L":{"rotation_euler":[-0.6,0,0]}}` per pose. Compare the exported preview and reference at matching seconds. No automatic motion extraction.
- For two prepared character sessions with matching fps, use `bk --json --session src clip measure '{"clip":"Walk"}' | jq '{target:"SynthRigB",name:"LongWalk",clip_data:.data}' | bk --session dst clip retarget -`. Pass every frame. Add `bone_map` (source name to target name) for differing names; there is no separate `map_bones` action. Recheck foot contact.
- `bk export` merges body, face and auxiliary actions per clip and verifies skeleton, declared tracks and sample times. Compare both exports in `viewer/dist/index.html?clips=1` via the two file pickers. Elapsed time compares speed; normalized progress compares pose. At 1 s the walks above reach 100% and 50% respectively.
- For an offline report from the repository root, install with `npm ci --prefix viewer` and run `node viewer/scripts/clip-report.mjs fast.glb slow.glb report --part foot.L --pivot hips --mode elapsed`. Use Node 20+, Chromium (`CHROME`), FFmpeg with libx264 and a fresh output directory. Check `report/report.json` and `report/comparison.mp4`.

## Simulation and animation output

- Use exact existing mesh names. For a sheet with loose seam edges: `bk sim setup '{"frame_end":25,"fps":24,"colliders":[{"object":"Floor"}],"cloth":{"object":"Sheet","pin_vertices":[0,29],"sewing":{"enabled":true}},"wind":{"strength":40,"direction":[1,0,0]}}'`. Other setups accept `soft_body:{"object":"Ball"}` or `rigid_bodies:[{"object":"Box","type":"ACTIVE"},{"object":"Floor","type":"PASSIVE"}]`. Match the active clip clock on each setup; defaults are frames 1–24 at 24 fps.
- `bk sim bake` bakes all by default. Require `bk --json sim verify` → `data.valid:true`; after save and reopen compare `bk sim replay '{"objects":["Sheet"],"frames":[1,8,24]}'`. Rebake after input changes. `bk render` and `bk deliver` block `UNBAKED_SIMULATION` and `STALE_SIMULATION_CACHE`. `bk --json sim gate '{"purpose":"preview","device":"CPU","allow_live_cpu":true}'` can allow unbaked preview only; inspect `data.allowed` and `data.live_cpu_fallback`. It renders nothing and never overrides a stale cache or final gate. GPU requests tested gate policy only; use CPU Cycles for tested rendering.
- Save the editable source with `bk session save source.blend`. Run `bk anim-deliver OUT --clips Walk --sequence-frames 4` on the live session with a new directory. Omit `--clips` for all clips. For `INVALID_CLIPS`, check every name with `bk clip inspect`. For `MISSING_ANIMATION_TRACK`, restore the named action, binding or curve before baking. For `STALE_SIMULATION_CACHE`, run `bk sim bake` on the source and retry. Unbaked simulations can bake on the copy; delivery verifies the reopened `baked/source.blend` before rendering. `sequence/` samples the first selected clip in scene order. Check `manifest.json` for `editable_controls`, `baked_motion` and `render_only`. Use `web/clips.glb` for clip playback and `simulation-replay.json` for simulated vertices. Static vertex bounds can block deformed characters in `deliver --profile web` or `mobile`.
