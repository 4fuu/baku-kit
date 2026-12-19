# Independent asset copies

`src/asset_copy.rs` implements the Phase 3 independent-copy first sample. It derives optimized copies in a separate output path without modifying or replacing the direct parent GLB or any standard GLB/STL publication output. The shared CLI wiring, frozen dependency checks, storage layout and final publication gates remain outside this module and are owned by the shared CLI and delivery layers.

The module is pure Rust and uses only `std`, `serde_json` and the already-present `image` dependency. It adds no direct Cargo dependency, requires no Node.js runtime, and contains no SHA-256 implementation. Delivery computes and binds parent, child and attachment SHA-256 digests and byte counts. The module reads the actual parent bytes and byte count, validates the format of a caller-supplied `sha256` if present, and echoes it as `digest_source: "caller_supplied"`; it does not treat that digest as proof of content. Report `tool_versions` identifies the module schema and crate version, while delivery binds the pinned Baku 0.7.5 freeze and tool version around the operation.

## Interface

The module exposes two JSON-in/JSON-out functions:

- `derive(params: &Value) -> Result<Value, Error>`
- `verify(params: &Value) -> Result<Value, Error>`

`derive` accepts an object with `kind`, `parent`, `out`, kind-specific options and an optional `action` of `"derive"`. `verify` accepts `action` of `"verify"` (or omitted), `kind`, `parent`, `artifact` and the unmodified `expected` derive report. Unknown fields and options fail with `INVALID_OPTION` or `INVALID_PARAMS`. Errors expose `code`, `message`, `hint`, optional `details` and `to_json()`.

`parent` and `artifact` are objects with a required `path`, optional `sha256` (64 lowercase hex characters) and optional `bytes`:

```json
{
  "action": "derive",
  "kind": "merge_materials",
  "parent": {"path": "/staging/parent.glb", "sha256": "…", "bytes": 123},
  "out": "/staging/copy.glb",
  "closed_asset": true,
  "merge_groups": [[1, 2]]
}
```

The parent must be the direct parent regular file. The output path must not exist, including as a symlink or directory, must name a file, and must not alias the parent. Delivery must also ensure the output directory and every frozen dependency path do not overlap or alias each other. A successful `applied` result writes one fresh output file after an internal readback check. A `skipped` result publishes nothing and leaves the parent untouched; it is not an optimization success. Failed operations publish nothing and remove partial files. The module rereads the parent after writing and fails with `PARENT_CHANGED` if it changed during the operation.

Reports use `schema: "bk.asset-copy.derive/1"`, `ok`, `action`, `kind`, `status` (`applied` or `skipped`), `reason`, `parent`, `artifact` (`null` when skipped), normalized `params`, `tool_versions`, `mapping`, `measurements`, `checks` and `losses`. Verification reports use `schema: "bk.asset-copy.verify/1"`, `ok: true`, `read_only: true`, `changed: false`, `status: "verified"`, echoed file summaries, `expected`, `tool_versions`, `checks` and `measurements`.

`verify` is read-only. It independently parses the raw parent and artifact files, recomputes the allowed differences, checks the report against the observed data, and rejects forged reports with `INVALID_EXPECTED` or a verification failure. Delivery must recompute digests and byte counts before publication; verification here does not replace those delivery checks.

## `merge_materials`

`merge_materials` requires `closed_asset: true` and an explicit `merge_groups` array of material-index groups from the direct parent. Missing or false closed-asset declaration fails with `CLOSED_ASSET_REQUIRED`. `merge_groups` alone is never inferred from file references because an unreferenced or indexed material can still be addressed externally. Each group has at least two distinct original indices and groups may not overlap.

A group is merged only when all of the following hold:

- Every index is referenced by at least one mesh primitive and the group references at least two distinct primitives.
- Every material record is anonymous (no `name`), has no `extras` (including no `bk_id`), no `extensions`, and only standard material fields (`pbrMetallicRoughness`, `normalTexture`, `occlusionTexture`, `emissiveTexture`, `emissiveFactor`, `alphaMode`, `alphaCutoff`, `doubleSided`).
- Material records are completely equal, including shared texture indices, texture transform fields, sampler references, alpha mode, double-sidedness and normal strength. Materials that look the same in pixels but differ in UV sets, samplers, alpha, sidedness, normal strength or texture transforms are not equal and are skipped.
- The GLB has no extensions, variants or primitive extension references. Unknown extensions or variant material references cause groups to be skipped rather than risking stale index references.

Non-qualifying groups are recorded as skipped with a reason (`named_material_not_anonymous`, `material_extras_present`, `material_extensions_present`, `unknown_material_field`, `materials_not_equivalent`, `material_not_referenced`, `unsupported_extensions_present`, and similar). If no group applies, the operation returns `skipped` with reason `no_merge_groups_applied` and publishes nothing.

For applied groups the kept record is the lowest original index in the group. The module removes the other records, remaps every primitive material reference, and reports a complete old-to-new `material_index_map`, kept and removed indices, per-group decisions, per-primitive old/new material references and node binding mapping (node index, name and `bk_id`). Deleting entries shifts later indices and the mapping covers that shift. The JSON binary chunk is preserved byte-for-byte, all non-material JSON content is preserved, and the output GLB must be strictly smaller than the parent or the operation is skipped with `not_beneficial_file_size`.

`verify` rereads both GLBs, requires identical non-material JSON and identical binary bytes, checks that every child material equals its mapped parent record, verifies mapping coverage and order, checks every primitive material reference against the mapping, and requires strict size reduction. Material record deletion is never allowed to lose a material name or external reference; those cases must be skipped.

## `repack_png`

`repack_png` accepts an optional `targets` array of image indices or image names. Without `targets`, all embedded PNG images are considered and non-PNG images such as JPEG remain byte-for-byte untouched and are reported as ignored. Explicit targets must be embedded PNGs.

The first-sample PNG policy is deliberately strict:

- Only 8-bit, non-interlaced PNGs with color type L (0), LA (4), RGB (2) or RGBA (6) and contiguous IDAT chunks are supported.
- 16-bit PNGs are rejected with `UNSUPPORTED_PNG` reason `bit_depth`; there is no 16-bit-to-8-bit downgrade.
- Palette/indexed PNG (`PLTE`), `tRNS` color-key transparency, interlaced PNG, animated PNG (`acTL`, `fcTL`, `fdAT`), unknown critical chunks and unknown or unsafe ancillary chunks are rejected.
- The supported safe ancillary chunks are `sRGB`, `gAMA`, `cHRM`, `iCCP`, `pHYs`, `tEXt`, `zTXt`, `iTXt`, `tIME`, `bKGD`, `sBIT` and `eXIf`. Their raw chunk bytes and order are preserved exactly before and after IDAT.
- IHDR is preserved byte-for-byte. Only the IDAT zlib payload is recompressed, using the existing `image` crate at level 9 across several filters and selecting the smallest candidate that round-trips every decoded channel byte at the original bit depth, color type and dimensions. Decoded pixel bytes are compared directly, including hidden RGB bytes under alpha zero; no premultiplication or channel reduction is performed.
- A PNG is replaced only when its new PNG bytes are strictly smaller. The rebuilt GLB bufferViews are 4-byte aligned, all offsets and lengths after a replaced image are updated, all other bufferView payloads are preserved byte-for-byte, all bufferView references remain unchanged, and the whole output GLB must be strictly smaller or the operation is skipped (`no_png_improvement` or `not_beneficial_file_size`).
- A target image's bufferView must have exactly one reference, its own `images[i].bufferView`, and bufferViews may not overlap. Shared bufferViews are rejected with `SHARED_BUFFER` before rewriting. External buffer URIs are rejected; embedded single-buffer GLBs are required.

The report lists every image with status, reason, old/new PNG byte counts, dimensions, color type, preserved chunks, IDAT sizes, decoded-pixel equality flags, bufferView offsets and lengths, and package-level before/after byte counts. The losses record explicitly notes that byte compression is lossless and does not reduce image count or maximum edge pixel budgets; a 4096 px image still counts as 4096 px under web budgets even when its compressed bytes shrink.

`verify` rereads both GLBs, reconstructs bufferViews from raw BIN payloads, checks that only allowed buffer layout fields changed, checks 4-byte alignment, non-overlap, bounds and zero padding, verifies every unchanged bufferView payload and reference, parses and decodes each replaced PNG independently, compares IHDR and safe chunk bytes, compares every decoded channel byte including hidden RGB, and requires each replaced PNG and the whole GLB to be strictly smaller. It rejects shared or changed references, forged byte counts, misaligned views and altered unrelated view references.

## `convert_basis`

`convert_basis` creates a fresh versioned JSON artifact (schema `bk.asset-copy.mesh/1`) containing static mesh data and an integrated coordinate manifest (schema `bk.coordinate-manifest/1`). It does not produce or overwrite a standard GLB or STL file; original GLB/STL outputs and their format gates remain unchanged.

The target is explicit:

```json
{
  "action": "derive",
  "kind": "convert_basis",
  "parent": {"path": "/staging/parent.glb"},
  "out": "/staging/copy.json",
  "target": {"right": "X", "up": "Z", "front": "-Y", "unit": "cm"}
}
```

`target.right`, `target.up` and `target.front` are signed target axes for the model's semantic right, up and front directions. They must use uppercase X, Y and Z exactly once as a signed Cartesian basis. The transform must be proper (`determinant +1`); target reflections fail with `REFLECTION_UNSUPPORTED` and faces are never silently flipped. `target.unit` must be `m`, `cm` or `mm`, or `meters_per_unit` must be an explicit positive finite number; if both are supplied they must agree.

The source is fixed as standard GLB 2.0: right `+X`, up `+Y`, front `+Z`, right-handed, `1.0` meter per unit, with glTF `node.matrix` input accepted in its specified 16-float column-major storage and converted to row-major matrices in the manifest. Both `source_to_target` and `target_to_source` are stored as row-major 4x4 nested arrays and use column-vector multiplication. The manifest states matrix direction, storage convention, source and target axes, handedness, meters per unit, hierarchy roots and scale policy.

Anchors for the default Z-up centimeter target are:

| Space | Coordinates |
| --- | --- |
| Z-up meters | `(1, 2, 3)` |
| Standard GLB Y-up meters | `(1, 3, -2)` |
| Independent Z-up centimeters | `(100, 200, 300)` |
| Original STL, Y-forward Z-up millimeters | `(1000, 2000, 3000)` |

A source GLB exported from a centimeter scene already has Blender's `scale_length` applied once by standard GLB export (root scale `0.01` with raw centimeter-local geometry is normal). `convert_basis` does not inspect or reapply scene `scale_length`; it treats the direct parent GLB as normalized standard meters and applies the target unit conversion exactly once. The manifest records this policy explicitly and the test suite verifies a centimeter source fixture yields `(100, 200, 300)` world centimeters rather than double-scaling.

The artifact contains:

- `coordinate_manifest` with source/target declarations, `source_to_target`, `target_to_source`, scale factors, matrix convention text, no-reflection statement and explicit `scale_length` application policy.
- `hierarchy` with roots and node count.
- `bounds` with source world meter bounds and target world unit bounds, including shared mesh instances.
- `nodes` preserving index, name, `bk_id`, extras, parent, children and shared mesh reference. Each node records its source local matrix, target local matrix, target world matrix, target local pivot, target world pivot and row-major storage convention. Local transforms are conjugated by the coordinate transform, preserving rotation, scale, hierarchy and pivots.
- `meshes` preserving mesh order, sharing and per-primitive ordered triangle indices, positions, normals, tangents, texture coordinate `TEXCOORD_0`, triangle counts, vertex counts and material bindings. Positions are converted to target local units; normals and tangent xyz are rotated by the proper target basis; tangent handedness `w`, UVs, ordered indices and material bindings are preserved. Shared meshes remain one mesh referenced by multiple node instances.
- `material_references` with `self_contained: false`, embedded flags false, an explicit dependency on the parent GLB material definitions and textures/images, and each referenced material index, name and primitive mapping. Geometry-only copies do not embed materials, textures or images.

The first sample accepts static triangle meshes with `POSITION`, optional `NORMAL`, `TANGENT` and `TEXCOORD_0`, float32 geometry attributes, dense accessors, unsigned index components, affine node transforms with positive nonzero determinant, one active scene and all nodes reachable from scene roots. It rejects extensions/variants, animations, skins, morph targets/weights, cameras, multiple scenes, orphan nodes, non-triangle modes, unsupported attributes, sparse/normalized accessors, singular transforms and reflections. Non-mesh images/textures are not embedded; their dependency is explicit. An identity target (Y-up meters to Y-up meters) is skipped (`identity_coordinate_conversion`) rather than published as an optimization. Coordinate conversion is not a byte-size optimization; `byte_delta` may be positive and the report does not claim byte reduction.

`verify` independently rereads the source GLB and JSON artifact. It recomputes the target basis and forward/inverse matrices from the manifest's declared axes and unit, checks matrices and scale factor against them, checks handedness and the no-double-scaling policy, requires the expected manifest and target declaration to match, and then verifies node hierarchy, source/target/world matrices, pivots and their inverse errors, shared instances, per-vertex forward target values, independent inverse per-point errors, normals, tangents, UVs, ordered triangle indices, oriented face cross-product winding/area, material bindings, material dependency declarations and source/target world bounds. Tampered coordinates, winding, bindings, matrices, axis metadata or policy text, and forged expected reports all fail.

## Error and status codes

Common codes include `INVALID_PARAMS`, `INVALID_OPTION`, `OUTPUT_EXISTS`, `OUTPUT_OVERLAP`, `OUTPUT_WRITE_FAILED`, `PARENT_READ_FAILED`, `PARENT_IDENTITY_MISMATCH`, `PARENT_CHANGED`, `INVALID_GLB`, `UNSUPPORTED_GLB`, `INVALID_PNG`, `UNSUPPORTED_PNG`, `UNSUPPORTED_IMAGE`, `SHARED_BUFFER`, `CLOSED_ASSET_REQUIRED`, `UNSUPPORTED_CONTENT`, `DYNAMIC_CONTENT`, `SINGULAR_TRANSFORM`, `REFLECTION_UNSUPPORTED`, `INVALID_EXPECTED`, `VERIFY_FAILED` and `NOT_APPLIED`. Each error carries a message, hint and optionally structured details such as PNG rejection reason, shared references or changed JSON paths.

## Verification and tests

Run the module tests with:

```sh
cargo test --locked --test asset_copy
```

The test suite exercises explicit closed-asset material merging with index shifts and full old/new mappings; rejection of named, `bk_id`/extras, unknown-field, unequal, unreferenced and extension/variant material records; fresh-output and parent-preservation rules; PNG lossless recompression with hidden RGB under transparent alpha, safe ancillary chunks, unrelated later bufferViews and strict-benefit skipping; rejection of 16-bit, APNG, unknown chunks and shared bufferViews; tamper detection for material refs, binary bytes, hidden RGB, alignment, references and forged reports; coordinate anchors, rotated parent nodes, matrix column-major input, two shared mesh instances, centimeter source scale policy, bounds, inverse errors, oriented faces, reflection/singular/dynamic/extension rejection and axis/matrix/policy tamper detection. When Baku 0.7.5 is available through `BK_BA` or `PATH`, a test reopens the merged GLB and repacked PNG GLB in fresh isolated Baku sessions with `scripts/glb.js` and `scripts/inspect.js`; otherwise it prints a skip notice.

## First-sample gaps

The following remain intentionally out of scope until review:

- `merge_materials` only merges explicit, closed-asset, anonymous, extension-free, byte-equivalent material records. Materials with names, `bk_id`, external index addressing, variants or unknown dependencies are skipped, never deleted.
- `repack_png` only recompresses supported 8-bit non-interlaced PNGs with safe chunks. 16-bit, palette, interlaced, `tRNS`, APNG, unknown chunks and shared bufferViews are rejected; JPEG and other formats are left untouched. Byte compression does not change image count or maximum edge pixel budgets.
- `convert_basis` is geometry-only for static single-scene extension-free triangle meshes. Material definitions and texture/image payloads remain external dependencies; reflections, singular transforms, dynamic content, cameras and unsupported attributes are rejected. Its output is a versioned JSON mesh/coordinate artifact, not a replacement GLB/STL.
- Shared CLI wiring, delivery digest/storage binding, CLI-level reporting envelopes, material merging with other equivalence criteria, broader PNG formats, texture compression and axis/unit targets beyond explicit signed bases are left for the next expansion after review.
