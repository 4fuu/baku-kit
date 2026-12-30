# Phase 4 internal contracts and Baku 0.7.5 runtime notes

This document records the cross-module contracts and verified Baku 0.7.5 / Blender 5.3
(Psychoscript, no Python) facts used by Phase 4 sub-teams. It is an engineering contract
and empirical reference, not a replacement for `ROADMAP.md` acceptance wording.

## Runtime environment (each fresh orb)

Every fresh orb needs rustup and the pinned Baku 0.7.5 archive (SHA-256 verified):

```bash
curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --component rustfmt,clippy
a=baku-0.7.5-linux-x64.tar.zst
curl -fsSL --retry 3 -o "/tmp/$a" "https://github.com/anomalyco/baku/releases/download/v0.7.5/$a"
echo "6fb277ebde27c2454645a63e68ce93a7a7e7de82766e4c98cf35bc5a19a32ac5  /tmp/$a" | sha256sum -c -
tar --zstd -xf "/tmp/$a" -C /tmp
sudo ln -sf /tmp/baku-0.7.5-linux-x64/bin/ba /usr/local/bin/ba
sudo ln -sf /tmp/baku-0.7.5-linux-x64/bin/ba-daemon /usr/local/bin/ba-daemon
```

Test environment:

```bash
. ~/.cargo/env
export PATH=/tmp/baku-0.7.5-linux-x64/bin:/usr/bin:$PATH  # /usr/bin before /usr/local/bin avoids AppImage magick FUSE failure
export BK=$PWD/target/debug/bk BK_BA=/usr/local/bin/ba BAKU_GPU=0 PYTHONDONTWRITEBYTECODE=1
export CHROME=$(echo ~/.agent-browser/browsers/*/chrome)  # for viewer/report Chromium tests
```

Orbs have 2 CPU cores, 4 GiB RAM and 0 swap. Run one heavy `cargo test` / physics suite at a
time per orb; close Baku sessions (`bk --session NAME session close`) in `finally` blocks.
Never reuse a `BK_HOME` across independent runs without expecting prior session history
(`session reset` does not clear committed history; `bk sync` after `session reset` or use a
fresh named session per scenario). `bk script` bypasses history and clears the scene claim,
so tests that run `bk script` and later run `bk` modeling commands on that session must run
`bk --session NAME sync` in between. Prefer `bk rig|skin|pose|keyframe|clip|sim` commands or
standalone `ba script.run` against an isolated session when you do not want history writes.

## CLI dispatch (wired by coordinator in `src/modeling.rs`)

| Command | Script file | History / transaction |
| --- | --- | --- |
| `bk rig ACTION [OPTIONS]` | `scripts/rig.js` | Mutating actions run inside `Scene::edit` (recorded `kind: "rig", version: 1, params: {action, ...options}`). Read-only actions `inspect`, `measure` run under `script.run` with `rollback: true` and do not write history. |
| `bk skin ACTION [OPTIONS]` | `scripts/skin.js` | Read-only: `inspect`, `audit`. Mutating others (recorded `kind: "skin"`). |
| `bk pose ACTION [OPTIONS]` | `scripts/pose.js` | Read-only: `inspect`, `library_list`, `library_save`. `library_save` captures via `pose.js` action `capture_pose` (read-only, expects `{ok:true, pose: {...}}` at top level of report) and writes `<library or $BK_HOME/pose-library>/<name>.pose.json` (`schema: "bk.pose/1"`). `library_load` reads that file, sets `params.pose` and runs `params.action` (default `"library_load"` in `pose.js`) inside `Scene::edit`. `overwrite: true` allows replacing an existing entry; otherwise `OUTPUT_EXISTS`. Other `pose` actions run via `Scene::edit` (`kind: "pose"`). |
| `bk keyframe ACTION [OPTIONS]` | `scripts/keyframe.js` | Read-only: `inspect`. Others via `Scene::edit` (`kind: "keyframe"`). |
| `bk clip ACTION [OPTIONS]` | `scripts/clip.js` | Read-only: `inspect`, `measure`, `foot_slide`. Others via `Scene::edit` (`kind: "clip"`). |
| `bk sim ACTION [OPTIONS]` | `scripts/sim.js` | Read-only: `inspect`, `verify`, `replay`, `gate` (run under `script.run` `rollback: true`, no `bpy.ops`/`ba.*`). Others (`setup`, `bake`, `bake_all`) via `Scene::edit` (`kind: "sim"`) where `await ba.bake.physics(...)` IS allowed. |

`OPTIONS` is a JSON object string, `@FILE` or `-` for stdin (`parse_json_object` handles
all three). Passing `"action"` inside `OPTIONS` fails with `INVALID_ARGUMENT` (exit 2).

### Psychoscript return convention (same as `scripts/motion.js`)

- Expected input/state validation failure: validate EVERYTHING BEFORE ANY SCENE WRITE and
  `return { ok: false, changed: false, error: { code: "<CODE>", message: "...", hint: "..." } }`.
  `bk` surfaces `error.code` with exit code 2 (`BkError::usage`), discards the history intent
  and advances no sequence.
- Successful mutating action: return `{ ok: true, changed: true, ...metrics }`.
- Unexpected exception after writes: `throw new Error(...)` (never swallow partial writes).
  Baku `script.run` with `atomic=true` (default) rolls back the entire scene on a throw.
- Read-only action scripts: DO NOT call `bpy.ops`, `await ba.*`, `session.*`, `snapshot.*` or
  `fs.write` because `script.run` `rollback: true` only allows non-file mesh/object operators
  and `rollback:true` rejects session/render/snapshot commands. Use `D`/`C` and `C.evaluated_depsgraph_get()`
  plus `frame_set`, restoring state before returning is optional for `bk` (Baku rolls back) but
  keep scripts clean for direct `script.run` calls.

## Synthetic character fixture (`examples/synthetic-character.js`)

Run on an **empty metric metre scene** (`bk --session s session reset` then
`bk --session s run examples/synthetic-character.js`, optional params `leg_scale` in
0.7..1.4, `name_suffix` `[A-Za-z0-9]{0,8}`). Produces:

- Armature object `SynthRig<suffix>` (`bk_id` `baku-kit/fixtures/v1/character-rig[/<suffix>]`),
  20 bones: `root`, `hips`, `spine`, `chest`, `neck`, `head`, `eye.L`, `eye.R`,
  `upper_arm.L/R`, `forearm.L/R`, `hand.L/R`, `thigh.L/R`, `shin.L/R`, `foot.L/R`.
  - `face_bones`: `eye.L`, `eye.R` (stored as JSON array in `scene["bk_face_bones"]`).
  - `body_bones`: the other 18 bones (`scene["bk_body_bones"]`).
  - Eye bones have a `DAMPED_TRACK` constraint targeting `GazeTarget<suffix>` (an `EMPTY`
    object, `scene["bk_gaze_target"]`). `eye.L` head is `[0.04, -0.07, 1.55]`, tail
    `[0.04, -0.12, 1.55]` in rest; `thigh.L` head `[0.10, 0, 0.90]`, tail `[0.10, 0, 0.51]`;
    `upper_arm.L` from `[0.18, 0, 1.35]` to `[0.48, 0, 1.35]`, `forearm.L` to `[0.76, 0, 1.35]`.
- Skinned mesh `SynthBody<suffix>` (`bk_id` `baku-kit/fixtures/v1/character-body[/<suffix>]`)
  with `ARMATURE` modifier, `body.parent = rig`, 500 base vertices, initial analytic weights
  and shape keys `Basis`, `Smile`, `MouthOpen`, `Blink` (disjoint vertex patches so linear
  blending of shape key values equals summed displacements). `scene["bk_face_shape_keys"]`
  is `["Smile","MouthOpen","Blink"]`.
- Two persistent clips in `scene["bk_clips"]` (JSON array of objects with
  `{name, bone_action, face_action, aux_actions: [{object, action}], fps, frames}`):
  - `Walk`: `bone_action: "Walk.Body"`, `face_action: "Walk.Face"`, `aux_actions` on
    `GazeTarget` (`"Walk.Gaze"`), `fps: 24`, `frames: 25`. Keyed on frames
    `1,4,7,10,13,16,19,22,25` with `BEZIER` (`AUTO_CLAMPED`) for rotations and `LINEAR` for
    object `location`. Local pose at frame 25 equals frame 1; object `rig.location` travels
    from `[0,0,0]` to `[0,-0.8,0]` (0.8 m along -Y over 24 frames = 1 second at 24 fps).
  - `Wave`: `"Wave.Body"`, `"Wave.Face"`, `"Wave.Gaze"`, `fps: 24`, `frames: 17`.
- NLA tracks named `Walk` and `Wave` exist on `rig.animation_data`, `shape_keys.animation_data`
  and `gaze.animation_data`, all `mute = true`, each holding its clip's action with
  `use_fake_user = true`. Active playback uses `animation_data.action` + explicit
  `animation_data.action_slot` on all three owners together. Always set
  `pose_bone.rotation_mode` explicitly (default pose bones use `"QUATERNION"`; fixture sets
  `"XYZ"` for keyed bones before keying).

## Scene clock & character animation state (`bk_clips`)

Scene properties managed by `bk` (exported in `scenes[0].extras` and checked on export):

- `bk_clip_kind = "character"` (character scenes; mechanical scenes keep `bk_motion`/`bk_tracks`).
- `bk_fps` (integer, equals `scene.render.fps`, `fps_base = 1`), `bk_frames` (last frame of
  active/default clip), `scene.frame_start = 1`, `scene.frame_end = bk_frames`, `frame_step = 1`,
  `frame_map_old == frame_map_new`. Export and Viewer expect clip times `t = (frame - 1)/fps`
  spanning `0 .. (frames-1)/fps`.
- `bk_active_clip` (string): the clip currently active on `rig` / `shape_keys` / gaze target
  `animation_data.action` (NLA tracks muted). Switching clips must switch all three (and all
  `aux_actions` objects) consistently and set `scene.frame_start = 1`, `scene.frame_end = clip.frames`,
  `scene["bk_frames"] = clip.frames`, `scene["bk_active_clip"] = clip.name`.
- `bk_clips` (JSON array): `{name, bone_action, face_action (nullable), aux_actions: [{object, action}], fps, frames}[]`.
  Every referenced action MUST have `use_fake_user = true` AND be bound via
  `animation_data.action` or an NLA strip on its owner (otherwise Blender drops unreferenced
  actions on `.blend` save). Every action's keyframes MUST stay inside `1..clip.frames` and
  (for full-rate character export) include keys at frame `1` and `clip.frames`, or curves
  whose evaluated span covers `1..clip.frames` at `export_force_sampling` step 1, because
  `src/scene/animation.rs` verifies every channel has **exactly `clip.frames` samples**
  starting at `t=0` and ending at `(frames-1)/fps` on the uniform frame grid `i/fps`.

## Baku 0.7.5 / Blender 5.3 verified API facts (read before coding scripts)

1. **No Python, no `import` from Python.** Psychoscript is JavaScript with globals
   `ba, bulk, bpy, D, C, globalThis, fs, params, console` and `Vector, Matrix, Quaternion, Euler`
   functions (`Matrix(...)`, `Vector(...)` called WITHOUT `new`). Matrix methods:
   `.matmul(other)`, `.inverted()`, `.transposed()`, `.decompose()`, `.to_quaternion()`,
   `.to_euler()`, `.copy()`, `.toFlat()` (do NOT call `.multiply` — it does not exist).
   Top-level `rig` identifier is a built-in read-only global — never assign `rig = ...` at
   script top level; use `const rigObj = ...` or local functions.
2. **`rig` property name trap:** inside callbacks or plain object properties, writing
   `action.name` when `action` parameter is named `actionName` fails. Always check variable names.
3. **Slotted actions (Blender 5.x):** `D.actions.new(name)` creates a slotted action.
   - `action.fcurve_ensure_for_datablock(idblock, data_path, {index})` **throws** unless
     `idblock.animation_data.action` is first assigned to `action` AND `animation_data_create()`
     was called. After keying, assign `idblock.animation_data.action_slot = action.slots[0]`
     (or the slot whose `channelbag(slot)` contains the curves) and set `action.use_fake_user = true`.
   - `action.layers[0].strips[0].channelbag(slot).fcurves` lists curves for one slot.
     One imported glTF animation becomes ONE multi-slot Action shared by several objects:
     use `strip.action_slot` (on NLA strips) or `animation_data.action_slot` (for active action)
     to read only that object's curves via `strip.channelbag(slot).fcurves`.
   - `fcurve.keyframe_points` supports `.add(n)`, `.insert(frame)` (returns point), `.remove(point)`,
     `.clear()`, `.sort()`, `.deduplicate()`, and `.update()` on `fcurve`. Setting `kp.co` on existing
     Bezier points leaves `handle_left/handle_right` stale unless updated — when changing frame times
     move `kp.co[0]` AND `kp.handle_left[0]` AND `kp.handle_right[0]` (or set `handle_*_type = "AUTO_CLAMPED"`).
     Simpler and safer: set `kp.interpolation = "LINEAR"` for edited/retimed keys.
4. **Operators and matrix access:** `bpy.ops.object.mode_set({mode:"EDIT"})` / `"OBJECT"` works
   headlessly when `C.view_layer.objects.active` is the armature and selected (`ob.select_set(true)`).
   `bpy.ops.object.transform_apply` with `{location:..., rotation:..., scale:...}` works.
   `bpy.ops.rigidbody.world_add()`, `bpy.ops.rigidbody.object_add({type:"PASSIVE"|"ACTIVE"})`,
   `bpy.ops.object.effector_add({type:"WIND", location:[x,y,z]})` all work headlessly.
   `bpy.ops.ptcache.bake` and `bpy.ops.rigidbody.object_add` have `headless_safe: false` in
   schema metadata, yet `rigidbody.object_add` worked in our probes; for baking ALWAYS use
   `await ba.bake.physics({kind, frame_start, frame_end, solver, overwrite: true, to_keyframes: false})`
   inside `script.run` (verified working inside `script.run`, fast on CPU).
5. **`matrix_world` and `pb.matrix` indexing:** `m[r][c]` is row-major 2D indexing
   (`[r][c]`, translation in `m[0][3], m[1][3], m[2][3]` — never `[3][2]`). `pb.matrix` is in
   armature object space (pose space), NOT world space; world position = `rig.matrix_world @ pb.matrix`.
   Pose `evaluated` values: read `rig.evaluated_get(C.evaluated_depsgraph_get()).pose.bones.get(name)`
   after `scene.frame_set(f)` and `C.view_layer.update()`. Reading `rig.pose.bones` without
   `evaluated_get` after keyframe edits can return stale values.
6. **`to_mesh()` lifetime:** after `ev.to_mesh_clear()`, the previously returned `m` is invalid
   (even `m.vertices.length` throws). Store counts and coordinates BEFORE calling `to_mesh_clear()`.
7. **Vertex groups & shape keys:** `vg.add({index: [vi], weight: w, type: "REPLACE"})` requires
   `type`. `"REPLACE"` sets absolute weight of those vertices for that group (does not normalize).
   `body.shape_key_add({name})` creates a shape key; `body.data.shape_keys.key_blocks.get(name)`
   gets it. Eye bone / shape key helpers in `mathutils` are minimal — write small pure-JS helpers.
8. **Physics cache persistence (measured in real probes):**
   - `await ba.bake.physics({kind:"CLOTH"|"SOFT_BODY", frame_start, frame_end, solver:"BLENDER", overwrite:true})`
     bakes in ~10–20 ms for small (25–49 vertex) meshes and sets `mod.point_cache.is_baked = true`,
     `info: "N frames in memory (...)"`, `use_disk_cache: false`. Cache survives `session.save` and
     reopening `.blend` in a fresh session; per-frame `evaluated_get(dg).to_mesh()` vertex positions
     match bit-for-bit.
   - `await ba.bake.physics({kind:"RIGIDBODY", solver:"BULLET", to_keyframes:false, overwrite:true})`
     bakes `scene.rigidbody_world.point_cache`. Read rigid body position via
     `obj.evaluated_get(C.evaluated_depsgraph_get()).matrix_world[2][3]` (`[2][3]` is Z translation).
     Set `scene.gravity = [0,0,-9.81]` and `scene.rigidbody_world.substeps_per_frame` (e.g. 10) and
     `solver_iterations` (e.g. 20) for stable contact; ACTIVE box from z=2.0 falls and rests at z=0.10
     on a PASSIVE floor top at z=0.0 and replays identically after reopen.
   - **Critical 4G fact:** moving a cloth's `COLLISION` modifier object (`floor.location[2] = 1.5`)
     leaves cloth's `point_cache.is_baked == true` and `point_cache.is_outdated == false` and
     `point_cache.info` unchanged! Blender does NOT invalidate cloth caches on collider transform
     edits. Therefore `sim.js` MUST compute and compare its own deterministic input fingerprint
     (`bk_sim_manifest` on `C.scene` mapping simulation object name to `{fingerprint, baked: true,
     frame_start, frame_end, solver, params_digest}`) and report/reject stale caches using that
     fingerprint, never trusting `is_baked` alone. For rigid bodies Blender sets `is_outdated=true`
     on world cache when colliders move, which `sim` must ALSO check. Store the fingerprint on the
     scene (`C.scene["bk_sim_manifest"] = JSON.stringify(...)`) so it persists into `.blend`.
   - Cloth sewing: `cm.settings.use_sewing_springs = true`, `cm.settings.sewing_force_max = 50`,
     `cm.settings.vertex_group_mass = "PinA"`. Seam edges must be **loose edges** in the mesh
     (`me.from_pydata(verts, edges, faces)` where `edges` includes bridge edges not in any polygon).
     `cm.settings.effector_weights` has NO `'sewing'` attribute (setting it throws) — do not touch it.
     Gravity weight IS `cm.settings.effector_weights.gravity` (set `0` to isolate sewing pull in unit tests).
     Wind: `bpy.ops.object.effector_add({type:"WIND", ...})`, `wind.field.strength`, `wind.rotation_euler`.
     Note wind direction follows the field object's local +Z axis (verified: strength 80 rotated by
     `[-Math.PI/2,0,0]` pushed cloth along -Y). Setting `wind.field.strength = 0` vs non-zero must be
     reflected in the fingerprint so changing wind also rejects old caches.
9. **IK/FK without jump (verified to `1.5e-8` matrix error):** pose bone `pb.matrix` is in armature
   object space. For bone `b` with rest `R_b` (`rig.data.bones.get(b).matrix_local`) and parent `p`
   with rest `R_p` and current pose `P_p`, local basis is `B_b = inv(R_p^-1 R_b) @ inv(P_p) @ P_b`
   for parented bones, `B_b = inv(R_b) @ P_b` for root bones. To switch IK -> FK: sample evaluated
   `P_b` for chain bones with IK `influence` active, set IK `influence = 0` (or `mute = true`),
   set parent basis first (`location`, `rotation_quaternion` with `rotation_mode="QUATERNION"`, `scale`),
   call `C.view_layer.update()`, THEN compute child basis against the new parent pose and set child.
   For FK -> IK: read current FK world/pose matrices of chain bones, compute desired IK target
   location (and pole target if applicable) from the FK end-effector position so IK converges back to
   the same wrist position, and set IK `influence` back to 1. Test wrist position and orientation
   BEFORE and AFTER each switch at the SAME frame and after `session.save` / close / reopen.
   Keyed FK values on bones can be stored or computed with `ba` absent — pure matrix algebra above
   works directly on `pb.matrix` and `bone.matrix_local`.
10. **Drivers:** `pb.driver_add("rotation_euler", axisIdx)` returns an F-Curve; `fc.driver.type =
    "SCRIPTED"`, `fc.driver.expression = "..."`, variables via `drv.variables.new()` with
    `v.name = "g"`, `v.type = "SINGLE_PROP"`, `v.targets[0].id = gripObj`, `v.targets[0].data_path = '["grip"]'`
    (or `transform` type). Scripted driver expressions evaluated fine in headless Baku
    (`min(max(g,0.0),1.0)*1.0` worked). Limit bone rotations with `LIMIT_ROTATION` (`owner_space="LOCAL"`,
    `use_limit_<axis>=true`, `min_<axis>`, `max_<axis>` in radians): note `pb.rotation_euler` is the
    pre-constraint channel while constrained pose lives in evaluated `pb.matrix`. Verify limits on
    the evaluated pose bone orientation (matrix) after `C.view_layer.update()`.
11. **Phase 4 read-only commands run on an isolated disposable copy (updated, supersedes old rollback note):**
    `src/modeling.rs` `phase4_read_only` runs all Phase 4 read-only actions (`rig` `inspect`/`measure`,
    `skin` `inspect`/`audit`, `pose` `inspect`/`capture_pose`/`library_save`, `keyframe` `inspect`,
    `clip` `inspect`/`measure`/`foot_slide`, `sim` `inspect`/`verify`/`replay`/`gate`) on an **isolated
    disposable session opened on a `session.save {copy:true}` snapshot of the live scene**, and returns
    early BEFORE `check_live` (same pattern as `bk export` and `bk validate`).
    Why: Baku's `rollback: true` leaves internal depsgraph/armature state slightly different from the
    saved snapshot diff in some cases (observed: `ArmRig` marked changed in `snapshot.diff` after two
    `rollback: true` calls -> next write fails with `UNTRACKED_CHANGES`). Running read-only scripts on
    an isolated copy never touches or dirties the live scene and never triggers `check_live`.
    Consequences for script authors:
    - Read-only actions run in a **normal `script.run` (`atomic: true`)**, NOT under `rollback: true`.
      You may freely call `scene.frame_set(f)`, `C.view_layer.update()`, `ob.evaluated_get(dg).to_mesh()`
      etc. Avoid heavy persistent side effects (`bpy.ops` writes, `ba.*` bakes, `session.save`, `fs` writes),
      since the query is meant to be read-only (and `with_copy` isolates the runtime anyway). Never mutate
      and rely on rollback; just measure and return. Returning `{ ok: false, error: { code, message, hint } }`
      produces a `bk` exit-2 error with that `error.code` (report non-object returns are accepted too).
    - Never write custom properties (`ob["..."] = ...`) in read-only actions.
    - Each isolated read-only call starts a fresh disposable Baku session (~0.5 s overhead per call),
      so batch frames inside a single `measure`/`replay` call instead of calling `measure` per frame.
    - Keep point caches in memory (`use_disk_cache: false`, the default): memory point caches embed
      into `.blend` (verified for cloth, soft-body and rigid-body world caches), so they survive both
      `session.save` and `save_copy` into the isolated query session. External disk caches or
      `to_keyframes` simulations that depend on files outside the `.blend` may not resolve in a
      copy-only session.
    - **Rigid-body native `is_outdated` false positive (measured)**: in Baku 0.7.5,
      `bake.physics({kind:"RIGIDBODY", solver:"BULLET", to_keyframes:false})` produces a `point_cache`
      with `is_baked=true, is_outdated=false` immediately after bake, but the very next
      `view_layer.update()` or `frame_set()` flips `is_outdated` to `true` with NO input changes, even
      after save/reopen — while the cached frame positions (`matrix_world`) replay bit-identically.
      Therefore `point_cache.is_outdated` is NOT a usable staleness oracle for rigid bodies. For
      rigid bodies either (recommended) bake with `to_keyframes: true` (writes LINEAR location/rotation
      keyframes per sampled frame and removes active rigid-body simulation from those bodies; replays
      identically after reopen with zero point-cache dependency), or keep `to_keyframes: false` and
      gate rigid bodies on `is_baked === true` PLUS your deterministic `bk_sim_manifest` input
      fingerprint (never on native `is_outdated`). `STALE_SIMULATION_CACHE` is determined by the
      fingerprint mismatch (plus `!is_baked` for missing cache), not by native `is_outdated` for rigid
      bodies. If you use `to_keyframes: true`, record `storage: "keyframes"` in the manifest entry and
      still reject stale fingerprints (changed collider -> new fingerprint != cached fingerprint).
12. **Character GLB export/import pipeline (coordinator-owned `scripts/glb.js` + `src/scene/animation.rs`):**
    - Triggered when `scene["bk_clip_kind"] == "character"` or `scene["bk_clips"] != null`.
    - Exports with `ACTIONS` mode (`export_anim_slide_to_zero=true`, `export_force_sampling=true`,
      `export_frame_step=1`, `export_optimize_animation_size=false`, `export_influence_nb=4`,
      `export_try_sparse_sk=false`, `export_try_omit_sparse_sk=false`), bakes constrained pose bones
      (IK / DAMPED_TRACK) into each clip's `bone_action` on the disposable copy using that clip's
      active body+face+aux actions, then merges `bone_action` + `face_action` + `aux_actions` into
      one glTF animation per clip named `clip.name`. Writes `scenes[0].extras` with `bk_fps`, `bk_frames`,
      `bk_clip_kind`, `bk_active_clip`, `bk_clips` (with `expected_tracks`), `bk_bones` (name, parent,
      head, tail, length in armature local space), `bk_rig_node`, `bk_face_shape_keys`, `bk_face_bones`,
      `bk_body_bones`. Validates all channels' binary float times/values against `frames` and `fps`,
      skeleton node hierarchy and `expected_tracks` BEFORE atomic rename to `dest`.
    - On `bk import`, `prepare_character_import` verifies `expected_tracks` exist, extracts all
      `weights` channels into `params.character.shape_tracks` and strips `weights` channels from a
      temp GLB before native import. **Why strip `weights`:** Baku 0.7.5's native glTF importer turns
      any skinned mesh that has an animated `weights` channel into an `EMPTY` object (measured on
      0.7.5). Stripping `weights` makes native import produce a proper `MESH` with `ARMATURE`
      modifier, vertex groups, shape keys and `targetNames` order. Then `glb.js` reads per-object
      curves via `channelbag(slot)` (+1 frame offset because glTF `t=0` corresponds to Blender frame 0),
      rebuilds clean single-slot `use_fake_user` Actions (`<clip>.Body`, `<clip>.Face`, `<clip>.Gaze`),
      restores bone lengths from `bk_bones`, adds muted NLA tracks per clip on all owners, sets the
      first clip active, and writes `scene["bk_clips"]`, `bk_clip_kind`, `bk_fps`, `bk_frames`,
      `bk_active_clip`, `bk_bones`, `bk_face_shape_keys`, `bk_face_bones`, `bk_body_bones`.
      Verified measured errors after reopen: bone head/tail `< 9e-7 m`, mesh vertices `< 8e-7 m`,
      shape keys `< 6e-8`, independent GLB LBS+morph oracle `< 5.3e-7 m`.
13. **Viewer and offline clip report for character walks:**
    - Viewer dual-clip mode (`viewer/dist/index.html?clips=1&left=fast.glb&right=slow.glb` or `?left=...&right=...`)
      now accepts character GLBs via `loadReviewClip` (`bk_clip_kind: "character"`), playing the
      `bk_active_clip` (or first animation). It checks every `expected_tracks` entry.
    - Offline report: `CHROME=... node viewer/scripts/clip-report.mjs LEFT.glb RIGHT.glb OUT --part foot.L --pivot hips --mode elapsed|normalized`.
      For character GLBs `--pivot` may be `hips` or `root` (skip mesh bbox check when `--part` is a bone
      node; bone origin is its Three.js `Object3D` position). Note the report's `trajectories.png`
      puts a `+` cross at canvas center labeled `pivot origin`, which for elevated `hips` is at
      `y≈0.9`; ground-contact/foot-sliding metrics belong in `bk clip foot_slide` (numeric JSON from
      Blender) and cross-checked in Python on the GLB binary via `tests/glb_oracle.py`.
14. **Shared test helpers (coordinator-owned, read-only for leaves):**
    - `tests/glb_oracle.py`: `load_glb(path) -> (doc, bin_bytes)`, `read_accessor(doc, bin, idx)` (handles
      sparse/strided/normalized), `ClipSampler(doc, bin_data, clip_name=...)` with `.skinned_vertices(t)`,
      `.node_positions(t)`, `.node_world_matrix(t, bone_name)`, `.evaluate(t)`; `blender_vec_to_gltf([x,y,z]) -> [x,z,-y]`.
    - `tests/character_glb.py`: `srun(session, *args, error=None, script=None)` and `script_query(session, code)`
      (handles `result_file` spill and runs `bk sync` after `bk script`). You may import `srun`, `script_query`
      and `write_glb_with_doc` from `character_glb` in new tests (`sys.path` includes `tests/` when running
      `python3 tests/<your>.py`).
    - Always make test oracle self-checks (e.g., perturb a known GLB channel or vertex weight in memory and
      assert the check fails) in your `tests/*.py` so reviewers can verify the checker catches bad inputs.

## Agreed `sim.js` `verify` and `gate` JSON shapes (4G -> coordinator gate integration)

`bk sim verify` (read-only, rollback): returns
`{ ok: true, valid: boolean, simulations: [ { object, kind, baked, fingerprint, cached_fingerprint, is_baked, is_outdated } ], issues: [ { object, kind, code: "UNBAKED_SIMULATION"|"STALE_SIMULATION_CACHE", reason, expected_fingerprint, cached_fingerprint } ], remediation: [ ... ] }`.

`bk sim gate` (read-only, rollback): receives `params.purpose` (`"render"`, `"preview"` or `"delivery"`), `params.device` (`"CPU"`, `"GPU"` or `"AUTO"`, default `"CPU"`), `params.allow_live_cpu` (optional boolean, default `false`). Runs the same checks as `verify` and returns:
- Clean baked: `{ ok: true, allowed: true, blocked: false, live_cpu_fallback: false, ... }`.
- Stale cache (always blocked for any purpose/device): `{ ok: true, allowed: false, blocked: true, code: "STALE_SIMULATION_CACHE", issues, remediation, ... }`.
- Unbaked simulation on GPU device (`device === "GPU"`, or `"AUTO"` with `purpose !== "preview"`), `purpose === "delivery"`, or final render: blocked with `code: "UNBAKED_SIMULATION"`, `remediation` offering both supported bake (`bk sim bake`) and an explicit CPU path (`device: "CPU"` preview with `allow_live_cpu: true` for non-final live evaluation, or baking first).
- Unbaked simulation on `device: "CPU"` with `purpose: "preview"` and `allow_live_cpu === true`: allowed ONLY with `allowed: true, blocked: false, live_cpu_fallback: true, warning: "unbaked live CPU simulation preview; not a baked cache"` (clearly labeled, never a silent final render).
Coordinator's render (`bk render` / `bk studio` on character/sim scenes) and delivery (`bk deliver`) gates will invoke `sim.js` action `"gate"` via a read-only `script.run` and refuse final output on `blocked: true` with `BkError::state(code, ...)` before publishing anything.
