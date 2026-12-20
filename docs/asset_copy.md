# Independent asset copies

Run `bk asset-copy` on a self-contained, extension-free GLB. Each command reads the original file and writes a separate copy without opening a Baku session. Choose a new output path in an existing directory.

```sh
bk --json asset-copy source.glb --out smaller.glb --params '{"kind":"repack_png"}'
bk --json asset-copy source.glb --out merged.glb --params '{"kind":"merge_materials","closed_asset":true,"merge_groups":[[1,2]]}'
bk --json asset-copy source.glb --out mesh.json --params '{"kind":"convert_basis","target":{"left":"X","up":"Z","front":"-Y","unit":"cm"}}'
```

Only declare `closed_asset` when no external consumer depends on the original material indices. The example requests anonymous, identical materials 1 and 2. The coordinate JSON refers to the original GLB for materials. Keep that GLB; the JSON does not replace a standard GLB or STL delivery.

Check `data.status`: `applied` publishes a verified file, while `skipped` succeeds without creating a file. The CLI computes SHA-256 and byte counts from disk, reads the staged file back against the requested operation, rechecks the source and publishes by hard link without replacing existing files. The destination filesystem must support hard links. These checks do not certify a delivery profile.

The module is pure Rust and uses only `std`, `serde_json` and the already-present `image` dependency. It adds no direct Cargo dependency, requires no Node.js runtime and contains no SHA-256 implementation. Delivery computes and binds parent, child and attachment SHA-256 digests and byte counts. The module reads actual parent/artifact bytes, validates a caller-supplied `sha256` format if present and echoes it as `digest_source: "caller_supplied"`; that digest is not treated as proof of content. Report `tool_versions` identifies the module schema and crate version; delivery binds the pinned Baku 0.7.5 freeze and tool version around operations.

## Internal Rust interface

The module exposes two JSON-in/JSON-out functions:

- `derive(params: &Value) -> Result<Value, Error>`
- `verify(params: &Value) -> Result<Value, Error>`

`derive` requires `kind`, `parent`, `out` and kind-specific options, with optional `action: "derive"`. `verify` requires `kind`, `parent`, `artifact` and the same authorized kind-specific operation parameters, with optional `action: "verify"`. `verify` does not consume a derive report or an arbitrary `expected` object. Passing `expected` or any other unknown field fails with `INVALID_OPTION`.

Both `derive` and `verify` accept only embedded self-contained GLBs: at most one embedded BIN buffer with no external buffer URI, every image embedded through a `bufferView` with no external image URI, and no extensions anywhere (`extensions`, `extensionsUsed`, `extensionsRequired`, material variants or primitive extensions). External dependency URIs fail with `EXTERNAL_DEPENDENCY`; unknown extensions fail with `UNSUPPORTED_CONTENT` reason `unknown_extensions`. These checks apply to both parent and, for GLB artifacts, child files before any reordering or payload comparison.

`parent` and `artifact` are objects with a required `path`, optional `sha256` (64 lowercase hex characters) and optional `bytes`. `out` must be a fresh non-existent file path that does not alias the parent. A successful `applied` derive writes one fresh file after internal recomputation; a `skipped` derive publishes nothing and leaves the parent untouched. Failed operations publish nothing and remove partial files. `finish_output` moves output bytes without cloning, and removes the output if the parent re-read fails or the parent bytes changed during the operation. Errors expose `code`, `message`, `hint`, optional `details` and `to_json()`.

Derive reports use `schema: "bk.asset-copy.derive/1"`, `ok`, `action`, `kind`, `status`, `reason`, `parent`, `artifact` (`null` when skipped), normalized `params`, `tool_versions`, `mapping`, `measurements`, `checks` and `losses`. Verify reports use `schema: "bk.asset-copy.verify/1"`, `ok: true`, `read_only: true`, `changed: false`, `kind`, `status: "verified"`, echoed parent/artifact summaries, `authorized` operation parameters, `tool_versions`, `mapping`, `checks` and recomputed `measurements`. Verify does not include an `expected` report and never claims `expected_report_consistent`.

## `merge_materials`

`merge_materials` requires `closed_asset: true` and explicit `merge_groups` (groups of original material indices from the parent). Missing or false closed-asset declaration fails with `CLOSED_ASSET_REQUIRED`. Each group has at least two distinct original indices and groups may not overlap.

A group is merged only when all of the following hold:

- Every index is referenced by at least one mesh primitive and the group references at least two distinct primitives.
- Every material record is anonymous (no `name`), has no `extras` (including no `bk_id`), no `extensions`, and only standard material fields (`pbrMetallicRoughness`, `normalTexture`, `occlusionTexture`, `emissiveTexture`, `emissiveFactor`, `alphaMode`, `alphaCutoff`, `doubleSided`).
- Material records are completely equal, including shared texture indices, texture transform fields, sampler references, alpha mode, double-sidedness and normal strength. Materials that look the same in pixels but differ in UV sets, samplers, alpha, sidedness, normal strength or texture transforms are skipped.

Named materials are always skipped with `named_material_not_anonymous`. Names are never stripped or guessed, including real Baku exports where two materials differ only by names such as `LeftPaint` and `RightPaint`. Materials with extras, `bk_id`, unknown fields or unequal records are skipped with their reason. If no group applies, derive returns `skipped` with `no_merge_groups_applied` and publishes nothing.

For applied groups the kept record is the lowest original index. Removed records are deleted, every primitive reference is remapped and the complete old-to-new `material_index_map`, kept/removed indices, group decisions, per-primitive old/new references and node binding mapping are reported. The JSON binary chunk is preserved byte-for-byte, all non-material JSON content is preserved, and the output GLB must be strictly smaller or derive skips with `not_beneficial_file_size`.

`verify` consumes only the real parent/artifact GLBs and authorized `closed_asset` and `merge_groups`. It validates both files are embedded self-contained and extension-free, recomputes the merge plan from parent and authorized groups, rejects groups that do not apply, checks artifact materials equal exactly the authorized kept records in order, checks primitive references equal the authorized mapping, checks non-material JSON and BIN are unchanged, and requires strict byte reduction. Wrong groups, unauthorized material deletions, renamed/unequal records, tampered references or non-strict copies fail with `VERIFY_FAILED`.

## `repack_png`

`repack_png` accepts an optional `targets` array of image indices or image names. Without `targets`, all embedded PNG images are considered and non-PNG images such as JPEG remain byte-for-byte untouched and reported as ignored. Explicit targets must resolve to embedded PNG images on the parent.

The PNG policy is strict:

- Only 8-bit, non-interlaced PNGs with color type L (0), LA (4), RGB (2) or RGBA (6) and contiguous IDAT chunks are supported.
- 16-bit PNGs are rejected with `UNSUPPORTED_PNG` reason `bit_depth`; there is no 16-bit-to-8-bit downgrade.
- Palette/indexed (`PLTE`), `tRNS`, interlaced PNG, animated PNG (`acTL`, `fcTL`, `fdAT`), unknown critical chunks and unknown or unsafe ancillary chunks are rejected.
- Supported safe ancillary chunks are `sRGB`, `gAMA`, `cHRM`, `iCCP`, `pHYs`, `tEXt`, `zTXt`, `iTXt`, `tIME`, `bKGD`, `sBIT` and `eXIf`; their raw chunk bytes and order are preserved before and after IDAT.
- IHDR is preserved byte-for-byte. Only IDAT is recompressed with the existing `image` crate at level 9 across several filters, choosing the smallest candidate that round-trips every decoded channel byte at the original bit depth, color type, dimensions and hidden RGB values under alpha zero. No premultiplication or channel reduction is performed.
- A PNG is replaced only when the new PNG is strictly smaller. Rebuilt bufferViews are 4-byte aligned, offsets and lengths after a replaced image are updated, all other bufferView payloads are byte-for-byte preserved, all bufferView references remain unchanged, and the whole GLB must be strictly smaller or derive skips (`no_png_improvement` or `not_beneficial_file_size`).
- A target image bufferView must have exactly one reference, its own `images[i].bufferView`, and bufferViews may not overlap. Shared bufferViews fail with `SHARED_BUFFER` before rewriting. External buffers or image URIs and unknown extensions fail before rewriting.

The derive report lists every image with status, reason, old/new PNG bytes, dimensions, color type, preserved chunks, IDAT sizes, decoded pixel flags, bufferView offsets and lengths, and package byte counts. Losses state pixel losslessness and that byte compression does not reduce image count or maximum edge pixel budgets.

`verify` consumes only parent, artifact and authorized `targets`. It checks both files are embedded self-contained and extension-free, verifies non-buffer-layout JSON is unchanged, checks 4-byte alignment, non-overlap, bounds and zero padding, identifies changed payloads from actual bytes, rejects any changed view not owned by an authorized embedded PNG image, rejects shared/changed view references, parses and decodes every replaced PNG independently, compares IHDR and safe chunks, compares all decoded channel bytes including hidden RGB, requires every replaced PNG and the whole GLB to be strictly smaller, and rejects an artifact with no replaced PNG payload. Wrong targets, altered metadata, altered unrelated views, unknown extensions and non-strict copies fail.

## `convert_basis`

`convert_basis` creates a fresh versioned JSON artifact (`bk.asset-copy.mesh/1`) containing static mesh data and an integrated coordinate manifest (`bk.coordinate-manifest/1`). It does not produce or overwrite a standard GLB or STL file; original GLB/STL outputs and format gates remain unchanged.

The target is explicit:

```json
{
  "action": "derive",
  "kind": "convert_basis",
  "parent": {"path": "/staging/parent.glb"},
  "out": "/staging/copy.json",
  "target": {"left": "X", "up": "Z", "front": "-Y", "unit": "cm"}
}
```

Per Khronos glTF 2.0, `+Y` is up, the front side faces `+Z`, and the left side faces `+X`. The manifest and parameters therefore use `left`, not `right`; the old `right` spelling is rejected. `target.left`, `target.up` and `target.front` are signed target axes for the model's semantic left, up and front directions and must form a proper signed Cartesian basis with determinant `+1`. Target reflections fail with `REFLECTION_UNSUPPORTED`; faces are never silently flipped. The existing matrices, anchors and triangle winding are unchanged by this naming correction. `target.unit` may be `m`, `cm` or `mm`, or `meters_per_unit` may be an explicit positive finite number; if both are supplied they must agree.

The source is fixed as standard GLB 2.0: left `+X`, up `+Y`, front `+Z`, right-handed, `1.0` meter per unit. glTF `node.matrix` input is accepted in its specified 16-float column-major storage and converted to row-major matrices in the manifest. Both `source_to_target` and `target_to_source` are stored as row-major 4x4 nested arrays and use column-vector multiplication. The manifest states source and target signed axes, handedness, meters per unit, matrix storage/direction, hierarchy roots and scale policy.

Anchors for the default Z-up centimeter target are:

| Space | Coordinates |
| --- | --- |
| Z-up meters | `(1, 2, 3)` |
| Standard GLB Y-up meters | `(1, 3, -2)` |
| Independent Z-up centimeters | `(100, 200, 300)` |
| Original STL, Y-forward Z-up millimeters | `(1000, 2000, 3000)` |

A source GLB exported from a centimeter scene already has Blender's `scale_length` applied once by standard GLB export (root scale `0.01` with raw centimeter-local geometry is normal). `convert_basis` does not reapply scene `scale_length`; it treats the parent GLB as normalized standard meters and applies the target unit conversion exactly once. The manifest records this policy and tests verify a centimeter source fixture yields `(100, 200, 300)` world centimeters rather than double-scaling.

The artifact contains:

- `coordinate_manifest` with source/target declarations using `left`/`up`/`front`, `source_to_target`, `target_to_source`, scale factors, matrix convention, axis semantics, no-reflection statement and `scale_length` policy.
- `hierarchy` with roots and node count.
- `bounds` with source world meter bounds and target world unit bounds, including shared mesh instances.
- `nodes` preserving index, name, `bk_id`, extras, parent, children and shared mesh reference. Each node records source local matrix, target local matrix, target world matrix, target local pivot, target world pivot and row-major storage convention.
- `meshes` preserving mesh order, sharing and per-primitive ordered triangle indices, positions, normals, tangents, `TEXCOORD_0`, triangle counts, vertex counts and material bindings. Shared meshes remain one mesh referenced by multiple node instances.
- `material_references` with `self_contained: false`, embedded flags false, an explicit dependency on parent GLB material definitions and textures/images, and each referenced material index, name and primitive mapping. Geometry-only copies do not embed materials, textures or images.

The first sample accepts static triangle meshes with `POSITION`, optional `NORMAL`, `TANGENT` and `TEXCOORD_0`, float32 geometry attributes, dense accessors, unsigned index components, affine node transforms with positive nonzero determinant, one active scene and all nodes reachable from scene roots. It rejects extensions/variants, animations, skins, morph targets/weights, cameras, multiple scenes, orphan nodes, non-triangle modes, unsupported attributes, sparse/normalized accessors, singular transforms and reflections. An identity target (Y-up meters to Y-up meters) is skipped by derive and rejected by verify. Coordinate conversion is not a byte-size optimization; `byte_delta` may be positive.

`verify` consumes only the real parent/artifact files and authorized `target`. It independently parses the embedded self-contained parent, recomputes the target basis, matrices and expected manifest from the authorized target and source hierarchy, and rejects a manifest mismatch (wrong target, swapped axes or tampered metadata). It verifies hierarchy, source/target/world matrices, pivots and inverse pivot errors, shared instances, per-vertex forward positions and independent inverse positions, actual child normals and tangents in both forward and inverse directions (the inverse rotates actual child attributes, not predicted values), ordered triangle indices and oriented face cross-product winding/area, material bindings and exact dependency declarations, per-instance world points and world inverse errors, and source/target bounds against actual child geometry. Unknown top-level/node/mesh/primitive/binding fields and extension fields in the artifact are rejected. Tampered coordinates, normals, tangents, winding, bindings, matrices, axes, policy text, bounds or wrong target parameters fail.

## Error and status codes

Common codes include `INVALID_PARAMS`, `INVALID_OPTION`, `OUTPUT_EXISTS`, `OUTPUT_OVERLAP`, `OUTPUT_WRITE_FAILED`, `PARENT_READ_FAILED`, `IDENTITY_MISMATCH`, `PARENT_CHANGED`, `INVALID_GLB`, `UNSUPPORTED_GLB`, `EXTERNAL_DEPENDENCY`, `INVALID_PNG`, `UNSUPPORTED_PNG`, `UNSUPPORTED_IMAGE`, `SHARED_BUFFER`, `CLOSED_ASSET_REQUIRED`, `UNSUPPORTED_CONTENT`, `DYNAMIC_CONTENT`, `SINGULAR_TRANSFORM`, `REFLECTION_UNSUPPORTED` and `VERIFY_FAILED`. Each error carries a message, hint and optionally structured details such as PNG rejection reason or shared references.

## Verification and tests

Run:

```sh
cargo fmt -- --check
cargo clippy --locked --test asset_copy -- -D warnings
cargo test --locked --test asset_copy
```

The test suite covers material merge positives with index shifts and full mappings; named, extras/`bk_id`, unknown-field, unequal and unreferenced skips; fresh-output and parent-preservation rules; PNG lossless recompression with hidden RGB, safe chunks, later bufferViews and strict-benefit skipping; 16-bit/APNG/unknown-chunk/shared-buffer rejection; tamper detection for material refs, binary bytes, hidden RGB, alignment, references and extensions; coordinate anchors, rotated parent, column-major matrix input, shared instances, centimeter scale policy, left semantics, bounds, forward/inverse positions, actual-child normal/tangent inverse errors, world instance inverse errors, reflections/singular/dynamic/extension rejection and tamper detection. It also verifies old whole-report `expected` input is rejected, forged report counts do not affect recomputation, wrong merge groups and wrong PNG/coordinate targets fail, and non-strict copies fail.

When Baku 0.7.5 is available through `BK_BA` or `PATH`, tests create a real centimeter-scene Baku GLB with embedded low-compression PNG and two named materials `LeftPaint` and `RightPaint`, then exercise: named material merge skip without name stripping; PNG repack applied/verified with fresh-session Baku reopen; coordinate conversion applied/verified with `LeftPart` remaining on target `+X`; and fresh-session reopen of the merged/PNG GLBs. If Baku 0.7.5 is absent, Baku-dependent tests print a skip notice.

## First-sample limits

- All operations require embedded self-contained, extension-free GLBs. External buffers/images, relative URIs and unknown extensions are rejected in both derive and verify.
- `merge_materials` only merges explicit closed-asset anonymous extension-free byte-equivalent material records. Named materials, `bk_id`/extras, external index addressing, variants and unknown dependencies are skipped, never deleted or renamed.
- `repack_png` only recompresses supported 8-bit non-interlaced PNGs with safe chunks. 16-bit, palette, interlaced, `tRNS`, APNG, unknown chunks and shared bufferViews are rejected; JPEG and other formats are untouched. Byte compression does not change image count or maximum edge pixel budgets.
- `convert_basis` is geometry-only for static single-scene extension-free triangle meshes. Material definitions and texture/image payloads remain external dependencies; reflections, singular transforms, dynamic content, cameras and unsupported attributes are rejected. Its output is a versioned JSON mesh/coordinate artifact, not a replacement GLB/STL, and it is not a byte-size optimization.
- Shared CLI wiring, delivery digest/storage binding, CLI reporting envelopes, broader material merging rules, broader PNG formats, texture compression and additional axis/unit targets remain for later expansion after review.
