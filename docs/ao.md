# Ambient occlusion baking

`bk bake` with `op: "ao"` runs `scripts/normal.js` to bake **self-occlusion of the target mesh only** with CPU Cycles ambient occlusion. It is not a high-to-low AO bake and accepts no `source_part`. It shares static-mesh, transform, shading, target-UV and unexpanded occupancy preflight with the normal operation.

## Usage

```sh
bk bake OUT --params '{
  "op":"ao",
  "part":"shell",
  "target_uv":"BakeUV",
  "resolution":1024,
  "margin_px":0,
  "encoding":"noncolor",
  "distance":1.0,
  "samples":16,
  "seed":7
}'
```

`bk bake OUT` publishes a new package directory containing `freeze/`, `ao.png` and `bake.json` (`bk.bake/1`). `OUT` must not already exist. `--params` accepts JSON, `@FILE` or `-`; `bk bake` supports the same `--branch NAME`, `--revision REV` and `--expect-sequence N` flags as `bk deliver`. The `output` key is forbidden in `bk bake` params because the package determines the output path; the direct `scripts/normal.js` contract accepts the same params plus a required `output` path under the script root.

| Parameter | Rules | Meaning |
| --- | --- | --- |
| `op` | Required, `"ao"` | Operation selector |
| `part` | Unique non-empty string `bk_id` on an active-scene MESH | Target part |
| `target_uv` | Existing UV layer name on the target | Destination UV layer |
| `resolution` | Integer `1..4096`, default `1024` | Square output resolution |
| `margin_px` | Integer `0..64`, default `0` | Final dilation margin and minimum target-UV border/island gap |
| `encoding` | Only `"noncolor"` | Raw linear non-color output |
| `distance` | Required finite number in `(0,1000]`, metres | Ambient-occlusion distance |
| `samples` | Required integer `1..256` | Cycles samples |
| `seed` | Required integer `0..2147483647` | Fixed Cycles seed |

Unknown keys, `source_part` and out-of-range values are rejected before any scene write. In a `METRIC` scene, positive `scale_length` converts `distance` from metres to world Blender units; other unit systems use factor `1`. AO distance is world-space and is not divided by target object/parent scale.

## Occlusion isolation and output

- The target must be an unmodified static flat-shaded mesh with a finite, uniform, positive, non-sheared transform through its parent chain. Modifiers, shape keys, smooth/sharp/custom normals, degenerate geometry and invalid/overlapping/margin-failing UVs are rejected before baking. Target coverage is checked with an unexpanded `margin: 0` EMIT occupancy pass; occupancy alpha is never used as AO value evidence.
- Only a temporary copy of the evaluated target mesh is visible to render rays. The original target, all unrelated scene objects and any helper objects are hidden during occupancy and AO bakes, and the script verifies the visible render list is exactly the temporary target (`OCCLUDER_ISOLATION_FAILED` otherwise). Original visibility, selection, active object, mode, engine, Cycles samples/seed/adaptive/denoise settings, world and history are restored. If the scene has no world, a temporary neutral world is created and removed; an existing world's AO distance/factor is saved, restored and baked with `ao_factor: 1.0`.
- Cycles uses CPU, adaptive sampling off, denoising off and animated seed off, with the requested `samples` and `seed`. Baked AO is clamped to `[0,1]` and written as an 8-bit non-color RGBA PNG with no sRGB transfer: the linear value is replicated to R/G/B (`round(255 * value)`) and alpha is opaque `255`. Pixels outside strict interior centers and occupied coverage are opaque white; strict interior centers keep their checked linear values even when final bake alpha is `<= 0.5`.
- The script verifies every strict-interior pixel center for finite values in `[0,1]`, equal R/G/B within `0.0005` and a valid encoding (`AO_NUMERIC_MISMATCH` before save). `bake.json` binds the freeze/output digests and records the script result with package-relative paths; the CLI independently verifies the decoded PNG before publishing. The script itself does not decode the saved PNG.
- Reproducibility is evaluated with `linear_tolerance: 0.004` and `byte_tolerance: 1`; the same scene, options, samples and seed reproduce AO values within that tolerance.

## Limitations and failures

- Flat-shaded static target self-occlusion only: no high-to-low AO, smooth/sharp/split-normal targets, explicit occluder sets beyond the target, thickness, denoising, adaptive sampling or GPU baking.
- AO is local ambient occlusion from the target's own geometry, capped by the requested world distance; unrelated or hidden neighbors do not contribute occluders. It is not a full global-illumination simulation.
- One target part per bake; the script never saves the `.blend`, packs images or modifies original objects/materials. Common failures include option/preflight errors, target/mesh/transform/shading failures, UV/coverage failures, `OCCLUDER_ISOLATION_FAILED`, `AO_NUMERIC_MISMATCH` and output path failures.
- CPU Cycles is the tested path; GPU baking was not tested. Run `BK_BA=/path/to/ba bash tests/ao.sh` for the direct-script regression suite.
