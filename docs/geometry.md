# Geometry operations

`scripts/geometry.js` provides generic mesh construction for Baku 0.7.5. The CLI command is `bk geometry <op> <part> <options-json>`; the Rust command combines `op`, `part` and the options fields into the single `params` object read by the script, rejects `op` or `part` repeated inside the options object, and publishes successful writes as history revisions with `operation.kind: "geometry"`, `version: 1`. The same script is the single entry point `bkRunGeometry(params)` and also exposes preflight helpers for generated multi-part sources. All six operations are supported by code generation ([codegen.md](codegen.md#supported-operations)).

## Units and common parameters

Units are metres, +Z is up, +X is width, and the front faces -Y. Every operation accepts:

| Name | Type | Default | Meaning |
| --- | --- | --- | --- |
| `op` | string | required | One of `revolve`, `rounded_box`, `extrude`, `sweep`, `loft`, `curve_mesh`. |
| `part` | string matching `[A-Za-z0-9][A-Za-z0-9._-]{0,63}` | required | Stable key used in all names and `bk_id` values. |
| `label` | string, 1 to 120 characters | `part` | Display label stored as `bk_label`; names and IDs do not depend on it. |
| `location` | `[x,y,z]` metres | `[0,0,0]` | Part origin translation. |

In a `METRIC` scene with positive `scale_length`, the root empty is scaled by `1 / scale_length` while mesh coordinates stay in metres, so physical dimensions stay in metres through `scripts/inspect.js`, `scripts/edit.js` and GLB export.

All geometry is checked against Baku's float32 mesh storage before any scene write. Points that collapse or produce a degenerate face at float32 precision are rejected with a structured error instead of writing degenerate faces.

## Operations

### `revolve`

```json
{
  "op": "revolve",
  "part": "vessel",
  "label": "Vessel Body",
  "profile": [[0,0],[0.055,0],[0.06,0.012],[0.08,0.10],[0.07,0.19],[0.048,0.245],[0.052,0.27],[0,0.27]],
  "segments": 64
}
```

| Field | Rules |
| --- | --- |
| `profile` | `[[r,z], ...]` in metres, 2 to 512 points. `closed:false` requires first and last `r=0`, interior `r>0` (solid or hollow vessel walls). `closed:true` requires every `r>0` (ring or torus) and 3 to 512 points. |
| `closed` | Boolean, default `false`. |
| `segments` | Integer 3 to 256, default `64`. |

The profile is normalized counter-clockwise in `(r,z)`. Open profiles merge one pole vertex at each axis endpoint; closed profiles connect the last point back to the first. Faces are consistently wound outward.

### `rounded_box`

```json
{"op":"rounded_box","part":"housing","size":[0.4,0.3,0.2],"radius":0.03,"segments":8}
```

| Field | Rules |
| --- | --- |
| `size` | `[x,y,z]` full extents in metres, each greater than zero. The box is centered on its local origin. |
| `radius` | Non-negative corner/edge radius in metres, at most `min(size)/2`, default `0`. |
| `segments` | Integer 2 to 32, default `8`; subdivisions per cube face used to build the rounded surface. |

The mesh is the Minkowski sum of an inner box and a sphere of `radius`, with flat face regions and rounded edges/corners. Sampling bands include the flat-to-round tangent planes and exact extents, so odd or even `segments`, `radius = min(size)/2` and non-cubic sizes keep the full `size` bounds; small radii keep a flat face up to the tangent before the sampled round.

### `extrude`

```json
{"op":"extrude","part":"bracket","profile":[[0,0],[0.1,0],[0.1,0.03],[0.03,0.03],[0.03,0.1],[0,0.1]],"height":0.05}
```

| Field | Rules |
| --- | --- |
| `profile` | Closed simple 2D polygon `[[x,y], ...]` in metres, 3 to 512 points, no holes. Winding is normalized counter-clockwise. |
| `height` | Positive finite extrusion length in metres along +Z. |

The solid spans local `z = 0` to `height`, with triangulated planar caps and quad side walls.

### `sweep`

```json
{"op":"sweep","part":"rail","profile":[[-0.01,-0.01],[0.01,-0.01],[0.01,0.01],[-0.01,0.01]],"path":[[0,0,0],[0,0,0.2]]}
```

| Field | Rules |
| --- | --- |
| `profile` | Closed simple 2D cross-section polygon `[[u,v], ...]` in metres, 3 to 512 points, no holes; normalized counter-clockwise. |
| `path` | `[[x,y,z], ...]` in metres, 2 to 512 points; 3 or more points when `closed:true`. Consecutive points must differ. 180-degree reversals, including across a closed seam, are rejected before writing. |
| `closed` | Boolean, default `false`; `true` joins the last path point back to the first without end caps. |

A rotation-minimizing parallel-transport frame carries the cross-section along the path. Open paths are capped at both ends. The profile is placed in the plane perpendicular to the path tangent.

### `loft`

```json
{
  "op": "loft",
  "part": "neck",
  "sections": [
    [[-0.03,-0.02,0],[0.03,-0.02,0],[0.03,0.02,0],[-0.03,0.02,0]],
    [[-0.05,-0.03,0.1],[0.05,-0.03,0.1],[0.05,0.03,0.1],[-0.05,0.03,0.1]],
    [[-0.03,-0.02,0.2],[0.03,-0.02,0.2],[0.03,0.02,0.2],[-0.03,0.02,0.2]]
  ]
}
```

| Field | Rules |
| --- | --- |
| `sections` | 2 to 64 closed loops of `[x,y,z]` points, all with the same point count (3 to 512). Point order is preserved between adjacent sections. |

Sections must advance along a consistent direction. Each loop is auto-oriented so its normal follows the loft direction; the first and last loops are capped with triangulated faces. Use the same point count and ordering in every section to control twist.

### `curve_mesh`

```json
{"op":"curve_mesh","part":"cable","curves":[[[0,0,0],[0,0,0.2]],[[0.1,0,0],[0.1,0.1,0.1]]],"radius":0.005,"sides":8}
```

| Field | Rules |
| --- | --- |
| `curves` | Array of 1 to 64 3D polylines, each 2 to 512 points (3+ when `closed:true`). Paths with 180-degree reversals, including across a closed seam, are rejected before writing. |
| `radius` | Positive tube radius in metres. |
| `sides` | Integer 3 to 64, default `12`; radial sides of each tube. |
| `closed` | Boolean, default `false`; applies to all curves. Open curves get end caps; closed curves form rings. |

All curves are merged into one mesh with separate closed tube components.

## Results and failure convention

Single-operation success:

```json
{
  "ok": true,
  "changed": true,
  "generator": "baku-kit/geometry",
  "schema": 1,
  "operation": "revolve",
  "params": { "...": "resolved parameters with defaults and normalized profiles/sections" },
  "units": "meters",
  "axes": {"up": "Z", "width": "X", "front": "-Y"},
  "derived": {
    "bounds": {"min": [0,0,0], "max": [0,0,0], "size": [0,0,0]},
    "dimensions": [0,0,0],
    "vertices": 0,
    "faces": 0,
    "triangles": 0
  },
  "collection": "BK_Geometry_<part>",
  "roots": ["BK_Geometry_<part>_Root"],
  "objects": ["root row", "mesh row"],
  "counts": {"objects": 2, "meshes": 1, "materials": 0}
}
```

`derived.bounds` and `derived.dimensions` are in metres and include `location`. Operation-specific `derived` fields are: `revolve` adds `max_radius`, `height`, `profile_points`, `profile_closed`, `segments`; `rounded_box` adds `size`, `radius`, `segments`; `extrude` adds `profile_points`, `height`; `sweep` adds `profile_points`, `path_points`, `closed`, `path_length`; `loft` adds `sections`, `section_points`; `curve_mesh` adds `curves`, `sides`, `radius`, `closed`.

Failure before any scene write uses the `scripts/edit.js` envelope:

```json
{"ok": false, "changed": false, "error": {"code": "INVALID_PROFILE", "message": "profile points 2 and 3 coincide at float32 mesh precision", "hint": "Baku stores mesh vertices as float32; increase point separation or use larger metre dimensions", "details": {"segment": 2}}}
```

Error codes: `INVALID_PARAMS`, `INVALID_OPTION`, `UNSUPPORTED_OPERATION`, `INVALID_PROFILE`, `INVALID_PATH`, `INVALID_SECTIONS`, `INVALID_GEOMETRY`, `COLLISION`. Validation, mesh construction, float32 precision checks and collision checks run before the first scene write. A single operation returns this failure envelope before writing; an unexpected error during commit throws so `script.run` atomic rollback removes partial datablocks.

## Stable names, IDs and metadata

All names and IDs derive only from `part`, so they stay stable across option values, sizes, labels, locations and sessions.

| Datablock | Name | `bk_id` |
| --- | --- | --- |
| Collection | `BK_Geometry_<part>` | `baku-kit/geometry/v1/collection/<part>` |
| Root empty | `BK_Geometry_<part>_Root` | `baku-kit/geometry/v1/root/<part>` |
| Mesh object | `BK_Geometry_<part>` | `baku-kit/geometry/v1/object/<part>` |
| Mesh data | `BK_Geometry_<part>_Mesh` | `baku-kit/geometry/v1/mesh/<part>` |

The root empty stores `bk_generator`, `bk_schema`, `bk_kind = "geometry"`, `bk_operation`, `bk_part`, `bk_units = "meters"`, axis properties, `bk_params` (JSON matching resolved `params`) and scalar `bk_param_*` values for primitive options. The mesh object stores `bk_id`, `bk_label`, `bk_role = "geometry.<op>"`, `bk_part` and `bk_operation`; mesh data stores `bk_id`, `bk_label` and `bk_object_id`; the collection stores `bk_id`, `bk_label` and `bk_part`. No material datablocks or slots are created.

Before creating anything, the script refuses collisions with existing object, mesh, material or collection names and any existing `bk_id` across those datablocks. Different `part` keys can coexist in one scene.

## Multi-plan preflight and batch commit

Generated Psychoscript sources that build several parts in one run should preflight all plans before writing. The script provides these functions for reuse in the same source:

| Function | Behavior |
| --- | --- |
| `bkPlanGeometry(rawParams)` | Validates and builds one plan without touching the scene. Returns `{params, geo, names, ids, bounds, derived}` or throws a geometry error. |
| `bkPreflightGeometry(plans)` | Validates and builds every plan and checks collisions against the current scene and between all planned names and IDs. Returns `{ok:true, changed:false, count, plans}` with no scene writes, or a failure envelope. For example, parts `vase` and `vase_Root` collide because `vase` claims root object `BK_Geometry_vase_Root`, which is also the mesh object name for `vase_Root`; details include `object 'BK_Geometry_vase_Root' is claimed by both 'vase' and 'vase_Root'`. |
| `bkCommitGeometryPlan(plan)` | Commits one preflighted plan. Re-checks the current scene before writing and throws a geometry error on any collision or commit failure; never returns `ok:false` after starting a write. |
| `bkRunGeometry(rawParams)` | Single-operation entry used by `script.run`/CLI. Returns the failure envelope if preflight fails before writing; commit failures throw. |
| `bkRunGeometryBatch(plans)` | Preflights all plans first; if preflight fails it returns the failure envelope with no writes. Otherwise commits in order. Any commit failure after writes have begun throws so the outer generator/runtime handles rollback. Success returns `{ok:true, changed:true, generator, schema, operation:"batch", results, objects, roots, collections, counts}`. |

Same-source pattern for a generated script:

```js
const checked = bkPreflightGeometry(plans);
if (!checked.ok) return checked;
for (let i = 0; i < checked.plans.length; i++) bkCommitGeometryPlan(checked.plans[i]);
```

Or simply `return bkRunGeometryBatch(plans);`. `bkRunGeometryBatch` returns `ok:false` only when preflight fails before any write; failures during commit throw and are left to the outer generator or `script.run` rollback.

## Reusable geometry kernel for code generation

The section between `BEGIN pure geometry kernel` and `END pure geometry kernel` in `scripts/geometry.js` has no Baku globals and can be copied into generated Psychoscript or imported as a module helper. It exports these pure builders, each validating inputs, enforcing float32 mesh precision and returning `{vertices, faces, faceMaterials}` in metres with outward consistent winding:

- `bkRevolveGeometry(rawProfile, {closed?, segments?})`
- `bkRoundedBoxGeometry(rawSize, {radius?, segments?})`
- `bkExtrudeGeometry(rawProfile, {height})`
- `bkSweepGeometry(rawProfile, rawPath, {closed?})`
- `bkLoftGeometry(rawSections)`
- `bkCurveMeshGeometry(rawCurves, {radius, sides?, closed?})`
- Helpers: `bkValidateProfile`, `bkValidatePolygon2D`, `bkValidatePath3D`, `bkPrepareLoft`, `bkPrepareCurveMesh`, `bkGeometryBounds`, `bkGeometryTriangles`, `bkValidateMeshPrecision`.

Minimal attach sample:

```js
const geo = bkRoundedBoxGeometry([0.4, 0.3, 0.2], { radius: 0.03, segments: 8 });
const mesh = D.meshes.new("Part_Mesh");
mesh.from_pydata(geo.vertices, [], geo.faces);
mesh.shade_smooth();
mesh.update();
```

## Tests

Run `bash tests/geometry.sh` on Baku 0.7.5 (`BK_BA` or `ba` on `PATH`; needs `python3` and `jq`). It verifies all six operations, dimensions, volumes, outward normals, manifold edges, float32 precision rejection, validation and collision failures without scene residue, metric scaling, stable IDs, save/reopen, edit.js integration and multi-plan preflight/batch commit semantics.
