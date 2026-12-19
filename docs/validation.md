# Validation and isolated repair previews

`scripts/validation.js` provides read-only scene validation and isolated repair previews for Baku 0.7.5, plus a separate print wall-thickness measurement entry that operates on an actual binary millimeter Z-up STL file. It is Psychoscript run through `ba script.run` (or the `ba script FILE` alias) and uses no imports or network access.

The Baku Kit Rust delivery layer owns policy, package binding, artifact selection and publication gating. This script emits measurements and check records in the `bk.checks/1` shape, but it deliberately does not invent `evidence.binding`. Rust must attach its internal binding for the exact freeze and staged artifacts and pass the records through its gate. Standalone script output is not publication authorization.

Wall thickness is a deterministic sampled screening measurement, never a proof of a global continuous minimum. Coverage `1.0` means every original triangle received at least one valid measurement; it does not shrink the unmeasured set or prove that every point between samples clears the threshold.

## Invocation

Use `bk validate` for all scene checks or name one check and supply a JSON object. For example, screen a part with ID `shell` against a 2 mm minimum:

```sh
bk --json validate
bk --json validate wall_thickness '{"part":"shell","threshold_m":0.002}'
```

Read `data.passed` and the individual `data.checks` in a successful response. `ok` indicates that the command ran, not that the model passed. These queries and `preview_repair` leave history unchanged.

To run the underlying script directly, use a running session on Baku 0.7.5:

```sh
BK_BA=/path/to/ba
RT=$(mktemp -d "${TMPDIR:-/tmp}/bkval.XXXXXX")
"$BK_BA" --runtime-dir "$RT" --session val session.reset --width 64 --height 64
"$BK_BA" --runtime-dir "$RT" --session val script.run \
  --path scripts/validation.js --params '{"op":"validate"}'
```

The independent print STL entry reads only the staged file through `fs`. Point `--root` at the staging directory and pass a path that is relative or absolute inside it:

```sh
"$BK_BA" --runtime-dir "$RT" --session print-stl session.reset --width 64 --height 64
SHA=$(sha256sum /staging/print/asset.stl | awk '{print $1}')
"$BK_BA" --runtime-dir "$RT" --session print-stl script.run \
  --root /staging --path scripts/validation.js \
  --params "{\"op\":\"print_wall_thickness\",\"path\":\"print/asset.stl\",\"sha256\":\"$SHA\"}"
```

Run `print_wall_thickness` in a fresh isolated runtime session. It never reads or writes scene data, selection, history or viewer state. `ba script FILE --root DIR --params JSON` is the positional CLI alias for the same call.

## Units and target identity

Scene coordinates, distances, thresholds and locations are world metres. In a `METRIC` scene with positive `scale_length`, raw geometry and transforms are multiplied once by `scale_length`; length, area and volume follow that single scale. `spatial.clearance` already reports physical distances in millimetres while its closest-point coordinates are scene units, so gap millimetres are not multiplied by `scale_length` again and points are converted once. Non-`METRIC` unit settings are reported in the evidence (`unit_system`, `scale`, `scale_source`, `scale_known`) and produce an unverified-scale warning where relevant instead of being silently claimed as metric print units.

`part` and `against` are unique non-empty string `bk_id` values on MESH parts (naming and transforms also accept EMPTY ancestor part objects, and `preview_repair.assign_id` accepts either). Numeric or boolean ids never match. Missing ids return `TARGET_NOT_FOUND`, duplicate string ids return `DUPLICATE_TARGET_ID`, non-string or empty ids return `INVALID_PART`, and non-MESH geometry targets return `TARGET_NOT_MESH`.

`print_wall_thickness` reads binary STL coordinates in millimetres with Z up. The STL parser requires an exact `84 + 50 * triangle_count` byte length and rejects ASCII, truncated or malformed files with `INVALID_STL`.

## Parameters

All operations use `{op, part?, ...options}`. Unknown operation keys return `INVALID_PARAMS`, unknown ops return `INVALID_OP`, and invalid values return `INVALID_OPTION`.

| `op` | Options | Behavior |
| --- | --- | --- |
| `intersections` | `part?`, `against?`, `ignore_same_hierarchy?`, `max_pairs?` (default 4096), `contact_mm?` (0.5), `near_gap_mm?` (5) | Reports intersecting part pairs. Touching and coplanar contact are classified separately, not as intersections. |
| `clearance` | Same as `intersections`, plus `min_gap_m?` (0), `tolerance_m?` (1e-7) | Measures pair clearance in metres. Touching at `min_gap_m: 0` passes with a warning; `min_gap_m > 0` makes contact and smaller gaps violations. Negative signed distance is an intersection. |
| `wall_thickness` | `part?`, `threshold_m?` (0.001), `coverage_required?` (1.0), `tolerance_m?` (1e-7) | Read-only scene wall-thickness screening per MESH part. |
| `symmetry` | `part?`, `axis?` (`x`, `y` or `z`, default `x`), `offset_m?` (0), `tolerance_m?` (0.001) | Mirrors every vertex across the plane and checks for a counterpart within tolerance per part. |
| `missing_textures` | `part?` | Scans material and world node trees for `TEX_IMAGE` nodes and missing or unreadable image data. |
| `naming` | `part?` | Checks part object and datablock `bk_id` presence, type, uniqueness and warnings. |
| `transforms` | `part?`, `tolerance?` (1e-4) | Checks evaluated world matrices for finite, non-singular transforms; reflection, non-uniform scale and shear are warnings. |
| `budgets` | `part?`, `profile?` (default `web`), `package_bytes?`, `max_triangles?`, `max_texture_px?`, `max_bytes?` | Compares scene triangle counts and referenced texture dimensions, plus package bytes when supplied, against project-default profiles. |
| `validate` | `part?`, `rules?` (default all 8 scene rules), `profile?`, `package_bytes?` | Runs selected scene rules in deterministic order and aggregates records, coverage, missing, skipped and warnings. |
| `preview_repair` | `part`, `repair` | Isolated read-only proposal. `repair` is `{kind:"translate", translate:[dx,dy,dz]}`, `{kind:"assign_id", new_id:"..."}` or `{kind:"remove"}`. |
| `print_wall_thickness` | `path`, `sha256?`, `threshold_mm?` (1), `coverage_required?` (1.0), `tolerance_mm?` (1e-4) | Independent STL wall-thickness screening. |

`against` requires `part`; it narrows the comparison to one pair. `ignore_same_hierarchy` is passed through to Baku overlap queries. `max_pairs` caps checked pairs and reports the cap in `skipped` with coverage below 1.

## Response envelope and check records

A completed measurement returns `ok: true` even when a rule is `fail` or `skipped`; `passed` is true only when every selected check has `status: "pass"`. Argument, target and file errors return `ok: false`, `read_only: true`, `changed: false` and a structured `error` with `code`, `message`, `hint` and optional `details`.

```json
{
  "schema": "baku-kit/validation/1",
  "check_schema": "bk.checks/1",
  "ok": true,
  "op": "clearance",
  "read_only": true,
  "changed": false,
  "rule": "validation.clearance",
  "scope": {"unit_system": "METRIC", "scale": 0.01, "scale_source": "metric_scale_length", "scale_known": true},
  "units": "meters",
  "checks": [
    {
      "stage": "validation",
      "rule": "validation.clearance",
      "part": null,
      "location": {"space": "world_m", "closest_a_m": [0.02, 0.03, 0], "closest_b_m": [0.022, 0.03, 0], "midpoint_m": [0.021, 0.03, 0]},
      "measured": 0.002,
      "unit": "m",
      "threshold": 0,
      "evidence": {"rule": "validation.clearance", "pairs_total": 1, "pairs_checked": 1, "coverage_ratio": 1, "missing": [], "skipped": [], "warnings": []},
      "status": "pass",
      "severity": "required",
      "message": "clearance met"
    }
  ],
  "result": {},
  "coverage": {"ratio": 1, "requirement_met": true, "sampled_triangles": null, "total_triangles": null},
  "missing": [],
  "skipped": [],
  "warnings": [],
  "passed": true
}
```

Each check record has `stage`, `rule`, `part`, `location`, `measured`, `unit`, `threshold`, `evidence`, `status`, `severity` and `message`. `status` is `pass`, `fail` or `skipped`. Primary rules use `severity: "required"`; warnings are distinguished in `evidence.findings` (`severity: "warning"`) and in top-level `warnings`. Missing measurements, skipped checks and warning entries are always represented as arrays, even when empty. Evidence is an object with more than one key so the Rust gate can attach `evidence.binding` and satisfy its evidence rules.

Rule names are:

- `validation.intersections`, stage `validation`
- `validation.clearance`, stage `validation`
- `validation.wall_thickness`, stage `validation`
- `validation.symmetry`, stage `validation`
- `validation.missing_textures`, stage `validation`
- `validation.naming`, stage `validation`
- `validation.transforms`, stage `validation`
- `validation.budgets`, stage `validation`
- `print.wall_thickness`, stage `print-stl`

## First sample rules: intersections, clearance and wall thickness

`intersections` and `clearance` combine Baku `spatial.clearance` pair queries with `scene.overlaps exact`. Clearance is authoritative for penetration depth and contact classification. `scene.overlaps exact` does not count mere touching or coplanarity, so an overlapping pair with aligned coplanar sides is still caught by negative signed clearance distance. Coverage is `pairs_checked / pairs_total`. Findings carry pair ids and names, exact overlap data, world-metre closest points and a location midpoint. World points are converted once by the scene scale factor; `gap_mm` is already physical millimetres.

Scene `wall_thickness` evaluates every MESH part (or the selected part), triangulates evaluated geometry, transforms to world metres and casts deterministic inward rays from each triangle. For every triangle it samples:

1. centroid, near-vertex interior points and near-edge points at 25%, 50% and 75% along each edge with a small inward inset;
2. an interior grid whose initial resolution follows triangle edge length and threshold (up to 4 divisions);
3. adaptive refinement to 8 divisions when sampled thickness range indicates steep variation.

Each ray starts slightly inside the source face, excludes the source triangle, and accepts the nearest exit face whose normal opposes the ray direction within `direction_tolerance`. Near-corner grazing hits below `grazing_edge_epsilon_m` are counted as unresolved rather than treated as valid wall thickness. The nearest invalid hit is not skipped in favor of a farther face across an air gap. Non-adjacent triangle pairs are screened for self-intersection. Topology records boundary, non-manifold and inconsistent edges plus signed volume orientation.

`total_triangles` is the original triangulated count for all selected parts. Degenerate triangles, no-hit triangles and triangles with no valid opposite face remain in the denominator and are listed in `missing` up to the sample limit with `missing_count` reporting the full count. `sampled_triangles` counts triangles with at least one valid ray hit; `coverage_ratio` is `sampled_triangles / total_triangles`. A required coverage of `1.0` is tested by integer equality `sampled_triangles === total_triangles`, and an empty set cannot pass. `min_sampled_wall_m` is the minimum sampled thickness, not a global lower bound, and `global_lower_bound` is explicitly `false`.

The rule passes only when coverage is met, the sampled minimum meets `threshold_m` (within `tolerance_m`), no triangle is degenerate or unmeasured, geometry is a closed outward manifold and self-intersection screening is clean. The evidence reports `min_sampled_wall_m`, `threshold_m`, `tolerance_m`, `coverage_ratio`, sampled/total/unresolved/degenerate/no-hit triangle counts, `valid_ray_ratio`, valid and unresolved ray counts, per-ray rejection counters, worst sample `thinnest` (point, normal, face index, hit triangle/point), per-part summaries and missing/skipped arrays. A triangle with at least one valid measurement may still report rejected corner rays through `valid_ray_ratio` and `unresolved_rays`; the triangle coverage gate remains the required measurement guarantee.

## Remaining scene rules

`symmetry` hashes evaluated world vertices on a grid at the requested tolerance and checks that every vertex has a mirrored counterpart across the selected axis plane. `measured` is the asymmetric vertex count, `location` points at the first asymmetric vertex, and coverage is checked vertices over total vertices. It checks vertex set symmetry, not face pairing or topology symmetry.

`missing_textures` walks material and world node trees, resolves each `TEX_IMAGE` node's image, records material, node, channel path, image path/source/packed state/size/colorspace, and maps material usage to part ids. Missing, unreadable, zero-size or empty-node images fail with locations by part, material, node and channel. When no image texture nodes exist the check is `skipped` with `no_image_texture_nodes`. Missing unreferenced images are warnings, not failures.

`naming` requires every MESH part and EMPTY ancestor to have a non-empty unique string `bk_id`; missing, non-string, whitespace-only and duplicate ids are errors, including duplicate mesh, material and collection `bk_id` values. Surrounding whitespace and auto-suffixed object names such as `.001` are warnings. Findings include object names, ids, types and world-metre locations.

`transforms` checks evaluated world matrices. Non-finite matrices and zero-scale or singular transforms are errors; negative determinant, non-uniform scale and shear are warnings. Clean matrices with warnings still pass, and `measured` is the error count with warnings listed separately.

`budgets` uses Baku Kit project-default profiles, not industry standards:

| Profile | Triangle cap | Max texture edge | Package byte cap | Additional checks |
| --- | --- | --- | --- | --- |
| `mobile` | 50,000 | 2,048 px | 10 MiB | None |
| `web` | 100,000 | 2,048 px | 20 MiB | None |
| `game` | 200,000 | 4,096 px | None | LOD and collision requirements are skipped in scene context |
| `print` | None | None | None | Requires STL millimeter/Z-up and sampled wall thickness on the staged STL |
| `film` | None | None | None | Fresh reopen and edit probe are skipped; missing dependencies are checked |
| `product` | None | None | None | Material fidelity and fixed closeups are skipped |

Triangle counts come from evaluated MESH geometry; texture edge pixels come from referenced material and world images. `package_bytes` must be passed by the caller for the file-size subcheck. A missing `package_bytes`, game LOD/collision, print artifacts or film/product verification reason is reported in `skipped` and cannot satisfy a required gate. Byte, triangle and texture overages fail. `measured` and `threshold` for this rule are composite objects (`triangles`, `max_texture_px`, `package_bytes`; corresponding caps) with unit `mixed`.

## Isolated repair previews

`preview_repair` never mutates the live scene, history, selection, viewer or presets. It returns `isolated: true`, `applied_to_live: false`, `changed: false`, `read_only: true` and warnings/missing/skipped arrays.

- `translate` previews moving one MESH part by `[dx, dy, dz]` world metres. It computes before/after world bounds and conservative world AABB relations to other evaluated MESH parts. It warns that AABB relations are not an exact mesh clearance or intersection recomputation and clearly labels `exact: false`.
- `assign_id` previews assigning one object's `bk_id` and reports object-level conflicts across active scene objects. The live object is not renamed.
- `remove` measures target pair clearances and before/after scene bounds/pair counts as if the target were omitted. Remaining rules are not recomputed and are reported as skipped.

## Print STL wall-thickness entry

`print_wall_thickness` is intentionally independent from scene checks. It reads the staged binary STL bytes with `fs.read_bytes` under `--root`, rejects a supplied `sha256` mismatch with `STL_SHA256_MISMATCH`, computes the actual SHA-256 itself and records it as `stl_sha256` (plus `stl_bytes`). A missing file returns `STL_READ_FAILED`; malformed bytes return `INVALID_STL`. No external check report is accepted.

The binary STL is millimeter Z-up. Every original triangle stays in `total_triangles`. Deterministic sampling uses the same near-vertex, near-edge, edge-length grid and thickness-variation refinement strategy as scene wall thickness, with fixed `seed: 0` and `deterministic: true`. Degenerate triangles, missed rays, near-corner grazing rays, ambiguous direction hits and triangles with no valid opposing face remain in the denominator and in `unresolved` counters. Coverage `1.0` uses integer equality `sampled_triangles === total_triangles`; an empty triangle set fails. Degenerate triangles fail immediately; open boundaries, non-manifold or inconsistent edges, inward orientation, self-intersections, missing valid triangles and thresholds below `threshold_mm` all prevent `pass`. A clean mesh with some rejected corner rays still passes when every triangle has at least one valid opposite-face measurement, the threshold is met and topology/self-intersection checks are clean; `valid_ray_ratio` and `unresolved_rays` expose those rejected rays.

Evidence includes:

- `min_sampled_wall_mm`, `threshold_mm` (default 1), `threshold_met`, `coverage_ratio`, `coverage_required` (default 1.0), `coverage_requirement_met`
- `sampled_triangles`, `total_triangles`, `unresolved_triangles`, `degenerate_triangles`, `no_hit_triangles`, `missing_count`
- `valid_ray_ratio`, `valid_rays`, `rays_cast`, `unresolved_rays`, `missed_rays`, `opposite_face_rejected_rays`, `ambiguous_direction_rays`, `self_hit_rays`, `grazing_edge_rays`, `grazing_edge_epsilon_mm`
- `method` (`deterministic_near_edge_adaptive_grid_inward_ray_v1`), `deterministic`, `seed`, `tolerance_mm`, `tolerance`, `origin_epsilon_mm`, `direction_tolerance`, `ray_tie_tolerance_mm`
- `stl_sha256`, `stl_bytes`, `stl_path`, `input_sha256_match`, `format`, `units`, `axes`
- `thinnest` with `triangle_index`, `face_index` (0-based), `face_number` (1-based), `sample_index`, `point_mm`, `normal`, `hit_triangle_index`, `hit_point_mm`, `barycentric`, `sample_kind`, `thickness_mm`, plus flat `thinnest_point_mm`, `thinnest_normal`, `thinnest_face_index`, `thinnest_face_number`
- `missing` (capped triangle examples) and full `missing_count`, `skipped`, `warnings`, `unresolved` object, topology/volume/orientation fields, `self_intersections`, `self_intersection_samples`, `global_lower_bound: false` and `interpretation`

The check record uses stage `print-stl`, rule `print.wall_thickness`, `part: null`, `measured` in millimetres, `unit: "mm"`, `threshold: threshold_mm`, and `location.space: "stl_mm_zup"` for the thinnest sample. Face indices are zero-based and `face_number` is one-based.

Verified control fixtures include the 8 x 8 mm wedge (`z = 0.4 + 0.3x`, each face split into two triangles) that would report 1.2 mm from centroids only: near-edge sampling finds the 0.40002 mm thin edge on the first bottom triangle with full 12/12 triangle coverage and nonzero unresolved corner rays. Constant plates and wedges at 0.99, 1.00 and 1.01 mm fail, pass and pass respectively with the 1 mm default threshold. Retriangulated subdivisions still cover 48/48 triangles and find 0.40002 mm. A local pocket floor at 0.5 mm is found at its pocket location; open faces, degenerate triangles, empty files, flipped orientation, self-intersecting shells and truncated files fail; a 0.5 mm air gap between 2 mm walls passes with 2 mm sampled wall thickness.

## Rust gate integration and known limits

The Rust delivery layer must add the applicable validation and `print.wall_thickness` rules to its policy plan, attach the exact internal package binding to every check evidence record, verify the staged STL SHA-256 equals `stl_sha256` and re-check output digests before publication. The existing `evaluate_checks` gate also needs profile plans that validate stage, role, LOD, units and scope; this script only supplies measurements and records.

Current limits, reported rather than hidden:

- Scene wall thickness screens evaluated MESH geometry by deterministic sampled rays; it is not a continuous CAD, medial-axis or manufacturing proof. Fine local thin points can exist between samples.
- Print wall thickness requires the final staged binary STL. Scene checks do not substitute for `print_wall_thickness` and `budgets` marks print artifact requirements as skipped.
- `symmetry` checks vertex counterparts only; it does not verify mirrored triangulation, normals or face topology.
- `missing_textures` covers material/world image texture nodes and unreadable image data. Linked libraries, UDIM sets, sequences, unsaved pixel buffers and dependency byte freezing are owned by the Rust freeze pipeline.
- `budgets` measures triangles and referenced texture edge pixels; package bytes require `package_bytes` from the caller. Game LOD/collision generation and verification, film fresh-runtime reopen/edit probes, and product closeups are not performed here and remain `skipped`.
- `preview_repair` translate uses conservative world AABB relations; exact collision/clearance recomputation, full naming datablock conflict analysis in assign-id preview, and full post-removal rule reruns are not performed. No repair is applied to the live scene.
- No UV, baking, material fidelity or render comparison rules are implemented in this script.

## Regression test

Run against the pinned Baku 0.7.5 runtime:

```sh
BK_BA=/path/to/ba bash tests/validation.sh
```

The suite requires `ba` 0.7.5, `python3`, `jq` and `sha256sum`. Fixtures are generated with Python standard library only (binary STL and PNG), so it needs no GPU, Vulkan device or ImageMagick, and is compatible with Ubuntu CI and ImageMagick 6/7 environments. Set `VALIDATION_KEEP=1` to keep the temporary work directory.
