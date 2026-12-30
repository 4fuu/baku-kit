# Character clips

Use `bk clip ACTION [OPTIONS]` on a metre scene with `bk_clips`, for example the scene built by `bk run examples/synthetic-character.js`. OPTIONS is a JSON object, `@file.json` or `-` for stdin. Frames start at 1. Frame `f` is at `(f-1)/fps` seconds, so 25 frames at 24 fps span one second. Positions use Blender coordinates (Z up), angles use radians unless labeled degrees, and quaternions use `[w,x,y,z]`.

```sh
bk clip inspect
bk clip trim '{"clip":"Walk","start_frame":4,"end_frame":20,"new_frames":33,"target_name":"Short"}'
bk clip loop '{"clip":"Short","cycles":2,"blend_frames":8}'
bk clip measure '{"bones":["foot.L","foot.R"],"frames":[1,2,32,33,34,64,65],"check_loop":true}'
bk clip blend '{"clip":"Short","into_clip":"Wave","weight_keys":[[1,0],[49,0],[65,1]],"target_name":"Finish"}'
bk export finish.glb
```

`rig` accepts an exact Armature object name or `bk_id`. Omit it only with one armature. `clip` defaults to `bk_active_clip`. Use `mesh` (name or ID) if several meshes have shape keys. A clip references one body action, an optional face action and zero or more auxiliary actions. Use the single-slot, keyed actions produced by the character fixture or character import. Shared multi-slot actions, layered duplicate channels, curve modifiers, custom handles and animated NLA strip effects are outside this format.

With `bk --json`, read reports appear under `data` and edit reports under `data.result`. Both include `ok`, `changed`, `clip`, `fps`, `frames` (total frame count). Reads run in a disposable scene copy and include `sequence`. Each successful edit commits one revision. `INVALID_CLIP` covers invalid ranges, keys, names, pose data, missing owners, incompatible channels or unsupported actions. `AMBIGUOUS_TARGET` requires a unique rig. Invalid JSON or embedding `action` in OPTIONS gives `INVALID_ARGUMENT`. Validation failures exit 2 without committing any part of a batch.

## Inspect and sample

`inspect` returns `active_clip`, `frame_start`, `frame_end`, `frame_current`, `bones[]` (`name,parent,head_local,tail_local,length` in armature rest space) and `clips[]`. Each clip has `name,fps,frames,bone_action,face_action,aux_actions:[{object,action}]`, plus `duration` in seconds, `bone_curve_count` (includes rig object channels), `face_curve_count` and `root_motion:{start_location,end_location,axis_displacement,travel_distance}`. Travel is the norm of the endpoint displacement of the rig location, not accumulated path length.

`measure` takes optional `frames:[...]` (exact integer frames in requested order), otherwise `step` (positive integer, default 1, always includes first and last). `bones:[...]` filters the default full skeleton. It binds the selected actions and slots together with NLA muted. Each sample evaluates the dependency graph at that frame. The result includes `hips_height` (rest hips head Z if present) and `samples[]`:

| Field | Meaning |
| --- | --- |
| `frame,time` | One-based frame and elapsed seconds |
| `rig_location,root_world` | Object location channel and world origin of the armature, not a pose bone |
| `bones[name].head,tail,world_matrix` | Evaluated world endpoints and row-major 4×4 matrix, including constraints |
| `bones[name].rotation_quaternion,location,scale` | Rest-relative local basis channels before constraints; unkeyed bone channels start at rest |
| `shape_keys,aux_locations` | Shape values by name and object locations in auxiliary list order |

`check_loop:true` adds `boundary` from frames 1, 2, N−1, N, independent of the requested frame list. See the loop metrics below.

## Edit keys and timing

Edits overwrite `clip` by default except `retarget`. Supply an unused `target_name` to keep the source. Newly activated clips move to the front of `bk_clips` because the GLB exporter uses the first clip as its default. All owners keep muted NLA strips spanning the full clip. `activate:false` preserves the current playback and clock unless editing the active clip itself. Optional integer `fps` changes the global clock and all clip rates. Reports add `target_clip,clips,duration,curves_touched` (role, RNA path and index). Output length is 2–100000 frames; memory grows with channels × samples. Use short clips for dense edits.

`curves` accepts ordered `ops` and returns `applied_ops`. A channel selector is `{space,name,channel,index}`. `space` is `bone`, `object` (rig or auxiliary name), or `shape_key` (value only, index 0). Channels are `location`, `scale`, `rotation_euler` for XYZ owners or `rotation_quaternion` for quaternion owners. Index defaults to 0. Keep quaternion components normalized as a group. `target_clip` is an alias for selecting an existing clip. Edits are staged before writing.

```sh
bk clip curves '{"clip":"Walk","ops":[{"op":"set_keys","space":"bone","name":"forearm.L","channel":"rotation_euler","keys":[[1,0],[9,0.8],[25,0]]},{"op":"insert_key","space":"shape_key","name":"Smile","frame":9,"value":0.9},{"op":"retime","factor":2}]}'
```

| `op` | Parameters and behavior |
| --- | --- |
| `set_keys` | Selector and nonempty `keys:[[frame,value],…]`. Finite values, strictly increasing frames in `[1,N]`, separated by at least 0.0001 frame. Missing endpoints retain the previous endpoint values or channel defaults. |
| `insert_key` | Selector, `frame,value`. Updates an existing key within 0.0001 frame, otherwise inserts. |
| `move_key` | Selector, `frame,new_frame`, optional `value`. Requires an existing key and preserves key order without collisions. |
| `delete_key` | Selector, `frame`. At least two keys must remain. Removing a boundary restores its value there to keep full coverage. |
| `retime` | No selector. `target_frames` or `factor` sets N′ directly or to `round((N−1) × factor)+1`. Remaps every owner’s key time to `1+(f−1)(N′−1)/(N−1)` without changing values. Doubling duration preserves distance and halves average speed. |

`interpolation` is `LINEAR` or `BEZIER` (recomputed `AUTO_CLAMPED` handles). Replacement defaults to linear, other edits inherit the curve’s first interpolation. `trim` requires integer `2 ≤ start_frame < end_frame ≤ N`. It returns both bounds and samples every curve at `start_frame + (end_frame−start_frame) × (f−1)/(new_frames−1)` using Blender’s floating-point F-curve evaluator. `new_frames` defaults to the inclusive span. Linear interpolation between baked samples approximates the original curve; use more samples for fast movement. `interpolation` can also select Bezier here.

## Loop and blend

`loop` accepts `mode:"close"`, `cycles` (positive integer, default 1), `target_frames` (default `1+cycles × (N−1)`), `blend_frames` and `root_motion`. Period P = `(target_frames−1)/cycles` must be an integer ≥ 2. There is one shared boundary sample per join. `preserve` accumulates the rig endpoint delta each cycle; `in_place` (also `in_place:true`) subtracts its linear trend. Auxiliary locations follow the same trend so gaze targets close relative to the rig. Use object location for travelling motion; a root bone channel is treated like any other bone.

The editor samples each scalar curve on the period grid, removes travel, and averages the first and last one-frame slopes. Over the final `blend_frames` intervals (default `max(2,floor(P/5))`, range 0…P) it fades toward the backward extension of the start tangent using `w²(3−2w)`. It sets both seam neighbors to the start value ± that tangent and closes the endpoint exactly, even with zero fade. This matches discrete scalar slopes. Nonlinear forward kinematics and constraints can still produce different world steps. Avoid very short periods, quaternion sign flips and Euler wrap discontinuities.

`loop` returns `cycles,blend_frames,root_motion,boundary`. `pose_jump_m` is the largest first-to-last head or tail distance after removing the rig world origin. `rotation_jump_deg` is the maximum local basis quaternion separation (absolute normalized dot product, twice the arccosine). `position_velocity_jump` is the largest norm of the difference of outgoing and incoming root-relative steps in metres per frame. The fixture checks each cycle at less than 1 mm, 0.5° and 0.01 m/frame respectively. These metrics do not certify ground contact.

`blend` mixes A (`clip`) into B (`into_clip`, also `other_clip` or `from_clip`) in `space:"local"`. `out_frames` defaults to A’s length. For each output progress `u`, sample each source curve at `1+u × (source_frames−1)`. `weight` defaults to 0.5; `weight_keys:[[frame,w],…]` overrides it with linear interpolation and constant end extension. Weights must be in `[0,1]`. Both clips need matching owner lists. Unkeyed components use rest defaults. Local rotations use spherical quaternion interpolation and return to the existing owner rotation mode. Other channels, including shape values and gaze, mix linearly. The output is keyed linearly every frame. The report adds `source_a,source_b,weight_range`.

## Retarget without changing the rest skeleton

Use two fresh sessions for two exportable characters. The source `clip_data` is the full-rate `measure` **data** object, not the whole CLI envelope. Matching fps and consecutive samples 1…N are required. Each mapped bone needs its local quaternion, location and scale. Keep `rig_location`, `shape_keys`, `aux_locations` and `hips_height` from the report. Run this example from the repository root with `jq`:

```sh
bk --session src session reset
bk --session src run examples/synthetic-character.js
bk --session src export fast.glb
bk --session dst session reset
bk --session dst run examples/synthetic-character.js --set leg_scale=1.25 --set name_suffix=B
bk --json --session src clip measure '{"clip":"Walk"}' | jq '{target:"SynthRigB",name:"LongWalk",clip_data:.data}' | bk --session dst clip retarget -
bk --session dst clip curves '{"ops":[{"op":"retime","target_frames":49}]}'
bk --session dst clip foot_slide '{"clip":"LongWalk"}'
bk --session dst export slow.glb
bk --session dst session close
bk --session src session close
```

`LongWalk` now spans two seconds. The measurement succeeds but reports `passed:false`: the longer legs slide about 0.217 m against the default 0.05 m threshold. Review the contact intervals before using this motion.

`target` is mandatory. Instead of `clip_data`, pass a distinct same-scene `source` armature plus optional `source_clip` (defaults to active). This samples the source rig and creates a new action on the target. The scene still has one clip registry and shared face/auxiliary owners; specify `mesh` for ambiguous owners. Multi-armature scene export is outside the single-character GLB contract. For cross-session input use `target_clip` to overwrite an existing clip, otherwise `name` defaults to `RetargetWalk`.

Pass `bone_map` inside `retarget`, for example `{"thigh.L":"LeftLeg","shin.L":"shin.L"}`. There is no separate `map_bones` action. Explicit maps are one-to-one and partial; omit the map for all matching names. Unmapped bones use rest channels. For compatible local axes, source local pose Q and parent-relative rest R give `delta = inverse(R_source) × Q_source`, already represented by Blender’s basis rotation. Write that delta on the target, yielding `Q_target = R_target × delta`. Rest lengths and hierarchy stay unchanged. Different bone rolls, IK solving, foot locking and constraint conversion require manual adjustments. The target retains its XYZ or quaternion mode so other clips keep playing.

`scale_factor` defaults to target/source rest hips head height; provide a positive override if either is missing or unsuitable. It multiplies rig location, local translations and auxiliary locations. Scale channels and matching shape values copy directly. Auxiliary objects correspond by list position. The report adds the actual `bone_map,scale_factor`. Compare exports with `node viewer/scripts/clip-report.mjs fast.glb slow.glb report --part foot.L --pivot hips --mode elapsed` (install dependencies with `npm ci --prefix viewer` and set `CHROME`). Use `normalized` to compare equal phases instead of equal seconds.

## Measure sliding during contact

`bk clip foot_slide '{"feet":["foot.L","foot.R"],"point":"tail"}'` samples world endpoints every frame. Default feet have names starting with `foot` (case insensitive). Choose `head` to check the ankle instead. Per foot, `ground_z` defaults to the minimum observed Z; set a fixed plane to detect missing contacts. A sample qualifies when absolute height above or below that plane is ≤ `height_threshold` (0.03 m) and absolute vertical speed is ≤ `vel_threshold` (0.15 m/s). Speed uses centered differences times fps, one-sided at endpoints. Set `use_vertical_speed:false` to disable this filter.

The report echoes the thresholds and point. Top-level `ground_z:null` means automatic. `feet[name]` includes the effective `ground_z`, `frames_data:[{frame,time,pos,vz,contact}]`, `intervals` and `slide_distance_m`. Raw contact runs shorter than `min_contact_frames` (default 2) do not count. For each inclusive `start_frame…end_frame`, `frames_count` counts samples, `max_excursion_m` is the largest XY distance from the initial point, `path_length_m` sums consecutive XY distances, and `net_drift_m` measures first-to-last XY displacement. The largest excursion per foot determines `slide_distance_m`, and the largest across feet gives `max_slide_m`. `passed` requires every foot to have an interval (`no_contact_intervals:false`) and `max_slide_m ≤ threshold_m` (default 0.05 m). A failed quality check still returns a successful measurement. The synthetic Walk slides about 0.0913 m under the defaults.

## Block a jump from a visual reference

Mark crouch, takeoff, apex and landing by eye in the reference video. For example, at 24 fps the times 0, 0.25, 0.5 and 0.75 seconds give frames 1, 7, 13 and 19. Start with the silhouette and root height, then refine individual curves. This example keys one leg and the rig height:

```sh
bk clip block_poses '{"clip":"Walk","target_name":"Jump","poses":[{"time":0,"rig_location":[0,0,-0.1],"bones":{"thigh.L":{"rotation_euler":[-0.6,0,0]}}},{"time":0.25,"rig_location":[0,0,0],"bones":{"thigh.L":{"rotation_euler":[0.1,0,0]}}},{"time":0.5,"rig_location":[0,0,0.3],"bones":{"thigh.L":{"rotation_euler":[0.35,0,0]}}},{"time":0.75,"rig_location":[0,0,0],"bones":{"thigh.L":{"rotation_euler":[-0.45,0,0]}}}]}'
bk clip measure '{"frames":[1,7,13,19]}'
bk export jump.glb
```

`block_poses` accepts at least two poses, each with exactly one `frame` or `time` (`round(1+time × fps)`). Frames must strictly increase; the last defines the clip length. Optional `bones[name]` accepts `rotation_euler` or `rotation_quaternion`, `location`, `scale`; also supply `rig_location` and `shape_keys:{Smile:0.5}`. Each keyed channel holds its outer values to the ends. Unspecified body channels use rest and face/auxiliary channels start from the template’s first frame. `interpolation` defaults to linear. The standard edit report includes the resulting duration. Scrub the exported preview and video side by side at each marked second, comparing silhouette, foot contact and apex height. The reference stays local; no external service or automatic motion extraction is involved.
