# Optimization: derived LODs and collision meshes

`scripts/optimize.js` is the Phase 3 optimization first sample for Baku 0.7.5. It runs on CPU inside Baku's Psychoscript runtime (no imports, no Node.js dependency) and derives reduced LOD GLBs and a simplified per-part collision GLB from a **final delivery GLB**, always in an isolated disposable copy. `scripts/optimize.js`, `tests/optimize.sh` and this document are the only files added on this branch; the shared CLI, delivery pipeline and Rust sources are unchanged and no `src/optimize.rs` is needed for this script-level sample.

The sample implements geometry optimization only: `derive` and read-only `verify`. Material merging, texture compression, axis/unit conversion, convex decomposition, LOD generation in one call and delivery/CLI wiring are deferred until this first sample is reviewed.

```sh
ba --runtime-dir "$RT" --session opt script.run --path scripts/optimize.js \
  --params '{"action":"derive","kind":"lod","ratio":0.5,"level":1,"parent":{"sha256":"<64 hex>","bytes":123}}'
```

## Verified environment

- Linux x64 orb with 2 vCPU, no GPU; `BAKU_GPU=0`, CPU mesh operations only.
- Baku `0.7.5 (9664773 2026-12-18)`; bundled Blender `5.3.0`.
- Python 3 and `jq` drive `tests/optimize.sh`; Baku is invoked directly with `ba script.run`. No Node.js packages, ImageMagick or network access are required by the optimizer or its test.

## Script contract

The single params object is validated before any scene write. Unknown fields, wrong types, out-of-range values and unsupported scenes return a structured failure envelope:

```json
{
  "ok": false,
  "changed": false,
  "error": {
    "code": "UNSUPPORTED_CONTENT",
    "message": "unsupported active-scene object type CAMERA on \"Camera\"",
    "hint": "Optimization supports only static MESH and EMPTY objects from the final GLB",
    "details": { "part": "Camera", "type": "CAMERA" }
  }
}
```

`derive` failures are all returned as this envelope before commit, with `changed: false`; temporary work objects/meshes are removed and the disposable scene is byte-equivalent to its pre-call state. Failures after a commit has started throw so `script.run` rolls the session back; post-commit checks verify part identity, triangle counts and removal of all `BK_Optimize_Work_*` helpers.

### `action: "derive"`

Requires an opened disposable `.blend` copy (`D.filepath` non-empty) created from the final GLB (see [Wiring contract](#wiring-contract)). The script never saves that `.blend`; the caller exports the mutated copy to a **new** GLB path with `scripts/glb.js export`.

| Field | Rules and default | Meaning |
| --- | --- | --- |
| `kind` | `"lod"` or `"collision"` | Artifact role; selects the reporting checks. |
| `ratio` | finite number `0 < ratio < 1` | Requested fraction of triangles to keep for eligible MESH parts. Passed to `ba.mesh.decimate` as the collapse ratio. |
| `level` | integer `1..64` for `lod`; omitted for `collision` | LOD index; base GLB is LOD 0. |
| `parent` | required `{sha256, bytes?, path?}`; `sha256` is 64 lowercase hex | Caller/delivery-computed identity of the final base GLB. Echoed in the result with `digest_source: "caller_supplied"`. The script contains no SHA-256 implementation. |
| `min_part_triangles` | integer `1..1000000`, default `16` | MESH parts with at most this many triangles, or whose rounded target would be below it, are preserved unchanged and reported as `policy: "preserved_minimal"` (never claimed reduced). |
| `preserve_boundaries` | boolean, default `true` | Forwarded to `ba.mesh.decimate`. |
| `preserve_sharp` | boolean, default `true` | Forwarded to `ba.mesh.decimate` on the work mesh. |
| `preserve_uv_seams` | boolean, default `true` | Forwarded to `ba.mesh.decimate` on the work mesh. |
| `weld_duplicate_vertices` | boolean, default `true` | Welds exact duplicate vertex positions on the disposable work mesh before decimation. |
| `max_bounds_error_ratio` | finite number in `(0, 1]`, default `0.02` | Maximum global or per-part world-bounds deviation as a fraction of the source bounding-box diagonal. |
| `max_surface_error_ratio` | finite number in `(0, 1]`, default `0.05` | Maximum source-vertex-to-artifact-surface distance as a fraction of the source bounding-box diagonal. |

Scene requirements (validated before writes):

- Active-scene objects must be static `MESH` or `EMPTY` objects only. Cameras, lights, armatures, curves and other types are rejected with `UNSUPPORTED_CONTENT`; instanced empties, modifiers, constraints, shape keys, vertex groups (rig/skin content), actions, linked libraries and missing/unloaded external images are rejected too.
- Every collected part (all MESH objects and their EMPTY ancestors, matching `scripts/inspect.js`) must have a unique non-empty string `bk_id`. Labels default to object names as in `glb.js`/`inspect.js`.
- At least one MESH part must have positive area; zero-triangle or zero-area/collapsed meshes return `EMPTY_MESH`. Non-finite matrices or coordinates return `INVALID_GEOMETRY`.
- If no part meets the `min_part_triangles`/`ratio` eligibility rules, or decimation under the active preserve flags reduces no part, `derive` returns `NO_REDUCTION` with explicit details (`eligible_parts`, `source_triangles`, resolved policies or the active constraint settings). A minimal asset such as a single 12-triangle box is never exported as a reduced copy; delivery must record it as unavailable/skipped rather than pass.

Work-mesh welding is needed because Baku's glTF import commonly splits vertices per face, normal or UV seam: a 1024-quad smooth shell arrived as 4096 split vertices for 2048 triangles, causing `preserve_boundaries` and `preserve_uv_seams` to block every collapse. On the disposable work mesh only, exact duplicate positions are merged; material slots, per-face `material_index`, polygon `use_smooth`, per-loop UV layers and triangle count are copied. The source mesh is not modified until commit. `weld_duplicate_vertices` counts are reported per part. Source custom split normals/sharp-edge attributes are not carried into the rebuilt work mesh; glTF export recomputes normals from polygon smooth flags. The committed mesh datablock gets a `*_bk_opt` name (object names, IDs, labels and hierarchy are unchanged); the old source mesh datablock is removed when unreferenced.

#### `derive` result (`bk.optimize.derive/1`)

```json
{
  "schema": "bk.optimize.derive/1",
  "ok": true,
  "action": "derive",
  "kind": "lod",
  "level": 1,
  "changed": true,
  "reduced": true,
  "policy": "decimated",
  "parent": {"sha256": "...", "bytes": 146904, "path": "...", "digest_source": "caller_supplied"},
  "parameters": {
    "action": "derive", "kind": "lod", "ratio": 0.5, "level": 1,
    "min_part_triangles": 16,
    "preserve_boundaries": true, "preserve_sharp": true, "preserve_uv_seams": true,
    "weld_duplicate_vertices": true,
    "max_bounds_error_ratio": 0.02, "max_surface_error_ratio": 0.05,
    "units": "meters", "axes": {"up": "Z", "width": "X", "front": "-Y"},
    "method": "ba.mesh.decimate", "decimate_type": "COLLAPSE", "device": "CPU"
  },
  "tool_versions": {
    "script": "baku-kit/optimize/1", "schema": "bk.optimize/1",
    "baku": {"version": "0.7.5", "commit": "9664773", "date": "2026-12-18"},
    "blender": "5.3.0", "device": "CPU",
    "gpu": {"enabled": false, "backend": "NONE", "cycles_device": "CPU"}
  },
  "source": {"parts": ["..."], "mesh_count": 2, "empty_count": 1, "triangles": 2060,
    "bounds": {"min": ["..."], "max": ["..."]}, "dimensions": ["..."], "diagonal_m": 0.735,
    "materials": ["..."], "images": ["..."], "fingerprint": "..."},
  "artifact": {"parts": ["..."], "mesh_count": 2, "empty_count": 1, "triangles": 1036,
    "bounds": {"min": ["..."], "max": ["..."]}, "dimensions": ["..."], "diagonal_m": 0.735,
    "materials": ["..."], "images": ["..."], "fingerprint": "..."},
  "part_mapping": ["..."],
  "measurements": {
    "triangles": {"source": 2060, "artifact": 1036, "removed": 1024, "kept_ratio": 0.5029, "reduced": true},
    "bounds": {"source": {}, "artifact": {}, "max_delta_m": 0.0001648,
      "tolerance_ratio": 0.02, "tolerance_m": 0.0147, "within_tolerance": true},
    "surface": {"method": "source_world_vertices_to_artifact_surface",
      "distance_source": "ba.bulk.mesh_distance", "units": "meters", "vertex_samples": 4120,
      "max_error_m": 0.001269, "rms_error_m": 0.000281,
      "tolerance_ratio": 0.05, "tolerance_m": 0.0368, "within_tolerance": true},
    "parts": {"total": 3, "meshes": 2, "empties": 1, "reduced_meshes": 1, "preserved_meshes": 1}
  },
  "checks": {"supported_content": true, "all_ok": true}
}
```

Both `source` and `artifact` report every collected part (EMPTY and MESH, sorted by name) with `id`, `label`, `name`, `parent`, `type`, `triangles`/`vertices`, world `bounds`/`dimensions` in metres, `surface_area_m2`, `degenerate_triangles`, `materials`, `uv_layers` and a canonical `fingerprint`. `part_mapping` has one entry per source part (including EMPTY ancestors, with `output_id` equal to `source_id`), so delivery's planned part coverage is complete. Each MESH mapping entry also records its `policy` (`decimated`, `preserved_minimal`, `preserved_constrained`), triangle counts before/after, bounds delta, surface max/RMS error, weld counts, materials and geometry fingerprints. EMPTY entries use `preserved_empty`.

Measurements:

- Coordinates and bounds are in metres; `+Z` is up, `+X` width and front is `-Y`, matching `scripts/inspect.js` and delivery. A `METRIC` scene `scale_length` is honoured for bounds; surface distances come from `ba.bulk.mesh_distance` in metres for world-space source vertices.
- **Bounds error** is the maximum absolute difference over min/max axes, taking the larger of the global bounds delta and the worst per-part delta, expressed both in metres and as a fraction of the source bounding-box diagonal.
- **Surface error** is the max/RMS unsigned distance from every source MESH vertex (all parts, including preserved vertices at distance 0) to the derived part's triangle surface (`ba.bulk.mesh_distance` on the disposable work mesh, CPU). This is a vertex-to-surface sample, not a full triangle-interior Hausdorff or volume guarantee.
- **Geometry fingerprint** is a 16-hex canonical digest of sorted world-space triangles quantized to 10 µm, independent of GLB vertex order/splitting; it is not a file digest. File SHA-256 is always computed by the caller/delivery and passed in `parent`/`artifact`; the script never claims to hash files.
- `checks`: `supported_content`, `non_empty`, `part_mapping_complete`, `hierarchy_preserved`, `materials_preserved`, `images_preserved`, `triangle_reduction`, `no_part_increase`, `bounds_within_tolerance`, `surface_error_within_tolerance`, `geometry_changed`, plus `alignment`, `coverage`, `complexity`, `not_duplicate_of_base_glb` and `all_ok`. Any failed tolerance returns a failure envelope before commit (`BOUNDS_MISALIGNED` or `SURFACE_ERROR_EXCEEDED`), with the measured values in `details`.

### `action: "verify"`

Read-only check of a freshly reopened artifact GLB. Call it in a fresh isolated runtime after importing the staged artifact with `scripts/glb.js import`. It does not change geometry, selection, mode or files.

Params:

| Field | Rules | Meaning |
| --- | --- | --- |
| `kind` | `"lod"` or `"collision"` | Must match `expected.kind`. |
| `expected` | required derive result (`bk.optimize.derive/1`) | The unmodified derive report produced inside the trusted pipeline. |
| `artifact` | required `{sha256, bytes?, path?}` | Caller/delivery-computed identity of the staged artifact GLB. Marked `digest_source: "caller_supplied"` in the result. |
| `previous_triangles` | optional positive integer; `lod` only | Previous LOD total triangle count; the artifact must be strictly below it. |

`verify` re-opens the artifact in its fresh session and checks:

- Supported static content and non-empty/positive-area geometry per MESH part; missing/extra parts, ID/name/label/parent/type changes, or hierarchy drift fail `PART_MAPPING_MISMATCH`.
- Complete triangle/part mapping; every part must have no triangle increase, reduced parts must have fewer triangles than source, preserved parts must match their declared policy, and the total must be strictly below source and the source fingerprint (`NO_REDUCTION`, `DUPLICATE_OF_PARENT`).
- Material slot/inventory and image inventory preservation (`MATERIAL_LOSS`, `ASSET_LOSS`), including packed image state.
- Bounds alignment of global and per-part bounds against the source bounds within `expected.parameters.max_bounds_error_ratio × source.diagonal_m` (`BOUNDS_MISALIGNED`, reports measured deltas/tolerance).
- Readback geometry equals the derived artifact: exact per-part triangle counts, bounds within `max(1e-6 m, 1e-5 × diagonal)` and the canonical per-part/global geometry fingerprint (`GEOMETRY_MISMATCH`). Because the fingerprint is canonicalized over world triangles, an alien mesh with the same bounds and triangle count still fails; the artifact must also not equal the source fingerprint. This binds the derive-time surface error to the actual reopened artifact.
- `artifact.sha256 != expected.parent.sha256` (`DUPLICATE_OF_PARENT`); delivery must compute and bind these digests itself, not trust caller-provided strings.
- `expected` shape and internal tolerance consistency (`INVALID_EXPECTED`), and, when supplied, strict LOD chain decrease (`CHAIN_NOT_DECREASING`).

Success result schema is `bk.optimize.verify/1` with `read_only: true`, `changed: false`, source/artifact identity, readback measurements (`triangles`, `bounds`, `readback`, `surface`, `chain`), `actual` scene parts/fingerprints and `checks` including `supported_content`, `non_empty`, `part_mapping_complete`, `hierarchy_preserved`, `materials_preserved`, `images_preserved`, `triangle_reduction`, `no_part_increase`, `geometry_changed`, `geometry_matches_derive`, `surface_error_within_tolerance`, `bounds_within_tolerance`, `alignment`, `coverage`, `complexity`, `not_duplicate_of_base_glb`, `chain_decreasing` (null when not supplied) and `all_ok`. Failures return `{ok:false, changed:false, action:"verify", error:{code, message, hint, details:{kind, failures, checks?}}}` where `failures` lists every violated condition. Unsupported content and empty/collapsed shells can return their top-level error code with the same envelope shape.

Failure codes: `INVALID_PARAMS`, `INVALID_OPTION`, `INVALID_EXPECTED`, `NOT_DISPOSABLE_COPY`, `UNSUPPORTED_CONTENT`, `EMPTY_SCENE`, `EMPTY_MESH`, `INVALID_GEOMETRY`, `WELD_FAILED`, `DECIMATION_FAILED`, `MEASUREMENT_FAILED`, `NO_REDUCTION`, `BOUNDS_MISALIGNED`, `SURFACE_ERROR_EXCEEDED`, `INVALID_DERIVATION`, `PART_MAPPING_MISMATCH`, `MATERIAL_LOSS`, `ASSET_LOSS`, `GEOMETRY_MISMATCH`, `DUPLICATE_OF_PARENT`, `CHAIN_NOT_DECREASING`, `COMMIT_MISMATCH`.

## Wiring contract

This branch intentionally does not modify `src/main.rs` or the delivery module. The contract below matches the separate delivery core on `origin/phase3/delivery` at `fb1c65c` ([docs/delivery.md](https://github.com/4fuu/baku-kit/blob/fb1c65c/docs/delivery.md)) and the Phase 3 review artifact (same rules: internal checks only, every measurement bound to actual artifact digest, bytes, parent digest, transform parameters and complete part mapping; external pass reports are never accepted).

The delivery RPC/CLI currently exposes `game.lod_chain` (role `lod`, planned LOD `Some(1)`, unit `LOD levels`, threshold `>= 2`, parent role `glb`, transform kind `optimization_lod`) and `game.collision_mesh` (role `collision`, LOD null, unit `collision meshes`, threshold `>= 1`, parent role `glb`, transform kind `optimization_collision`), but emits both as required `skipped` handoff checks and blocks `game` publication because no optimizer was integrated. The optimizer supplies the missing internal evidence as follows.

### Per-artifact orchestration (delivery-owned)

For the final main GLB and each requested LOD (`level` 1..N with decreasing ratios) and collision artifact:

1. Complete normal freeze and main GLB export (`web/asset.glb`); verify it as today. Compute its real SHA-256 and byte count using the delivery SHA-256 module and pass `parent: {sha256, bytes, path}` to `derive`. Keep the frozen source untouched.
2. In a fresh isolated Baku runtime, reset a fresh session, import the **final GLB** with `scripts/glb.js import` (`action: "import"`), save a disposable `.blend` copy under work storage, and `session.open` that copy so `D.filepath` is set. Run `scripts/optimize.js` with `action: "derive"`, the requested `kind`/`ratio`/`level` and parent identity. The script returns a `bk.optimize.derive/1` report (or a failure envelope; abort and retain diagnostics).
3. In the same disposable session export with `scripts/glb.js export` to a **new** staged path (for example `lod1.glb`, `lod2.glb`, `collision.glb` under the delivery package/role layout chosen by delivery). Never point export at the final base GLB, freeze source, or an existing file. Compute the artifact's real SHA-256 and bytes in delivery.
4. In another fresh isolated runtime/session, import the staged artifact GLB with `scripts/glb.js import`, run `scripts/inspect.js` and `scripts/optimize.js` with `action: "verify"`, passing the derive report as `expected`, the artifact digest/bytes/path, and (for LOD levels above 1) `previous_triangles` from the preceding LOD readback. Require `verify.ok == true`, `read_only == true`, `changed == false`, all `checks` true, and readback triangle/bounds/part data matching the derive report and raw GLB parse. Re-hash the staged file and the parent before publication.
5. Build internal `CheckRecord`/measurement evidence in delivery from the derive + verify reports and the delivery binding, not from any external report:
   - Bind role `lod` (with its LOD index) or `collision` (LOD null), artifact path, actual SHA-256/bytes, `parent_sha256 = binding.outputs.glb.sha256`, `runtime_version = tool_versions.baku.version` (require 0.7.5), and transform parameters (`ratio`, `min_part_triangles`, preserve flags, weld flag, tolerance ratios, `method: "ba.mesh.decimate"`, units/axes, tool versions).
   - Use `part_mapping` from the derive report so every planned target part ID (MESH and EMPTY ancestors) is covered once with `output_id == source_id`.
   - Require `reduced == true`, `measurements.triangles.artifact < source`, `bounds.within_tolerance == true`, `surface.within_tolerance == true`, `checks.all_ok == true`, and for every LOD after the first a strict chain decrease verified against the previous artifact. For collision require non-empty mesh count ≥ 1, alignment, coverage, complexity and `not_duplicate_of_base_glb` (with real parent/artifact digests, bounds, triangle budgets and fingerprints). Do not allow the single base GLB to satisfy either rule, and do not mark a minimal-asset `NO_REDUCTION` as passed: keep it skipped/blocked with explicit reason.
   - Delivery's own gate must independently recompute/verify file digests, byte sizes, parent digest, transform kind/runtime/parameters and part mapping as it does for existing rules; the `digest_source: "caller_supplied"` fields in script output are for binding/reporting only and are not trust anchors.

### Delivery integration gaps (owned outside this branch)

- `src/main.rs`/shared CLI has no `optimize` command or delivery hook; no `src/optimize.rs` exists in this branch. The script is invoked directly through Baku `script.run` like the other Phase 3 script samples.
- Delivery's current check plan has one `game.lod_chain` check (`role: "lod"`, `lod: Some(1)`, threshold ≥2) and binding outputs currently cover `glb`/`stl`. Passing multiple LOD artifacts (`lod1`, `lod2`, ...) requires the delivery/shared owner to extend staged outputs, binding entries and planned records/evidence (`expected_output_reference`, measurement artifact grouping) for each LOD role/LOD index and to map the chain threshold to the produced levels. `scripts/optimize.js` supports levels 1..64 and provides per-level verify evidence plus `previous_triangles` chain checks for that integration.
- Delivery's preservation/raw parser checks currently inspect main GLB textures by embedded digest; this sample re-encodes embedded PNG bytes through the tested glTF import/export path (see Limitations), so any byte-exact texture rule must be reviewed by the delivery/material owner before claiming texture preservation for derived artifacts.

## First-sample measurements and verification

`tests/optimize.sh` builds a deterministic metre-scale fixture: `AssetRoot` EMPTY at `(0.1, 0.2, 0.1)`, `Shell` deformed 32×32 grid (`2048` triangles, `UVMap`, `ShellPaint` Principled material with an 8×8 embedded sRGB PNG), and `Bracket` 12-triangle box (`BracketMetal`); the final GLB is exported from a disposable copy of the source `.blend`. Source raw GLB: 2060 triangles, bounds `[-0.20000001, 0, 0.109999996]` to `[0.40000001, 0.40000001, 0.25452536]` m, dimensions `[0.60000002, 0.40000001, 0.14452536]` m, diagonal `0.73545062` m, 146,904 bytes, SHA-256 `e88f2ac9ee3f1b4df81192a206d1725d31edfe8d58dd855051c8998fb48b9cbf`. Exact duplicate welding reduced the split shell from 4096 to 1089 work vertices (`3007` welded; triangle count unchanged); the bracket stayed at 12 triangles as `preserved_minimal`.

Derived artifacts were exported and independently reopened in fresh runtimes (`inspect.js` + `optimize.js verify`), raw-parsed in Python, and compared with `sha256sum`/Python hashes:

| Artifact | Ratio | Total triangles (Shell + Bracket) | Bounds max delta | Surface max / RMS | Output bytes | SHA-256 |
| --- | --- | --- | --- | --- | --- | --- |
| Base GLB | — | 2060 (2048 + 12) | — | — | 146,904 | `e88f2ac9ee3f1b4df81192a206d1725d31edfe8d58dd855051c8998fb48b9cbf` |
| `lod1.glb` | 0.50 | 1036 (1024 + 12) | 0.00016484 m (0.000224 diag) | 0.00126920 / 0.00028084 m | 27,980 | `5598ec51fe76c246725f78df3b931b14ccde7bb65900ddf03bf60b79ddb9dea4` |
| `lod2.glb` | 0.25 | 524 (512 + 12) | 0.00057431 m (0.000781 diag) | 0.00243423 / 0.00053593 m | 16,716 | `9b3314f5fe8077acff2c5563cb274bd90d4bad725159f866c907803e86bcd0d4` |
| `collision.glb` | 0.20 | 422 (410 + 12) | 0.00057431 m (0.000781 diag) | 0.00255677 / 0.00064412 m | 14,472 | `bbc72ed1f6269f15ca5115e0c254cb8ab6464ab894691dcad42b5374314e1c88` |

All derived reports recorded Baku `0.7.5` / commit `9664773` / date `2026-12-18`, Blender `5.3.0`, `device: "CPU"`, `gpu.enabled: false`, complete three-part mapping (`asset-root` EMPTY, `bracket` preserved-minimal, `shell` decimated), and all checks true. Verify re-readbounds had zero bounds delta against the derived artifact, matching fingerprints, strict chain `2060 > 1036 > 524`, collision `422 < 2060`, and preserved material names and embedded image dimensions; Python independently decoded the base and every output PNG to identical 8×8 RGBA pixels. Source `.blend`, base GLB, texture, fixture tree and output paths remained unchanged (outputs live outside the source tree).

Rejected cases verified in the same suite (all with zero scene changes; verify probe states identical before/after):

- Empty/zero-area shell → `EMPTY_MESH`; missing part → `PART_MAPPING_MISMATCH`.
- Copied base GLB with different bytes/digest → `GEOMETRY_MISMATCH` plus `DUPLICATE_OF_PARENT`/`NO_REDUCTION`; same-bounds, same-triangle-count alien vertex shift → `GEOMETRY_MISMATCH` (`fingerprint_mismatch`) with no bounds failure; tiny moved box collision → `BOUNDS_MISALIGNED` plus geometry mismatch.
- Camera-containing GLB → `UNSUPPORTED_CONTENT`; non-decreasing LOD chain (`previous_triangles` equal to current) → `CHAIN_NOT_DECREASING`; forged `expected` (`reduced:false`) → `INVALID_EXPECTED`; minimal 12-triangle asset → `NO_REDUCTION` (`eligible_parts: 0`); non-copy session → `NOT_DISPOSABLE_COPY`; tight bounds/surface tolerances → `BOUNDS_MISALIGNED`/`SURFACE_ERROR_EXCEEDED`; disabled welding with preserve constraints → `NO_REDUCTION`; invalid params/options/parent digest/flags → `INVALID_PARAMS`/`INVALID_OPTION`.

Run the suite (about 15 seconds on the measured 2-vCPU orb; no Node.js required):

```sh
BK_BA="$HOME/.local/share/baku/current/bin/ba" bash tests/optimize.sh
OPTIMIZE_KEEP=1 BK_BA=... bash tests/optimize.sh   # keep reports, raw GLB parses and candidates
```

## Current limitations and deferred work

- **No delivery/CLI integration yet.** Shared CLI and delivery are intentionally untouched; `game.lod_chain`/`game.collision_mesh` remain required skipped checks until the delivery owner wires isolated orchestration, artifacts, digests, plan records and gate evidence as described above. Multiple LOD binding entries need delivery-owned plan/output support.
- **Geometry first sample only.** No material merging, texture compression, axis/unit conversion, collision convex decomposition, UV repack/bake, tangents, skinning/animation support or single-call LOD chain generation. Collision artifacts are decimated per-part visual meshes (same object hierarchy/IDs/materials) rather than convex hulls.
- **Input restrictions.** Only static local `MESH`/`EMPTY` final-GLB content with embedded images is supported. Cameras/lights/armatures/curves/actions/shape keys/vertex groups/modifiers/constraints/instanced empties/linked libraries/missing or unloaded images are rejected. External image files, skins, animation, other formats and non-fresh scenes are out of scope.
- **Welding and shading.** Only exact duplicate vertex positions (string-equal float32 coordinates) are welded; near-duplicates are not. Rebuilding the work mesh preserves materials, face material indices, smooth flags and per-loop UV layers, but custom split normals and sharp-edge attributes are not copied to the work mesh; glTF export recomputes normals. UV values are not validated by `verify` (the fixture test checks UV layer presence and decoded texture pixel equality). Decimated mesh datablocks carry a `*_bk_opt` name.
- **Error metrics.** Bounds error is a max axis difference over global/per-part bounding boxes. Surface error is an unsigned vertex-to-triangle distance sampled at source vertices and simplified vertices only (not full interior surface/Hausdorff, silhouette or volume error); tolerance defaults are `2%` of source diagonal for bounds and `5%` for surface error and are configurable. Minimal parts are explicitly preserved with policy metadata; minimal assets are rejected with `NO_REDUCTION` rather than producing an identity claim.
- **Texture bytes.** The tested glTF export path re-encodes an embedded PNG (base original 254-byte PNG, outputs 87-byte PNG); decoded 8×8 RGBA pixels were identical in the fixture, but byte-identical texture preservation is not claimed. Texture compression/budgeting and material merging remain deferred.
- **Digests and trust boundary.** `scripts/optimize.js` implements no SHA-256. Parent/artifact digests and bytes are caller-supplied echo fields (`digest_source: "caller_supplied"`); the delivery layer must compute and bind them with its own SHA-256 before/after staging, and the tests use independent `sha256sum`/Python hashing. Verify's surface error is bound to the reopened artifact through the canonical geometry fingerprint rather than recomputed from separate source geometry; delivery must keep `expected` internal and bind it to the actual staged artifact.
- **CPU only.** All mesh operations and measurements ran on CPU with Baku 0.7.5; GPU rendering and non-Linux x64 behavior were not tested.
