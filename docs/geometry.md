# Geometry generators

`scripts/geometry.js` is the Phase 2 geometry prototype for Baku 0.7.5. It currently implements one general operation, `revolve`: a 2D `[r,z]` profile revolved around the local +Z axis into a closed mesh. The file also carries a pure geometry kernel that code generation can reuse. Rounded solids, profile sections, sweeps, lofts and curve-to-mesh follow after coordinator and advisor review of this sample.

## Units and axes

- Units are metres, like `scripts/chair.js` and `scripts/edit.js`.
- +Z is up, +X is width, and the front faces -Y. Revolve spins around local +Z at local X=Y=0.
- In a `METRIC` scene with `scale_length = 1` (metres), root scale is `1`. With another positive `scale_length`, the root empty is scaled by `1 / scale_length` while mesh coordinates stay in metres, so physical dimensions remain in metres through `scripts/inspect.js`, `scripts/edit.js` and GLB export.
- `location` translates the part origin in metres relative to its root.

## Parameters

The script reads a JSON object from the Psychoscript global `params` and rejects unknown keys.

| Name | Type and range | Default | Meaning |
| --- | --- | --- | --- |
| `op` | string, `"revolve"` | required | Geometry operation. Only `revolve` is implemented in this prototype; other strings return `UNSUPPORTED_OPERATION`. |
| `part` | string matching `[A-Za-z0-9][A-Za-z0-9._-]{0,63}` | required | Stable part key used in object names and `bk_id` values. |
| `label` | string, 1 to 120 characters | `part` | Display label stored as `bk_label`. Names and IDs do not depend on it. |
| `profile` | array of `[r,z]` finite numbers in metres | required | Profile in the radial-axial half-plane. `r >= 0`. 2 to 512 points. |
| `closed` | boolean | `false` | `false` joins an open profile with axis poles; `true` joins the last profile point back to the first without axis poles. |
| `segments` | integer, 3 to 256 | `64` | Radial divisions around +Z. |
| `location` | `[x,y,z]` finite numbers in metres | `[0,0,0]` | Part origin translation. |

### Profile rules

An **open profile** (`closed: false`) must start and end on the axis (`r = 0`); interior points must have `r > 0`. Revolving it creates one merged pole vertex at each axis endpoint and a closed watertight solid. This covers solid profiles and hollow-walled profiles such as a cup with wall thickness.

A **closed profile** (`closed: true`) must stay off the axis (`r > 0` for every point), have at least 3 points, and must not repeat its first point at the end. It creates a closed ring such as a torus or washer.

In both modes:

- Consecutive duplicate points, zero-length segments, 180-degree reversals, self-intersections and zero-area profiles are rejected.
- Profile winding is normalized automatically. A clockwise profile is reversed so the resolved `params.profile` is always counter-clockwise in the `(r,z)` plane and generated faces point outward.
- A single profile with radius on the axis only at its endpoints may vary radius and height freely, including concave or hollow wall sections.

Example `revolve` call:

```json
{
  "op": "revolve",
  "part": "vase",
  "label": "Sample Vessel",
  "profile": [[0,0],[0.055,0],[0.06,0.012],[0.08,0.10],[0.07,0.19],[0.048,0.245],[0.052,0.27],[0,0.27]],
  "segments": 64
}
```

## Result convention

Success returns a JSON object directly from `script.run`:

```json
{
  "ok": true,
  "changed": true,
  "generator": "baku-kit/geometry",
  "schema": 1,
  "operation": "revolve",
  "params": {
    "op": "revolve",
    "part": "vase",
    "label": "Sample Vessel",
    "profile": [[0,0],[0.055,0],[0.06,0.012],[0.08,0.10],[0.07,0.19],[0.048,0.245],[0.052,0.27],[0,0.27]],
    "closed": false,
    "segments": 64,
    "location": [0,0,0]
  },
  "units": "meters",
  "axes": {"up": "Z", "width": "X", "front": "-Y"},
  "derived": {
    "bounds": {"min": [-0.08,-0.08,0], "max": [0.08,0.08,0.27], "size": [0.16,0.16,0.27]},
    "dimensions": [0.16,0.16,0.27],
    "max_radius": 0.08,
    "height": 0.27,
    "profile_points": 8,
    "profile_closed": false,
    "segments": 64,
    "vertices": 386,
    "faces": 448,
    "triangles": 768
  },
  "collection": "BK_Geometry_vase",
  "roots": ["BK_Geometry_vase_Root"],
  "objects": [
    {"name": "BK_Geometry_vase_Root", "bk_id": "baku-kit/geometry/v1/root/vase", "label": "Sample Vessel", "role": "root", "type": "EMPTY", "parent": null, "materials": [], "vertices": 0, "faces": 0},
    {"name": "BK_Geometry_vase", "bk_id": "baku-kit/geometry/v1/object/vase", "label": "Sample Vessel", "role": "geometry.revolve", "type": "MESH", "parent": "BK_Geometry_vase_Root", "materials": [], "vertices": 386, "faces": 448}
  ],
  "counts": {"objects": 2, "meshes": 1, "materials": 0}
}
```

- `params` is fully resolved: defaults are filled in and `profile` is the counter-clockwise normalized point list that was actually meshed.
- `derived.bounds` and `derived.dimensions` are in metres and include `location`; `derived.max_radius` and `derived.height` describe the profile.
- `counts` follows `chair.js` and counts the objects described in `objects`, meshes and materials created by this call. Materials are not created by the prototype, so `materials` is `0`.

Failure returns the structured envelope used by `scripts/edit.js` without throwing:

```json
{
  "ok": false,
  "changed": false,
  "error": {
    "code": "INVALID_PROFILE",
    "message": "profile point 1 has negative radius -0.1; radii are in metres and must be >= 0",
    "hint": "Check whether the profile was written in millimetres or centimetres instead of metres; profiles are [r,z] in metres",
    "details": {"index": 1, "radius": -0.1}
  }
}
```

Error codes are `INVALID_PARAMS`, `INVALID_OPTION`, `UNSUPPORTED_OPERATION`, `INVALID_PROFILE` and `COLLISION`; `details` is optional. Validation, profile normalization, mesh building and collision scanning all finish before the first scene write. If an unexpected Baku error happens during commit, it is not caught, so `script.run` atomic rollback removes any partial datablocks. Failed validation and collision calls leave existing scene objects, meshes, collections, units and `bk_id` values unchanged.

## Stable names, IDs and metadata

Every name and `bk_id` is derived only from `part`, so IDs stay stable across profile sizes, segment counts, labels, locations and sessions.

| Datablock | Name | `bk_id` |
| --- | --- | --- |
| Collection | `BK_Geometry_<part>` | `baku-kit/geometry/v1/collection/<part>` |
| Root empty | `BK_Geometry_<part>_Root` | `baku-kit/geometry/v1/root/<part>` |
| Mesh object | `BK_Geometry_<part>` | `baku-kit/geometry/v1/object/<part>` |
| Mesh data | `BK_Geometry_<part>_Mesh` | `baku-kit/geometry/v1/mesh/<part>` |

The root empty carries `bk_generator = "baku-kit/geometry"`, `bk_schema = 1`, `bk_kind = "geometry"`, `bk_operation = "revolve"`, `bk_part`, `bk_units = "meters"`, the three axis properties, `bk_params` (JSON matching the resolved success `params`) and scalar `bk_param_op`, `bk_param_part`, `bk_param_closed`, `bk_param_segments`. The mesh object carries `bk_id`, `bk_label`, `bk_role = "geometry.revolve"`, `bk_part` and `bk_operation`; mesh data carries `bk_id`, `bk_label` and `bk_object_id`; the collection carries `bk_id`, `bk_label` and `bk_part`.

Before creating anything, the script refuses if any planned object, mesh, collection name or any `bk_id` across objects, meshes, materials and collections already exists (`COLLISION`, with `error.details.problems`). Because each part has its own root and collection, different `part` keys can coexist in one scene.

## Reuse by code generation

The section between `BEGIN pure geometry kernel` and `END pure geometry kernel` in `scripts/geometry.js` has no Baku globals and can be copied into a generated Psychoscript or used as an ES module helper. Its public functions are:

- `bkRevolveGeometry(rawProfile, options)` where `options` is `{closed?: boolean, segments?: number}`. Validates and normalizes the profile, builds the mesh and returns `{vertices, faces, faceMaterials}`. `vertices` are `[x,y,z]` metres; `faces` are index arrays (triangles at axis poles, quads elsewhere); `faceMaterials` has one `0` per face. Faces are consistently wound outward and every edge has two opposite face uses.
- `bkValidateProfile(rawProfile, closed)` returns `{points, area2, closed}` with `points` snapped to the axis and oriented counter-clockwise. It throws an `Error` with `bkCode`, `bkMessage`, `bkHint` and optional `bkDetails`.
- `bkNewGeo()`, `bkGeometryBounds(geo)` and `bkGeometryTriangles(geo)` return a fresh `{vertices, faces, faceMaterials}` buffer, local bounds `{min, max, size}` and the triangle count.

Mesh counts are deterministic:

- Open axis-to-axis profile with `n` points and `S` segments: `vertices = 2 + (n - 2) * S`, `faces = (n - 1) * S`, triangles `= 2 * (n - 2) * S`.
- Closed profile with `n` points and `S` segments: `vertices = n * S`, `faces = n * S` quads, triangles `= 2 * n * S`.

Minimal attach sample for a generated script:

```js
const geo = bkRevolveGeometry(
  [[0, 0], [0.05, 0], [0.05, 0.2], [0, 0.2]],
  { closed: false, segments: 48 }
);
const mesh = D.meshes.new("Part_Mesh");
mesh.from_pydata(geo.vertices, [], geo.faces);
mesh.shade_smooth();
mesh.update();
```

## Verification

Run `bash tests/geometry.sh` on Baku 0.7.5. The script uses `BK_BA` when set, otherwise `ba` on `PATH`, and needs `python3` and `jq` like the other script tests.

The test checks against Baku 0.7.5:

- Axis-to-axis vessel profile: bounds `0.16 x 0.16 x 0.27 m`, 386 vertices, 448 faces (768 triangles), closed manifold with opposite-wound shared edges, positive signed volume `0.00388 m3`, `scripts/inspect.js` reports zero suspect normals, degenerate faces and non-manifold edges, and unrelated sentinel data is unchanged. `scripts/edit.js` preview matches 386 vertices / 832 edges / 448 faces, and transform shifts world bounds while keeping the stable ID.
- Closed ring from clockwise input: normalized to counter-clockwise, bounds `0.18 x 0.18 x 0.02 m`, 128 vertices / 128 faces, signed volume matches the polygonal annulus formula. A hollow wall profile gives `0.18 x 0.18 x 0.28 m`, 242 vertices / 288 faces, zero issues and positive volume.
- Open cylinder profiles in opposite windings resolve to identical `params.profile`, identical `inspect.js` geometry fingerprints, zero issues, and signed volumes matching the polygonal prism formula within `1e-6` relative error.
- 25 invalid parameter cases return `ok: false, changed: false` with expected codes, messages and hints; sentinel scene state is identical before and after. Same-part rebuilds and foreign name/`bk_id` collisions return `COLLISION` and also leave scene state identical.
- In a `METRIC` scene with `scale_length = 0.01`, root scale is 100, `inspect.js` reports the same physical dimensions in metres and zero issues. Two sizes of the same `part` keep the same IDs and names; a saved `.blend` reopened in a fresh session matches geometry fingerprints, bounds, IDs and metadata.

## Current scope and gaps

This is the reviewable first sample only:

- Only `op: "revolve"` is implemented, and only a full 360-degree revolution around local +Z. Partial revolutions with end caps, alternate axes and rotated placements are not implemented.
- No material datablocks or slots are created; objects render with Baku's default material.
- Rounded solids, profile extrusion/sections, sweeps, lofts, curve-to-mesh and the shared composition helpers for mechanical enclosures and vases are intentionally deferred until this parameter/result/kernel contract is reviewed.
- Rust CLI commands, history recording, code generation, array/scatter and the parts library are owned by other threads and are not modified here.
