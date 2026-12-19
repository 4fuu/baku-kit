# Pattern arrays and seeded surface scatter

`scripts/pattern.js` builds radial arrays, path arrays and seeded surface scatter copies for Baku 0.7.5. The CLI interface is `bk pattern <op> <part> <options-json>`; the Rust command combines `op`, `part` and the options fields into the single `params` object read by the script. The same script exposes `bkRunPattern(params)` and the preflight/commit helpers below for generated Psychoscript sources.

## Common contract

Units are metres in world space, +Z is up, +X is width, and the front faces -Y.

| Name | Type | Default | Meaning |
| --- | --- | --- | --- |
| `op` | string | required | `radial`, `path`, or `scatter`. |
| `part` | nonempty string | required | Unique `bk_id` of the source `MESH` part in the active scene. |
| `label` | string, 1 to 120 characters | source `bk_label` or object name | Base display label stored on generated parts. Names and IDs do not depend on it. |

The source object and source mesh are read-only. Generated copies receive independent mesh data copies created with `source.data.copy()`, preserving mesh-level materials, per-face material indices, smooth flags, UV layers, custom properties and attributes. The source object's modifiers, constraints, children, animation and object-linked material overrides are not copied; pattern operations read the source base mesh, as `scripts/edit.js` does. The source's world transform, parent chain and the scene `METRIC` `scale_length` are accounted for in world metres.

Each operation creates one collection, one root empty and `count` MESH copies parented to the root. In a `METRIC` scene with positive `scale_length`, the root is scaled by `1 / scale_length` and copy transforms are stored in world metres, matching `scripts/geometry.js` and `scripts/inspect.js`. The source part is never moved, renamed or modified.

## Radial array

```json
{"op":"radial","part":"fixture/radial_src","count":5,"axis":[1,2,2],"pivot":[0.35,-0.1,0.22],"angle_deg":360,"start_angle_deg":17}
```

| Field | Rules | Default |
| --- | --- | --- |
| `count` | Integer 1 to 1024 | required |
| `axis` | Nonzero `[x,y,z]` world direction; normalized | `[0,0,1]` |
| `pivot` | `[x,y,z]` world pivot point in metres | `[0,0,0]` |
| `angle_deg` | Nonzero finite total sweep in degrees; negative reverses direction | `360` |
| `start_angle_deg` | Finite first angle in degrees | `0` |
| `rotate` | Boolean; `true` rotates copies with the array, `false` moves origins only and keeps source orientation | `true` |

Copy `i` (0-based) uses angle `start_angle_deg + i * step_deg`. When `angle_deg` is a multiple of 360, `step_deg = angle_deg / count` and the full turn is sampled without repeating the endpoint, so `count:4, angle_deg:360` produces angles `0, 90, 180, 270`. Otherwise the sweep is an open arc with inclusive endpoints, `step_deg = angle_deg / (count - 1)` (and angle `start_angle_deg` when `count:1`), so `count:3, angle_deg:180` produces `0, 90, 180`. Every copy is the source's world geometry rotated by that angle about the arbitrary axis through the world pivot; `rotate:false` keeps the source linear transform and moves only the source origin around the pivot.

## Path array

```json
{"op":"path","part":"fixture/path_src","count":5,"path":[[0.05,-0.02,0.12],[0.25,-0.02,0.12],[0.25,0.58,0.12],[1.05,0.58,0.12]],"align":true,"up":[0,0,1]}
```

| Field | Rules | Default |
| --- | --- | --- |
| `count` | Integer 1 to 1024 | required |
| `path` | 2 to 1024 finite `[x,y,z]` world points (3 to 1024 when `closed:true`); consecutive points must differ in metres and at float32 precision; a closed path must not repeat its first point at the end | required |
| `closed` | Boolean; joins the last point back to the first | `false` |
| `align` | Boolean; `true` aligns local +X with the path tangent and local +Z with `up` projected perpendicular to the tangent (`local +Y = Z x X`); `false` preserves source world orientation and scale and moves only the origin | `true` |
| `up` | Nonzero world direction; normalized; must not be parallel to any sampled tangent when `align:true` | `[0,0,1]` |

Positions are distributed by global arc length, not by path vertex or equal segment spacing, so unequal segment lengths are handled correctly. Open paths include both endpoints at distances `i * length / (count - 1)`; closed paths sample `i * length / count` without duplicating the closing endpoint. With `count:1` the copy sits at the first path point. Each sample takes the position and tangent of the segment containing its distance; a sample exactly at an interior vertex uses the incoming segment's tangent. `align:true` keeps the source's local scale/shear but replaces its world rotation with the path frame; `align:false` keeps the source world linear transform unchanged.

## Seeded surface scatter

```json
{"op":"scatter","part":"fixture/scatter_src","count":240,"seed":20261219,"align":true,"offset":0}
```

| Field | Rules | Default |
| --- | --- | --- |
| `count` | Integer 1 to 1024 | required |
| `seed` | Integer 0 to 4294967295 | `0` |
| `align` | Boolean; `true` rotates copies with the surface normal, `false` preserves source world orientation and scale | `true` |
| `offset` | Finite signed distance in metres along the sampled face normal | `0` |

Surface sampling uses the source mesh's triangulated base faces transformed to world metres, so object transforms and `METRIC` scaling affect both areas and normals. Degenerate triangles are skipped. Each copy picks a triangle with probability proportional to its world triangle area and then a uniform barycentric point inside that triangle. Sampling uses a fixed internal 32-bit PRNG: the same seed reproduces identical positions, triangle choices, barycentrics, normals and transforms across runs and sessions; a different seed changes the sequence. `align:true` aligns the copy's local +Z (the source's world local +Z direction) to the sampled triangle face normal with the minimal rotation, preserving the source geometry shape and scale; `align:false` only translates the source to the sampled point. `offset` moves the copy origin along the unit face normal. Smooth vertex normals and additional random yaw/scale variation are not applied.

## Results

Success uses the same envelope family as geometry operations:

```json
{
  "ok": true,
  "changed": true,
  "generator": "baku-kit/pattern",
  "schema": 1,
  "operation": "radial",
  "params": {"op": "radial", "part": "fixture/radial_src", "label": "Radial Source", "count": 5, "axis": [0.3333333333333333, 0.6666666666666666, 0.6666666666666666], "pivot": [0.35, -0.1, 0.22], "angle_deg": 360, "start_angle_deg": 17, "rotate": true},
  "units": "meters",
  "axes": {"up": "Z", "width": "X", "front": "-Y"},
  "source": {"id": "fixture/radial_src", "name": "RadialSrc", "label": "Radial Source", "type": "MESH", "mesh_name": "RadialSrcMesh", "vertices": 8, "faces": 6, "materials": ["SourceMaterial"]},
  "derived": {
    "bounds": {"min": [0, 0, 0], "max": [0, 0, 0]},
    "dimensions": [0, 0, 0],
    "source_bounds": {"min": [0, 0, 0], "max": [0, 0, 0]},
    "source_dimensions": [0, 0, 0],
    "count": 5,
    "axis": [0.3333333333333333, 0.6666666666666666, 0.6666666666666666],
    "pivot": [0.35, -0.1, 0.22],
    "angle_deg": 360,
    "start_angle_deg": 17,
    "rotate": true,
    "step_deg": 72,
    "angles_deg": [17, 89, 161, 233, 305]
  },
  "collection": "BK_Pattern_fixture_radial_src_1a2b3c4d_radial",
  "roots": ["BK_Pattern_fixture_radial_src_1a2b3c4d_radial_Root"],
  "objects": ["root row", "copy rows"],
  "counts": {"objects": 6, "meshes": 5, "materials": 0, "copies": 5}
}
```

`derived.bounds` and `derived.dimensions` cover all generated MESH copies in metres; `derived.source_bounds` and `derived.source_dimensions` describe the source base mesh in world metres. Operation extras:

- Radial: `axis`, `pivot`, `angle_deg`, `start_angle_deg`, `rotate`, `step_deg`, `angles_deg`.
- Path: `path`, `closed`, `align`, `up`, `path_length`, `sample_distances`.
- Scatter: `seed`, `align`, `offset`, `surface_area`, `triangles` (valid triangles sampled), `triangles_total` (source loop triangles including skipped degenerates).

`objects` starts with the root EMPTY row, followed by one MESH row per copy. Copy rows contain `index` (1-based), `name`, `bk_id`, `label`, `role`, `type`, `parent`, `mesh_name`, `mesh_id`, `vertices`, `faces`, `materials` and world-origin `location` in metres, plus `angle_deg` for radial, `path_distance`/`path_tangent` for path, or `surface_point`, `surface_normal`, `source_triangle` (0-based loop-triangle index) and `barycentric` for scatter. `counts.objects` includes the root and copies; `counts.meshes` counts the independent mesh datablocks created.

## Stable names, IDs and metadata

Names derive only from the source `bk_id` and `op`, so they stay stable across option values, sizes, labels, locations and sessions. The slug keeps up to 20 characters from `[A-Za-z0-9._-]` (other characters become single underscores); the 8-hex suffix is an FNV-1a hash of the full source `bk_id`.

| Datablock | Name | `bk_id` |
| --- | --- | --- |
| Collection | `BK_Pattern_<slug>_<hash8>_<op>` | `baku-kit/pattern/v1/collection/<op>/<source-bk_id>` |
| Root empty | `BK_Pattern_<slug>_<hash8>_<op>_Root` | `baku-kit/pattern/v1/root/<op>/<source-bk_id>` |
| Copy object `nnnn` | `BK_Pattern_<slug>_<hash8>_<op>_<nnnn>` | `baku-kit/pattern/v1/object/<op>/<source-bk_id>/<nnnn>` |
| Copy mesh `nnnn` | `BK_Pattern_<slug>_<hash8>_<op>_<nnnn>_Mesh` | `baku-kit/pattern/v1/mesh/<op>/<source-bk_id>/<nnnn>` |

`nnnn` is a 1-based 4-digit index (`0001` to `1024`). All generated names stay under Blender's 63-byte name limit. Copy labels are `<base label> <op> <nnnn>`, mesh labels append ` Mesh`, root is `<base label> <op> Pattern`, and collection appends ` Collection`.

The root stores `bk_generator = "baku-kit/pattern"`, `bk_schema = 1`, `bk_kind = "pattern"`, `bk_operation`, `bk_part`/`bk_source_id`, `bk_source_name`, units/axes properties, `bk_params` (JSON normalized params) and scalar `bk_param_count` plus `bk_param_angle_deg`/`bk_param_closed`/`bk_param_seed` as applicable. Copy objects store `bk_id`, `bk_label`, `bk_role = "pattern.<op>"`, `bk_part`, `bk_source_id`, `bk_operation` and `bk_pattern_index`. Mesh datablocks store `bk_id`, `bk_label`, `bk_object_id` and `bk_source_id`. Collections store `bk_id`, `bk_label`, `bk_source_id` and `bk_operation`.

## Preflight, failures and atomic commit

Before the first scene write, the script validates every option, resolves the unique source MESH, builds every copy transform and bounds, samples every scatter point, and checks **all** planned names and IDs as one batch. The occupancy scan covers object, mesh, material and collection names and every `bk_id` on those datablocks, plus duplicate claims inside the plan. A collision on a later copy (for example copy `0002`'s name or `bk_id`) refuses the whole operation with no collection, root, mesh or object written.

Pre-write failures return the `scripts/edit.js`/`scripts/geometry.js` failure envelope:

```json
{"ok": false, "changed": false, "error": {"code": "COLLISION", "message": "refusing collision with existing Blender data: object 'BK_Pattern_..._0002'; bk_id '...'", "hint": "Choose a different source part or op, remove the colliding datablocks, or build in a clean scene", "details": {"problems": ["object '...'", "bk_id '...'"]}}}
```

Error codes: `INVALID_PARAMS`, `UNSUPPORTED_OPERATION`, `INVALID_TARGET`, `TARGET_NOT_FOUND`, `DUPLICATE_TARGET_ID`, `TARGET_NOT_MESH`, `INVALID_OPTION`, `INVALID_PATH`, `EMPTY_SOURCE`, `EMPTY_SURFACE`, `INVALID_GEOMETRY`, `COLLISION`, `INTERNAL_ERROR`. Validation and collision rejections never mutate the scene, source or source mesh.

Once commit begins, every failure throws a pattern error (with `bkPattern`, `bkCode`, `bkMessage`, `bkHint` and optional `bkDetails` properties) instead of returning `ok:false`, so Baku `script.run` rolls back the entire partial batch, including a created collection/root and any copies or mesh datablocks. Commit re-checks collisions immediately before writing.

For generated sources or tests, the script exposes `bkPlanPattern(rawParams)`, `bkPreflightPattern(rawParams)` (returns `{ok:true, changed:false, generator, schema, operation, count, plan}` with no writes, or the failure envelope), `bkCommitPatternPlan(plan)` and `bkRunPattern(rawParams)`. `bkRunPattern` returns structured failures only for preflight errors and lets commit failures throw.

## Current limits

- Pattern copies use the source base mesh and mesh-level data only; source modifiers, constraints, children, animation, vertex groups/shape-key behavior outside the copied mesh data and object-linked material overrides are not applied or copied.
- Scatter samples flat triangle normals by world area with one origin per copy; it does not apply smooth vertex normals, texture/density masks, or seed-driven random yaw/scale variation.
- Radial arrays are one-dimensional around a single axis; path sampling is piecewise linear with a required `up` direction when aligned and no per-copy scale/rotation ramp.
- The Rust `bk pattern` command wiring and CLI help are provided by the CLI branch; this branch's tests invoke `ba script.run --path scripts/pattern.js --params ...` directly. GPU rendering and non-Linux platforms were not exercised.

## Tests

Run `bash tests/pattern.sh` with Baku 0.7.5 (`BK_BA` or `ba` on `PATH`; requires `python3` and `jq`). Set `PATTERN_KEEP=1` to keep temporary outputs. The suite covers radial arrays around an asymmetric pivot and non-principal axis, unequal-length open and closed polylines, area-weighted scatter over triangles of different areas, same-seed reproducibility and changed-seed differences, world-metre metric scenes, whole-batch name/ID preflight collisions with zero writes, structured pre-write errors, post-write rollback, and save/reopen verification.
