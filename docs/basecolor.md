# Base-color CPU EMIT first sample

`scripts/basecolor.js` is one Baku Psychoscript program for Baku 0.7.5. It reads the live material graph of an isolated delivery copy, traces the active Cycles Material Output to its directly connected Principled BSDF, and bakes only the original Base Color input through a temporary strength-1 Emission node on CPU Cycles. The live graph is never rebuilt or updated first and is restored after the run.

The Rust CLI is not wired on this branch; the coordinator owns Rust freezing, digests, final PNG review and CLI integration. Invoke the script directly:

```sh
ba --session basecolor --root /path/to/delivery script.run --path scripts/basecolor.js \
  --params '{"op":"basecolor","part":"fixture/panel","target_uv":"BakeUV","resolution":128,"margin_px":2,"output":"/path/to/delivery/out/panel.png"}'
```

`--root` must cover the frozen source textures, the output path and its existing parent directory so every file check can use `fs.stat`. The output is an external PNG in a new delivery directory; nothing is packed into the `.blend` and no source file or texture is saved or modified.

## Contract

The params object is:

```json
{"op":"basecolor","part":"<unique string bk_id>","target_uv":"<UV layer>","output":"<new .png>","resolution":1024,"margin_px":0,"encoding":"srgb","out_of_range":"clamp"}
```

- `op` must be `basecolor`. `part` is a nonempty unique string `bk_id` on an active-scene `MESH`; missing, duplicate, non-mesh or empty meshes use the target errors below.
- `target_uv` is an existing target UV layer name. `resolution` is an integer in `1..4096`. `margin_px` is an integer in `0..64`; it is both the Cycles final dilation margin and the minimum required target-UV border/island margin. `output` must end in `.png`; `encoding` only accepts `srgb`; `out_of_range` only accepts `clamp` (linear channels clamp to `[0,1]` before sRGB encoding). Unknown options are rejected.
- Preflight, bake and pre-save validation failures return `{ok:false, changed:false, error:{code, message, hint, details?}}` and do not create or overwrite the output PNG. A failure from `ba.image.save` itself propagates as a script error so Baku's atomic `script.run` rollback removes or restores any file touched by `image.save`.
- Success returns `{ok:true, changed:false, read_only:false, generator:"baku-kit/basecolor", schema:1, operation:"basecolor", params, units:"meters", axes:{up:"Z",width:"X",front:"-Y"}, part, mesh, derived, report}`. `changed:false` means the live scene is restored by this program. External snapshot/reopen checks remain required; `all_ok` is not a substitute for them.

## Live material and image tracing

For every material slot used by at least one polygon (unused slots are ignored):

1. The live material must use nodes. Exactly one `ShaderNodeOutputMaterial` targeting `ALL` or `CYCLES` must exist and be active. Zero or multiple eligible outputs return `AMBIGUOUS_OUTPUT`.
2. Its `Surface` must be linked directly from a `ShaderNodeBsdfPrincipled` `BSDF`. Mix shaders, direct Emission/Diffuse BSDF outputs and other shader nodes return `UNSUPPORTED_MATERIAL` with `details.reason:"non_principled_surface"`. The active direct Principled is used; unrelated or unconnected Principled nodes are ignored.
3. Every live link on the used Surface -> Base Color -> Image Texture chain is checked before baking: `link.is_valid` must be true, `link.is_muted` must be false, endpoints must exist and match the expected sockets, and the connected nodes must not be muted. Muted or invalid links return `UNSUPPORTED_MATERIAL` with `details.reason` `"muted_link"`, `"invalid_link"` or `"muted_node"`; a muted link is never silently bypassed or replaced by the default value.
4. The original Base Color input is copied to a temporary `ShaderNodeEmission` at Strength `1`. If Base Color is linked, the original live upstream socket is reconnected to the Emission Color; if unlinked, the Base Color default value is copied. The original Principled metallic, emission and other shader inputs do not affect the emitted color.
5. Supported linked Base Color sources are direct `ShaderNodeTexImage` `Color` outputs; `ShaderNodeRGB`, mix/remap nodes, vertex color/Attribute nodes and other color chains return `UNSUPPORTED_MATERIAL`.
6. The first sample narrows texture sampling to a provable subset:
   - Textures must use `projection:"FLAT"`, `interpolation:"Closest"` and `extension:"REPEAT"`; other modes return `UNSUPPORTED_MATERIAL` with `details.reason:"unsupported_texture_sampling"`.
   - Image Texture `Vector` must be connected directly from a live `ShaderNodeUVMap` `UV` output with a nonempty layer name that exists on the target mesh. Implicit/unlinked coordinates return `AMBIGUOUS_SOURCE_UV`; missing layers return `SOURCE_UV_NOT_FOUND`.
   - All used loops of the referenced source UV layer must be finite and inside `[0,1]`; otherwise `SOURCE_UV_OUT_OF_RANGE` is returned before baking. With `Closest` + `REPEAT` this makes nearest-texel sampling predictable by an external decoder.
   - The image must be one clean, ordinary, external file: `source == "FILE"`, not packed, not dirty (`is_dirty == false`), one tile, non-float PNG 8-bit RGB/RGBA (`depth` 24 or 32), `sRGB` color space, with a nonempty external path that resolves to a nonempty regular file under the script `fs` root. Generated, viewer, sequence, movie, tiled, packed, dirty, non-PNG, float, non-sRGB or non-regular images return `UNSUPPORTED_IMAGE`.
   - The resolved source file is checked with `fs.stat` at preflight and again after baking. A missing file returns `MISSING_TEXTURE` even when the live image datablock already holds a warm cached size or pixels (`details.reason:"missing_file"`, `details.cached_size`); unreadable path checks return `TEXTURE_UNVERIFIABLE`; a changed path/kind/size/mtime after baking returns `SOURCE_IMAGE_CHANGED`. This detects the hot-cache moved-file case and in-session changes, but the coordinator still owns freezing and cryptographic digests.
7. The copied material gets a temporary image node named `BK_BaseColorTarget` pointing to the one shared linear target image. Every used slot therefore writes the same target image; target-UV checks and coverage are computed once across all faces, islands and slots.

Source texture nodes keep their explicit `ShaderNodeUVMap` layer while the temporary mesh copy's active render UV layer is switched to `target_uv`. Source and target UV layers may differ. The report records every used slot, its live material, image path/resolved path/stat checks, sampling mode, explicit source UV and shared target node/image.

## Static mesh, modifiers and transform policy

- The first sample bakes only the unmodified static base mesh. Any modifier on the target (visible or disabled) returns `UNSUPPORTED_MODIFIER` with the modifier names/types and flags; apply or remove modifiers on a copy first.
- Any shape-key datablock on the target is rejected statically before geometry/UV validation or baking with `UNSUPPORTED_SHAPE_KEYS`, regardless of shape-key weight (including weight 0 and weight 1). The details list all key blocks and current values. Reading `shape_keys` or iterating `key_blocks` that throws is also rejected with `UNSUPPORTED_SHAPE_KEYS` (`details.reason` `shape_keys_read_failed` or `shape_key_blocks_read_failed`, with `read_error`) rather than treating a failed read as zero shape keys. This closes the path where bakes evaluate a shape-keyed mesh while preflight validates different static geometry; apply/freeze an evaluated static mesh first.
- The first sample rejects nonuniform, negative, singular, non-finite and sheared transforms instead of normalizing them. It checks every object in the target's parent chain:
  - Local `scale * delta_scale` must have finite, positive, equal magnitudes on all three axes. This catches `(-1,-1,1)` and parent chains with two negative axes even though their combined determinant is positive, as well as historically applied negative scales that are still present as object/parent scale.
  - Each evaluated world matrix in the chain is checked for finite entries, nonzero column lengths, orthogonality (`SHEAR_TRANSFORM`), uniform column lengths (`NON_UNIFORM_SCALE`) and positive determinant (`NEGATIVE_ORIENTATION`).
  - Uniform positive parent and target scales with rotation/translation are accepted. Applied historical negative scale baked into mesh coordinates cannot be inferred from the final matrix and is outside this check.

Failures return `UNSUPPORTED_TRANSFORM` with `details.reasons` and the measured transform report.

## Geometry, target UV and unexpanded coverage

All used faces are validated together before baking:

- **3D geometry:** every loop triangle is checked in mesh coordinates (equivalent to world-space area under the accepted uniform positive transform). A triangle is degenerate when twice-area is not greater than `1e-12 * max_edge_squared`, including exact collinear/collapsed faces. Any degenerate triangle returns `GEOMETRY_DEGENERATE` with all triangle/face/island/slot counts and capped examples; this applies to first, middle and last islands and runs before writing.
- **UV overlap:** all nondegenerate UV triangles are compared with exact float32 integer SAT. Shared edges and vertices are allowed; any unexplained positive-area intersection blocks with `UV_OVERLAP`, including cross-slot subpixel intersections and same-side folds. There is no area threshold or adjacent-gap exemption.
- **UV degenerate / out of bounds / margin:** degenerate UV triangles block with `UV_DEGENERATE`; corners outside `[0,1]` beyond `1e-6` UV block with `UV_OUT_OF_BOUNDS`; `margin.border_px` and `margin.island_gap_px` must meet `margin_px` within the reported tolerance or `UV_MARGIN_TOO_SMALL`.
- **Islands and slots:** every target island and every used island/slot group must contain at least one strict canvas pixel center; otherwise `UV_EMPTY_ISLAND` blocks. A triangle that could not be validated sets `checks.complete:false` and returns `UV_CHECK_INCOMPLETE`.
- **Geometric coverage:** exact integer half-plane ranges compute every pixel cell whose interior overlaps a target UV triangle with positive area (matching CPU bake texel cells). Coverage is counted per island, per slot and per island/slot group over the full canvas. Strict pixel centers are counted separately (`strict_center_pixels`) and are the source of UV empty checks and reference samples. Pixel-cell coverage collision between different island/slot groups sets `checks.complete:false` and blocks with `UV_CHECK_INCOMPLETE` before baking.
- **Unexpanded real hits:** CPU Cycles first bakes with `margin:0` into the float target image; the hit mask is `alpha > 0.5`. Every expected positive-area cell must hit at its pixel (`actual_hit_pixels`, missing details). A hit outside geometric coverage fails unless the pixel cell only touches the triangle closure (raster edge rule); those are reported separately as `boundary_hit_pixels`. Dilation from the requested `margin_px` is never used for this comparison. Missing or unexpected hits return `BAKE_COVERAGE_FAILED` before the PNG is saved.
- **Display truncation does not affect verdicts:** full counts, per-island/slot checks and expected/actual comparisons cover every pixel, island and slot. Global `reference_samples` is a round-robin display list capped at 24 total; `missing_examples` is capped at 8; geometry examples are capped at 16. Lists report truncation flags (`display_truncated`, `samples_truncated`, `missing_examples_truncated`, `samples_truncated` in geometry), but no acceptance decision depends on those caps.
- **Per-group verification samples for Rust color checks:** every island/slot group carries `groups[].verification_samples` with up to 4 strict-interior pixel centers, not subject to the global 24-point display cap. Two scopes are reported separately: `strict_center_range` is the full strict-interior pixel-center range of the island/slot group (its exact count is reported and full coverage/hit checks still check every pixel), while `candidate_pool` is a bounded representative pool generated from selected faces for sample selection, not an enumeration of all strict centers. For each triangle the pool takes up to 12 evenly spaced strict interior rows and up to 5 points per row (leftmost, rightmost, middle, and left/right quarter positions from the triangle's exact strict row range), at most 60 points per triangle, deduplicated. Selection first covers distinct faces (choosing spatially farthest faces when there are more faces than samples), allocates samples round-robin across selected faces, then picks spatially farthest points within each selected face's candidate pool. Each group reports `verification_sampling`: policy, `strict_center_range`, `candidate_pool` metadata and `generated_candidate_points`, candidate pixel bounds (`candidate_bounds`), strict center count, face count vs `faces_covered`, `all_faces_with_strict_centers_covered`, distinct triangles, selected pixel bounds, and an explicit `color_proof_scope` saying this is a stratified subset, not proof that every pixel was externally decoded. Full hit/coverage verdict still checks every pixel separately. The global display list can omit later groups (for example group 24 of 25), but that group's `verification_samples` are always present.

`report.target_uv` contains geometry, overlap, bounds, margin, island/group/slot coverage totals, `groups[].verification_samples`, `groups[].verification_sampling`, the global display `reference_samples` and `verification_sample_policy`. Each sample carries `pixel`, `target_uv`, `base_color_kind`, `source_uv_layer`, `source_uv` (linear barycentric interpolation of the known source layer) or `constant_linear`, face/island/slot IDs, material and image name.

## CPU EMIT output and independent verification

- Cycles is temporarily set to `CYCLES`/`CPU`, samples `1`, denoising off, and selected to a temporary mesh/material copy; EMIT bakes into a float `Non-Color` linear target image at the requested resolution.
- After the `margin:0` coverage pass, the final requested `margin_px` EMIT bake writes the same float target image. Linear RGB values are clamped to `[0,1]`, encoded with the standard sRGB transfer function, written to an 8-bit sRGB RGBA image and saved with `raw:true` so scene view transform/display settings cannot alter the result. Uncovered pixels are opaque black; alpha is `255` everywhere. The report records encoding, clamp, 8-bit, RGBA, opaque/black policy.
- The program does **not** report a `samples.srgb8` list computed from the bake buffer and does not claim it decoded the final PNG. `all_ok` covers live graph/link checks, image checks, geometry, UV and unexpanded hit coverage only. Across the Baku boundary, decode the saved PNG independently (for example ImageMagick 6 `convert`) and compare every `groups[].verification_samples` (and display `reference_samples`) against constants (`constant_linear` clamped and sRGB-encoded) or against a separately decoded source image at `source_uv` using nearest sampling for `Closest`/`REPEAT`. Use per-group arrays when every island/slot group needs a color check; global display `reference_samples` may omit groups beyond its 24-point cap.
- Output path checks are mandatory at preflight and again after baking before saving: an existing regular file returns `OUTPUT_EXISTS`, a non-regular path returns `OUTPUT_INVALID`, and an output path or existing parent directory that cannot be inspected under the script `fs` root returns `OUTPUT_UNCHECKABLE`. Failures never write. The coordinator must still provide exclusive output creation and post-save digest/PNG review.
- No image is packed into the scene. Temporary datablocks are removed. Active object, selection (including an empty selection), material scene graph, render engine, Cycles device/samples/denoise and UV activation are restored; outer snapshot/reopen checks are still required.

## Failure codes

| Code | Meaning |
| --- | --- |
| `INVALID_PARAMS` / `INVALID_OPTION` / `UNSUPPORTED_OPERATION` | Bad params, option type/range, unknown keys or op. |
| `TARGET_NOT_FOUND` / `DUPLICATE_TARGET_ID` / `TARGET_NOT_MESH` / `INVALID_TARGET` | Target resolution/validation failure. |
| `EMPTY_MESH` | No faces or loops. |
| `UNSUPPORTED_MODIFIER` | Target has one or more modifiers (even disabled). |
| `UNSUPPORTED_SHAPE_KEYS` | Target has any shape keys (regardless of weight, including 0 and 1) or shape-key state/key blocks cannot be read; preflight rejects before geometry/bake. |
| `UNSUPPORTED_TRANSFORM` | Nonuniform, negative, singular, non-finite or sheared target/parent transform. |
| `UNSUPPORTED_MATERIAL` | Missing/empty used slot, unsupported shader/output node or Base Color source, muted/invalid link or node, unsupported texture sampling. |
| `AMBIGUOUS_OUTPUT` | Zero/multiple eligible Material Outputs or inactive output. |
| `AMBIGUOUS_SOURCE_UV` | Implicit/unlinked or multiple texture coordinates, empty UV Map name. |
| `SOURCE_UV_NOT_FOUND` | Explicit source UV layer missing on the target mesh. |
| `SOURCE_UV_OUT_OF_RANGE` | Used source UV coordinate non-finite or outside `[0,1]`. |
| `UNSUPPORTED_IMAGE` | Non-ordinary/dirty/packed/generated/sequence/tiled image or unsupported format/depth/colorspace. |
| `MISSING_TEXTURE` | Missing/empty/unreadable external image file or zero readable pixels; hot-cache moved files are rejected. |
| `TEXTURE_UNVERIFIABLE` | Source file path cannot be inspected with `fs.stat` under the script root. |
| `SOURCE_IMAGE_CHANGED` | Source image file path/kind/size/mtime changed after baking. |
| `UV_LAYER_NOT_FOUND` / `INVALID_UV` | Missing or non-finite target UV layer. |
| `GEOMETRY_DEGENERATE` | Zero/relative-collinear 3D loop triangle in any island. |
| `UV_DEGENERATE` / `UV_OUT_OF_BOUNDS` / `UV_OVERLAP` / `UV_MARGIN_TOO_SMALL` / `UV_EMPTY_ISLAND` / `UV_CHECK_INCOMPLETE` | Separate target-UV validation failures. |
| `BAKE_FAILED` | Cycles CPU EMIT did not finish or failed in the hit/final pass. |
| `BAKE_COVERAGE_FAILED` | Unexpanded hits disagree with exact geometric coverage. |
| `OUTPUT_UNCHECKABLE` | Output path/parent cannot be inspected under the script root. |
| `OUTPUT_EXISTS` / `OUTPUT_INVALID` | Output already exists as a file or exists as a non-file path. |

## Coordinator integration data

The result report is shaped for Rust freezing, digesting, final PNG review and CLI work:

- `report.materials.source_images`: one entry per used texture slot with `slot`, `material`, `source_uv`, `image`, resolved `file_path`, `file_bytes`, `file_modified_at`, `file_format`, `depth`, `colorspace`, `sampling` and `verified_after_bake`. Rust must freeze those files, bind their digests and reject any digest mismatch before/after CLI execution.
- `report.materials.source_uv_sampling`: per source UV layer, slots, checked used loops, bounds and `in_range`.
- `report.target_uv`: geometry degenerate report, exact UV checks, margins, overlap, `coverage` totals/groups/islands/slots, `groups[].verification_samples` with `groups[].verification_sampling` metadata for every island/slot group (not capped by the global 24-point display list), and display `reference_samples` for independent final PNG decoding.
- `report.output`: width, height, bit depth, encoding, clamp policy, alpha/background, `external_decode_required:true`, `decoded_within_script:false`, and preflight/post-bake output check records.
- `result.derived.bake`: CPU/Cycles/EMIT mode, hit-mask margin `0`, final `margin_px`, both operator results, target image and `dilation_excluded_from_coverage:true`; `result.derived.source_images`/`source_uv_sampling`/`modifiers`/`shape_keys` mirror the report data needed by CLI wiring, and `report.checks.shape_keys_ok` records static-mesh eligibility.
- `result.derived.output`: saved path/bytes/format/elapsed and output check records. Rust remains responsible for exclusive creation, final PNG size/encoding/color/digest verification, source `.blend`/dependency immutability and publication approval.

## Tests

Run `bash tests/basecolor.sh` with Baku 0.7.5 (`BK_BA` or `ba` on `PATH`), `python3`, `jq` and ImageMagick 6-compatible `convert`. Set `BASECOLOR_KEEP=1` to keep outputs. The suite uses an isolated delivery copy with relative `//tex/pattern.png` and a delivery texture deliberately different from the source copy.

1. Main multi-slot panel: `SourceUV` is mapped to four asymmetric source quadrants and `BakeUV` is a different permuted/rotated four-island layout; slots 0/1 share one target image and an unused unsupported slot is ignored. It verifies live link/sampling checks, source and target UV locking, silhouette/gap black background, exact coverage per island/slot (`expected_pixels == actual_hit_pixels == raw_alpha_hit_pixels`), scene/graph restoration before vs after, output directory residue, source/delivery hashes, and moves the PNG before independently decoding it with `convert`. The final PNG at every reference sample is compared with a separately decoded delivery `pattern.png` sampled at the reported known `source_uv` and with the known face quadrant colors; no bake-buffer `srgb8` list is used.
2. Live gray/clamp test: saved `GrayMat` starts red, then the live session changes the active Principled Base Color to linear `0.18` gray with `Metallic=1`, decoy Emission color/strength, decoy unconnected Principled and vertex color attribute; independently computed sRGB is `118` and every nonblack decoded pixel must match. A second run checks linear out-of-range `[1.2,-0.2,0.5]` independently computes/clamps to `[255,0,188]` and a uniform positive parent chain (`[2,2,2]`, determinant `8`) is accepted.
3. Failure isolation: nonuniform, negative, sheared and parent-chain double-negative (`det > 0`, still rejected by local scale) transforms; mix shader, direct emission, direct diffuse, ambiguous output, implicit source UV, missing source UV, vertex-color Base Color, missing material, unsupported modifiers (visible and hidden), muted Base Color link, muted node, muted UV link, Linear interpolation, Box projection, source UV out of range, generated image, first-island and last-island 3D collapsed quads (`GEOMETRY_DEGENERATE`, including face/island/slot counts), cross-slot subpixel overlap, degenerate/OOB/insufficient margin/empty island/missing target UV; output path uncheckable under the script root and missing output parent (`OUTPUT_UNCHECKABLE`). All failure responses leave existing sentinel PNG bytes unchanged and write no new output.
4. Hot-cache and restoration: warm `Pattern.size` and `Pattern.pixels` in a live session, move the delivery texture away, and confirm the same session rejects `MISSING_TEXTURE` (`reason:"missing_file"`, cached size still reported); cold reopen rejects the same way. A live `is_muted=true` on `MatTexA` Base Color reproduces the review counterexample and is rejected as `muted_link` without changing the live muted state or output. Live dirty pixels, `img.pack()`, non-sRGB colorspace and sequence source are rejected as `UNSUPPORTED_IMAGE` with the corresponding reasons. An empty selection with active `BcPanel` is restored exactly as active `BcPanel` with selected `[]`.
5. Legal black/magenta and coverage truncation: constant black `[0,0,0]` and magenta `[1,0,1]` succeed; independently decoded RGBA PNGs are opaque, black is accepted with positive coverage evidence, and magenta pixels/counts match coverage. A seven-island constant part has `display_truncated:true` and 24 capped reference samples but every island/slot is checked over all pixels; expected/actual match, edge-touch boundary hits are reported separately, and decoded PNG nonblack count equals raw unexpanded hits.
6. Shape keys and per-group verification samples: the seven-equivalent two-face continuous-UV fixture and its `Fold` shape key reject statically at weight 0 and live weight 1 with `UNSUPPORTED_SHAPE_KEYS`, listing `Basis`/`Fold` values and leaving scene state unchanged; the no-shape-key control bakes 6144 expected/actual cells and all 6144 interior decoded PNG pixels are sRGB 118. Its single island/slot group has four verification samples across both faces with spatially dispersed pixels, and `verification_sampling` records candidate bounds, faces covered, distinct triangles and explicit subset scope. A 25-island fixture has 25 groups and 100 verification samples total; the global display list remains capped at 24 (islands 0 to 23) while island 24's group still has four verification samples, all independently decoded as 118.
7. Reopen delivery copy: all materials/meshes/objects match the snapshot, images match the original fixture (`GeneratedTex` and external `Pattern`, none packed or temporary), only expected external PNGs remain, and source/delivery `.blend` and texture SHA-256 are unchanged.

Scope: RGB Base Color only and static base meshes only. Shape keys are rejected; alpha/transparency, glass/complex materials, additional source image formats/sampling modes, modifiers, normals, AO, thickness, high-to-low baking, CLI wiring and publication approval are deferred. The CPU EMIT test path does not require software Vulkan; map/image checks use ImageMagick 6 `convert` syntax compatible with Ubuntu CI.
