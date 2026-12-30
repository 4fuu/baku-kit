# Skeletons and controls

Use `bk rig ACTION [OPTIONS]` on a metric scene in Object mode. Supply one JSON object inline, as `@FILE`, or with `-` for stdin. Start with an empty session:

```sh
bk rig template
bk rig edit_bones '{"renames":{"middle.R":"ring.R"},"rest_pose":{"middle.R":{"roll":0.37}}}'
bk rig ik_fk '{"mode":"ik","frame":7}'
bk rig ik_fk '{"mode":"ik","target_location":[0.62,-0.15,1.53]}'
bk rig ik_fk '{"mode":"fk"}'
bk rig grip_driver '{"value":0.5}'
bk rig measure '{"bones":["hand.L","index.L"],"frames":[1,7]}'
bk rig inspect
```

Except for `template`, `rig` selects an armature by exact object name or `bk_id`. Omit it for a single armature. Unfiltered `inspect` lists all armatures. Names for new objects and bones must be nonblank and at most 63 UTF-8 bytes. Coordinates are three finite numbers in metres; angles are radians unless marked as degrees. Matrices are 4×4 row arrays, with translation in the last column.

With `--json`, writes return `data.result` with `ok`, `changed: true`, `action`, `rig` and the fields below. Reads return the report directly in `data`, with `changed: false`. `data.sequence` is the history position. Reads run on a disposable scene copy. Validation errors return `INVALID_RIG` (exit 2) without advancing history. Supplying `action` inside the JSON gives `INVALID_ARGUMENT`. Unexpected runtime errors, including a failed continuity check, throw inside the atomic edit (`SCRIPT_ERROR`) so partial writes roll back.

## `template` builds or extends an armature

- `name`: new object name, default `ArmRig`. `target` instead selects an existing identity-transform armature by name or ID and appends bones without replacing existing names.
- `bones`: nonempty array of `{name, head, tail, parent?, roll?, use_connect?}`. Defaults for optional fields are `null`, `0`, `false`. The built-in chain is `shoulder.L → upper_arm.L → forearm.L → hand.L`, with `index.L` and `middle.L` under the hand. The elbow starts slightly bent.
- `mirror`: default `true`. Supply the nonnegative X side with `.L` names. The other side uses `.R`, reflected endpoints and negated roll. `mirror_axis` accepts only `"X"` (world X = 0). Use `mirror:false` to supply either side or both explicitly.

New objects receive unique `baku-kit/rig/v1/…` IDs. `scene["bk_rig_template"]` records the most recent template's rig, mirror flag and axis. Both skeleton writes return `bk_id`, `renames` and all `bones` with `name`, `parent`, armature-space rest `head`, `tail`, `length`, `roll` (principal angle), `use_connect` and `matrix_local`.

## `edit_bones` changes rest geometry and names

Supply at least one nonempty map. All references use names **before** this edit:

- `renames`: old name to unused new name. Swaps, duplicate destinations and collisions in bound mesh vertex groups are rejected.
- `joints` and `rest_pose`: bone name to a partial `{head, tail, roll, parent, use_connect}`. `rest_pose` wins on overlapping fields. `parent:null` detaches a bone. Parents must exist and form an acyclic tree or forest. Length must exceed 0.00001 m. For `use_connect:true`, supply a head within 0.000001 m of the parent tail; edit both sides of a moving connected joint together.
- `space`: `"armature"` (default) or `"world"` for endpoints. Roll remains around the bone's own axis. Use invertible armature transforms.

Blender updates constraint subtargets, driver paths and bone targets on rename. The command also synchronizes matching vertex groups on meshes with an Armature modifier pointing at this rig and updates saved IK chain names. In character scenes it refreshes `bk_bones`, `bk_face_bones` and `bk_body_bones` for the matching rig. Use a single character rig or identify it with `bk_rig_node` in multi-rig scenes. Editing rest data does not retarget animation, recompute weights or remove bones.

## `ik_fk` switches at one frame

`chain` defaults to `["upper_arm.L","forearm.L","hand.L"]`. Use three contiguous parented bones in that order. `frame` defaults to the current frame; explicit integer frames are applied before sampling. `mode` is `"ik"`, `"fk"` or `"toggle"` (default, starting in FK). In IK, `target_location` (alias `pos`) moves the unparented target in world space **before** measuring continuity. Use `mode:"ik"` to move without switching. Unreachable positions do not stretch the arm.

FK → IK aligns the target to the evaluated hand, then enables a two-bone forearm IK constraint and world-space hand Copy Rotation. IK → FK captures the three evaluated matrices, disables both constraints and writes quaternion-mode local bases parent first. `bk_ik_state` on the armature records each chain's mode and target. No keys are inserted. Use unkeyed chains with ordinary scale inheritance, no competing constraints or drivers and no shear. The solver does not lock the elbow to a pole.

The report includes `previous`, `mode`, `chain`, `target`, `frame`, `before` and `after` hand samples, `position_error` (maximum world head/tail distance, strictly below 0.0001 m) and `rotation_error_deg` (angle from normalized world rotation columns, strictly below 0.01°).

## `grip_driver` installs two limited finger drivers

`fingers` defaults to `["index.L","middle.L"]`. Use two distinct, undriven fingers with neutral local rotations. `grip_object` names an existing or new Empty (`GripControl`). `value` defaults to 0 and sets its numeric `grip` property. The command installs drivers once; to change grip later in Psychoscript, use:

```js
const control = D.objects.get("GripControl");
control["grip"] = 0.75;
control.update_tag();
C.view_layer.update();
```

After `bk script`, run `bk sync` before more modeling writes. The two native `SCRIPTED` drivers use `SINGLE_PROP` and the same `["grip"]` path, with no Python handler. Each drives one `XYZ` Euler channel, `axis` = `"X"` (default), `"Y"` or `"Z"`. `limits_deg:[lo,hi]` sets both ranges; `finger_limits` maps individual names to overriding pairs. Defaults are `[0,75]` and `[0,90]`. Require −180 < lo < hi < 180. `gain` defaults to 1 and must be positive. The channel angle is `lo + clamp(grip,0,1) * gain * (hi-lo)` and must stay below 180° to avoid wrapping. A local `LIMIT_ROTATION` constraint independently clamps each result to its range.

Returns `grip_object`, `fingers`, `axis`, `gain`, `limits` in degrees and `samples` containing `grip` and evaluated `angles_deg` in finger order for −3, 0, 0.25, 0.5, 0.75, 1, 5 and the requested final value. `python3 tests/rigging.py` checks angles within 0.05° and requires less than 0.0001 rad difference across save, close and reopen.

## `inspect` and `measure` read evaluated poses

`inspect` returns `armatures`, each with `name`, `bk_id` if present, rest `bones`, `pose`, `drivers` and `ik_state`. Pose samples include `name`, world `head` and `tail`, `rotation_mode`, and matrices `world`, `pose` (armature space) and `local` (relative to the posed parent and rest transform). Constraint summaries include name, type, influence, mute, owner space, target and applicable subtarget or X/Y/Z rotation limits in radians. Drivers list path, index, type, expression and variable targets.

`measure` takes nonempty `bones` (names, default all) and `frames` (integers from −1048574 through 1048574, default current). It returns `rig` and ordered `frames`, each with `frame` and `bones` pose samples without constraints. Batch frames in one call to reuse the same disposable session.
