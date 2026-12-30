# Simulation caches

Configure existing mesh objects with `bk sim setup`, bake with `bk sim bake`, then check `bk sim verify` before output. A native baked flag alone does not certify the cache: moving a collider can leave a cloth cache marked baked and current.

```sh
bk sim setup '{"colliders":[{"object":"Floor"}],"cloth":{"object":"Sheet","pin_vertices":[0,29],"sewing":{"enabled":true,"force_max":50}},"wind":{"strength":80,"direction":[1,0,0]}}'
bk sim bake
bk sim verify
bk sim replay '{"objects":["Sheet"],"frames":[1,8,24]}'
bk sim gate '{"purpose":"render","device":"GPU"}'
```

The example assumes two five-by-five vertical panels joined by loose edges, as in `tests/physics.py`. The script creates no mesh geometry. Use `bk script` followed by `bk sync` to prepare custom meshes. Object selectors are scene names, distances are metres and frame numbers are integers. Pass the options object inline, by `@FILE` or on stdin with `-`. In `bk --json`, successful edits return the script report in `data.result`; queries return it in `data` alongside `sequence`.

## Setup updates named objects without baking

`setup` accepts any combination of these fields. Optional fields appear with `?`. Each call sets `frame_start` (default 1), `frame_end` (24, strictly greater than start), `fps` (24), unit playback rate, gravity `[0,0,-9.81]` and matching point-cache ranges. Repeat custom clock values on subsequent calls. The rigid world uses ten substeps and twenty solver iterations. The report has the `inspect` shape with `changed:true`.

| Field | Value and effect |
| --- | --- |
| `colliders` | Array of `{object, location?, dimensions?, thickness?, friction?, damping?, rigid_body?}`. Adds or updates Collision. `thickness` is the outer distance; friction and damping are factors in 0..1. `rigid_body:true` also adds a passive body. |
| `rigid_bodies` | Array of `{object, type, mass?, friction?, restitution?, collision_shape?}`. Type is `ACTIVE` or `PASSIVE`. Shapes: `BOX`, `SPHERE`, `CAPSULE`, `CYLINDER`, `CONE`, `CONVEX_HULL`, `MESH`, `COMPOUND`. Specify a passive body only once. |
| `soft_body` | `{object, friction?, mass?, pull?, push?, damping?, goal_group?, goal_default?}`. Enables stiff quads. Supply an existing goal group or default weight to enable goals; otherwise the mesh falls freely. Baku exposes settings on `object.soft_body` and the cache on the modifier. |
| `cloth` | `{object, pin_vertices?, pin_group?, mass?, quality?, gravity_factor?, sewing?, collision?}`. Choose an existing group or replace `BK.Pin` with zero-based vertex indices at weight 1. `sewing:{enabled,force_max?}` pulls the endpoints of loose edges together. `collision:{use_collision?,distance_min?,self_collision?}` controls cloth contact. |
| `wind` | One `{name?, strength, direction?, location?}` or an array. The default name is `Wind`. Names identify fields for updates. A nonzero direction rotates local +Z onto that vector. Locations and dimensions are triples. |

Use one simulation per mesh. Existing unrelated objects retain their settings. The manifest remains in place so a changed input is distinguishable from a first bake.

## Bake and inspect

`bake` accepts optional `objects:[name,...]`; `bake_all` takes no options. Both default to all simulations. Choosing any active body bakes the entire Bullet world. Soft body and cloth use Blender's CPU solver, filtered by name. Bakes overwrite native caches without converting to keyframes and return to the start frame. A successful edit returns `{ok:true,changed:true,manifest,simulations}` for the selected simulations. `scene["bk_sim_manifest"]` stores JSON keyed by object name, each entry `{kind,fingerprint,baked:true,frame_start,frame_end,fps,solver}`. A missing or unreadable manifest provides no proof of baking.

`inspect` takes no options. It returns `{ok:true,changed:false,clock,simulations,colliders,forces,winds,manifest}`. Each simulation has `{object,kind,settings,fingerprint,is_baked,is_outdated,info}`. Kinds are `CLOTH`, `SOFT_BODY` and `RIGIDBODY`. Colliders include a geometry digest, modifier flags and collision settings. Fields include type, location, matrix and strength. `inspect` and `replay` read native `info` on disposable scene copies. Edits report a frame range instead because reading formatted `point_cache.info` can dirty a soft-body snapshot. Setup selects embedded memory caches; external disk caches are unsupported.

`replay` accepts optional `objects:[name,...]` and `frames:[integer,...]`, defaulting to all simulations and every scene frame in order. It returns `{ok:true,frames:[{frame,objects:{name:sample}}],point_cache:{name:{is_baked,is_outdated,info}}}`. A sample has world-space `vertices:[[x,y,z],...]` or, for rigid bodies, row-major `matrix_world:[16 numbers]` and `translation:[x,y,z]`. Replay is diagnostic, not a validity check. Select frames for large meshes. Queries restore the original frame and do not append history.

## Verification and output policy

`verify` takes no options and returns `{ok:true,valid,simulations,issues,remediation}`. Check `valid`, not just command success. Simulations have `{object,kind,baked,fingerprint,cached_fingerprint,is_baked,is_outdated}`; `baked` refers to the manifest. Issues have `{object,kind,code,reason,expected_fingerprint,cached_fingerprint}`. A missing manifest entry or missing bake gives `UNBAKED_SIMULATION`. With a recorded bake, a changed fingerprint or a cloth or soft-body outdated flag gives `STALE_SIMULATION_CACHE` and takes priority.

Rigid bodies retain the Bullet world and use its embedded bake plus the shared input fingerprint. Baku 0.7.5 reports `is_outdated:false` immediately after a successful Bullet bake, then `true` after just `view_layer.update()` or `frame_set(1)` with identical inputs and motion. The flag survives reopening. We expose it for diagnosis but do not use it to reject rigid caches. Moving a passive floor changes the fingerprint and blocks output even when the native flags stay the same.

`gate` accepts `{purpose?,device?,allow_live_cpu?}`. Defaults are `render`, `CPU`, `false`. It returns `{ok:true,allowed,blocked,live_cpu_fallback,issues,simulations,remediation,code?,warning?}`. `code` identifies a block. `remediation` lists suggested commands on denial and is empty on success.

| State | Policy |
| --- | --- |
| Clean or no simulations | Allow. |
| Unbaked | Block `GPU`, `AUTO`, final `render` and `delivery`. Only `{"purpose":"preview","device":"CPU","allow_live_cpu":true}` permits live evaluation with a warning and `live_cpu_fallback:true`. |
| Stale | Block every path, including live CPU preview. Run `bk sim bake` again. |

`bk --json sim gate '{"purpose":"preview","device":"CPU","allow_live_cpu":true}'` only queries policy. Check `data.allowed`, `data.live_cpu_fallback` and any warning even on exit 0. The command does not render, change devices or grant permission to later commands. `allow_live_cpu` is a JSON field, not a `bk render` flag.

`bk render` and `bk deliver` enforce the gate with live evaluation disabled. Rust independently checks the issue codes. `bk export` does not check cache readiness; [animation delivery](delivery.md#animation-packages) bakes its own copy. On a character scene, pass the active clip's `frame_end` and `fps` to `setup` and rebake after changing timing. [Physics tests](../tests/physics.py) exercised GPU policy without GPU hardware and a 64×64 CPU Cycles render after a successful gate.

Invalid fields, solver combinations and groups return `INVALID_SIM`; missing mesh or selection returns `SIM_OBJECT_NOT_FOUND`; invalid pins return `INVALID_PIN_VERTICES`; bad times return `INVALID_FRAME_RANGE`; empty bake/replay targets return `NO_SIMULATION`. These errors precede edits. Unexpected bake failures throw so the transaction rolls back.

## Fingerprint scope

The script hashes sorted JSON with two seeded 32-bit FNV-1a passes. It quantizes coordinates and matrices to five decimal places and other numbers to six. It compares inputs at the scene start, never the deformed playback mesh. The 16 hex digits detect changes, not malicious tampering.

- Global inputs: gravity and its switch, frame range, fps and base, frame mapping, cache range and step.
- Meshes: name, transform, scale, local vertex positions, edges including seams and ordered face indices. Each `vertex_group_*` reference in cloth, cloth collision and soft-body settings includes its group name and per-vertex weights, including stiffness, shrink, pressure, collision masks, mass, goal and spring groups.
- Solver inputs come from writable RNA properties, including numeric and Boolean arrays. Cloth includes `time_scale`, gravity, stiffness, damping, sewing, internal springs, pressure, rest shape key name and coordinates, and object and self-contact settings. Soft bodies include speed, spring, goal, collision, aerodynamics and integration settings. Read-only solver results, soft-body diagnostics, mass center and estimated transforms do not enter the digest. The script reads nested effector weights separately even though the pointer itself is read-only.
- Shared inputs: collider meshes, transforms, modifier flags and collision properties such as cloth friction, thickness, damping and culling. The rigid digest includes world settings, collection membership, body transforms, meshes, collision masks, shape, margin, damping, deactivation, enabled and kinematic flags, and rigid constraint transforms, endpoints, limits, springs and motors.
- Fields: name, location, scale, world matrix including direction and the static properties exposed by Baku's `field.rna_properties`. These include type, shape, Z direction, strength, flow, noise, seed, distance and radial limits with their switches, falloff type and powers, absorption, coordinate modes, location and rotation switches, drag, harmonic, texture, smoke and curve-guide settings. `texture` and `source_object` references are identified by name, not by their contents.
- Cloth, soft-body and rigid-world `effector_weights`: collection name and membership, hair growth switch, `gravity`, `all`, `force`, `vortex`, `magnetic`, `wind`, `curve_guide`, `texture`, `harmonic`, `charge`, `lennardjones`, `boid`, `turbulence`, `drag` and `smokeflow`. Rebake older manifests after upgrading to this expanded fingerprint.

Shared changes can conservatively invalidate unrelated caches. This check targets static input meshes and fields; it does not hash full animation curves, drivers, arbitrary upstream modifiers or cache bytes. Rebake after changes outside this scope. Only cloth, soft body and active rigid body simulations participate.
