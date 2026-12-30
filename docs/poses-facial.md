# Pose library and facial animation (4E)

Phase 4E implements `scripts/pose.js` (`bk pose ...`) and `scripts/keyframe.js` (`bk keyframe ...`) for Baku 0.7.5 (Psychoscript, no Python). The acceptance behavior is body pose save/reuse from a pose library, facial shape-key blending with keyed gaze and mouth movement, resetting the expression without changing the body pose, and resetting the body without losing facial animation.

## CLI and read-only isolation

`bk pose ACTION [OPTIONS]` and `bk keyframe ACTION [OPTIONS]` take a JSON options object, `@FILE` or `-`. `OPTIONS` must not contain `action` (`INVALID_ARGUMENT`).

Read-only actions (`pose inspect`, `pose capture_pose`, `pose library_list`, `pose library_save`, `keyframe inspect`) run in a disposable copy of the live session (`src/modeling.rs` `phase4_read_only` / `read_report_isolated`). They never mutate the live scene or history. `pose library_list` is answered directly by Rust from the library directory; `pose library_save` captures the pose in the isolated copy and Rust writes the file atomically. `pose library_load` runs as a normal `Scene::edit` transaction after Rust reads the entry and injects `params.pose`.

All expected validation failures are returned before any scene write as:

```json
{ "ok": false, "changed": false, "error": { "code": "<CODE>", "message": "...", "hint": "..." } }
```

`bk` exits with code 2 and leaves the history sequence unchanged. A `POSE_NOT_FOUND` library lookup exits with code 3. Successful write actions return `{ "ok": true, "changed": true, ... }`.

## Pose library (`bk pose library_*`)

- Default library directory: `$BK_HOME/pose-library`; override with `"library": "/abs/dir"` (an ordinary absolute path outside the repository is accepted).
- Entry name: `[A-Za-z0-9][A-Za-z0-9._-]{0,63}`; anything else (`""`, `"../evil"`, `"bad/name"`, `".hidden"`) fails with `INVALID_ARGUMENT` and writes nothing.
- File: `<library>/<name>.pose.json` containing `{ "schema": "bk.pose/1", "name": "<name>", "pose": { ... } }`.
- `library_save` accepts `{ name, library?, overwrite?, rig?, bones? }`. Existing entries fail with `OUTPUT_EXISTS` unless `overwrite: true`; the old file is not replaced on failure.
- `library_list` accepts `{ library? }` and returns `{ ok: true, action: "library_list", library, poses: ["sorted-name", ...], sequence }`.
- `library_load` accepts `{ name, library?, rig?, bones?, frame?, mode?, keyframe? }` and applies the stored pose exactly like `pose apply` (see below). Missing entries fail with `POSE_NOT_FOUND`.

## `scripts/pose.js` actions

### `capture_pose` (read-only)

Parameters: `rig?` (armature object name or `bk_id`, optional when there is one armature), `bones?` (explicit nonempty bone list). Default bone list is `scene["bk_body_bones"]` filtered to the rig, else every bone that is not a face bone. Face bones come from `scene["bk_face_bones"]`, else bone names containing `eye` (case-insensitive) and are always excluded from `pose.bones` even if listed explicitly.

Returns:

```json
{
  "ok": true, "changed": false, "action": "capture_pose", "frame": 1,
  "pose": {
    "rig": "SynthRig",
    "bones": {
      "spine": {
        "location": [0, 0, 0],
        "rotation_mode": "XYZ",
        "rotation_euler": [0, 0, 0],
        "rotation_quaternion": [1, 0, 0, 0],
        "rotation_axis_angle": [0, 0, 1, 0],
        "scale": [1, 1, 1]
      }
    },
    "face_bones_excluded": ["eye.L", "eye.R"]
  }
}
```

Shape key values, `GazeTarget` transforms, object-level transforms and face bones are never stored in `pose.bones`.

### `apply` and `library_load` (write)

Parameters: `pose` (required; for `library_load` injected by Rust), `rig?`, `bones?` (whitelist of bones to apply), `frame?` (integer `1..1048574`, default current frame), `mode?` (`"override"` default, or `"keyframe"`), `keyframe?` (boolean alias that forces `"keyframe"` mode).

Every bone in the pose (or whitelist) must exist on the target armature; location/scale/euler/quaternion/axis-angle arrays must have the right length with finite numbers; `rotation_mode` must be one of `XYZ`, `XZY`, `YXZ`, `YZX`, `ZXY`, `ZYX`, `AXIS_ANGLE`, `QUATERNION`. Invalid input returns `INVALID_POSE` / `BONE_NOT_FOUND` / `POSE_MISSING_BONE` / `INVALID_ARGUMENT`.

- `mode: "override"` (default): sets the armature `animation_data.action = null` and mutes every NLA track on the armature before writing the pose channels, then calls `view_layer.update()`. The body therefore keeps the posed static channels across later `frame_set` calls. Shape keys, `GazeTarget`, face bones, constraints and the armature object location are not touched. `frame` changes the scene frame first if provided.
- `mode: "keyframe"` (or `keyframe: true`): keeps the armature's current active Action (or creates `<rig>.Pose` with `use_fake_user = true` if none is active) and inserts/updates the applied channels at `frame` in its F-Curves without deleting other keys.

Returns `{ ok: true, changed: true, action: "apply"|"library_load", rig, mode, applied_bones, frame, animation_suspended }`.

### `reset_body` (write)

Parameters: `rig?`, `bones?` (subset; default `scene["bk_body_bones"]`, else all non-face bones), `mute_animation?` (default `true`), `include_object?` / `include_root_motion?` (default `false`).

Resets selected body bones to rest local channels (`location [0,0,0]`, `rotation_euler [0,0,0]`, `rotation_quaternion [1,0,0,0]`, `rotation_axis_angle [0,0,1,0]`, `scale [1,1,1]`) and keeps them there (unless `mute_animation: false`). Object-level `rig.location/rotation/scale` is reset only when `include_object` or `include_root_motion` is `true`.

To isolate body and face channels when the rig active Action contains both, `reset_body` classifies every F-Curve in `rig.animation_data.action` by bone ownership (`pose.bones["<bone>"].*`): curves for bones in the face bone set (`scene["bk_face_bones"]` plus any bone whose name contains `eye`) are face channels; all other pose-bone curves and object-level curves are body/root channels. Then:

- Body-only active action: `rig.animation_data.action = null` and all rig NLA tracks are muted (previous behavior).
- Face-only active action: the action stays active (with its slot) and body bone channels are reset to rest.
- Mixed active action: face-bone curves (data path, array index, keyframe `co`, interpolation, handle types/coordinates) are copied into a new `<oldAction>.FaceOnly` Action (`use_fake_user = true`, unique suffix if needed), which becomes the rig active action with its slot; the original Action stays in `D.actions` with `use_fake_user = true` and its NLA strip binding intact. All rig NLA tracks are muted, body bone channels reset to rest, and the current frame is re-evaluated so the face-bone curves keep playing on frame changes while the body stays at rest.

It never touches `mesh.data.shape_keys` values or `shape_keys.animation_data`, `GazeTarget` location/action, face bone channels/constraints, or deletes actions. Returns:

```json
{
  "ok": true, "changed": true, "action": "reset_body", "rig": "SynthRig",
  "reset_bones": ["root", "hips", "..."],
  "included_object": false, "animation_suspended": true,
  "preserved": {
    "face_shape_keys": ["Smile", "MouthOpen", "Blink"],
    "shape_key_curves_present": true,
    "shape_key_action": "Walk.Face",
    "shape_key_action_bound": true,
    "gaze_action": "Walk.Gaze",
    "face_bones": ["eye.L", "eye.R"],
    "face_bone_curves_present": true,
    "face_bone_action": "Walk.Body.FaceOnly",
    "rig_action_before": "Walk.Body",
    "rig_action_after": "Walk.Body.FaceOnly"
  }
}
```

`shape_key_curves_present` checks both active shape-key actions and curves stored on muted NLA strips, so it stays `true` after `reset_expression` unbinds the active action.

### `reset_expression` (write)

Parameters: `mesh?` (name or `bk_id`), `shape_keys?` (explicit non-Basis list), `value?` (default `0`), `include_gaze?` (default `true`), `gaze_target?`, `gaze_neutral?` (`[x,y,z]`), `keep_curves?` (default `false`).

Targets meshes with shape keys (or `params.mesh`). Default shape keys are `scene["bk_face_shape_keys"]` present on the mesh, else every key except the first Basis block. Values must be finite and inside each key block's `slider_min..slider_max`.

- Sets each target shape key's `value` to `value` (default `0`).
- Unless `keep_curves: true`, sets `shape_keys.animation_data.action = null`, clears the active slot and mutes every NLA track on `shape_keys.animation_data`, so later frames stay at `value`. Action datablocks remain in `D.actions`.
- If `include_gaze !== false`, resolves the gaze object (`params.gaze_target`, else `scene["bk_gaze_target"]`, else the unique EMPTY whose name starts with `GazeTarget`), unbinds/mutes its animation and sets its location to `params.gaze_neutral` or the neutral default `[0, current_y, current_z]`.
- Isolates face-bone animation in the **currently active** rig Action without deleting any original curve or touching library clips:
  - If the active Action contains no face-bone curves, it is left unchanged (normal body animation keeps running).
  - If it mixes face-bone curves with body/object curves (e.g. `Walk.Body` after `gaze_mouth` with `gaze.bone`), the non-face curves are copied into a new `<oldAction>.NoFace` Action (`use_fake_user = true`, unique suffix if needed) which becomes the rig active Action with its slot; the original Action keeps all its curves (including face-bone curves), remains in `D.actions`, and keeps its NLA strip binding. Marking the original `use_fake_user = true` prevents loss on save.
  - If the active Action contains only face-bone curves (for example a `.FaceOnly` action from `reset_body`), it is unbound from `rig.animation_data.action` after marking `use_fake_user = true`; its curves are not deleted.
  - Muted rig NLA tracks store other clips and are never modified; other clip Actions (for example `Wave.Body`) keep all their curves so switching clips or reopening the file restores their full eye animation. The current frame is re-evaluated after replacing the active action so body motion continues while eye channels stay at rest.
- Resets face bone local channels (`eye.L`/`eye.R`) to rest while preserving their constraints.
- **Never** modifies any F-Curve in any Action, never mutes/modifies armature NLA tracks, and never writes body bone channels; body curves continue to evaluate untouched.

Returns `{ ok: true, changed: true, action: "reset_expression", reset_shape_keys, reset_gaze, gaze_neutral, reset_face_bones, face_bone_curves_present, face_bone_action, rig_action_before, rig_action_after, value }`, where `face_bone_action` is the new `<oldAction>.NoFace` copy (or `null` when the face-only action was unbound) and `rig_action_before`/`rig_action_after` report the active rig Action names.

### `inspect` (read-only)

Parameters: `rig?`. Returns `{ ok, changed: false, action: "inspect", frame, rigs, body_bones, face_bones, shape_keys, shape_key_actions, rig_action, gaze }`:

- `rigs`: `[{ name, bk_id, bone_count }]`.
- `body_bones` / `face_bones`: per bone `{ location, rotation_mode, rotation_euler, rotation_quaternion, scale, world_head, world_tail }` (`world_*` from evaluated pose bone with `matrix_world`).
- `shape_keys`: `{ "<mesh>": { "<key>": { value, has_action, action_name, curve_key_count } } }`.
- `shape_key_actions`: `{ "<mesh>": { action, slot, nla_tracks: [{name, mute, strip_count}], nla_curve_count } }`.
- `rig_action`: `{ name, slot, nla_tracks, curve_count }`.
- `gaze`: `{ name, location, action_name, action_slot, nla_tracks }` or `null`.

## `scripts/keyframe.js` actions

### Clip/action resolution

When `scene["bk_clips"]` is present (character scene), `params.clip` selects a clip; default is `scene["bk_active_clip"]`, else the first clip. `params.frames` / `params.fps` override and update the selected clip, updating `scene.frame_start/frame_end/frame_step`, `scene["bk_frames"]`, `scene.render.fps/fps_base` and `scene["bk_fps"]` when the clip is active. Key frames are validated as increasing integers inside `1..clip.frames`; outside/duplicate frames return `INVALID_KEYFRAME`.

Actions are reused from the clip metadata (`bone_action`, `face_action`, `aux_actions` matching the object). Missing actions are created (e.g. `<clip>.Face`, `<clip>.Body`, `<clip>.Gaze`) and written back to `scene["bk_clips"]`. Every written action gets `use_fake_user = true`, is bound as the owner's active action when the clip is active (or the scene has no clips), and additionally gets a muted NLA strip when needed. Writing to a non-active clip restores the previous active action/slot and keeps the clip action bound through its muted NLA strip. Curves are written with `fcurve_ensure_for_datablock` after assigning the action to `animation_data.action`; only the targeted `(data_path, index)` curves are rewritten via `keyframe_points.clear()/add()`, preserving all unrelated curves (for example writing `MouthOpen` leaves the existing `Smile` curve intact).

For character clips, every written curve automatically gets constant endpoint keys at frame `1` and `clip.frames` when the supplied keys do not include them, so `export_force_sampling` produces exactly `clip.frames` samples covering the clip range. `interpolation` is `"LINEAR"` (default) or `"BEZIER"` (`AUTO_CLAMPED` handles).

### `shape_keys` (write)

Parameters: `mesh?`, `shape_keys?` (`{ "<key>": value }` direct values), `tracks?` (`[{ shape_key, keys: [[frame, value], ...], interpolation? }]`), or `keys?` (`{ "<key>": [[frame, value], ...] }`; mutually exclusive with `tracks`), `clip?`, `frames?`, `fps?`.

Shape key names must exist, must not be the Basis block (`INVALID_SHAPE_KEY`), and values must be finite and inside `slider_min..slider_max` (`INVALID_VALUE`). Frames must be strictly increasing integers inside the clip range (`INVALID_KEYFRAME`). Tracks are written into the clip face action (or the mesh's current shape-key action in a non-character scene), then the current frame is re-evaluated; `shape_keys` direct values are applied afterwards.

Returns `{ ok: true, changed: true, operation: "shape_keys", action: "<face action name>", mesh, keyed: [...], values: { all non-Basis keys }, clip }`.

### `blend` (write)

Parameters: `mesh?`, `weights?` or `key_weights?` (`{ "Smile": 0.5, "MouthOpen": 0.25 }`), `zero_others?` (default `true`), `apply?` (default `true`), `keyframe?` (default `false`), `frame?`, `interpolation?`, `keys?` (`{ "<key>": [[frame, value], ...] }` batch tracks), `clip?`, `frames?`, `fps?`.

Validates every weight name/value like `shape_keys`. Unlisted non-Basis keys are set to `0` when `zero_others` is true. `apply: true` sets the key block values directly (and updates the depsgraph); `keyframe: true` additionally inserts/updates a key for each listed weight at `frame` (default current frame) in the face action without clearing the rest of the curve. If both `weights` and `keys` are supplied, both are honoured.

Returns `{ ok: true, changed: true, operation: "blend", action: "<face action name or null>", mesh, weights: { all non-Basis key values }, applied_weights, keyed, zeroed, frame, clip }`.

Note: `blend` with `keyframe: false` while an active face action drives the same shape keys sets the live value at the current frame, but a later frame change or `.blend` reopen will re-evaluate the bound curve. Use `reset_expression` to unbind the face action before a purely static blend, or use `keyframe: true` to make the weights durable.

### `gaze_mouth` (write)

Parameters: `gaze?`, `mouth?` (at least one required), `mesh?`, `clip?`, `frames?`, `fps?`.

- `gaze`: `target?` (default `scene["bk_gaze_target"]`, else unique EMPTY starting with `GazeTarget`), `keys: [[frame, [x,y,z]], ...]` (or scalars with `axis: "X"|"Y"|"Z"`), or `x_keys: { x: [[frame, v], ...], y: [...], z: [...] }`, `interpolation?`. Alternatively `bone: "<bone name>"` writes `rotation_euler` curves on that rig bone into the clip bone action (`<clip>.Body`, e.g. `Walk.Body`) instead of the target object; because those curves share the rig Action with body curves, `reset_body`/`reset_expression` isolate them by bone ownership (see above).
- `mouth`: `shape_key?` (default `"MouthOpen"`), `keys: [[frame, value], ...]`, `interpolation?`.

Writes target-object gaze `location` curves into the matching `aux_actions` action (creating `<clip>.Gaze` and appending/updating `{ object, action }` in `scene["bk_clips"]` when absent). Writes mouth curves into the clip face action. For `gaze.bone`, writes face-bone `rotation_euler` curves into the clip bone action (reusing or creating `<clip>.Body`); `reset_body` copies any face-bone curves out of a mixed active body Action into a `<oldAction>.FaceOnly` action that keeps playing, and `reset_expression` non-destructively isolates the current action by copying non-face curves into a `<oldAction>.NoFace` action, preserving the original clip Actions (including other clips such as `Wave.Body`) for later reactivation. Frames and mouth values use the same bounds as `shape_keys`. All validation happens before any write.

Returns `{ ok: true, changed: true, operation: "gaze_mouth", action: "gaze_mouth", gaze_action, mouth_action, mouth_shape_key, gaze_target, gaze_keys, mouth_keys, clip, activated }`.

### `bones` (write)

Parameters: `rig?`, `tracks: [{ bone, channel?, index?, keys: [[frame, value], ...], interpolation? }]`, `clip?`, `frames?`, `fps?`. `channel` is `rotation_euler` (default), `rotation_quaternion`, `location` or `scale`; `index` defaults to `0` and must fit the channel width. Rotation modes are set to `XYZ` for Euler keys and `QUATERNION` for quaternion keys. Curves are written into the clip bone action (or the rig's current action / `<rig>.Body` in a non-character scene) and `expected_tracks` in the exporter derive from those curves.

Returns `{ ok: true, changed: true, operation: "bones", action: "<bone action name>", rig, tracks_written, clip }`.

### `inspect` (read-only)

Parameters: `mesh?`, `sample_frames?` (nonempty numeric list), `clip?`, `gaze_target?`. Does not call `bpy.ops`, `ba.*`, `fs` or write anything. Returns:

```json
{
  "ok": true, "changed": false, "action": "inspect", "frame": 1,
  "clip": { "name": "Walk", "active": "Walk", "frames": 25, "fps": 24, "is_active": true },
  "mesh": null,
  "sample_frames": [1, 7, 13, 19, 25],
  "shape_keys": {
    "SynthBody": {
      "action": "Walk.Face", "action_slot": "OBSynthBodyMesh",
      "nla_tracks": [{ "name": "Walk", "mute": true, "strip_count": 1 }],
      "keys": { "MouthOpen": { "value": 0.1, "slider_min": 0, "slider_max": 1 } },
      "curves": [{
        "data_path": "key_blocks[\"MouthOpen\"].value", "array_index": 0,
        "key_count": 3, "first_frame": 1, "last_frame": 25,
        "values_at_sample_frames": [0.1, 0.5, 0.9, 0.5, 0.1],
        "values_at_frames": [0.1, 0.5, 0.9, 0.5, 0.1]
      }]
    }
  },
  "gaze": {
    "name": "GazeTarget", "location": [-0.25, -0.8, 1.55],
    "action": "Walk.Gaze", "action_name": "Walk.Gaze", "action_slot": "OBGazeTarget",
    "nla_tracks": [], "curves": [{ "data_path": "location", "array_index": 0, "key_count": 3, "values_at_sample_frames": [] }]
  },
  "rigs": [{ "name": "SynthRig", "bone_action": "Walk.Body", "action_name": "Walk.Body", "action_slot": "OBSynthRig", "nla_tracks": [], "bone_curve_count": 33, "object_curve_count": 3 }],
  "actions": { "Walk.Face": { "curve_count": 2, "shape_key_curve_count": 2, "location_curve_count": 0, "use_fake_user": true } }
}
```

`values_at_sample_frames` / `values_at_frames` are `fc.evaluate(frame)` results for each `sample_frames` entry when `sample_frames` is supplied.

## Isolation model

- **Channel ownership:** rig Actions can contain both body and face-bone F-Curves (for example `gaze_mouth` with `gaze.bone` stores `pose.bones["eye.L"].rotation_euler` in the clip bone action alongside body curves). Every rig curve is classified by its `pose.bones["<bone>"].*` target: bones in the face bone set (`scene["bk_face_bones"]` plus names containing `eye`) are face channels; all other pose-bone curves and object-level curves are body/root channels.
- **Body pose vs facial state:** `capture_pose` / `apply` / `library_load` / `reset_body` only write body bone channels (and `apply` may change the armature's active action/NLA state). `reset_body` never touches shape keys, `shape_keys.animation_data`, `GazeTarget`, eye-bone constraints or facial action curves; when the active rig action mixes face curves with body curves, it copies the face-bone curves into a separate `<old>.FaceOnly` Action (`use_fake_user = true`) that continues to drive the face bones while body bones are reset to rest and the original Action stays intact.
- **Expression reset vs body:** `reset_expression` touches shape keys, `shape_keys.animation_data`, `GazeTarget`, eye-bone channels and the currently active rig Action only. When that action contains face-bone curves it replaces it non-destructively with a `<old>.NoFace` copy containing only the body/object curves (or unbinds a face-only action), while keeping every original Action, curve, clip metadata entry and NLA strip binding intact. Body animation continues unchanged, other library clips (e.g. `Wave.Body`) are untouched, and switching to another clip or reopening the file restores its eye animation in full.
- **Accepted clips:** keyframe writes reuse and update existing `bk_clips` actions and keep `use_fake_user`/binding so `bk export` immediately sees gaze, mouth, shape-key and bone tracks (verified with a 25-frame `Walk` GLB containing `GazeTarget.translation` and `SynthBody.weights`).

## Error codes

Pose: `INVALID_ARGUMENT`, `INVALID_POSE`, `RIG_NOT_FOUND`, `AMBIGUOUS_RIG`, `BONE_NOT_FOUND`, `POSE_MISSING_BONE`, `MESH_NOT_FOUND`, `AMBIGUOUS_MESH`, `NO_SHAPE_KEYS`, `NO_BODY_BONES`, `SHAPE_KEY_NOT_FOUND`, `INVALID_SHAPE_KEY`, `INVALID_VALUE`, `GAZE_TARGET_NOT_FOUND`, `AMBIGUOUS_GAZE_TARGET`, `NOT_IMPLEMENTED`.

Keyframe: `INVALID_ARGUMENT`, `CLIP_NOT_FOUND`, `MESH_NOT_FOUND`, `AMBIGUOUS_MESH`, `NO_SHAPE_KEYS`, `RIG_NOT_FOUND`, `AMBIGUOUS_RIG`, `BONE_NOT_FOUND`, `SHAPE_KEY_NOT_FOUND`, `INVALID_SHAPE_KEY`, `INVALID_VALUE`, `INVALID_KEYFRAME`, `GAZE_TARGET_NOT_FOUND`, `AMBIGUOUS_GAZE_TARGET`, `NOT_IMPLEMENTED`.

Rust-side pose library: `POSE_NOT_FOUND` (exit 3), `OUTPUT_EXISTS`, `INVALID_ARGUMENT`, `INVALID_POSE`.

## Known limitations

- `capture_pose` / `library_save` run in an isolated copy of the saved live scene. With an active body Action, transient pose-channel edits are re-evaluated from the curve when the copy opens, so pose the rig with `pose apply` (default override mode) or `pose apply` in keyframe mode before saving a library entry.
- `blend` with `keyframe: false` sets live shape-key values only; an active face action will overwrite them at the next `frame_set`/reopen. Use `reset_expression` first or `keyframe: true`.
- `shape_keys` direct values (`params.shape_keys`) combined with an active face curve for the same key behave the same way until the curve is rewritten or the action is unbound.
- `reset_expression` with `keep_curves: true` leaves the active curve bound, so the next evaluation can restore non-zero values; the default unbinds and mutes.
- `apply` in `keyframe` mode keys only channels present in the pose object at the current/`frame`; partial poses leave other channels untouched.
- Curve endpoint padding uses constant first/last values (no linear extrapolation).
- `gaze_mouth` bone mode writes plain `rotation_euler` channels on the named bone into the clip bone action; eye `DAMPED_TRACK` constraints still override the evaluated orientation unless muted, and mixed face/body curves in one Action are isolated non-destructively by the bone-ownership copies described above. Repeated mixed `reset_body`/`reset_expression` calls create `.FaceOnly`/`.NoFace` (and `.2`, ...) Actions; all copied Actions and the originals get `use_fake_user = true`. `reset_expression` isolates the live active Action only; the original clip Actions remain available to clip switching and export/source-track verification.
- `keyframe bones` accepts `tracks`; the alternative `pose_keys` shorthand is not implemented.
- Non-character scenes create `<owner>.Face` / `<owner>.Body` / `<GazeTarget>.Gaze` actions on first write and do not create `bk_clips` metadata.
- The gaze neutral reset default is `[0, current_y, current_z]`, which centers X but keeps the current Y/Z coordinates unless `gaze_neutral` is supplied.
- `reset_body` does not reset armature object root motion unless `include_object`/`include_root_motion` is true.

## Verification

```bash
. ~/.cargo/env
export PATH=/tmp/baku-0.7.5-linux-x64/bin:/usr/bin:$PATH
export BK=$PWD/target/debug/bk BK_BA=/usr/local/bin/ba BAKU_GPU=0 PYTHONDONTWRITEBYTECODE=1
python3 tests/poses_face.py
```

`tests/poses_face.py` covers pose library save/list/load across reopen and a fresh process/BK_HOME, overwrite/name rules, linear shape-key blend against an independent formula, gaze/mouth curve sampling and evaluated eye/mouth motion, GLB export channels, reset isolation in static-override and animated-body modes, save/reopen persistence, negative inputs with unchanged history, and deliberate-pollution self-checks for the body/curve/blend checkers.
