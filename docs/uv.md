# UV seams, unwrap, packing and reporting

`scripts/uv.js` is one Baku Psychoscript program for Baku 0.7.5. The primary interface is the `bk uv` command:

```sh
bk uv seams fixture/author '{"edges":[1,2]}'
bk uv unwrap fixture/author '{"method":"smart_project","resolution":512}'
bk uv pack fixture/author '{"resolution":512,"margin_px":16}'
bk uv report fixture/author '{"resolution":512,"min_px_per_m":100}'
```

Options are optional where defaults apply, so `bk uv <op> <part>` is valid. The coordinator owns the Rust CLI wiring; this branch ships only the Psychoscript, its tests and this document. Tests and direct fallback invoke the script itself with the combined params object:

```sh
ba --session uv-demo script.run --path scripts/uv.js --params '{"op":"report","part":"fixture/author"}'
```

It implements the Phase 3 UV authoring and measurement sample: seam marking, seam-based or smart projection unwrap, fractional pixel-margin packing, and read-only UV reports covering layers, pixel margins, world area, absolute texel density in px/m, out-of-bounds UVs and overlaps. The script uses only Baku's in-process `bpy`/`C`/`D` globals, has no imports or network access, and performs pure CPU mesh operations. No GPU, desktop or filesystem output is required.

## Common contract

The combined params object is:

```json
{"op": "seams|unwrap|pack|report", "part": "<unique string bk_id>", ...options}
```

The CLI wrapper maps `bk uv <op> <part> [options-json]` onto that object by setting `op` and `part` and merging the optional JSON options object.

- `op` is required and one of `seams`, `unwrap`, `pack`, `report`.
- `part` is a non-empty string `bk_id` on an active-scene `MESH` part. Numeric, boolean or object references never match a string `bk_id`. A missing match returns `TARGET_NOT_FOUND`, multiple string matches return `DUPLICATE_TARGET_ID`, and a matching `EMPTY` ancestor returns `TARGET_NOT_MESH`.
- Coordinates, dimensions, UV distances converted from pixels and world areas use metres; +Z is up, +X is width and front faces -Y. UV coordinates are raw layer values on the standard `[0,1] × [0,1]` canvas.
- In a `METRIC` scene with positive `scale_length`, `scale_length` converts mesh coordinates and object translations to world metres for world area, world-space seam regions and px/m. Other unit systems fall back to a factor of `1`.
- The base mesh is read, as in `scripts/edit.js`; modifiers and the evaluated depsgraph are not applied. Empty or face-less meshes return `EMPTY_MESH`.
- The target world transform must be finite and non-singular with nonzero scale on X, Y and Z. Singular or zero-axis transforms return `INVALID_TARGET` with `details.zero_scale_axes` and `details.singular: true`. Non-finite mesh coordinates return `INVALID_GEOMETRY`; non-finite existing UV coordinates return `INVALID_UV`.
- Authoring operations (`seams`, `unwrap`, `pack`) isolate Blender edit-mode selection to the target, then restore every object's selection flag and the active object. They make the operated UV layer active. `report` touches no selection, UV layer, mode or scene data.
- Shared mesh data is copied on write. If the target's mesh is also used by another object or has a fake user, authoring copies it first, preserving materials, mesh custom properties, layers, UVs and seam flags on the copy. Other users keep their geometry, UVs and seams. Mesh identity properties follow the `scripts/edit.js` detach convention so string `bk_id` values stay unique: if the target owned the old mesh identity, the old mesh is reassigned to the remaining user and the target's copy keeps the original identity; otherwise the remaining user keeps the old identity and the target's copy receives a unique `<target bk_id>/mesh` identity (or a suffixed variant on collision). `mesh` in every result reports this transition.
- All success results use `{ok:true, changed, read_only, generator:"baku-kit/uv", schema:1, operation, params, units:"meters", axes:{up:"Z",width:"X",front:"-Y"}, part, mesh, derived, report}`. `params` contains normalized defaults. `part` contains `{id, name, label, type, mesh_name, materials}`. `report` is the UV report below for `report`, `unwrap` and `pack`; for `seams` it is present when the mesh already has a UV layer (reported at 1024 px) and `null` when it has none.
- Pre-write validation failures return `{ok:false, changed:false, error:{code, message, hint, details?}}` and leave the scene, selection and UV layers untouched. Once commit begins, failures throw a UV error (with `bkUv`, `bkCode`, `bkMessage`, `bkHint`, `bkDetails`), so Baku `script.run` rolls the whole scene back, including a detached shared-mesh copy. The script exposes `bkPlanUv(rawParams)`, `bkPreflightUv(rawParams)`, `bkCommitUvPlan(plan)` and `bkRunUv(rawParams)` for generated sources and tests; `bkRunUv` returns failure envelopes only for preflight errors and lets commit errors throw.

## Operations

### `seams`

Marks or clears seam flags on the target base mesh. Pass exactly one of `edges` or `selection`; passing both or neither returns `INVALID_PARAMS`.

| Option | Rules | Default |
| --- | --- | --- |
| `mode` | `"mark"` or `"clear"` | `"mark"` |
| `edges` | Array of non-negative integer base-mesh edge indices; duplicates are removed and indices are sorted. Must be non-empty and within `0 .. edge_count - 1`. | none |
| `selection` | Selector object, see below. | none |

Selector kinds:

| `selection.by` | Fields | Matches |
| --- | --- | --- |
| `edges` | `edges: [int...]` | Explicit base-mesh edge indices, same rules as top-level `edges`. |
| `edge_angle` | `min_degrees` in `(0, 180]` | Edges with exactly two adjacent faces whose mesh-local dihedral angle is at least `min_degrees - 1e-6`. |
| `boundary` | none | Edges with exactly one adjacent face. |
| `region` | `min`, `max` as `[x,y,z]` vectors with `min[i] <= max[i]`; optional `space: "world"|"local"` | Edges whose two endpoints both lie inside the box. World space uses metres with object transform and METRIC scale; local space uses mesh coordinates multiplied by the scene scale factor. |

Unknown selection keys or kinds and bad bounds return `INVALID_SELECTION`. A selector that matches no edges returns `EMPTY_SELECTION`.

`derived` reports `{mode, selector, selected_count, selected_samples (first 8 edge indices), changed_count, seam_count_before, seam_count_after, total_edges}`. If selected edges are already in the requested state, the call succeeds with `changed:false` and writes nothing. Seam flags are stored on the base mesh and survive save/reopen.

### `unwrap`

Unwraps all base-mesh faces into one UV layer, creating it when needed.

| Option | Rules | Default |
| --- | --- | --- |
| `uv_layer` | String 1 to 63 characters without control characters. An existing layer with that name is reused; a missing name creates a new layer. Omitted uses the active layer, or creates `UVMap` when none exists. | active / `UVMap` |
| `method` | `ANGLE_BASED`, `CONFORMAL`, `MINIMUM_STRETCH`, or `smart_project`. | `ANGLE_BASED` |
| `resolution` | Integer 1 to 16384, square texture size in pixels. Used to convert `margin_px` and compute px/m. | `1024` |
| `margin_px` | Finite number from `0` to `resolution / 2`. Converted to UV units `margin_px / resolution` and passed to Blender's unwrap margin (or `island_margin` for `smart_project`). The measured spacing is reported. | `0` |
| `angle_limit_deg` | Finite number in `(0, 89]`. Only valid with `method:"smart_project"`; rejected for other methods. | `66` for `smart_project` |

The implementation selects the target's faces in Edit Mode and runs `bpy.ops.uv.unwrap` (or `bpy.ops.uv.smart_project`) on the active target layer. Existing seam flags influence seam-based methods; `smart_project` ignores seams. A non-`FINISHED` or throwing operator is a commit failure and throws. On success the target layer is active and the result `derived` contains `{method, resolution, margin_px, margin_uv, uv_layer, created_layer, operator, angle_limit_deg?}` plus the full UV report. `changed` is `true`.

### `pack`

Packs existing islands in one UV layer with a pixel margin.

| Option | Rules | Default |
| --- | --- | --- |
| `uv_layer` | Existing layer name; omitted uses the active layer. Missing layers return `UV_LAYER_NOT_FOUND`. | active |
| `resolution` | Integer 1 to 16384. | `1024` |
| `margin_px` | Finite number from `0` to `resolution / 2`. | `min(8, floor(resolution / 2))` |
| `rotate` | Boolean; allow Blender to rotate islands while packing. | `true` |
| `scale` | Boolean; allow Blender to scale islands into the canvas. | `true` |

Packing calls `bpy.ops.uv.pack_islands` with `margin_method:"FRACTION"`, `margin:margin_px/resolution`, `rotate` and `scale`. In Baku 0.7.5 this treats the margin as per-island padding: in the tested cube layout, `margin_px:16` at `resolution:256` measured a `15.99997 px` border margin and about `32 px` minimum gap between islands. The report always measures the actual result rather than assuming those values. The result `derived` is `{resolution, margin_px, margin_uv, uv_layer, created_layer:false, operator, rotate, scale}` plus the full UV report. Missing or non-finite UV data is rejected before writing; operator failures throw.

### `report`

Read-only measurement of an existing UV layer.

| Option | Rules | Default |
| --- | --- | --- |
| `uv_layer` | Existing layer name; omitted uses active layer. Missing layers return `UV_LAYER_NOT_FOUND`. | active |
| `resolution` | Integer 1 to 16384, square texture size in pixels. | `1024` |
| `min_margin_px` | Non-negative finite pixel threshold. | `0` |
| `min_px_per_m` | Non-negative finite density threshold. | `0` |

The result has `read_only:true`, `changed:false`, `derived:{uv_layer, resolution, min_margin_px, min_px_per_m}` and `report`. It does not write files, change the active UV layer, or alter selection/mode.

## UV report

```json
{
  "uv_layer": "UVMap",
  "uv_layers": ["UVMap"],
  "resolution": 256,
  "units": "meters",
  "mesh": {"name": "AuthorMesh", "id": "fixture/author/mesh", "vertices": 8, "edges": 12, "faces": 6, "loops": 24, "triangles": 12},
  "bounds": {"min": [0, 0], "max": [1, 1], "size": [1, 1]},
  "world_area_m2": 1.76,
  "uv_area": 0.7778,
  "px_per_m": 170.18,
  "triangles": {"total": 12, "degenerate_uv": 0, "degenerate_uv_faces": [], "zero_world_area": 0, "zero_world_area_faces": []},
  "islands": {"count": 6, "truncated": false, "min_px_per_m": 170.18, "max_px_per_m": 170.18, "items": []},
  "margin": {"border_px": 0, "island_gap_px": null, "min_px": 0, "island_gap_pair": null},
  "out_of_bounds": {"face_count": 0, "loop_count": 0, "min_u": 0, "max_u": 1, "min_v": 0, "max_v": 1, "max_overflow_px": 0, "tolerance_uv": 1e-6, "samples": []},
  "overlap": {"pair_count": 0, "face_count": 0, "island_pair_count": 0, "total_area_uv": 0, "total_area_px": 0, "max_area_uv": 0, "center_hit_pairs": 0, "center_miss_pairs": 0, "center_is_sampler_guarantee": false, "samples": []},
  "checks": {"in_bounds": true, "no_overlap": true, "no_degenerate_uv": true, "no_zero_world_area": true, "margin_ok": true, "density_rms_ok": true, "density_min_island_ok": true, "density_ok": true, "all_ok": true, "thresholds": {"min_margin_px": 0, "min_px_per_m": 0}, "margin_tolerance_px": 0.01}
}
```

- **World and UV area.** The base mesh is triangulated with `mesh.loop_triangles`. `world_area_m2` sums world-space triangle areas using the target `matrix_world` and METRIC `scale_length`. `uv_area` sums absolute UV-space triangle areas (`0.5 * |cross|`), which counts each face once even when UVs overlap or fold. Triangles with UV area `<= 1e-14` are counted in `triangles.degenerate_uv`; triangles with world area `<= 1e-18 m²` are counted in `triangles.zero_world_area`. `degenerate_uv_faces` and `zero_world_area_faces` list the affected 0-based polygon indices, sorted and deduplicated, so a collapsed or collinear face is identifiable even when its count is nonzero.
- **Absolute texel density.** Top-level `px_per_m = resolution * sqrt(uv_area / world_area_m2)` when both areas are positive, otherwise `0`. This is an absolute area-weighted RMS linear density for the declared square texture resolution, using actual UV area and physical world area. It is not normalized relative to the mesh median (unlike `ba lint` density), so changing `resolution` scales it proportionally. `islands.min_px_per_m` and `islands.max_px_per_m` cover every island before the 64-item report cap, and each island item also reports its own `world_area_m2`, `uv_area`, `px_per_m` and UV bounds. A single dense island cannot hide a sparse island in the minimum density check; for example, equal 0.25 m² islands at 8192 and 6 px/m have RMS `px_per_m` near 5792.62, pass a 1000 px/m RMS check, and fail the 1000 px/m minimum-island check.
- **Islands.** Faces connect into one UV island when they share a mesh edge whose loop UV endpoints agree within `1e-5` UV units. Each item in `islands.items` (capped at 64, with `truncated:true` beyond that) has 0-based `index` in order of first face, `faces`, `triangles`, `world_area_m2`, `uv_area`, `px_per_m` and `bounds`.
- **Pixel margins.** `margin.border_px` is the signed minimum distance from any UV corner to the canvas border, multiplied by `resolution`: `min(u, 1-u, v, 1-v) * resolution`. Negative values inside the `1e-6` float32 tolerance are clamped to `0`; genuine out-of-bounds corners stay negative. `margin.island_gap_px` is the minimum segment-to-segment distance between distinct UV islands, in pixels, or `null` for a single island; `margin.island_gap_pair` names the two 0-based island indices attaining it. `margin.min_px` is the minimum of the border margin and the island gap when present.
- **Out-of-bounds.** A corner is out of bounds when its overflow `max(0, -u, u-1, -v, v-1)` exceeds `1e-6` UV units. `face_count` counts unique polygons with at least one such corner, `loop_count` counts corners, `max_overflow_px` reports the largest overflow in pixels, and `samples` (up to 8) gives `{loop, face, u, v, overflow_px}`. Raw `min_u/max_u/min_v/max_v` bounds are always included.
- **Overlap.** Non-degenerate UV triangles are compared with an exact positive-area SAT predicate: float32 UV coordinates are converted to exact integer projections, and a pair is positive only when every edge-normal projection interval overlaps strictly. Shared edges, shared vertices, coincident boundaries and touching islands have equal interval endpoints on a separating axis and are excluded; same-island, shared-edge and same-side folded triangles are not skipped. Every remaining positive-area intersection blocks by default with no area threshold or tolerance exemption. `pair_count` counts these pairs, `face_count` unique polygons, `island_pair_count` distinct islands or island pairs, `total_area_uv`/`total_area_px` the clipped intersection area sum (pixels use `resolution²`), and `max_area_uv` the largest pair area.
- **Pixel-center evidence.** For each blocking pair, rows at `v = (j + 0.5) / resolution` are scanned only inside the intersection and each candidate center is verified with exact strict interior tests for both triangles; boundary and hypotenuse centers are excluded. `center_hit_pairs` counts pairs with at least one strict common center of the `resolution × resolution` canvas, `center_miss_pairs` counts positive-area pairs without one, and `samples` (up to 8) contains `{triangle_a, triangle_b, face_a, face_b, island_a, island_b, area_uv, area_px, center_hit, center_pixel, center_uv}`. `center_pixel` is the 0-based `[x, y]` index and `center_uv` the matching `[u, v]` center, or `null` when no strict center exists. `center_is_sampler_guarantee` is always `false`: strict centers are diagnostic evidence, not a guarantee about an importer's actual sampling, offsets, multi-sampling, mipmaps or boundary rules. Positive-area pairs without a strict center still block. For example, at 16384 px the large diagonal wedge of width 6 px reports 1 pair, 18 px² and center `[8186, 2048]`; two 1/512-pixel-wide float32 slivers both report 1 pair and about 12 px², with `center_hit_pairs` 0 vs 1 and `center_pixel` `null` vs `[10240, 2048]`. Shared-edge triangles and the real connected-grid `unwrap` and `pack` control at 16384 report zero pairs.
- **Checks.** `in_bounds` is `out_of_bounds.face_count === 0`. `no_overlap` is `overlap.pair_count === 0`. `no_degenerate_uv` is `triangles.degenerate_uv === 0`; `no_zero_world_area` is `triangles.zero_world_area === 0`. `margin_ok` is `margin.min_px >= min_margin_px - max(0.01, 1e-6 * resolution)`; the tolerance is returned as `checks.margin_tolerance_px`. `density_rms_ok` requires positive UV and world areas and `px_per_m >= min_px_per_m - 1e-9`. `density_min_island_ok` requires at least one island and `islands.min_px_per_m >= min_px_per_m - 1e-9`, over all islands including those omitted from a truncated item list. `density_ok` is both density checks. `all_ok` is the conjunction of `in_bounds`, `no_overlap`, `no_degenerate_uv`, `no_zero_world_area`, `margin_ok` and `density_ok`.

## Failure codes

| Code | Meaning |
| --- | --- |
| `INVALID_PARAMS` | Params is not an object, `op` is missing, unknown option keys, or `seams` lacks/has both of `edges` and `selection`. |
| `INVALID_OPTION` | Wrong option type/range/enum, unknown `method`, invalid resolution/margin/threshold, `angle_limit_deg` misuse, bad explicit edge list. |
| `UNSUPPORTED_OPERATION` | Unknown `op`. |
| `INVALID_TARGET` | Missing/empty/non-string `part`, non-finite world transform, or singular/zero-axis transform. |
| `TARGET_NOT_FOUND` | No MESH/ancestor EMPTY part with that unique string `bk_id`. |
| `DUPLICATE_TARGET_ID` | More than one part has that string `bk_id`. |
| `TARGET_NOT_MESH` | Matched part is not a `MESH`. |
| `INVALID_SELECTION` | Bad seam selector shape, key, vector, space, threshold or explicit selection edges. |
| `EMPTY_SELECTION` | Seam selector/edges matched no edges. |
| `EMPTY_MESH` | Target has no faces or loops. |
| `INVALID_GEOMETRY` | Non-finite mesh coordinates or world coordinates outside finite range. |
| `INVALID_UV` | Existing UV layer contains non-finite coordinates. |
| `UV_LAYER_NOT_FOUND` | `pack`/`report` needs a missing/absent UV layer. |
| `OPERATOR_FAILED` | Commit-phase Blender UV operator threw or did not return `FINISHED` (thrown, rolled back). |
| `COLLISION` / `TARGET_CHANGED` | Commit-phase layer-name collision or target/layer state changed after preflight (thrown, rolled back). |
| `INTERNAL_ERROR` | Internal invariant failure. |

## Shared parts, save and reopen

Verified behavior in `tests/uv.sh`:

- Editing a shared mesh target detaches only that object's mesh. The non-target user keeps its original vertex/loop/polygon data, UV layer contents and seam flags; materials and custom mesh properties are retained on both.
- Owner and non-owner identity cases are covered. When the target owns the old mesh `bk_id`/`bk_object_id`, the remaining user receives a unique identity and the edited target keeps the original; when the target is not the owner, the old user keeps its identity and the detached copy receives `<target id>/mesh`. No duplicate string `bk_id` values remain.
- `session.save` followed by shutdown and `session.open` in a fresh session preserves part IDs/labels, mesh identity properties, material slots, UV layers and values, seam flags, active UV layer, object/selection state and the report metrics.
- `report` is strictly read-only: complete scene probes before and after identical state, including selection, active object, UV layers, materials and custom properties.

## Current limits and baking boundary

This first UV sample implements `seams`, `unwrap`, `pack` and `report` only. **Baking is not implemented yet** and is intentionally deferred to coordination after this first sample is reviewed. The planned boundary from the roadmap and consultant review is:

- Bake only inside delivery-copy workflows after final low-poly topology, UVs and tangents are frozen; later simplification or repacking must invalidate old maps. Never change the live scene, saved source `.blend`, history head, viewer or preset.
- Use per-part and per-LOD output directories. Upstream `bake.maps` works in low-mesh local space, overwrites same-name files and adds packed Non-Color images when `pack:true`; nonuniform scale must be normalized on a copy or rejected before cage/ray parameters are passed. `pack:true` and `vertex_color` must not be mistaken for source materials or base color.
- Actually verify baked color, tangent-space normals, AO and high-to-low detail: convex high mesh against flat low mesh and low-self-bake controls, normal direction/DirectX flip, empty rays, margins, multi-slot/glass/complex materials for CPU Cycles diffusion color (`vertex_color` is not base color), and normalized `thickness` (not a print wall thickness). Map/image checks on Ubuntu CI must use ImageMagick 6 `convert` syntax (not `magick`) and software Vulkan/llvmpipe where GPU bake is required.
- Rust delivery integration must bind required check records to the frozen package and artifact digests and block publication on missing, failed, skipped or wrong-part evidence; the UV script returns measured report fields, not publication approval.

Other current limits: base-mesh geometry only (modifiers ignored); one target part per call; standard `[0,1]` canvas only; all unexplained positive-area UV intersections block with no area exemption (no adjacent-gap downgrade policy is enabled); out-of-bounds tolerance `1e-6` UV; detailed island items capped at 64 while `islands.count`, `min_px_per_m` and `max_px_per_m` cover all islands; no image or file output; no GPU rendering. This script does not bake; the separate CPU EMIT base-color sample is documented in [basecolor.md](basecolor.md), and normals/AO/high-to-low remain deferred.

## Tests

Run `bash tests/uv.sh` with Baku 0.7.5 (`BK_BA` or `ba` on `PATH`; needs `python3` and `jq`). Set `UV_KEEP=1` to keep temporary outputs. The suite covers:

1. Author workflow: edge-angle seams (all 12 cube edges), no-op repeat, unwrap creating `UVMap` with 6 islands, fractional `margin_px:16` packing at 256 px with measured ~16 px border and >=31 px island gap, independent Python recomputation of world area, UV area and absolute px/m from raw probe data, threshold pass/fail checks, selection restoration, and save/reopen. The zero-margin cube `unwrap` result has 7 tiny real float32 seam-overlap pairs (`max_area_uv` 1.9868e-8, no strict pixel center) and blocks `all_ok`; `pack` with margin 16 separates them to zero pairs.
2. Explicit, boundary-empty, edge-angle, local-region clear and `by:"edges"` seam selectors, plus two named UV layers with distinct projections, active-layer selection and explicit-layer read-only reporting.
3. Overlap and validity controls at 200 px: two fully overlapping islands (2 triangle pairs, 2 faces, 1 island pair, 0.25 UV² = 10000 px² total overlap), adjacent touching non-overlap (0 overlap, 0 island gap), a separated gap fixture (10 px measured gap and margins), partial overlap (0.045 UV²), out-of-bounds corners (3 loops, 1 face, -10 px border, 10 px max overflow), UV-collapsed face reporting `degenerate_uv_faces:[1]` and blocking `all_ok`, world-collinear face reporting `zero_world_area_faces:[1]` and blocking `all_ok`, and read-only state equality. At 16384 px it checks the 6 px-leg duplicate (18 px², center `[4096, 4096]`), the 6 px large wedge (18 px², center `[8186, 2048]`), the 32 px large wedge (512 px²), the `x = 0.5` point-contact control (0 overlap, `all_ok:true`), shared diagonal (0), both 1/512-pixel float32 slivers (about 12 px² each; 0 vs 1 center-hit pairs, centers `null` vs `[10240, 2048]`), a shared-edge same-side folded triangle pair (1 island, 1 pair, 0.03125 UV²), and a real `unwrap` plus `pack` of a connected 6×6 curved grid (1 island, 0 overlap pairs, `all_ok:true`).
4. METRIC `scale_length:0.01` scene: 2 m² world area, 0.5 UV area and absolute 256 px/m at 512 px doubling to 512 px/m at 1024 px, plus thresholds. At 8192 px, equal 0.25 m² islands at 8192 and 6 px/m give RMS `px_per_m` near 5792.62 with `density_rms_ok:true` and `density_min_island_ok:false` at a 1000 px/m threshold; a 65-island mesh with 64 dense islands and one 6 px/m island at index 64 reports `truncated:true`, 64 items, `islands.min_px_per_m` near 6, and fails the 1000 px/m minimum-island check despite passing RMS.
5. Shared mesh copy-on-write for owner and non-owner identity, preservation of the other user's UVs/geometry/seams, unique IDs, and save/reopen.
6. 50 pre-write validation failure cases returning `ok:false changed:false` with zero scene change.
7. Forced throw after commit and an uncaught commit-phase operator failure both roll back fully; the same error caught by a caller proves commit throws instead of returning an `ok:false` envelope.

The UV suite is CPU-only and does not invoke Vulkan or ImageMagick, so it runs unchanged on Ubuntu CI with software Vulkan installed and needs no ImageMagick 6 `convert` workaround. Baking tests added later must use `convert` and software Vulkan as described above.
