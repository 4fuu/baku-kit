# Animation and simulation contracts

The editable source is a metre-scale `.blend` scene. History belongs to the named `bk` session. GLB carries sampled playback, and a [separate animation package](delivery.md#animation-packages) can carry baked physics and CPU previews. Use [Baku 0.7.5](runtime.md) for the runtime behavior described here.

## Scene queries and edits

`bk COMMAND ACTION [OPTIONS]` takes a JSON object (default `{}`), `@FILE` or `-` for stdin. [The dispatcher](../src/modeling.rs) adds `action`; including it in the object fails with `INVALID_ARGUMENT`. With `--json`, queries return the report under `data` with `sequence`. Edits return it under `data.result` and commit one revision with the command kind, version 1 and parameters. A recorded edit need not be [replayable by codegen](codegen.md#supported-operations).

| Command | Actions without a scene revision | Scene edits |
| --- | --- | --- |
| [rig](rigging.md) | `inspect`, `measure` | `template`, `edit_bones`, `ik_fk`, `grip_driver` |
| [skin](skinning.md) | `inspect`, `audit` | `generate`, `mirror`, `transfer`, `set_weights`, `normalize`, `limit` |
| [pose](poses-facial.md) | `inspect`, `capture_pose`, `library_save`, `library_list` | `apply`, `library_load`, `reset_body`, `reset_expression` |
| [keyframe](poses-facial.md) | `inspect` | `bones`, `shape_keys`, `blend`, `gaze_mouth` |
| [clip](clips.md) | `inspect`, `measure`, `foot_slide` | `curves`, `trim`, `loop`, `blend`, `retarget`, `block_poses` |
| [sim](simulation.md) | `inspect`, `verify`, `replay`, `gate` | `setup`, `bake`, `bake_all` |

Scene queries open a disposable session from `session.save` with `copy:true` before the live-history check. `--no-start` prevents these queries. Running a query under `rollback:true` on the live session can still change armature snapshot comparisons on Baku 0.7.5 and cause `UNTRACKED_CHANGES`. Batch samples in one query. A successful query does not certify that the scene matches history. After `bk script` or direct native edits, inspect and [sync](modeling.md) before further edits. Resetting the scene does not erase committed history.

`pose library_list` reads the directory directly. `library_save` captures on a copy, then writes `<name>.pose.json` (`bk.pose/1`) under `library` or `$BK_HOME/pose-library`. Existing entries require `overwrite:true`. `library_load` injects the stored `pose` into an edit. Conversely, `skin limit` with `enforce:false` still follows the edit path even though weights do not change.

Validate inputs before writing. A script report `{ok:false,changed:false,error:{code,message,hint}}` signals a rejected operation (exit 2, no commit). Throw on unexpected failures after mutation so atomic `script.run` rolls back the scene. Check the actual verdict fields on successful measurements: `foot_slide.passed`, `verify.valid` and `gate.allowed` can be false.

## One clock connects actions, GLB and review

Mechanical scenes use `bk_tracks` and `bk_motion` controllers. Character export starts when `bk_clip_kind` is `"character"` or `bk_clips` is present. It requires exactly one armature and no mechanical track list. Neither `rig template` nor `keyframe bones` alone creates a clip registry.

- `bk_fps` equals the integer scene rate (1–32767). Use `fps_base = 1`, equal old/new frame mapping, `frame_step = 1` and scene range `1..bk_frames`. Frame `f` occurs at `(f-1)/fps` seconds. `sim setup` also sets the scene clock; match the active clip when combining them.
- `bk_clips` is a JSON string in the scene and an array in GLB scene extras. Each editable clip has a unique `name`, `fps`, `frames`, a `bone_action`, nullable `face_action` and `aux_actions:[{object,action}]`. All clips share the frame rate; lengths may differ. The clip editor supports 2–100000 frames. Cover the full interval on every animated owner.
- In the editable scene, `source_tracks:[{action,data_path,array_index}]` records individual curves. Export checks these before sampling: a missing rotation axis or facial curve can otherwise go unnoticed when several curves share a single GLB channel. Import rebuilds this list from the imported actions. A custom script that omits the list cannot detect loss of an undeclared curve.
- Bind each action to its owner: armature for the body and root travel, shape-key datablock for facial weights, object for each auxiliary track. Keep inactive actions on muted NLA strips with `use_fake_user` set. Switch active actions and slots together, update `bk_active_clip`, `bk_frames` and the scene range, and put the intended default first. Export sets the GLB default and clock from the first registry entry.

The [synthetic fixture](../examples/synthetic-character.js) has `SynthRig` (20 bones), `SynthBody` (`Smile`, `MouthOpen`, `Blink`) and `GazeTarget` driving the two eyes. At 24 fps `Walk` travels 0.8 m along −Y in 25 frames and `Wave` lasts 17 frames. Use [clip measurements](clips.md) for root travel and contacts. The [paired viewer](review.md#compare-two-motion-clips) and [offline report](clip-report.md) play `bk_active_clip` or fall back to the first animation.

## Character GLB exchange

[The scene exporter](../scripts/glb.js) samples constrained bone rotations on a copy, keeps the armature and morph targets (`export_apply:false`), requests four skin influences and samples actions at every frame. [The binary verifier](../src/scene/animation.rs) merges body, face and auxiliary channels into one animation per named clip. The active scene's extras include `bk_rig_node`, `bk_bones` (name, parent, armature-local head, tail and length), `bk_body_bones`, `bk_face_bones`, `bk_face_shape_keys`, the clock and the clip list with `expected_tracks:[{node,path}]`.

Before publication and on character import, checks cover the declared skeleton hierarchy, joint indices, named animations, duplicate or missing declared channels, finite sample values, quaternion norms, morph counts and the uniform time grid from zero through `(frames-1)/fps`. This verifies structure and timing, not visual equivalence or the intent of curves absent from the declaration. [Character regression tests](../tests/character_glb.py) also compare the fixture's sampled poses and deformed vertices using [independent skin and morph evaluation](../tests/glb_oracle.py). Blender `[x,y,z]` maps to glTF `[x,z,-y]`.

Import a marked GLB into an empty metre scene. Baku 0.7.5's native importer can turn a skinned mesh with animated `weights` into an Empty. `bk import` extracts the weight tracks and imports a temporary GLB without those channels, then rebuilds shape curves in `targetNames` order. It separates shared action slots per owner, offsets native frame 0 to frame 1, restores bone lengths and activates the first clip. Invalid declared tracks fail with `INVALID_CHARACTER_CLIP` before the scene edit. This path does not reconstruct the original drivers or constraints from sampled motion.

## Simulation readiness depends on the output path

`bk sim bake` stores embedded caches and `bk_sim_manifest`, a JSON map from object name to `{kind,fingerprint,baked,frame_start,frame_end,fps,solver}`. Cloth and soft bodies use Blender; active rigid bodies share the Bullet world (`to_keyframes:false`). Embedded caches survived save and reopen on Baku 0.7.5. External disk caches are outside the contract.

Moving a collider can leave cloth marked `is_baked:true,is_outdated:false`. Conversely, a view update or frame change alone can set `is_outdated:true` on a valid Bullet bake. [Simulation verification](simulation.md) requires a recorded bake, matching input fingerprint and native bake; it also rejects outdated cloth and soft-body caches. It reports the Bullet outdated flag for diagnosis only. The fingerprint covers selected static inputs, not cache bytes or arbitrary animation and driver changes.

`bk render` checks a disposable copy before submitting the live job. `bk deliver` checks the frozen source before building artifacts. Both use [the gate report](../scripts/sim.js) and [Rust policy](../src/sim_gate.rs), with live evaluation disabled. Stale caches take priority over unbaked ones. An explicit live CPU preview policy query renders nothing. GPU requests exercised the gate on a CPU host; only CPU Cycles rendering was tested.

`bk anim-deliver` rejects stale source caches and checks the selected character tracks before baking. It can bake an unbaked simulation on the copy. It then reopens `baked/source.blend` and verifies the caches before rendering. The [delivery test](../tests/anim_delivery.py) compares the replay with the reopened scene and checks that the original controls still work.

`bk export` checks clip data, not simulation readiness. The `web` and `mobile` profiles of `bk deliver` also compare static vertex bounds against evaluated geometry and can block a valid character clip. See [delivery limits](delivery.md#animation-packages).

## Baku 0.7.5 scripting constraints

- Psychoscript runs JavaScript, without Python. Call `Matrix(...)` and `Vector(...)` without `new`, multiply with `.matmul()` and read translation in column 3. Avoid assigning to the built-in global `rig`.
- In Blender 5.3, create animation data and bind its action before `fcurve_ensure_for_datablock`. Select the owner's `action_slot` and read `channelbag(slot).fcurves`. When retiming Bezier points, move both handles too or recompute `AUTO_CLAMPED` handles, then update the curve.
- Select the active armature before switching to Edit mode. For evaluation, call `scene.frame_set(f)` and `C.view_layer.update()`, then use `evaluated_get(C.evaluated_depsgraph_get())`. A pose bone's `matrix` is in armature space. Multiply by the evaluated armature's `matrix_world` to measure the constrained pose. Raw Euler channels precede constraints. For IK to FK, set the parent basis and update before solving its child.
- `vg.add({index:[vi],weight:w,type:"REPLACE"})` sets one group without normalizing. The linear armature modifier normalizes nonzero bone weights for deformation. Copy evaluated vertex data before `to_mesh_clear()` invalidates the mesh.
- Bake headlessly with `ba.bake.physics`. Cloth sewing needs loose edges and `settings.use_sewing_springs`; there is no `effector_weights.sewing`. Wind follows the field's local +Z. Read formatted `point_cache.info` on disposable copies because it can change a soft-body snapshot.
