# Static self-baked ambient occlusion first sample

`scripts/normal.js` is the Baku 0.7.5 Psychoscript program that hosts both the tangent-space normal operation (`op:"normal"`) and this static self-baked ambient occlusion sample (`op:"ao"`). AO reuses the existing static-evaluated mesh, transform, shading, target UV, unexpanded occupancy and output-path preflight from the normal sample instead of adding a third large UV check copy; no shared script module, Rust code or CLI wiring is changed here.

The operation bakes **self-occlusion of the target mesh only** with CPU Cycles `bake({type:"AO"})`. It is not a high-to-low AO bake and accepts no `source_part`.

```sh
ba --session ao --root /path/to/delivery script.run --path scripts/normal.js \
  --params '{"op":"ao","part":"fixture/ao-low","target_uv":"BakeUV","resolution":128,"margin_px":0,"output":"/path/to/delivery/out/ao.png","encoding":"noncolor","distance":1.0,"samples":16,"seed":7}'
```

Baking runs only on the delivery copy; the script never saves the `.blend`, packs images, or changes the original target, source meshes, unrelated neighbor meshes or their visibility state.

## Contract

The params object for `op:"ao"` is:

```json
{"op":"ao","part":"<unique string bk_id>","target_uv":"<UV layer>","output":"<new .png>","resolution":1024,"margin_px":0,"encoding":"noncolor","distance":1.0,"samples":16,"seed":7}
```

- `op` must be `ao`. `part` is a unique nonempty string `bk_id` on an active-scene `MESH` object. `target_uv` names an existing target UV layer. `resolution` is an integer in `1..4096`; `margin_px` is an integer in `0..64`. `output` must be a new `.png` path under the script `fs` root; existing outputs and uncheckable paths fail before baking.
- `encoding` only accepts `noncolor` (raw linear Non-Color values). `distance` is required: a finite positive **metre length** in `(0,1000]`. Following `scripts/glb.js` and `scripts/inspect.js`, `METRIC` `scale_length` is metres per Blender unit (BU): Cycles receives `distance_world_bu = distance_m / scene_meters_per_bu` (other unit systems use factor 1). AO distance is world-space and is never divided by target object/parent scale. `samples` is required and is an integer in `1..256`; `seed` is required and an integer in `0..2147483647`. Unknown options and `source_part` are rejected.
- Preflight, shared target-UV/coverage checks, validation and option failures return `{ok:false, changed:false, error:{code,message,hint,details?}}` without creating or overwriting the output. A failure from `ba.image.save` propagates as a script error so Baku's atomic `script.run` rollback removes or restores any file touched by the save.
- Success returns `{ok:true, changed:false, read_only:false, generator:"baku-kit/ao", schema:1, operation:"ao", params, units:"meters", axes:{up:"Z",width:"X",front:"-Y"}, part, mesh, report, derived}`. It does not return `source_part`.

## Shared target preflight

AO shares these existing checks from `scripts/normal.js`:

- Static evaluated target resolution; empty meshes, any modifiers (`UNSUPPORTED_MODIFIER`), any shape keys (`UNSUPPORTED_SHAPE_KEYS`) and unsupported smooth/sharp/custom shading (`UNSUPPORTED_SHADING`) are rejected. The first AO sample supports flat-shaded static targets only.
- Uniform, positive, finite, non-sheared target/parent transforms (`UNSUPPORTED_TRANSFORM`).
- Exact target UV geometry/degeneracy/overlap/`[0,1]` bounds/margin/empty-island validation and float32 pixel-cell coverage. Reports preserve strict-interior, boundary-hit and actual-occupancy counts (`report.target_uv.coverage` and `report.ao.occupancy`).
- Unexpanded margin-0 CPU Cycles `EMIT` occupancy verifies target coverage only. **Occupancy alpha is never used as AO value evidence** (`report.ao.occupancy.used_for_ao_values:false`, `alpha_evidence.used_for_ao_values:false`).

## Occluder isolation and world-space settings

- Only a temporary copy of the evaluated target mesh (`BK_AoTargetTemp`) is visible in Cycles render rays. The original target, temporary source-like copies and every unrelated scene object are hidden (`hide_render=true`, `hide_viewport=true`) during the occupancy and AO bakes. The script verifies that the visible render-object list is exactly the temporary target copy; failure returns `OCCLUDER_ISOLATION_FAILED`. Original visibility/hide flags, selection, active object, mode, engine, device, Cycles samples/seed/adaptive/denoise/animated-seed settings, world and world AO distance/factor are restored in `finally`.
- If the scene has no world, a temporary `Non-Color`-neutral world is created for the bake and removed afterward; an existing world's `light_settings.distance` and `ao_factor` are saved and restored. `ao_factor` is fixed to `1.0`.
- Cycles is set to `CYCLES`/`CPU`, `use_adaptive_sampling=false`, `use_denoising=false`, `use_animated_seed=false`, `samples` and `seed` from params. The AO operator receives `type:"AO"`, `margin:0` for the unexpanded verification pass, then `margin:margin_px` only if dilation is requested. `world.light_settings.distance` receives `distance_world_bu = distance_m / scene_meters_per_bu`, so a metre input in a `METRIC scale_length=0.01` scene becomes 100x world BU and matches the same physical 1-BU scene. Equal world geometry at object scale 2x or parent scale 2x with the same world distance produces the same AO; scaling world geometry and distance together produces the same normalized result.
- `report.ao.occlusion_set` records `only_target_occludes:true`, `temporary_target_only:true`, `higher_low_source_used:false`, `unrelated_neighbors_used:false`, `visible_render_objects`, `baked_objects`, `selected_objects`, isolated object count/names and the isolation policy.

## Linear Non-Color output and AO verification

- **Encoding:** 8-bit `Non-Color` RGBA PNG with no sRGB transfer (`encoding:"noncolor"`, `transfer:"none"`). The baked float linear AO value is clamped to `[0,1]`, replicated to R/G/B (`round(255 * value)` bytes), alpha is opaque `255`, and pixels outside strict interior centers and outside occupied coverage are opaque white `(1.0,1.0,1.0)`. Strict interior centers always keep their checked linear value even if the final bake alpha is `<= 0.5`; the encoded buffer is rechecked before saving (`report.ao.encoding.strict_interior_priority`).
- **Full strict-center check:** `report.ao.verification` covers every strict interior target pixel center (not four verification points and not a sample): finite check, linear range `[0,1]` within `0.0005`, equal R/G/B channels within `0.0005`, mismatch count, and linear min/max/mean. Any mismatch fails with `AO_NUMERIC_MISMATCH` before save. `decoded_within_script` is always `false`.
- **Reproducibility:** `report.ao.reproducibility` records fixed `distance`, `samples`, `seed`, adaptive sampling off, denoising off, `linear_tolerance:0.004` and `byte_tolerance:1`. Same scene/params/samples/seed must reproduce decoded linear values within that tolerance; the regression suite runs the reference corner twice in one session and again after reopening the delivery copy.
- **Acceptance is external and region based:** the committed tests decode saved PNGs independently with ImageMagick 6 `convert` and check open-face, concave-corner, near/far cutoff, back-side direction, unrelated-neighbor isolation and same-shape scaling region statistics. Occupancy alpha, four-point samples and normal direction are not used as AO correctness evidence.

## Report and failure codes

`report` contains `static_evaluation`, `transform`, `modifiers`, `shape_keys`, `shading`, `target_effective_world_uniform_scale`, `target_uv`, `ao` (`mode`, `occlusion_set`, `scene_units` with system/scale_length/meters_per_bu, `distance_m`, `distance_world_bu`, `distance_units`, `sampling` including `ao_distance_m`/`ao_distance_world_bu`, `encoding` including `strict_interior_priority`, `reproducibility` including fixed distance metres/BU, `verification`, `occupancy`, `alpha_evidence`), `output` and `verification`. `derived` mirrors the target/AO summary plus bake records (`type:"AO"`, occupancy/operator results, target/occupancy image names, scene unit factor, distance metres/BU, samples/seed, occluder object, `occupancy_alpha_not_used_for_ao_values:true`) and external output metadata.

Shared codes include `INVALID_PARAMS` / `INVALID_OPTION`, `TARGET_*`, `EMPTY_MESH`, `UNSUPPORTED_MODIFIER` / `UNSUPPORTED_SHAPE_KEYS` / `UNSUPPORTED_TRANSFORM` / `UNSUPPORTED_SHADING`, `UV_*`, `GEOMETRY_DEGENERATE`, `BAKE_FAILED`, `BAKE_COVERAGE_FAILED`, `OUTPUT_UNCHECKABLE` / `OUTPUT_EXISTS` / `OUTPUT_INVALID`. AO-specific codes are `OCCLUDER_ISOLATION_FAILED` and `AO_NUMERIC_MISMATCH`.

## Tests and scope

Run `bash tests/ao.sh` with Baku 0.7.5 (`BK_BA` or `ba` on `PATH`), `python3`, `jq` and ImageMagick 6-compatible `convert`. CPU Cycles is used; Ubuntu software Vulkan is fine. Set `AO_KEEP=1` to keep outputs.

1. Open face plus a close unrelated ceiling neighbor (`ao/open`) and an open control: only the temporary target is visible; decoded strict region is unoccluded white/near-1.0, outside-UV background is opaque white, the initially hidden neighbor's hide flags survive restore, and a margin-2 run preserves the same strict count/coverage.
2. Concave corner (`ao/corner-ref`, floor+front-facing wall): external region statistics show floor near-wall mean < mid mean < far unoccluded mean, wall near floor darker than its upper region, and every strict center accounted for. Distance `0.5` is brighter near the wall than `1.0`. Same-shape world scaling (`object scale 2x + local half`, `parent scale 2x + local half`, and `world shape 2x + distance 2x`) produces byte-identical PNGs to the reference; `world shape 2x + distance 1x` is byte-identical to `1x shape + distance 0.5x`, proving world-distance semantics.
3. Near/far cutoff (`ao/ceiling`): floor under a same-target ceiling at `z=0.5` is occluded at `distance=1.0` and unoccluded at `distance=0.2`. Hemisphere direction (`ao/below`): a plane behind/below the floor within distance does not darken the front-faced floor.
4. Reproducibility/isolation: same params/samples/seed reproduces identical bytes; a reopened delivery copy reproduces the reference corner bytes; before/after and reopened snapshots show unchanged objects, materials, images, world AO settings, Cycles settings, selection/active object, hide flags, no `BK_*` residue and unchanged source/delivery SHA-256.
5. Pre-write failures return `ok:false changed:false` with no output changes for missing/zero distance, zero samples, negative seed, non-noncolor encoding, unknown option/`source_part`, missing target, smooth shading, shape keys, modifier, overlapping UV, existing output sentinel and output outside the `fs` root.
6. METRIC `scale_length=0.01` scene: `ao/ceiling` with `distance:0.01` m converts to 1 world BU and produces the exact same PNG bytes as the unit-1 `distance:1` reference. Parent scale 2 with local half geometry at `distance:0.01` m and parent scale 2 with full local geometry at `distance:0.02` m both convert to world BU distances matching the reference corner PNG bytes. A `scale_length=0.1` scene also matches the reference with object scale 1 at `distance:0.1` m and object scale 10 at `distance:1.0` m (the two physical-scale rows from artifact v17). Reports expose `meters_per_bu`, metres, world BU, and unchanged unit settings/scene state.

Scope: flat-shaded static target self-baked AO only, linear Non-Color 8-bit external PNG, fixed world distance/samples/seed with CPU Cycles self-occlusion. High-to-low AO, smooth/split-normal target AO, explicit occluder sets beyond the target, thickness, denoising/adaptive sampling, Rust code and shared CLI wiring remain deferred or out of scope for this first sample.
