# Tangent-space normal and high-to-low projection first sample

`scripts/normal.js` is one Baku Psychoscript program for Baku 0.7.5. It bakes a tangent-space normal map from a bound high-poly source (`source_part`) onto a low-poly target (`part`) using CPU Cycles selected-to-active baking, after the same static-evaluated target UV and unexpanded occupancy preflight used by `scripts/basecolor.js`.

The Rust CLI is not wired on this branch; the coordinator owns Rust freezing, digests, final PNG review and CLI integration. Invoke the script directly:

```sh
ba --session normal --root /path/to/delivery script.run --path scripts/normal.js \
  --params '{"op":"normal","part":"fixture/normal-low","source_part":"fixture/normal-high","target_uv":"BakeUV","resolution":128,"margin_px":2,"output":"/path/to/delivery/out/normal.png","cage_extrusion":1.2,"max_ray_distance":1.2}'
```

`--root` must cover the new output path and its existing parent directory so every output path check can use `fs.stat`. Baking runs only on the delivery copy; the script never saves the `.blend`, packs images or modifies source/target meshes. The output is a new external PNG.

## Contract

The params object is:

```json
{"op":"normal","part":"<unique string bk_id>","source_part":"<unique string bk_id>","target_uv":"<UV layer>","output":"<new .png>","resolution":1024,"margin_px":0,"encoding":"noncolor","green_channel":"pos_y","cage_extrusion":0.1,"max_ray_distance":0.1}
```

- `op` must be `normal`. `part` and `source_part` are distinct nonempty string `bk_id` values on active-scene `MESH` objects. Missing, duplicate or non-mesh ids return `TARGET_*`/`SOURCE_*` errors; the same object returns `SOURCE_IS_TARGET`.
- `target_uv` is an existing target UV layer name. `resolution` is an integer in `1..4096`. `margin_px` is an integer in `0..64`; it is both the Cycles final dilation margin and the minimum required target-UV border/island margin.
- `output` must end in `.png`. `encoding` only accepts `noncolor`; `green_channel` only accepts `pos_y` (OpenGL/`+Y`, default) or `neg_y` (DirectX/`-Y`). Unknown options are rejected.
- `cage_extrusion` and `max_ray_distance` are required finite positive numbers in `(0,1000]`. This first sample binds an implicit cage offset and an explicit inward ray range; zero/unlimited values and an explicit cage mesh object are not accepted yet.
- Preflight, shared occupancy/projection checks, normal numeric checks and output path checks before saving return `{ok:false, changed:false, error:{code, message, hint, details?}}` and do not create or overwrite the output PNG. A failure from `ba.image.save` itself propagates as a script error so Baku's atomic `script.run` rollback removes or restores any file touched by `image.save`.
- Success returns `{ok:true, changed:false, read_only:false, generator:"baku-kit/normal", schema:1, operation:"normal", params, units:"meters", axes:{up:"Z",width:"X",front:"-Y"}, part, source_part, mesh, report, derived}`. `changed:false` means the live scene selection, active object, render engine/Cycles settings and temporary datablocks are restored; external snapshot/reopen checks remain required.

## Shared static evaluation, UV and unexpanded occupancy

The shared preflight is deliberately channel-neutral; normal and projection acceptance are separate report sections.

- **Static evaluated meshes:** target and source are resolved from the scene and read through `evaluated_get(depsgraph).data`. Evaluated vertex/edge/loop/polygon counts must equal the accepted static base mesh; a mismatch returns `UNSUPPORTED_EVALUATED_GEOMETRY`. Both objects reject any modifier (`UNSUPPORTED_MODIFIER`, with `details.role` `target` or `source`) and any shape-key datablock (`UNSUPPORTED_SHAPE_KEYS`, regardless of weight). Shape-key state and block read exceptions are rejected with `reason` `shape_keys_read_failed` or `shape_key_blocks_read_failed` and `read_error`, never treated as zero shape keys.
- **Transforms:** target and source parent chains must have finite, uniform, positive-scale, non-sheared transforms; otherwise `UNSUPPORTED_TRANSFORM` with the measured chain.
- **Target UV:** all target faces are checked together for 3D degeneracy, UV degeneracy, `[0,1]` bounds, exact float32 positive-area overlap (sharing edges/vertices is allowed), border/island margin, empty islands/groups and positive-area pixel-cell coverage. The report is shaped like `docs/basecolor.md`: `report.target_uv` contains `geometry`, `overlap`, `out_of_bounds`, `margin`, `islands`, `coverage`, per-island/slot groups and their `verification_samples`. Per-group sampling reports `strict_center_range` (full strict-interior range, counted exactly, not the selection pool) separately from the bounded `candidate_pool` (up to 12 evenly spaced strict rows per triangle x up to 5 x positions per row, at most 60 points/triangle, deduplicated; not all strict centers).
- **Unexpanded occupancy:** an auxiliary CPU Cycles `EMIT` pass with `margin:0` into a temporary float `Non-Color` image measures shared target occupancy (`alpha > 0.5`). Every expected positive-area cell must hit; boundary-touch hits are reported separately; dilation from `margin_px` is never used for this check. The final normal bake's alpha is not used for occupancy: Baku normal bakes can write opaque alpha across the whole canvas even where target UV is absent. Occupancy proves target coverage only, never source projection.

## Projection binding and independent ray audit

`report.projection` binds `target_part`, `source_part`, `cage_extrusion` and `max_ray_distance`, and audits **every strict interior target pixel center** (not a sample) against evaluated source and neighbor geometry:

- Ray origin is `target_surface_point + interpolated_target_shading_normal * cage_extrusion`; direction is `-interpolated_target_shading_normal`; `max_ray_distance` is a positive distance from the origin. The target low mesh itself is excluded from source/neighbor hits. Every other active-scene mesh object (evaluated) is treated as a possible neighbor occluder.
- The nearest hit is classified as:
  - `valid_source_hit`: front-facing bound source (`dot(source_geometric_normal, ray_direction) < 0`),
  - `empty_ray`: no source or neighbor within the cage/range (including a missing source or too-short `max_ray_distance`),
  - `source_backface_hit`: nearest hit is behind the bound source face (`dot >= 0`),
  - `neighbor_wrong_hit`: nearest hit is another scene mesh object closer than the source.
- Counts are reported overall and per island/slot group, with capped examples per failure category. Any empty, backface or wrong-neighbor ray blocks before the normal bake with `PROJECTION_EMPTY_RAYS`, `PROJECTION_BACKFACE_HITS`, `PROJECTION_NEIGHBOR_HITS` or `PROJECTION_INVALID`. `error.details.projection.alpha_occupancy` and `alpha_evidence.used_for_source_hits:false` explicitly separate full target occupancy from source-hit proof; a missing/backface/occluded source can still produce full occupancy alpha and a neutral or source normal, so target alpha is never accepted as source-hit evidence.

## Tangent basis, Non-Color output and normal verification

`report.normal` records the exact convention used and sent to Baku:

- **Space and flags:** `normal_space:"TANGENT"`; Baku receives `normal_space:"TANGENT"`, `normal_r:"POS_X"`, `normal_g:"POS_Y"` for `green_channel:"pos_y"` or `normal_g:"NEG_Y"` for `neg_y`, and `normal_b:"POS_Z"`.
- **Tangent basis:** per target loop triangle, `N` is the normalized geometric target triangle normal; `T` is the target UV `dP/du` derivative projected into the triangle plane and normalized; `B = handedness * cross(N, T)` where `handedness = sign(dot(cross(N, T), dP/dv))`. The signed handedness and vectors are reported per verification sample. Ray axis uses the interpolated evaluated target corner shading normal; source shading normal uses the interpolated evaluated source corner shading normal at the hit (flat faces use their geometric normal).
- **Encoding:** raw 8-bit `Non-Color` RGBA with **no sRGB transfer**. `R = 0.5 + 0.5*dot(N_world, T)`, `B = 0.5 + 0.5*dot(N_world, N)`, and `G = 0.5 + 0.5*dot(N_world, B)` for `pos_y` or `G = 0.5 - 0.5*dot(N_world, B)` for `neg_y`. The saved PNG is opaque (`alpha 255`); pixels whose final bake alpha is not opaque are written as neutral `(0.5, 0.5, 1.0, 1.0)`. To decode: `dot components = 2*byte/255 - 1` (undo green sign for `neg_y`), then normalize. Raw bytes are `round(255 * encoded)`.
- **Internal numeric check:** every per-group `verification_samples` entry is independently reprojected, its tangent normal computed from the evaluated geometry and above basis, and compared against the pre-save float bake within `0.02` max channel error. Mismatches block with `NORMAL_NUMERIC_MISMATCH` and `details.normal_verification`. The script does not claim it decoded the saved PNG (`decoded_within_script:false`); external PNG decode remains required.
- **Output path:** preflight and post-bake checks reject existing files (`OUTPUT_EXISTS`), non-file paths (`OUTPUT_INVALID`) and paths/parents outside the script `fs` root (`OUTPUT_UNCHECKABLE`) before saving.

## Report and failure codes

`report` contains `static_evaluation`, `transform`, `modifiers`, `shape_keys`, `target_uv`, `source_geometry`, `projection` (binding, ray model, audit scope, counts, per-group counts, examples, alpha occupancy/evidence), `normal` (space, green convention, Baku flags, tangent basis, encoding, verification), `output` and `verification`. `derived` mirrors the projection/normal summary and bake/output records (`occupancy_bake_type:"EMIT"`, operator results, target/occupancy images, cage/range, `alpha_not_used_for_source_hits:true`). `checks.all_ok` covers shared UV/occupancy checks plus `projection_passed` and `normal_numeric_passed`; external decode and reopen remain coordinator checks.

| Code | Meaning |
| --- | --- |
| `INVALID_PARAMS` / `INVALID_OPTION` / `UNSUPPORTED_OPERATION` | Bad params, option type/range, unknown keys or op. |
| `TARGET_*` / `SOURCE_*` / `SOURCE_IS_TARGET` | Binding resolution failure or same target/source object. |
| `EMPTY_MESH` | Target or source has no faces/loops. |
| `UNSUPPORTED_MODIFIER` / `UNSUPPORTED_SHAPE_KEYS` / `UNSUPPORTED_TRANSFORM` | Static mesh/transform rejection on target or source. |
| `UNSUPPORTED_EVALUATED_GEOMETRY` | Evaluated topology differs from the accepted static base mesh. |
| `UV_LAYER_NOT_FOUND` / `INVALID_UV` / `GEOMETRY_DEGENERATE` / `UV_DEGENERATE` / `UV_OUT_OF_BOUNDS` / `UV_OVERLAP` / `UV_MARGIN_TOO_SMALL` / `UV_EMPTY_ISLAND` / `UV_CHECK_INCOMPLETE` | Shared target UV/geometry failures. |
| `SOURCE_GEOMETRY_DEGENERATE` | Bound source has a degenerate evaluated loop triangle. |
| `BAKE_FAILED` / `BAKE_COVERAGE_FAILED` | Cycles CPU occupancy/normal bake failed or occupancy disagrees with exact coverage. |
| `PROJECTION_EMPTY_RAYS` / `PROJECTION_BACKFACE_HITS` / `PROJECTION_NEIGHBOR_HITS` / `PROJECTION_INVALID` | Independent source projection audit categories; details include full counts and alpha occupancy evidence. |
| `NORMAL_NUMERIC_MISMATCH` | Pre-save baked tangent normals disagree with independently ray-derived normals at verification samples. |
| `OUTPUT_UNCHECKABLE` / `OUTPUT_EXISTS` / `OUTPUT_INVALID` | Output path checks before writing. |

## Tests and scope

Run `bash tests/normal.sh` with Baku 0.7.5 (`BK_BA` or `ba` on `PATH`), `python3`, `jq` and ImageMagick 6-compatible `convert` (Ubuntu CI software Vulkan is fine; baking uses CPU Cycles). Set `NORMAL_KEEP=1` to keep outputs.

1. Valid delivery fixture: a three-quad low target with normal UV (`T=+X,B=+Y`), 90-degree rotated UV island (`T=+Y,B=+X`) and mirrored-U island (`T=-X,B=+Y`) under three slanted convex ridge source quads (world normals `(-0.4,0,1)`, `(-0.25,-0.3,1)`, `(-0.3,0.25,1)`). The script checks static evaluated counts, UV/island/group coverage, unexpanded EMIT occupancy, all 8568 strict-center source hits valid and normal numeric samples. The saved PNGs are moved and decoded independently with `convert` as raw RGBA: every one of the 8568 strict island pixels must decode to the independently computed world direction (normal, rotated and mirrored bases) within 2 degrees and match raw encoded bytes, proving no sRGB transfer and that red/green signs change for mirror/rotation. Both `pos_y` and `neg_y` outputs are checked (green flips only, decoded direction remains the same); far background stays neutral `(128,128,255,255)`.
2. Projection failure controls on the delivery copy: half-missing source and too-short `max_ray_distance` return `PROJECTION_EMPTY_RAYS`; flipped source returns `PROJECTION_BACKFACE_HITS`; closer neighbor plane returns `PROJECTION_NEIGHBOR_HITS` naming `fixture/neigh-block`. Each failure reports full unexpanded occupancy alpha and `used_for_source_hits:false`, proving full target alpha does not substitute for source hits; outputs are never created.
3. Shared static/UV and option controls: shape keys on target and source, source modifier, overlapping target UV, zero cage/range options and existing sentinel output path all fail with `ok:false changed:false` and leave sentinel/output directory unchanged.
4. Reopen/isolation: live scene snapshot before/after and reopened delivery copy show no temporary `BK_*` objects/materials/meshes/images, no packed images, and source/delivery `.blend` SHA-256 hashes remain unchanged; output PNGs are external only.

Scope: tangent-space normal and high-to-low normal projection only, using static evaluated open-mesh geometry, flat or smooth shading, implicit cage offset + explicit ray range, and external 8-bit Non-Color RGBA PNG. Explicit cage mesh objects, UV-less tangents/custom normal maps, baked AO, base-color high-to-low, thickness, CLI wiring and publication approval are deferred. The first sample audits every strict interior target pixel center; boundary-touch cells are included in occupancy coverage and remain governed by external PNG sampling limits. AO will reuse the shared static/UV/occupancy layer and projection audit structure while keeping its own channel checks and report section.
