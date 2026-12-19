# Mesh selection and editing

`scripts/edit.js` provides selection previews and mesh edits for Baku 0.7.5, embedded by the `bk` CLI. The CLI commands are `bk select <target> --selection JSON` and `bk edit <action> <target> <options-json>`. They extend the original edit actions with material and geometric selection, selection algebra, saved selections, deformers, topology tools, remeshing and sculpting.

```sh
bk --session demo session reset
bk --session demo geometry rounded_box box '{"size":[0.2,0.2,0.2]}'
bk --session demo select baku-kit/geometry/v1/object/box \
  --selection '{"by":"normal","normal":[0,0,1],"min_dot":0.9}'
bk --session demo edit inset baku-kit/geometry/v1/object/box \
  '{"selection":{"by":"normal","normal":[0,0,1],"min_dot":0.9},"thickness":0.01,"depth":-0.005}'
bk --session demo inspect
```

`bk select` is read-only and does not publish a revision. `bk edit` publishes a revision with `operation.kind: "edit"`, `version: 1`, and the action and target in its params; validation failures leave the scene, selection flags, and history unchanged. `bk edit --help` and `bk select --help` list the installed CLI allowlist. The same script can be invoked directly through `bk script` or `ba script.run --path scripts/edit.js` for diagnostics, as `tests/mesh.sh` does.

In this example the inset changes the box from 8 vertices and 6 faces to 34 vertices and 32 faces on the top face. Accepted selectors and actions are listed in the tables below.

## Shared conventions

- Targets are unique non-empty string `bk_id` values on `MESH` objects in the active scene. Missing IDs return `TARGET_NOT_FOUND`, ambiguous IDs return `DUPLICATE_TARGET_ID`, and non-string IDs never match.
- Coordinates, bounds, lengths, radii, offsets and distances are metres. In a `METRIC` scene, `unit_settings.scale_length` converts raw mesh and transform values to world metres, and edit parameters are converted back before touching local mesh data.
- Selection objects use a `by` discriminator and are returned normalized. `{by:"part"}` is the default when selection is omitted.
- Successful responses use `{ok:true, action, read_only, changed, target, selection, summary, samples, result?}`. `summary` describes the selected geometry before the edit with selected/total counts for vertices, edges and faces, world bounds, vertex centroid and scene scale. `samples.vertices` is capped at 8 entries. `result.after` reports post-edit topology and world bounds.
- Failed calls return `{ok:false, action, read_only, changed:false, target?, error:{code,message,hint,details?}}`. Validation, preview and rejected edits do not mutate geometry, selection flags or saved selections.
- A target world transform with a zero-scale local axis is rejected for every selection and edit action with `INVALID_TARGET`. `error.details.zero_scale_axes` lists the collapsed axes (`X`, `Y`, `Z`). Restore nonzero scale on every axis before selecting or editing.

## Selection reference

| Selector | Options | Explicit domain and matching rule |
| --- | --- | --- |
| `part` | none | Whole part. Selects every face, edge and vertex, including loose edges and isolated vertices. Inside `combine` or `invert`, its explicit domain is faces when present, otherwise edges or vertices. |
| `region` | `min`, `max`, optional `space: "world"\|"local"` (default `world`) | Vertices inside the box in metres. |
| `normal` | `normal`, optional `min_dot` in `[-1,1]` (default `0.7`), optional `space` | Faces whose direction dot product meets `min_dot`. |
| `edge_angle` | `min_degrees` in `(0,180]` | Two-face edges whose local dihedral angle is at least the threshold. |
| `connectivity` | `seed`, optional `space`, optional `max_seed_distance` > 0 | Connected vertex island containing the nearest vertex to `seed`. |
| `material` | `material`: non-empty slot name or non-negative integer slot index | Faces assigned to matching non-empty material slots. |
| `boundary` | none | Edges used by exactly one face. |
| `curvature` | `min` and/or `max` in `1/m²` | Closed interior vertices by absolute Gaussian curvature from interior corner angles and world triangulated area. Boundary, non-manifold and degenerate-incidence vertices are excluded. |
| `length` | `min` and/or `max` in metres | Edges by world edge length. |
| `area` | `min` and/or `max` in square metres | Faces by world area summed from real triangulation, so concave faces match Blender area. |
| `edge_ring` | `seed`, optional `space`, optional `max_seed_distance` | Quad-opposite edge ring containing the edge nearest `seed`. |
| `combine` | `op: "union"\|"intersect"\|"difference"`, `selections` of 2 to 32 selectors | Boolean operation on one explicit domain. All operands must share the same domain: faces, edges or vertices. |
| `invert` | `selection` | Complement inside the child selector's explicit domain. |
| `saved` | `name` | Resolves a selector previously stored on the target by `save_selection`. |

Boolean selection operations run on the explicit primitive domain first, then derive supporting lower-dimensional geometry. Face selections derive their edges and vertices. Edge selections derive endpoint vertices and no faces. Vertex selections derive edges whose endpoints are selected and faces whose corners are all selected. A top-level `part`, or a `saved` selection resolving directly to `part`, expands to all vertices, edges and faces. Inside `combine` or `invert`, `part` keeps its explicit domain above and does not acquire lower-dimensional loose geometry.

For example, when `Steel` covers 7 of a part's 8 faces, inverting `Steel` complements in the face domain and derives one face, 6 edges and 6 vertices, matching the remaining material slot's face closure.

```json
{"by":"invert","selection":{"by":"material","material":"Steel"}}
```

```json
{"by":"combine","op":"difference","selections":[{"by":"area","min":0.07},{"by":"material","material":"Copper"}]}
```

Threshold fields are optional individually, but `curvature`, `length` and `area` require at least one of `min` or `max`. Unknown fields return `INVALID_PARAMS`, invalid types or ranges return `INVALID_SELECTION`, mixed-domain `combine` operands return `INVALID_SELECTION`, and no matching geometry returns `EMPTY_SELECTION`.

### Saved selections

Save a normalized selector on a target object with `save_selection`:

```json
{"action":"save_selection","target":"enclosure/bracket","name":"non-steel","selection":{"by":"invert","selection":{"by":"material","material":"Steel"}}}
```

From the CLI, use `bk edit save_selection <target> '{"name":"non-steel","selection":{...}}'`; it publishes an `edit` revision because it writes the saved selector on the target object. `bk select --selection '{"by":"saved","name":"non-steel"}'` reads it without changing the scene or history. The response includes `result.name`, `result.selection` and the sorted `result.saved` names. The data is stored on the target object in the `bk_selections` JSON property and survives save and reopen. Saved selectors resolve recursively against the current mesh and can be combined or inverted.

Saving or overwriting a name validates the resulting reference graph before writing. Cycles such as `A -> A` or `B -> A -> B` return `INVALID_SELECTION`, report the cycle path, and leave all existing saved selections unchanged. Missing saved names return `SAVED_SELECTION_NOT_FOUND`.

## Edit reference

Phase 1-compatible actions `transform`, `bevel`, `extrude`, `mirror` and `boolean` keep their existing contracts in [modeling.md](modeling.md). The additional actions below use the same envelope, selection and metric conventions. `bk edit` accepts this action list; codegen currently emits only `transform`, `bevel`, `extrude`, `mirror`, and `boolean` (see [codegen.md](codegen.md#supported-operations)).

| Action | Main options | Behavior |
| --- | --- | --- |
| `inset` | `thickness` > 0 m, `depth` default `0` m, `individual` default `false`, optional face selection | Inserts a border ring on the selected face region or on each face separately. Requires a uniform, unsheared world transform (`UNSUPPORTED_INSET_TRANSFORM` otherwise). A closed region with no boundary edges and `depth:0, individual:false` would be a no-op and is rejected with `INVALID_OPTION` before copy-on-write. It never switches to individual mode automatically. Adjacent quads produce 8 faces as one region and 10 faces with `individual:true`. |
| `subdivide` | `cuts` `1..64` default `1`, `smoothness` `0..1` default `0`, `use_grid_fill` default `true`, optional selection | Locally subdivides edges from the selection. Face selections use their boundary edges; vertex-only selections with no edges fail with `SELECTION_NOT_APPLICABLE`. |
| `smooth` | `iterations` `1..64` default `1`, `factor` `(0,1]` default `0.5`, optional vertex selection | Laplacian relaxation of selected vertices. |
| `weld` | `distance` > 0 m, optional vertex selection | Merges selected vertices within the world distance. Requires a uniform, unsheared transform (`UNSUPPORTED_WELD_TRANSFORM` otherwise). Rejects a distance that contains no selected vertex pair before modifying the mesh. |
| `bend` | `angle_deg` nonzero, `|angle|<=360`, `axis` default `[1,0,0]`, `around` default `[0,0,1]`, optional `origin` | Bends selected vertices into a circular arc in the plane perpendicular to `around`. `axis` is projected perpendicular to `around`; parallel axes return `INVALID_OPTION`. Span along the projected axis determines arc radius `span / |angle_rad|`. Default `origin` is the selected vertices' centroid. |
| `twist` | `angle_deg` nonzero, `|angle|<=3600`, `axis` default `[0,0,1]`, optional `origin` | Distributes the total twist linearly along the selected extent on `axis`. |
| `taper` | `axis` default `[0,0,1]`, `start_scale` default `1`, `end_scale` default `1`, optional `origin` | Scales cross-sections perpendicular to `axis` linearly from `start_scale` to `end_scale` across the selection span. Both scales must be positive and at least one must differ from `1`. |
| `lattice` | `divisions` `[nx,ny,nz]` (2 to 16 each, product <= 4096, default `[2,2,2]`), `offsets`, optional `min` and `max` | Trilinearly interpolates control-point offsets inside a world box. `offsets` contains one `[dx,dy,dz]` in metres per control point, ordered x-fastest, then y, then z. The box defaults to selected world bounds and coordinates are clamped to it. |
| `conform` | `surface` unique `bk_id`, `mode: "nearest"\|"axis"` default `nearest`, `axis` default `[0,0,1]` for axis mode, `offset` default `0` m, optional vertex selection | Projects selected vertices onto the surface mesh's base triangles. Nearest mode picks the closest point; axis mode casts rays along `axis` and skips misses. `offset` moves results along the hit triangle normal. Fails if no selected vertex hits or nothing moves. |
| `bridge` | `selection` edge-domain selector | Joins exactly two closed boundary loops with equal vertex counts. Boundary edges must each have one adjacent face. Loops are aligned to minimize pairing distance with consistent winding. Existing materials, smooth flags, UV layers and mesh custom properties are preserved; new bridge faces inherit material/smooth flags from the adjacent loop-A face and start with `(0,0)` UVs. |
| `loop_cut` | `selection` edge-domain selector, `cuts` `1..32` default `1`, `slide` in `(-0.5,0.5)` default `0` | Inserts `cuts` edge loops across quad face strips from an edge ring such as `{by:"edge_ring",...}`. Each touched quad must have exactly two opposite selected edges. Cut directions are propagated consistently around the ring, so each cut uses the same `(j + slide) / (cuts + 1)` position on both sides regardless of edge orientation. Materials and smooth flags are preserved, and UVs interpolate at the same fractions. |
| `remesh` | `voxel_size` > 0 m, `mode: "dual_contour"\|"surface_nets"` default `dual_contour`, `preserve_sharp` default `true`, `adaptivity` `0..1` default `0` | Whole-part voxel remesh. Converts voxel size to millimetres for Baku `mesh.remesh`, transfers material indices and attributes, and keeps material slots and object transforms. Partial selections return `SELECTION_NOT_APPLICABLE`. On Linux without a GPU, install `libvulkan1` and `mesa-vulkan-drivers` so Baku can use software Vulkan; without them `mesh.remesh` fails. |
| `sculpt` | `strokes`: 1 to 128 stroke objects | Applies ordered Baku sculpt strokes using world-space coordinates and radii in metres. Supported ops: `inflate`, `deflate`, `crease`, `ridge`, `flatten`, `pinch`, `grab`, `smooth`, `clay`. Each stroke requires `radius` and exactly one of `at` or `curve`. Non-grab ops require `strength`; `grab` requires `delta` and rejects `delta` on other ops. Optional fields: `falloff` (`smooth`, `sphere`, `sharp`, `constant`), `mirror` (`none`, `x`, `y`, `z`), `mask_group`, `preserve_volume`, `topology_aware`. Strength is in metres for `inflate`, `deflate`, `crease`, `ridge`, `clay` and dimensionless `0..1` for `flatten`, `pinch`, `smooth`. Each stroke must both have nonzero displacement and touch the mesh, including a mirrored copy when `mirror` is set; if Baku reports no displaced vertex, the action throws so the script transaction rolls back. |

### Example edits

Local subdivision of one cube face:

```json
{"action":"subdivide","target":"cube","selection":{"by":"normal","normal":[0,0,1],"min_dot":0.9},"cuts":1}
```

One centered loop cut around a cube:

```json
{"action":"loop_cut","target":"cube","selection":{"by":"edge_ring","seed":[0.5,0.5,0]},"cuts":1,"slide":0}
```

Metric lattice corner pull:

```json
{"action":"lattice","target":"cube","divisions":[2,2,2],"offsets":[[0,0,0],[0,0,0],[0,0,0],[0,0,0],[0,0,0],[0,0,0],[0,0,0],[0.2,0,0]]}
```

World-space sculpt stroke on a transformed part:

```json
{"action":"sculpt","target":"sculpt","strokes":[{"op":"inflate","at":[1,2,0.5],"radius":0.4,"strength":0.1}]}
```

## Validation and rebuild limits

- Custom deformers (`bend`, `twist`, `taper`, `lattice`, `conform`) change vertex coordinates through the target's invertible world transform and preserve topology, materials and UVs.
- Rebuilt topology actions (`bridge`, `loop_cut`) reject targets with vertex groups, shape keys, user mesh attributes or custom normals using action-specific `UNSUPPORTED_*_DATA` errors. They preserve material slots, per-face material indices, smooth flags, UV layers and mesh custom properties.
- `bevel`, `inset` and `weld` require a uniform, unsheared world transform so metre widths are isotropic and exact. Non-uniform or sheared transforms return `UNSUPPORTED_BEVEL_TRANSFORM`, `UNSUPPORTED_INSET_TRANSFORM` or `UNSUPPORTED_WELD_TRANSFORM`.
- `conform` projects to the surface part's base mesh triangles, without applying surface modifiers. `remesh` and `sculpt` use Baku's native mesh commands.
- On Linux without a GPU (no hardware Vulkan device), `mesh.remesh` requires the `libvulkan1` and `mesa-vulkan-drivers` packages for Mesa's software Vulkan (`lvp`) ICD. A GPU-less session without those packages cannot complete `bk edit remesh`; `bk doctor` and CPU rendering do not require Vulkan, so check this before relying on remesh. The orb used for these examples had both packages installed and remeshed the 0.2 m box at `voxel_size: 0.05` to 98 vertices / 192 triangles.
- Selection and editing operate on base mesh data. Evaluated modifiers, array expansion and instancing are outside this script.
- A closed region with no boundary edges cannot produce an inset ring at zero depth. Use `individual:true` for per-face insets or a nonzero `depth` for a recessed/extruded face.

## Verification

Run the script tests against Baku 0.7.5:

```sh
bash tests/mesh.sh
bash tests/edit.sh
```

`tests/mesh.sh` executes the actions through Baku `script.run` and checks world-metre geometry, topology counts, material/UV preservation, rejections without scene or mesh-data mutation, saved-selection persistence and cycle protection. `tests/edit.sh` covers the original edit regressions. CLI action and selector allowlists, command argument assembly, read-only selection previews, and revision publication are covered in `tests/runtime.rs`.
