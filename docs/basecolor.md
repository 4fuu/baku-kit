# Base-color CPU EMIT first sample

`scripts/basecolor.js` is one Baku Psychoscript program for Baku 0.7.5. It reads the live material graph of an isolated delivery copy, traces the active Cycles Material Output to its directly connected Principled BSDF, and bakes only the original Base Color input through a temporary strength-1 Emission node on CPU Cycles. The live graph is never rebuilt or updated first and is restored after the run.

The Rust CLI is not wired on this branch; the coordinator owns CLI integration. Invoke the script directly:

```sh
ba --session basecolor --root /path/to/delivery script.run --path scripts/basecolor.js \
  --params '{"op":"basecolor","part":"fixture/panel","target_uv":"BakeUV","resolution":128,"margin_px":2,"output":"/path/to/delivery/out/panel.png"}'
```

`--root` should cover the output path so the script can refuse an existing file. The output is an external PNG in a new delivery directory; nothing is packed into the `.blend` and no source file or texture is saved or modified.

## Contract

The params object is:

```json
{"op":"basecolor","part":"<unique string bk_id>","target_uv":"<UV layer>","output":"<new .png>","resolution":1024,"margin_px":0,"encoding":"srgb","out_of_range":"clamp"}
```

- `op` must be `basecolor`. `part` is a nonempty unique string `bk_id` on an active-scene `MESH`; missing, duplicate, non-mesh or empty meshes use the same target errors as the UV sample.
- `target_uv` is an existing target UV layer name. `resolution` is an integer in `1..4096`. `margin_px` is an integer in `0..64`; it is both the Cycles bake dilation margin and the minimum required target-UV border/island margin. `output` must end in `.png`; `encoding` only accepts `srgb`; `out_of_range` only accepts `clamp` (linear channels clamp to `[0,1]` before sRGB encoding). Unknown options are rejected.
- Preflight failures return `{ok:false, changed:false, error:{code, message, hint, details?}}` and do not create or overwrite the output PNG. Bake and write failures after preflight throw so Baku's atomic `script.run` rollback removes or restores any file touched by `image.save`.
- Success returns `{ok:true, changed:false, read_only:false, generator:"baku-kit/basecolor", schema:1, operation:"basecolor", params, units:"meters", axes:{up:"Z",width:"X",front:"-Y"}, part, mesh, derived, report}`. `changed:false` means the live scene is restored: temporary objects, meshes, material copies and images are removed, selection/active object, render engine, Cycles device/samples/denoise and UV activation are restored.

## Live material tracing

For every material slot used by at least one polygon (unused slots are ignored):

1. The live material must use nodes. Exactly one `ShaderNodeOutputMaterial` targeting `ALL` or `CYCLES` must exist and be active. Zero or multiple eligible outputs return `AMBIGUOUS_OUTPUT`.
2. Its `Surface` must be linked directly from a `ShaderNodeBsdfPrincipled` `BSDF`. Mix shaders, direct Emission/Diffuse BSDF outputs and other shader nodes return `UNSUPPORTED_MATERIAL` with `details.reason:"non_principled_surface"`. The active direct Principled is used; unrelated or unconnected Principled nodes are ignored.
3. The original Base Color input is copied to a temporary `ShaderNodeEmission` at Strength `1`. If Base Color is linked, the original upstream socket is reconnected to the Emission Color; if unlinked, the Base Color default value is copied. The original Principled metallic, emission and other shader inputs do not affect the emitted color.
4. Supported linked Base Color sources for this first sample are direct `ShaderNodeTexImage` `Color` outputs; `ShaderNodeRGB` nodes and other color-node chains are currently rejected. Image Texture requires a readable image (`size > 0`) and an explicit `ShaderNodeUVMap` connected directly to its `Vector` input; the named source UV layer must exist on the mesh. Unlinked texture Vector returns `AMBIGUOUS_SOURCE_UV`; missing source layer returns `SOURCE_UV_NOT_FOUND`; missing image pixels returns `MISSING_TEXTURE`. Other Base Color nodes (including vertex color/Attribute nodes and view-dependent shader nodes) return `UNSUPPORTED_MATERIAL`.
5. The copied material gets a temporary image node named `BK_BaseColorTarget` pointing to the one shared linear target image. Every used slot therefore writes the same target image; target-UV overlap is checked once across all faces and slots.

Source texture nodes keep their explicit `ShaderNodeUVMap` layer while the temporary mesh copy's active render UV layer is switched to `target_uv`. The report records every used slot, its live material, image path/resolved path, explicit source UV and shared target node/image. Source and target UV layers may differ.

## Transform policy

The first sample rejects nonuniform, negative, singular, non-finite and sheared transforms instead of normalizing them. It checks every object in the target's parent chain:

- Local `scale * delta_scale` must have finite, positive, equal magnitudes on all three axes. This catches `(-1,-1,1)` and parent chains with two negative axes even though their combined determinant is positive, as well as historically applied negative scales that are still present as object/parent scale.
- Each evaluated world matrix in the chain is checked for finite entries, nonzero column lengths, orthogonality (`SHEAR_TRANSFORM`), uniform column lengths (`NON_UNIFORM_SCALE`) and positive determinant (`NEGATIVE_ORIENTATION`).
- Uniform positive parent and target scales with rotation/translation are accepted. Applied historical negative scale baked into mesh coordinates cannot be inferred from the final matrix and is outside this check.

Failures return `UNSUPPORTED_TRANSFORM` with `details.reasons` and the measured transform report.

## Target UV checks

All used faces are validated together before baking; per-slot checks are not treated as independent because multiple slots write one image.

- **Overlap:** all nondegenerate UV triangles are compared with exact float32 integer SAT. Shared edges and vertices are allowed; any unexplained positive-area intersection blocks with `UV_OVERLAP`, including cross-slot subpixel intersections and same-side folds. There is no area threshold or adjacent-gap exemption in this first sample; `details.violations[0].details` reports the pair count, area and samples.
- **Degenerate:** triangles with UV area `<= 1e-14` or exact zero area block separately with `UV_DEGENERATE` and affected face indices.
- **Out of bounds:** corners outside `[0,1]` beyond `1e-6` UV block separately with `UV_OUT_OF_BOUNDS`.
- **Margin:** `margin.border_px` and `margin.island_gap_px` are measured from the target UVs. `margin.min_px` must be at least `margin_px - max(0.01, 1e-6 * resolution)`; otherwise `UV_MARGIN_TOO_SMALL`.
- **Empty islands:** every target island must contain at least one strict canvas pixel center (verified with exact integer geometry). An island with no strict center returns `UV_EMPTY_ISLAND`; a triangle that could not be validated sets `checks.complete:false` and returns `UV_CHECK_INCOMPLETE` rather than passing.
- `report.target_uv` contains the exact islands, sample pixels, overlap, bounds, margin and each separate check. Failures list every violation under `error.details.violations` and include the full UV report.

## CPU EMIT output

- Cycles is temporarily set to `CYCLES`/`CPU`, samples `1`, denoising off, and selected to a temporary mesh/material copy; EMIT bakes into a float `Non-Color` linear target image with the requested resolution and margin.
- Linear RGB values are clamped to `[0,1]`, encoded with the standard sRGB transfer function, written to an 8-bit sRGB RGBA image and saved with `raw:true` so scene view transform/display settings cannot alter the result. Uncovered pixels are opaque black; alpha is `255` everywhere. The report records `encoding:"srgb"`, `out_of_range:"clamp_linear_0_1"`, 8-bit, RGBA, opaque/black policy.
- Linear `0.18` gray encodes to 8-bit sRGB `118`. The report includes multiple strict interior sample pixels per island with linear values and expected `srgb8` values. `pixel` coordinates are 0-based with `y` counted from the bottom (`v` increasing upward), so an external PNG reader using top-down row zero maps `row = height - 1 - y`.
- No image is packed into the scene. Temporary datablocks are removed; the only output is the external PNG. If `fs` can see `output`, an existing file returns `OUTPUT_EXISTS` and is left untouched; validation failures never write. Moving the PNG afterwards does not affect the saved bytes or source files.

## Failure codes

| Code | Meaning |
| --- | --- |
| `INVALID_PARAMS` / `INVALID_OPTION` / `UNSUPPORTED_OPERATION` | Bad params, option type/range, unknown keys or op. |
| `TARGET_NOT_FOUND` / `DUPLICATE_TARGET_ID` / `TARGET_NOT_MESH` / `INVALID_TARGET` | Target resolution/validation failure. |
| `EMPTY_MESH` | No faces or loops. |
| `UNSUPPORTED_TRANSFORM` | Nonuniform, negative, singular, non-finite or sheared target/parent transform. |
| `UNSUPPORTED_MATERIAL` | Missing/empty used slot, unsupported shader/output node or Base Color source, missing image, unsupported vector source. |
| `AMBIGUOUS_OUTPUT` | Zero/multiple eligible Material Outputs or inactive output. |
| `AMBIGUOUS_SOURCE_UV` | Implicit/unlinked texture coordinates or empty UV Map name. |
| `SOURCE_UV_NOT_FOUND` | Explicit source UV layer missing on the target mesh. |
| `MISSING_TEXTURE` | Image has no readable dimensions. |
| `UV_LAYER_NOT_FOUND` / `INVALID_UV` | Missing or non-finite target UV layer. |
| `UV_DEGENERATE` / `UV_OUT_OF_BOUNDS` / `UV_OVERLAP` / `UV_MARGIN_TOO_SMALL` / `UV_EMPTY_ISLAND` / `UV_CHECK_INCOMPLETE` | Separate target-UV validation failures. |
| `OUTPUT_EXISTS` | Output file already exists where the script's root can check it. |
| `BAKE_FAILED` | Cycles EMIT did not finish or left an island sample uncovered. |

## Tests

Run `bash tests/basecolor.sh` with Baku 0.7.5 (`BK_BA` or `ba` on `PATH`), `python3`, `jq` and ImageMagick 6-compatible `convert`. Set `BASECOLOR_KEEP=1` to keep outputs. The suite uses an isolated delivery copy with relative `//tex/pattern.png` and a delivery texture deliberately different from the source copy.

1. Main multi-slot panel: `SourceUV` is mapped to four asymmetric source quadrants and `BakeUV` is a different permuted/rotated four-island layout; slots 0/1 share one target image and an unused unsupported slot is ignored. It verifies `UVMap`/source locking, silhouette/gap black background, scene/graph restoration before vs after, output directory residue, source/delivery hashes, and moves the PNG to another directory before independently reading multiple sample pixels with `convert`. All four face colours must match the delivery texture, not the source copy or target-UV sampling.
2. Live gray test: saved `GrayMat` starts red, then the live session changes the active Principled Base Color to linear `0.18` gray with `Metallic=1`, decoy Emission color/strength, decoy unconnected Principled and vertex color attribute; every covered PNG pixel must be sRGB `118` (not red, green, blue or diffuse-weighted). A second run checks linear out-of-range `[1.2,-0.2,0.5]` clamps to `[255,0,188]` and a uniform positive parent chain (`[2,2,2]`, determinant `8`) is accepted.
3. Failure isolation: nonuniform, negative, sheared and parent-chain double-negative (`det > 0`, still rejected by local scale) transforms; mix shader, direct emission, direct diffuse, ambiguous output, implicit source UV, missing source UV, vertex-color Base Color, missing material; cross-slot subpixel overlap (`<1 px²` blocks), degenerate, out-of-bounds, insufficient margin, empty island and missing target UV. All failures leave existing sentinel PNG bytes unchanged and write no new output.
4. Fresh reopen checks that only the original external `Pattern` image remains (no packed/temporary images), material/mesh/object snapshots match, source and delivery `.blend`/texture SHA-256 are unchanged, and only expected external PNGs remain.

Scope: RGB Base Color only. Alpha/transparency, glass/complex materials, normals, AO, thickness, high-to-low baking, CLI wiring and publication approval are deferred.
