# Base-color baking

`bk bake` with `op: "basecolor"` runs `scripts/basecolor.js` on an isolated copy of the selected scene and bakes the target's active Principled Base Color through a temporary strength-1 Emission shader on CPU Cycles. It does not rebuild or save the live material graph, pack images or modify source textures.

## Usage

```sh
bk bake OUT --params '{
  "op":"basecolor",
  "part":"shell",
  "target_uv":"BakeUV",
  "resolution":1024,
  "margin_px":0,
  "encoding":"srgb",
  "out_of_range":"clamp"
}'
```

`bk bake OUT` publishes a new package directory containing `freeze/`, `basecolor.png` and `bake.json` (`bk.bake/1`). `OUT` must not already exist. `--params` accepts JSON, `@FILE` or `-`; `bk bake` supports the same `--branch NAME`, `--revision REV` and `--expect-sequence N` source/guard flags as `bk deliver`. The `output` key is forbidden in `bk bake` params because the package determines the output path; the direct `scripts/basecolor.js` contract accepts the same params plus a required `output` path under the script root.

| Parameter | Rules | Meaning |
| --- | --- | --- |
| `op` | Required, `"basecolor"` | Operation selector |
| `part` | Unique non-empty string `bk_id` on an active-scene MESH | Target part |
| `target_uv` | Existing UV layer name on the target | Destination UV layer |
| `resolution` | Integer `1..4096`, default `1024` | Square output resolution |
| `margin_px` | Integer `0..64`, default `0` | Final dilation margin and minimum target-UV border/island gap |
| `encoding` | Only `"srgb"` | sRGB output encoding |
| `out_of_range` | Only `"clamp"` | Clamp linear channels to `[0,1]` before sRGB encoding |

Unknown keys and unsupported values are rejected before any scene write. `bake.json` binds the freeze manifest and output PNG digests and records the script result with package-relative paths; after running the script in a fresh isolated runtime, the CLI decodes the saved PNG and verifies the script's per-group verification samples before publishing. Failures leave the target package absent and preserve the source scene and textures.

## Supported inputs

- The target must be an unmodified static base mesh with a finite, uniform, positive, non-sheared transform through its parent chain. Modifiers (even disabled), shape keys (any weight) and non-uniform, negative, singular or sheared transforms are rejected.
- Every used material slot must have one active `ShaderNodeOutputMaterial` connected directly to a Principled BSDF. Unused slots are ignored. Mix shaders, direct emission/diffuse outputs, muted or invalid links/nodes and other surface nodes are rejected; active live values and links are read without rebuilding the graph.
- The Principled Base Color input must be an unlinked constant value or a directly linked image texture through a `ShaderNodeUVMap` layer. Image textures must use `FLAT` projection, `Closest` interpolation and `REPEAT` extension, and the source UV layer must be explicit, present on the target and finite within `[0,1]` for all used loops.
- Source images must be clean, ordinary external 8-bit sRGB PNG files (RGB or RGBA), not packed, dirty, generated, tiled, sequence or movie images, with a readable non-empty regular file under the script root. Missing, changed or cached-but-moved files are rejected before or after baking. Source and target UV layers may differ.
- The target must pass checks for degenerate geometry, UV overlap, bounds, margins and empty islands. A CPU Cycles EMIT pass checks coverage with no dilation. To account for rasterization at pixel edges, it records extra hits within 0.002 pixels of triangle boundaries as `boundary_hit_pixels`. It excludes a missed cell only if all intersecting triangles stay within the 0.002-pixel rim of that cell (`excluded_boundary_pixels`). A missing strict interior center always fails. This tolerance does not expand UV bounds or relax overlap checks.

## Output and verification

The output is an opaque 8-bit sRGB RGBA PNG. Linear RGB values are clamped to `[0,1]`, sRGB-encoded and stored with alpha `255`; uncovered pixels are opaque black. All used slots write the same target image. Temporary objects, nodes and images are removed and the active object, selection, material graph, render engine/device/samples and UV activation are restored.

Coverage checks span the full pixel grid. Color checks are sampled: the CLI decodes the saved PNG and compares up to four strict-interior samples per island and material slot against the constant color or the source texture sampled at `source_uv`. It checks every group, including those omitted from the display summary. It does not verify the color of every pixel.

## Limitations and failures

- RGB Base Color only: no alpha/transparency, glass or complex shader graphs, vertex-color/mix/RGB sources, procedural source chains, packed/generated/non-PNG/16-bit sources, other texture sampling/projection modes or high-to-low baking.
- One target part per bake; no modifiers, shape keys, thickness, UV authoring or publication approval. Baking runs only on the isolated copy and does not change live scene, saved `.blend` or history.
- Common failures: `INVALID_PARAMS`/`INVALID_OPTION`/`UNSUPPORTED_OPERATION`, `TARGET_NOT_FOUND`/`DUPLICATE_TARGET_ID`/`TARGET_NOT_MESH`, `EMPTY_MESH`, `UNSUPPORTED_MODIFIER`/`UNSUPPORTED_SHAPE_KEYS`/`UNSUPPORTED_TRANSFORM`, `UNSUPPORTED_MATERIAL`/`AMBIGUOUS_OUTPUT`/`AMBIGUOUS_SOURCE_UV`/`SOURCE_UV_NOT_FOUND`/`SOURCE_UV_OUT_OF_RANGE`, `UNSUPPORTED_IMAGE`/`MISSING_TEXTURE`/`TEXTURE_UNVERIFIABLE`/`SOURCE_IMAGE_CHANGED`, `UV_*`/`GEOMETRY_DEGENERATE`, `BAKE_FAILED`/`BAKE_COVERAGE_FAILED` and `OUTPUT_EXISTS`/`OUTPUT_INVALID`/`OUTPUT_UNCHECKABLE`.
- CPU Cycles is the tested path; GPU baking was not tested. Run `BK_BA=/path/to/ba bash tests/basecolor.sh` for the direct-script regression suite.
