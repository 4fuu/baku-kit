# Optimization and independent asset copies

Baku Kit derives game LOD/collision artifacts inside the `game` delivery profile and provides `bk asset-copy` for independent verified copies of a GLB. Both work on copies or new outputs and never modify the parent GLB or frozen source.

## Game delivery optimization

```sh
bk deliver OUT --profile game
```

The `game` profile first exports and verifies the baseline `web/asset.glb`, then derives `game/lod1.glb` and an independent `game/collision.glb` from that exact GLB in isolated disposable sessions. Each artifact is exported with `scripts/glb.js`, reopened and verified in a second fresh isolated runtime, parsed independently in Rust, and bound to the baseline digest before publication. The baseline GLB must fit 200,000 triangles and 4096 px maximum texture edge.

Fixed profile configuration:

| Setting | Value |
| --- | --- |
| LOD / collision decimation ratios | `0.5` (LOD level 1) / `0.2` (collision) |
| Minimum part triangles | `16`; smaller parts or targets are preserved as `preserved_minimal` |
| Preservation | boundaries `true`, sharp `false`, UV seams `true` for LOD and `false` for collision |
| Duplicate welding | exact duplicate positions welded on the disposable work mesh |
| Bounds / surface error limits | `0.02` / `0.05` of each part's own source diagonal (global scene diagonal also enforced) |
| Collision hit limit | `0.05` per applicable class ratio, `20 × 20` rays per axis per MESH part |

A minimal asset or preservation constraints that reduce no part return `NO_REDUCTION`; the derived role stays unbound, its required check is `skipped`, and publication is blocked. A derived artifact with any failed/rejected check is never published as a passing game package. Each LOD must be strictly smaller than its parent and the collision artifact is independent of the visual LOD chain; the profile verifies decoded 8-bit RGBA pixel equality for original 8-bit source/artifact images (byte-identical PNG encoding is not required), material names/PBR/links, material assignments, UV bindings, image inventory and collision occupancy evidence. Collision ratios use separate class denominators (`mismatch_ratio`, `hole_false_hit_ratio` = null when no hole rays, `solid_miss_ratio`, `depth_mismatch_ratio`) and must pass for every part and the summary.

### Direct optimizer script

`scripts/optimize.js` is available for diagnostics on disposable `.blend` copies opened from a final GLB:

```sh
ba --runtime-dir "$RT" --session opt script.run --path scripts/optimize.js \
  --params '{"action":"derive","kind":"lod","level":1,"ratio":0.5,"parent":{"sha256":"<64 hex>"}}'
```

`action: "derive"` requires a non-empty disposable `D.filepath`, `kind` (`"lod"` or `"collision"`), finite `ratio` in `(0,1)`, `level` (`1..64` for LOD, omitted for collision) and a caller-supplied `parent` identity `{sha256, bytes?, path?}`. Optional parameters and defaults: `min_part_triangles: 16`, `preserve_boundaries: true`, `preserve_sharp: true`, `preserve_uv_seams: true`, `weld_duplicate_vertices: true`, `max_bounds_error_ratio: 0.02`, `max_surface_error_ratio: 0.05`, `max_collision_hit_mismatch_ratio: 0.05`. The script mutates only the disposable copy; the caller exports the new GLB with `scripts/glb.js` and verifies it in a fresh runtime with `action: "verify"`, passing the unmodified derive report as `expected`, the artifact identity and, for LOD level 2+, `previous_triangles`. `verify` is read-only and recomputes geometry/material/UV/bounds/surface/collision checks independently.

The optimizer supports static local `MESH`/`EMPTY` final-GLB content with embedded images. Cameras, lights, armatures, curves, actions, skins/vertex groups, shape keys, modifiers, constraints, instanced empties, linked libraries and missing/unloaded images are rejected (`UNSUPPORTED_CONTENT`). Only exact duplicate vertex positions are welded; custom split normals and sharp-edge attributes are not carried into the rebuilt work mesh (glTF export recomputes normals). Surface error is deterministic bidirectional sampling of vertices plus four interior barycentric points per triangle, not a continuous Hausdorff or volume proof; collision occupancy is a deterministic ray grid, not exhaustive collision or physics validation. Collision output is a simplified static triangle-mesh candidate only, not solid, watertight, convex or rigid-body certified. Material merging, texture compression, axis/unit conversion inside the optimizer and multi-level LOD chains in delivery remain out of scope.

The direct script regression runs with `BK_BA=/path/to/ba bash tests/optimize.sh`.

## Independent asset copies

```sh
bk asset-copy parent.glb --out smaller.glb --params '{"kind":"repack_png"}'
```

`PARENT` must be an embedded, self-contained, extension-free GLB (one embedded BIN buffer, images embedded through buffer views, no external URIs or extensions). `NEW` must not exist; `repack_png` and `merge_materials` write `.glb`, while `convert_basis` writes `.json`. `--params` accepts JSON, `@FILE` or `-`. The CLI owns `action`, `parent`, `artifact` and `out`; callers must not pass them in params. The wrapper hashes the parent, derives into staging, runs internal verification from the actual parent and artifact files, rereads the parent and publishes only after every check passes. A skipped or failed operation publishes nothing and leaves the parent untouched.

See [Independent asset copies](asset_copy.md) for the full parameter and verification contracts.

### `repack_png`

Optionally pass `"targets"` as an array of embedded PNG image indices or names; without it every embedded PNG is considered and non-PNG images such as JPEG remain untouched. Only 8-bit, non-interlaced L/LA/RGB/RGBA PNGs with contiguous IDAT and supported safe ancillary chunks are accepted. 16-bit, palette/indexed, interlaced, `tRNS`, APNG, unknown chunks and shared buffer views are rejected (`UNSUPPORTED_PNG`, `SHARED_BUFFER`). IHDR and safe ancillary chunk bytes/order are preserved; only IDAT is recompressed at level 9 across filters, choosing the smallest candidate that round-trips every decoded channel byte including hidden RGB under alpha zero. A PNG is replaced only when strictly smaller, buffer views stay aligned and all other payload bytes are unchanged; the whole GLB must also shrink or the operation is skipped (`no_png_improvement`, `not_beneficial_file_size`). Image count and maximum texture-edge budgets do not change.

### `merge_materials`

Requires `"closed_asset": true` and explicit `"merge_groups": [[1,2], ...]` of original material indices; each group needs at least two distinct non-overlapping indices. A group merges only when every index is referenced by a primitive, the group spans at least two primitives, every material record is anonymous (no name, extras/`bk_id` or extensions) and uses only standard material fields, and all records in the group are completely equal including textures, samplers, transforms, alpha and sidedness. The lowest original index is kept and primitive references are remapped. Named materials (even `LeftPaint`/`RightPaint`) are always skipped, never renamed; unequal or unapplied groups yield `skipped` with reasons and no output (`no_merge_groups_applied` or `not_beneficial_file_size`). Verify rejects tampered material records, references, non-material JSON or BIN bytes.

### `convert_basis`

```sh
bk asset-copy parent.glb --out copy.json --params \
  '{"kind":"convert_basis","target":{"left":"X","up":"Z","front":"-Y","unit":"cm"}}'
```

`convert_basis` creates a versioned `bk.asset-copy.mesh/1` JSON geometry artifact with an embedded `bk.coordinate-manifest/1`; it is not a replacement GLB/STL and is not a byte-size optimization. The source is standard glTF 2.0 (left `+X`, up `+Y`, front `+Z`, right-handed, 1 metre per unit). `target.left`, `target.up` and `target.front` are signed target axes for the model's semantic left/up/front directions and must form a proper Cartesian basis with determinant `+1`; `right` is rejected and reflections fail (`REFLECTION_UNSUPPORTED`). `target.unit` accepts `m`, `cm` or `mm`, or `meters_per_unit` accepts a positive finite number (if both are present they must agree). An identity target (Y-up metres to Y-up metres) is skipped/rejected.

The artifact contains the coordinate manifest (source/target declarations, row-major forward/inverse matrices, scale and scale-length policy), hierarchy, bounds, nodes with local/world matrices and pivots, shared mesh instances, ordered triangle indices/positions/normals/tangents/`TEXCOORD_0`, and `material_references` marked `self_contained: false` depending on the parent GLB's materials/textures. It is geometry-only: it does not embed material, texture or image payloads. Only static single-scene triangle meshes with dense float32 attributes and affine transforms are accepted; extensions/variants, animations, skins, morph targets, cameras, multiple scenes, orphan nodes, non-triangle modes, sparse/normalized accessors, singular transforms and reflections are rejected. Verify recomputes the manifest, matrices, pivots, forward and inverse positions/normals/tangents, winding and material references from the actual files and rejects tampering.

### Common limits and tests

- All asset-copy operations require embedded, self-contained, extension-free GLBs; external buffers/images, relative URIs and unknown extensions fail in both derive and verify.
- Material merging skips named/unequal/non-anonymous records; PNG repacking supports only the listed 8-bit PNG subset; coordinate conversion is geometry-only JSON. Texture compression, broader material merging and additional axis/unit targets remain out of scope.
- Common errors: `INVALID_PARAMS`/`INVALID_OPTION`, `OUTPUT_EXISTS`/`OUTPUT_OVERLAP`/`OUTPUT_WRITE_FAILED`, `PARENT_READ_FAILED`/`PARENT_CHANGED`, `INVALID_GLB`/`UNSUPPORTED_GLB`/`EXTERNAL_DEPENDENCY`, `UNSUPPORTED_PNG`/`INVALID_PNG`/`UNSUPPORTED_IMAGE`/`SHARED_BUFFER`, `CLOSED_ASSET_REQUIRED`/`UNSUPPORTED_CONTENT`/`DYNAMIC_CONTENT`/`SINGULAR_TRANSFORM`/`REFLECTION_UNSUPPORTED` and `VERIFY_FAILED`.
- Rust tests: `cargo test --locked --test asset_copy` (with Baku 0.7.5 available for reopen coverage).
