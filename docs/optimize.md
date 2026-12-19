# Optimization: derived LODs and collision meshes

`scripts/optimize.js` is the Phase 3 optimization first sample for Baku 0.7.5. It runs on CPU inside Baku's Psychoscript runtime (no imports, no Node.js dependency) and derives reduced LOD GLBs and a simplified per-part collision GLB from a **final delivery GLB**, always in an isolated disposable copy. `scripts/optimize.js`, `tests/optimize.sh` and this document are the only files changed on this branch; the shared CLI, delivery pipeline and Rust sources are unchanged and no `src/optimize.rs` is needed for this script-level sample.

The sample implements geometry optimization plus readback checks: `derive` and read-only `verify`. Material merging, texture compression, axis/unit conversion, convex decomposition, single-call LOD-chain generation and delivery/CLI wiring remain deferred. A collision artifact is a **simplified static triangle mesh candidate only**. It is not promised to be a solid, watertight, convex or rigid-body-ready proxy.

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
| `kind` | `"lod"` or `"collision"` | Artifact role; selects reporting and collision hit checks. |
| `ratio` | finite number `0 < ratio < 1` | Requested fraction of triangles to keep for eligible MESH parts. Passed to `ba.mesh.decimate` as the collapse ratio. It is a target, not a guaranteed achieved ratio. |
| `level` | integer `1..64` for `lod`; omitted for `collision` | LOD index; the base GLB is the LOD 0 baseline. |
| `parent` | required `{sha256, bytes?, path?}`; `sha256` is 64 lowercase hex | Caller/delivery-computed identity of the final base GLB. Echoed in the result with `digest_source: "caller_supplied"`. The script contains no SHA-256 implementation. |
| `min_part_triangles` | integer `1..1000000`, default `16` | MESH parts with at most this many triangles, or whose rounded target would be below it, are preserved unchanged and reported as `policy: "preserved_minimal"` (never claimed reduced). |
| `preserve_boundaries` | boolean, default `true` | Forwarded to `ba.mesh.decimate`. |
| `preserve_sharp` | boolean, default `true` | Forwarded to `ba.mesh.decimate` on the work mesh. |
| `preserve_uv_seams` | boolean, default `true` | Forwarded to `ba.mesh.decimate` on the work mesh. |
| `weld_duplicate_vertices` | boolean, default `true` | Welds exact duplicate vertex positions on the disposable work mesh before decimation. |
| `max_bounds_error_ratio` | finite number in `(0, 1]`, default `0.02` | Bounds tolerance as a fraction of the bounding-box diagonal. The scene diagonal limits global bounds; every MESH part's own source diagonal limits that part independently. |
| `max_surface_error_ratio` | finite number in `(0, 1]`, default `0.05` | Bidirectional sampled surface-error tolerance as a fraction of the diagonal. The scene diagonal limits the global maximum; every MESH part's own source diagonal limits that part independently. |
| `max_collision_hit_mismatch_ratio` | finite number in `[0, 1]`, default `0.05` | For `collision`, maximum allowed per-part ray hit/miss mismatch ratio for each of mismatch, hole false hit, solid miss and depth mismatch categories. |

Scene requirements (validated before writes):

- Active-scene objects must be static `MESH` or `EMPTY` objects only. Cameras, lights, armatures, curves and other types are rejected with `UNSUPPORTED_CONTENT`; instanced empties, modifiers, constraints, shape keys, vertex groups (rig/skin content), actions, linked libraries and missing/unloaded external images are rejected too.
- Every collected part (all MESH objects and their EMPTY ancestors, matching `scripts/inspect.js`) must have a unique non-empty string `bk_id`. Labels default to object names as in `glb.js`/`inspect.js`.
- At least one MESH part must have positive area; zero-triangle or zero-area/collapsed meshes return `EMPTY_MESH`. Non-finite matrices, coordinates or UV coordinates return `INVALID_GEOMETRY`.
- If no part meets the `min_part_triangles`/`ratio` eligibility rules, or decimation under the active preserve flags reduces no part, `derive` returns `NO_REDUCTION` with explicit details (`eligible_parts`, `source_triangles`, resolved policies or the active constraint settings). A minimal asset such as a single 12-triangle box is never exported as a reduced copy; delivery must record it as unavailable/skipped rather than pass.

Work-mesh welding is needed because Baku's glTF import commonly splits vertices per face, normal or UV seam: a 1024-quad smooth shell arrived as 4096 split vertices for 2048 triangles, causing `preserve_boundaries` and `preserve_uv_seams` to block every collapse. On the disposable work mesh only, exact duplicate positions are merged; material slots, per-face `material_index`, polygon `use_smooth`, per-loop UV layers and triangle count are copied. The source mesh is not modified until commit. `weld_duplicate_vertices` counts are reported per part. Source custom split normals/sharp-edge attributes are not carried into the rebuilt work mesh; glTF export recomputes normals from polygon smooth flags. The committed mesh datablock gets a `*_bk_opt` name (object names, IDs, labels and hierarchy are unchanged); the old source mesh datablock is removed when unreferenced.

#### `derive` result (`bk.optimize.derive/1`)

The result includes `collision_scope` (object for `collision`, `null` for `lod`) with `promise: "static_simplified_triangle_mesh"` and explicit `solid_body: false`, `watertight_required: false`, `convex_required: false`, `rigid_body_physics: false`. The schema and measurement fields are:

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
  "collision_scope": null,
  "parent": {"sha256": "...", "bytes": 146904, "path": "...", "digest_source": "caller_supplied"},
  "parameters": {
    "action": "derive", "kind": "lod", "ratio": 0.5, "level": 1,
    "min_part_triangles": 16,
    "preserve_boundaries": true, "preserve_sharp": true, "preserve_uv_seams": true,
    "weld_duplicate_vertices": true,
    "max_bounds_error_ratio": 0.02, "max_surface_error_ratio": 0.05,
    "max_collision_hit_mismatch_ratio": 0.05,
    "units": "meters", "axes": {"up": "Z", "width": "X", "front": "-Y"},
    "method": "ba.mesh.decimate", "decimate_type": "COLLAPSE", "device": "CPU"
  },
  "tool_versions": {
    "script": "baku-kit/optimize/1", "schema": "bk.optimize/1",
    "baku": {"version": "0.7.5", "commit": "9664773", "date": "2026-12-18"},
    "blender": "5.3.0", "device": "CPU",
    "gpu": {"enabled": false, "backend": "NONE", "cycles_device": "CPU"}
  },
  "source": {"parts": ["..."], "triangles": 2060, "materials_detail": ["..."], "images": ["..."], "fingerprint": "..."},
  "artifact": {"parts": ["..."], "triangles": 1036, "materials_detail": ["..."], "images": ["..."], "fingerprint": "..."},
  "part_mapping": ["..."],
  "measurements": {
    "triangles": {"source": 2060, "artifact": 1036, "removed": 1024, "kept_ratio": 0.5029, "reduced": true},
    "bounds": {
      "max_global_delta_m": 0.0001648, "max_part_delta_m": 0.0001648,
      "max_delta_m": 0.0001648, "error_ratio": 0.000224, "max_part_error_ratio": 0.000228,
      "own_part_tolerances_enforced": true,
      "scene_within_tolerance": true, "parts_within_tolerance": true, "within_tolerance": true
    },
    "surface": {
      "method": "bidirectional_surface_samples_to_surface",
      "sample_method": "deterministic_vertices_plus_four_interior_barycentric_samples_per_triangle",
      "includes_triangle_interiors": true, "barycentric_interior_samples_per_triangle": 4,
      "directions": {
        "source_to_artifact": {"samples": 12360, "vertex_samples": 4120, "interior_samples": 8240, "max_error_m": 0.001715, "rms_error_m": 0.000258},
        "artifact_to_source": {"samples": 4745, "vertex_samples": 601, "interior_samples": 4144, "max_error_m": 0.002315, "rms_error_m": 0.000253}
      },
      "sample_count": 17105, "max_error_m": 0.002315, "rms_error_m": 0.000257,
      "max_part_error_ratio": 0.003198, "own_part_tolerances_enforced": true, "within_tolerance": true
    },
    "collision_hit": null,
    "image_fidelity": {
      "inventory_checked": true, "inventory_matches": true,
      "scope": "image inventory metadata only (name, dimensions, packed state, colorspace)",
      "decoded_pixels_checked": false, "decoded_pixels_verified": false,
      "decoded_pixels_status": "not_verified_by_script"
    },
    "material_readback": {
      "checked": true, "material_names_preserved": true, "material_pbr_preserved": true,
      "material_assignments_preserved": true, "uv_bindings_preserved": true,
      "image_links_preserved": true, "issues": []
    },
    "parts": {"total": 3, "meshes": 2, "empties": 1, "reduced_meshes": 1, "preserved_meshes": 1}
  },
  "checks": {"supported_content": true, "all_ok": true}
}
```

Both `source` and `artifact` report every collected part (EMPTY and MESH, sorted by name) with `id`, `label`, `name`, `parent`, `type`, `triangles`/`vertices`, world `bounds`/`dimensions` in metres, `diagonal_m`, `surface_area_m2`, `degenerate_triangles`, `materials`, `material_slots`, `material_face_counts`, `material_assignment_fingerprint`, `uv_layers`, `uv_bindings`, `uv_binding_fingerprint` and canonical `fingerprint`. `materials_detail` on the source/artifact summaries records readback of every used material; `images` records the image inventory.

`part_mapping` has one entry per source part (including EMPTY ancestors, with `output_id` equal to `source_id`). Each MESH mapping entry records `policy` (`decimated`, `preserved_minimal`, `preserved_constrained`), triangle counts before/after, `source_diagonal_m`, per-part bounds delta/tolerance/ratio and flag, per-part bidirectional surface error/tolerance/ratio/flag and direction/sample detail, weld counts, material/UV snapshots and geometry fingerprints. EMPTY entries use `preserved_empty`.

Measurements and checks:

- Coordinates and bounds are in metres; `+Z` is up, `+X` width and front is `-Y`, matching `scripts/inspect.js` and delivery. A `METRIC` scene `scale_length` is honoured for bounds.
- **Bounds error** is the maximum absolute difference over min/max axes. The global bounds delta must stay within `max_bounds_error_ratio * source.diagonal_m`, and **each MESH part's own bounds delta must stay within `max_bounds_error_ratio * sourcePart.diagonal_m`**. This prevents an unrelated large part from relaxing tolerance for a small part. Per-part tolerances and ratios are reported in `part_mapping`; global and per-part ratios are reported in `measurements.bounds`.
- **Surface error** is measured in both directions with `ba.bulk.mesh_distance` on CPU: deterministic samples of the **source** surface are measured against the artifact surface, and samples of the **artifact** surface are measured against the original source surface. Each side samples all world-space vertices plus four fixed interior barycentric points per triangle (`(1/3,1/3,1/3)`, `(0.5,0.25,0.25)`, `(0.25,0.5,0.25)`, `(0.25,0.25,0.5)`). Sample counts, direction max/RMS errors, combined max/RMS error, per-part own tolerance and scene tolerance are reported. This is a deterministic sampled measurement including triangle interiors, not a continuous Hausdorff upper bound. Preserved parts have zero error.
- **Collision hit check** runs only for `kind: "collision"` and is separate from `part_coverage` (which only proves every part is mapped with matching type/identity). For each MESH part, a deterministic 20x20 grid of rays is cast per axis (+X, +Y, +Z, negative direction from outside the part's source bounds; double-sided ray/triangle intersection), comparing source ray occupancy and nearest-hit distance against the derived mesh using the source part bounds grid. Reports include per-part and summary counts (`rays` = 1200 per MESH part, `source_hits`, `artifact_hits`, `solid_rays`, `hole_rays`, `common_hits = solid_rays - solid_misses`, `solid_misses`, `hole_false_hits`, `depth_mismatches`), explicit denominators and class ratios: `mismatch_ratio = (solid_misses + hole_false_hits) / rays`, `hole_false_hit_ratio = hole_false_hits / hole_rays`, `solid_miss_ratio = solid_misses / solid_rays`, and `depth_mismatch_ratio = depth_mismatches / (solid_rays - solid_misses)`. Summary ratios use the same formulas on summed counts (`rays` includes every MESH part, and `solid_miss_ratio` uses total solid rays). Each entry carries `mismatch_denominator`, `hole_false_hit_denominator`, `solid_miss_denominator`, `depth_mismatch_denominator`, `common_hits`, and an `applicable` map. A ratio is `null` with denominator 0 when its class has no samples, never a fabricated 0; zero-hole parts therefore report a null hole ratio and `applicable.hole_false_hit: false`. `proven` and `proof_status` require rays, solid rays and common hits; no solid rays or no common hits cannot prove collision and fails. Each applicable class ratio must be at or below `max_collision_hit_mismatch_ratio` per part, and the summary counts are rechecked from the per-part counts; failure returns `COLLISION_HIT_CHECK_FAILED` before commit. Hole and solid ray controls are reported separately so a wrongly sealed hole cannot hide behind part coverage or a coarse triangle budget. `collision_scope` limits the promise to a static simplified triangle mesh candidate.
- **Geometry fingerprint** is a 16-hex canonical digest of sorted world-space triangles quantized to 10 µm, independent of GLB vertex order/splitting; it is not a file digest. File SHA-256 is always computed by the caller/delivery and passed in `parent`/`artifact`; the script never claims to hash files.
- **Material/PBR readback**: each used material's `materials_detail` entry records `use_nodes`, Principled BSDF inputs (`base_color`, `metallic`, `roughness`, `ior`, `alpha`, `emission_color`, `emission_strength`, `specular_ior_level`) and `image_links` (image name, destination channel and image node name found by traversing node links to the Principled BSDF). Verify compares material names, PBR values within `1e-5` absolute and image links; failures are `MATERIAL_LOSS`, `MATERIAL_PBR_MISMATCH` or `MATERIAL_LINK_MISMATCH`.
- **Material assignment and UV binding readback**: each MESH part records ordered `material_slots`, per-slot polygon face counts, `material_assignment_fingerprint` (canonical geometry triangle keys plus per-face material name), per-layer UV layer names and `uv_bindings` with `{name, fingerprint, quantization_uv: 1e-5, loops}` plus a combined `uv_binding_fingerprint`. UV binding hashes bind each canonical world triangle (with cyclic corner rotation normalized to the canonical geometry corner) to quantized UVs; glTF's float32 V flip roundtrip is normalized before quantization so work-mesh expected values match reopened GLB readback. Because geometry changes during decimation, source and artifact assignment/UV fingerprints intentionally differ; derive records the derived artifact bindings and verify compares the reopened artifact readback to them. Failures are `MATERIAL_ASSIGNMENT_MISMATCH` and `UV_BINDING_MISMATCH`.
- **Image inventory versus decoded pixels**: `images` checks only inventory metadata (`name`, `size`, `packed`, `colorspace`); `images_preserved` and `ASSET_LOSS` refer to that inventory. The report explicitly marks `measurements.image_fidelity.decoded_pixels_checked: false`, `decoded_pixels_verified: false`, `decoded_pixels_status: "not_verified_by_script"`. The script does not decode or compare texture pixels. The test independently decodes PNG pixels for real outputs; Rust/delivery must verify decoded pixel fidelity or byte-exact texture content (see [Rust and delivery verification obligations](#rust-and-delivery-verification-obligations)).
- `checks`: `supported_content`, `non_empty`, `part_mapping_complete`, `hierarchy_preserved`, `materials_preserved`, `material_pbr_preserved`, `material_assignments_preserved`, `uv_bindings_preserved`, `image_links_preserved`, `images_preserved`, `triangle_reduction`, `no_part_increase`, `bounds_within_tolerance`, `surface_error_within_tolerance`, `geometry_changed`, `alignment`, `part_coverage`, `collision_hit_checks` (`null` for `lod`, boolean for `collision`), `complexity`, `not_duplicate_of_base_glb` and `all_ok`. `materials_preserved` is the conjunction of the material/PBR/assignment/UV/binding/image/links checks. `part_coverage` is tracking only; collision hit checks are separate. Any failed tolerance or collision hit check returns a failure envelope before commit (`BOUNDS_MISALIGNED`, `SURFACE_ERROR_EXCEEDED`, or `COLLISION_HIT_CHECK_FAILED`) with measured values and failing parts in `details`.

### `action: "verify"`

Read-only check of a freshly reopened artifact GLB. Call it in a fresh isolated runtime after importing the staged artifact with `scripts/glb.js import`. It does not change geometry, selection, mode or files.

Params:

| Field | Rules | Meaning |
| --- | --- | --- |
| `kind` | `"lod"` or `"collision"` | Must match `expected.kind`. |
| `expected` | required derive result (`bk.optimize.derive/1`) | The unmodified derive report produced inside the trusted pipeline. Forged or incomplete expected reports fail `INVALID_EXPECTED`. |
| `artifact` | required `{sha256, bytes?, path?}` | Caller/delivery-computed identity of the staged artifact GLB. Marked `digest_source: "caller_supplied"` in the result. |
| `previous_triangles` | optional positive integer for `lod` level 1; **required** for `lod` level 2 and above; invalid for `collision` | Previous LOD total triangle count. The delivery layer must read it from the real previous artifact file. For LOD 1 it defaults to the LOD 0 source baseline; if supplied it must equal that baseline. For LOD 2+ it must be strictly below the LOD 0 baseline and the artifact must be strictly below it. |

`verify` re-opens the artifact in its fresh session and checks:

- Supported static content and non-empty/positive-area geometry per MESH part; missing/extra parts, ID/name/label/parent/type changes, or hierarchy drift fail `PART_MAPPING_MISMATCH`.
- Complete triangle/part mapping; every part must have no triangle increase, reduced parts must have fewer triangles than source, preserved parts must match their declared policy, and the total must be strictly below source and the source fingerprint (`NO_REDUCTION`, `DUPLICATE_OF_PARENT`).
- Material inventory and **readback** of PBR values, material links, per-part material slots and assignments, UV layer names and UV binding fingerprints (`MATERIAL_LOSS`, `MATERIAL_PBR_MISMATCH`, `MATERIAL_LINK_MISMATCH`, `MATERIAL_ASSIGNMENT_MISMATCH`, `UV_BINDING_MISMATCH`). Image inventory (`name`, dimensions, packed state, colorspace) is checked separately from decoded pixel fidelity (`ASSET_LOSS` only for inventory drift; `image_fidelity` reports decoded pixels as not verified by this script).
- Bounds alignment of global bounds against the scene tolerance and **each MESH part's bounds against its own source diagonal tolerance** (`BOUNDS_MISALIGNED`, reporting `scene_within_tolerance`, `parts_within_tolerance`, `max_part_error_ratio` and failing parts).
- Readback geometry equals the derived artifact: exact per-part triangle counts, bounds within `max(1e-6 m, 1e-5 × diagonal)` and the canonical per-part/global geometry fingerprint (`GEOMETRY_MISMATCH`). Because the fingerprint is canonicalized over world triangles, an alien mesh with the same bounds and triangle count still fails; the artifact must also not equal the source fingerprint. This binds the derive-time sampled surface error to the actual reopened artifact. Verify validates expected surface direction/sample fields and expected per-part surface tolerances, and requires actual artifact bindings (material assignment, UV) to match the derived artifact bindings.
- Collision occupancy readback: verify recomputes actual ray occupancy fingerprints and actual artifact hit counts from the reopened collision artifact on the source bound grids and requires them to match the derived artifact occupancy fingerprints and counts recorded in `expected.measurements.collision_hit`. It rechecks every ratio from expected counts and denominators, rejects forged ratios or inconsistent counts (`INVALID_EXPECTED`), requires proven solid/common-hit evidence, applies the per-class threshold to each applicable ratio, and requires expected and actual summary counts to agree (`COLLISION_HIT_MISMATCH`, `COLLISION_HIT_CHECK_FAILED`). A sealed-hole replacement or any occupancy change fails even if part coverage and bounds survive.
- LOD chain rules: LOD 0 is the source baseline. LOD 1 must be strictly below the source baseline (`chain_decreasing` is always boolean for LOD). LOD 2+ requires `previous_triangles`; omitting it fails `MISSING_PREVIOUS_LOD`. The supplied previous count must be strictly below the source baseline (`2060`) and the artifact strictly below the previous count, otherwise `CHAIN_NOT_DECREASING`. The script cannot prove that `previous_triangles` came from a real prior artifact file; delivery must read and bind the actual previous artifact digest/bytes and measured triangle count.
- `artifact.sha256 != expected.parent.sha256` (`DUPLICATE_OF_PARENT`); delivery must compute and bind these digests itself, not trust caller-provided strings.
- `expected` shape and internal tolerance consistency (`INVALID_EXPECTED`), including own-part tolerance fields, surface method, collision hit evidence, material readback, and the explicit image pixel fidelity status.

Success result schema is `bk.optimize.verify/1` with `read_only: true`, `changed: false`, source/artifact identity, `collision_scope`, readback measurements (`triangles`, `bounds`, `readback`, `surface`, `collision_hit`, `material_readback`, `image_fidelity`, `chain`), `artifact_scene` parts/fingerprints, and `checks` including `supported_content`, `non_empty`, `part_mapping_complete`, `hierarchy_preserved`, `materials_preserved`, `material_pbr_preserved`, `material_assignments_preserved`, `uv_bindings_preserved`, `image_links_preserved`, `images_preserved`, `triangle_reduction`, `no_part_increase`, `geometry_changed`, `geometry_matches_derive`, `surface_error_within_tolerance`, `bounds_within_tolerance`, `alignment`, `part_coverage`, `collision_hit_checks` (`null` for LOD, true for collision), `complexity`, `not_duplicate_of_base_glb`, `chain_decreasing` (always boolean for LOD, null for collision) and `all_ok`. Failures return `{ok:false, changed:false, action:"verify", error:{code, message, hint, details:{kind, failures, checks?}}}` where `failures` lists every violated condition. Unsupported content and empty/collapsed shells can return their top-level error code with the same envelope shape.

Failure codes: `INVALID_PARAMS`, `INVALID_OPTION`, `INVALID_EXPECTED`, `NOT_DISPOSABLE_COPY`, `UNSUPPORTED_CONTENT`, `EMPTY_SCENE`, `EMPTY_MESH`, `INVALID_GEOMETRY`, `WELD_FAILED`, `DECIMATION_FAILED`, `MEASUREMENT_FAILED`, `NO_REDUCTION`, `BOUNDS_MISALIGNED`, `SURFACE_ERROR_EXCEEDED`, `COLLISION_HIT_CHECK_FAILED`, `INVALID_DERIVATION`, `PART_MAPPING_MISMATCH`, `MATERIAL_LOSS`, `MATERIAL_PBR_MISMATCH`, `MATERIAL_ASSIGNMENT_MISMATCH`, `MATERIAL_LINK_MISMATCH`, `UV_BINDING_MISMATCH`, `ASSET_LOSS`, `GEOMETRY_MISMATCH`, `COLLISION_HIT_MISMATCH`, `DUPLICATE_OF_PARENT`, `MISSING_PREVIOUS_LOD`, `CHAIN_NOT_DECREASING`, `COMMIT_MISMATCH`.

## Wiring contract

This branch intentionally does not modify `src/main.rs`, the optimizer Rust sources or the delivery module. The contract below matches the separate delivery core on `origin/phase3/delivery` at `fb1c65c` ([docs/delivery.md](https://github.com/4fuu/baku-kit/blob/fb1c65c/docs/delivery.md)) and the Phase 3 review artifact (internal checks only; every measurement bound to actual artifact digest, bytes, parent digest, transform parameters and complete part mapping; external pass reports are never accepted).

The delivery RPC/CLI currently exposes `game.lod_chain` (role `lod`, planned LOD `Some(1)`, unit `LOD levels`, threshold `>= 2`, parent role `glb`, transform kind `optimization_lod`) and `game.collision_mesh` (role `collision`, LOD null, unit `collision meshes`, threshold `>= 1`, parent role `glb`, transform kind `optimization_collision`), but emits both as required `skipped` handoff checks and blocks `game` publication because no optimizer was integrated. The optimizer supplies the missing internal evidence as follows.

### Per-artifact orchestration (delivery-owned)

For the final main GLB (LOD 0 baseline) and each requested LOD (`level` 1..N with decreasing ratios) and collision artifact:

1. Complete normal freeze and main GLB export (`web/asset.glb`); verify it as today. Compute its real SHA-256 and byte count using the delivery SHA-256 module and pass `parent: {sha256, bytes, path}` to `derive`. Keep the frozen source untouched.
2. In a fresh isolated Baku runtime, reset a fresh session, import the **final GLB** with `scripts/glb.js import` (`action: "import"`), save a disposable `.blend` copy under work storage, and `session.open` that copy so `D.filepath` is set. Run `scripts/optimize.js` with `action: "derive"`, the requested `kind`/`ratio`/`level` and parent identity. The script returns a `bk.optimize.derive/1` report (or a failure envelope; abort and retain diagnostics). Each LOD derive is independently seeded from the final GLB; `level` is metadata and LOD0 baseline is the final GLB.
3. In the same disposable session export with `scripts/glb.js export` to a **new** staged path (for example `lod1.glb`, `lod2.glb`, `collision.glb` under the delivery package/role layout chosen by delivery). Never point export at the final base GLB, freeze source, or an existing file. Compute the artifact's real SHA-256 and bytes in delivery.
4. In another fresh isolated runtime/session, import the staged artifact GLB with `scripts/glb.js import`, run `scripts/inspect.js` and `scripts/optimize.js` with `action: "verify"`, passing the derive report as `expected`, the artifact digest/bytes/path, and for LOD level 2+ `previous_triangles` **measured by delivery from the real previous LOD artifact file** (for LOD 1 omit it or pass the LOD 0 source triangle count). Require `verify.ok == true`, `read_only == true`, `changed == false`, all applicable `checks` true, and readback triangle/bounds/part/binding data matching the derive report and raw GLB parse. Re-hash the staged file and the parent before publication.
5. Build internal `CheckRecord`/measurement evidence in delivery from the derive + verify reports and the delivery binding, not from any external report:
   - Bind role `lod` (with its LOD index) or `collision` (LOD null), artifact path, actual SHA-256/bytes, `parent_sha256 = binding.outputs.glb.sha256`, `runtime_version = tool_versions.baku.version` (require 0.7.5), and transform parameters (`ratio`, `min_part_triangles`, preserve flags, weld flag, all three tolerance ratios, `method: "ba.mesh.decimate"`, units/axes, tool versions).
   - Use `part_mapping` from the derive report so every planned target part ID (MESH and EMPTY ancestors) is covered once with `output_id == source_id`. Keep `checks.part_coverage` separate from collision occupancy evidence `checks.collision_hit_checks` and `measurements.collision_hit`.
   - Require `reduced == true`, `measurements.triangles.artifact < source`, `bounds.within_tolerance == true`, `surface.within_tolerance == true`, `checks.all_ok == true`, material/PBR/assignment/UV readback checks true, and for every LOD: strict chain decrease (LOD 1 below the final baseline, each later LOD below the real previous artifact readback). For collision require `collision_scope.promise == "static_simplified_triangle_mesh"`, non-empty mesh count >= 1, alignment, `part_coverage`, `collision_hit_checks`, complexity and `not_duplicate_of_base_glb` (with real parent/artifact digests, bounds, triangle budgets, occupancy evidence and fingerprints). Do not allow the single base GLB to satisfy either rule, and do not mark a minimal-asset `NO_REDUCTION` as passed: keep it skipped/blocked with explicit reason.
   - Delivery's own gate must independently verify file digests, byte sizes, parent digest, previous artifact identity/digest, transform kind/runtime/parameters and part mapping; the `digest_source: "caller_supplied"` fields in script output are for binding/reporting only and are not trust anchors.

### Rust and delivery verification obligations

The script reports evidence but cannot replace file-level or pixel-level verification. Rust/delivery must verify:

- **File digests and sizes**: compute SHA-256 and byte counts in Rust for the final base GLB, every staged LOD/collision artifact and the real previous LOD artifact; bind parent/artifact/previous digests; re-hash before publication. `scripts/optimize.js` implements no SHA-256 and only echoes caller-supplied digests (`digest_source: "caller_supplied"`).
- **Raw GLB and expected trust**: keep derive reports internal, parse the staged artifact raw GLB (header, JSON/BIN chunks, accessors, buffers, embedded images, no external URIs, primitive/material/UV attributes) and bind `expected` to the actual artifact. External expected/pass reports must never be accepted.
- **Decoded image pixel fidelity**: `measurements.image_fidelity` explicitly says `decoded_pixels_verified: false` and `decoded_pixels_status: "not_verified_by_script"`. Inventory metadata (`name`, dimensions, packed, colorspace) and image links are checked, not pixel bytes. Rust must decode embedded images and compare decoded pixels (or apply an explicitly approved byte-exact texture rule) against the frozen source/expected artifact. The tested Baku glTF roundtrip re-encodes PNG bytes, so byte-identical files are not claimed by the script while the fixture's independent PNG decoder confirmed identical decoded RGBA pixels.
- **LOD chain continuity**: read `previous_triangles` from the real preceding LOD file (not from caller memory) and verify its digest/bytes; LOD 1 is checked against the final baseline and LOD 2+ against the real previous artifact. The script checks numeric strict decrease and rejects missing/non-decreasing predecessors, but cannot prove which file supplied the number.
- **Collision scope and occupancy evidence**: require the static simplified triangle mesh promise, do not treat collision as solid/watertight/convex/rigid-body certified, and bound the script's occupancy fingerprints to the real artifact digest/bytes; Rust raw checks should confirm triangle/accessor content and part mapping.
- **Source preservation and output isolation**: keep frozen source/main GLB unchanged and ensure staged outputs live outside the source tree; record skipped/blocked status for minimal assets.

### Delivery integration gaps (owned outside this branch)

- `src/main.rs`/shared CLI has no `optimize` command or delivery hook; no `src/optimize.rs` exists in this branch. The script is invoked directly through Baku `script.run` like the other Phase 3 script samples.
- Delivery's current check plan has one `game.lod_chain` check (`role: "lod"`, `lod: Some(1)`, threshold >=2) and binding outputs currently cover `glb`/`stl`. Passing multiple LOD artifacts (`lod1`, `lod2`, ...) requires the delivery/shared owner to extend staged outputs, binding entries and planned records/evidence for each LOD role/LOD index and to map the chain threshold to the produced levels. `scripts/optimize.js` supports levels 1..64, requires previous triangles for verification at level 2+, and provides per-level readback evidence for that integration.
- Delivery's preservation/raw parser and publication gates currently do not decode embedded texture pixels through the Baku roundtrip or recompute the script's occupancy/binding evidence; the Rust/delivery owner must add those checks from the staged file and frozen source. Any byte-exact texture rule must be reviewed by the delivery/material owner because the Baku glTF export path re-encodes PNG bytes.

## First-sample measurements and verification

`tests/optimize.sh` builds a deterministic metre-scale fixture: `AssetRoot` EMPTY at `(0.1, 0.2, 0.1)`, `Shell` deformed 32×32 grid (`2048` triangles, `UVMap`, `ShellPaint` Principled material with an 8×8 embedded sRGB PNG), and `Bracket` 12-triangle box (`BracketMetal`); the final GLB is exported from a disposable copy of the source `.blend`. Source raw GLB: 2060 triangles, bounds `[-0.20000001, 0, 0.109999996]` to `[0.40000001, 0.40000001, 0.25452536]` m, dimensions `[0.60000002, 0.40000001, 0.14452536]` m, diagonal `0.73545062` m, 146,904 bytes, SHA-256 `e88f2ac9ee3f1b4df81192a206d1725d31edfe8d58dd855051c8998fb48b9cbf`. Exact duplicate welding reduced the split shell from 4096 to 1089 work vertices (`3007` welded; triangle count unchanged); the bracket stayed at 12 triangles as `preserved_minimal`.

Derived artifacts were exported and independently reopened in fresh runtimes (`inspect.js` + `optimize.js verify`), raw-parsed in Python, and compared with `sha256sum`/Python hashes:

| Artifact | Ratio | Total triangles (Shell + Bracket) | Bounds max delta (own ratio) | Bidirectional surface max / RMS (own max ratio) | Surface samples | Output bytes | SHA-256 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Base GLB | n/a | 2060 (2048 + 12) | n/a | n/a | n/a | 146,904 | `e88f2ac9ee3f1b4df81192a206d1725d31edfe8d58dd855051c8998fb48b9cbf` |
| `lod1.glb` | 0.50 | 1036 (1024 + 12) | 0.00016484 m (0.000228) | 0.00231466 / 0.00025704 m (0.003198) | 17105 | 27,980 | `5598ec51fe76c246725f78df3b931b14ccde7bb65900ddf03bf60b79ddb9dea4` |
| `lod2.glb` | 0.25 | 524 (512 + 12) | 0.00057431 m (0.000793) | 0.00243423 / 0.00047804 m (0.003363) | 14801 | 16,716 | `9b3314f5fe8077acff2c5563cb274bd90d4bad725159f866c907803e86bcd0d4` |
| `collision.glb` | 0.20 | 422 (410 + 12) | 0.00057431 m (0.000793) | 0.00258855 / 0.00059428 m (0.003576) | 14342 | 14,472 | `bbc72ed1f6269f15ca5115e0c254cb8ab6464ab894691dcad42b5374314e1c88` |

All derived reports recorded Baku `0.7.5` / commit `9664773` / date `2026-12-18`, Blender `5.3.0`, `device: "CPU"`, `gpu.enabled: false`, complete three-part mapping (`asset-root` EMPTY, `bracket` preserved-minimal, `shell` decimated), and all checks true. Verify re-readbounds had zero bounds delta against the derived artifact, matching fingerprints, strict chain `2060 > 1036 > 524` (LOD1 chain vs source baseline), collision `422 < 2060`, preserved material names, PBR values (`BracketMetal.metallic = 0.8`, roughness `0.3`; `ShellPaint.roughness = 0.55`) and image links (`tex` to `Base Color`), matching material assignment fingerprints and UV layer/binding readback (`UVMap`), and preserved image inventory including `sRGB` colorspace. Python independently decoded the base and every output PNG to identical 8×8 RGBA pixels; the script reports decoded pixels as `not_verified_by_script`. Source `.blend`, base GLB, texture, fixture tree and output paths remained unchanged (outputs live outside the source tree).

### Torus plus unrelated plate: own-part tolerances and hit controls

The suite additionally builds a smooth 32×12 torus (`Ring`, 768 triangles, centreline radius 50 mm, tube radius 12 mm, centre z 30 mm) alone and with an unrelated 2×2×0.1 m plate (`Plate`, top at z=0, independent ID, not touching the torus), preserving boundaries while disabling sharp/UV-seam preservation. Source ring diagonal is `0.17699717` m, giving own bounds tolerance `0.00353994` m (2%) and own surface tolerance `0.00884986` m (5%), independent of the plate's 2.83 m diagonal.

| Case | Result | Evidence |
| --- | --- | --- |
| Torus alone ratio 0.05 | `SURFACE_ERROR_EXCEEDED` | Ring surface max `0.00886721` m > own tolerance `0.00884986` m (ratio `0.050098`); failing part `ring`. |
| Torus + plate ratio 0.05 | `SURFACE_ERROR_EXCEEDED` | Same ring failure at `0.00886721` m vs `0.00884986` m; plate's 2.83 m diagonal no longer relaxes ring tolerance. |
| Torus alone ratio 0.025 | `BOUNDS_MISALIGNED` | Ring bounds delta `0.01047776` m > own tolerance `0.00353994` m (own ratio `0.059197`). |
| Torus + plate ratio 0.025 | `BOUNDS_MISALIGNED` | Same ring bounds failure; unrelated plate does not relax the ring's bounds limit. |
| Torus alone ratio 0.10 | `COLLISION_HIT_CHECK_FAILED` | Ring 78 triangles; 956 solid rays / 244 hole rays, 37 solid misses, 23 hole false hits; mismatch `60/1200 = 0.05` but hole false hit ratio `23/244 = 0.09426` exceeds 5%. |
| Torus + plate ratio 0.10 | `COLLISION_HIT_CHECK_FAILED` | Ring rejected by the same `23/244` hole false hit ratio; plate's zero-hole rays do not change the per-part ring failure. |
| Torus alone ratio 0.20 | success, 154 triangles | Collision hit check passed; own-part tolerances held; ring 956 solid rays / 244 hole rays, 18 solid misses, 8 hole false hits, 13 depth mismatches. |
| Torus + plate ratio 0.20 | success, 166 triangles (ring 154 + plate 12) | Ring ratios: mismatch `26/1200 = 0.021667`, hole false hit `8/244 = 0.032787`, solid miss `18/956 = 0.018828`, depth mismatch `13/938 = 0.013859`. Plate: 1200 solid rays / 0 hole rays, hole ratio `null` with denominator 0, mismatch `0`, solid miss `0`, depth `0`. Summary: mismatch `26/2400 = 0.010833`, hole false hit `8/244`, solid miss `18/2156`, depth `13/2138`. Verify fresh readback passed with matching occupancy fingerprints/counts and `collision_scope.promise = static_simplified_triangle_mesh`. |
| Torus + plate ratio 0.05 with loose bounds/surface tolerances (1.0) | `COLLISION_HIT_CHECK_FAILED` | Ring 38 triangles: 60 solid misses, 43 hole false hits; mismatch `103/1200 = 0.085833`, hole false hit `43/244 = 0.176230`, solid miss `60/956 = 0.062762`, depth `0/896`; part coverage alone cannot pass. |
| Sealed-hole collision candidate replacing ring with a solid box, verified against the good 0.20 derive | `COLLISION_HIT_MISMATCH` | Actual occupancy fingerprint differs from derived artifact occupancy fingerprint; `collision_hit_checks = false`; verify is read-only. |

### Readback tamper rejections and LOD chain failures

Using the original `lod1.glb`, the untouched original derive report as `expected`, recomputed file digest/bytes and a fresh isolated verify session:

- `BracketMetal.metallicFactor` changed from `0.8` to `0` gave `MATERIAL_PBR_MISMATCH`; geometry fingerprint still matched, `material_pbr_preserved` and `materials_preserved` were false, `all_ok` was false.
- All `ShellPaint` `TEXCOORD_0` values flattened to `(0.5, 0.5)` gave `UV_BINDING_MISMATCH`; geometry fingerprint still matched, `uv_bindings_preserved` and `materials_preserved` were false, `all_ok` was false.
- Swapping `BracketMetal`/`ShellPaint` primitive material assignments gave `MATERIAL_ASSIGNMENT_MISMATCH` (and `MATERIAL_LOSS`); geometry fingerprint still matched and `all_ok` was false.

LOD chain cases: LOD 1 verified with no `previous_triangles` passes and reports chain against the 2060-triangle baseline; LOD 2 with previous 1036 passes; LOD 2 with missing `previous_triangles` returns `MISSING_PREVIOUS_LOD`; LOD 2 with previous equal to the source baseline 2060 or equal to its own 524 triangles returns `CHAIN_NOT_DECREASING`.

Rejected cases verified in the same suite (all with zero scene changes; verify probe states identical before/after):

- Empty/zero-area shell -> `EMPTY_MESH`; missing part -> `PART_MAPPING_MISMATCH`.
- Copied base GLB with different bytes/digest -> `GEOMETRY_MISMATCH` plus `DUPLICATE_OF_PARENT`/`NO_REDUCTION`; same-bounds, same-triangle-count alien vertex shift -> `GEOMETRY_MISMATCH` (`fingerprint_mismatch`) with no bounds failure; tiny moved box collision -> `BOUNDS_MISALIGNED` plus geometry mismatch.
- Camera-containing GLB -> `UNSUPPORTED_CONTENT`; forged `expected` (`reduced:false`, tampered collision ratio inconsistent with counts, or incomplete readback evidence) -> `INVALID_EXPECTED`; minimal 12-triangle asset -> `NO_REDUCTION` (`eligible_parts: 0`); non-copy session -> `NOT_DISPOSABLE_COPY`; tight bounds/surface tolerances -> `BOUNDS_MISALIGNED`/`SURFACE_ERROR_EXCEEDED`; disabled welding with preserve constraints -> `NO_REDUCTION`; invalid params/options/parent digest/flags/collision hit ratio -> `INVALID_PARAMS`/`INVALID_OPTION`.

Run the suite (about 32 seconds on the measured 2-vCPU orb; no Node.js required):

```sh
BK_BA="$HOME/.local/share/baku/current/bin/ba" bash tests/optimize.sh
OPTIMIZE_KEEP=1 BK_BA=... bash tests/optimize.sh   # keep reports, raw GLB parses and candidates
```

## Current limitations and deferred work

- **No delivery/CLI integration yet.** Shared CLI and delivery are intentionally untouched; `game.lod_chain`/`game.collision_mesh` remain required skipped checks until the delivery owner wires isolated orchestration, artifacts, digests, plan records and gate evidence as described above. Multiple LOD binding entries need delivery-owned plan/output support.
- **Geometry optimization first sample.** No material merging, texture compression, axis/unit conversion, collision convex decomposition, UV repack/bake, tangents, skinning/animation support or single-call LOD chain generation. A collision artifact is a reduced per-part static triangle mesh candidate (same object hierarchy/IDs/materials), not a solid, watertight, convex or rigid-body physics proxy.
- **Input restrictions.** Only static local `MESH`/`EMPTY` final-GLB content with embedded images is supported. Cameras/lights/armatures/curves/actions/shape keys/vertex groups/modifiers/constraints/instanced empties/linked libraries/missing or unloaded images are rejected. External image files, skins, animation, other formats and non-fresh scenes are out of scope.
- **Welding and shading.** Only exact duplicate vertex positions (string-equal float32 coordinates) are welded; near-duplicates are not. Rebuilding the work mesh preserves materials, face material indices, smooth flags and per-loop UV layers, but custom split normals and sharp-edge attributes are not copied to the work mesh; glTF export recomputes normals. Decimated mesh datablocks carry a `*_bk_opt` name.
- **Error metrics.** Bounds error is a max axis difference over global/per-part bounding boxes with both scene and own-part diagonal limits. Surface error is a deterministic bidirectional sampled measurement of vertices plus four fixed interior barycentric points per triangle in each direction against the opposite surface (not a continuous Hausdorff, triangle-triangle coverage, silhouette or volume proof); tolerance defaults are `2%` for bounds and `5%` for surface error and are configurable. Preserved minimal parts are reported with policy metadata; minimal assets are rejected with `NO_REDUCTION` rather than producing an identity claim.
- **Collision hit sampling.** Occupancy uses a deterministic 20x20 ray grid per axis (1200 rays per MESH part) against source bounds and nearest-hit depths; it covers representative hole/solid ray controls and is checked separately from part coverage, but it is not an exhaustive continuous collision or physics validation. The four ratio categories use class-specific denominators (`rays`, `hole_rays`, `solid_rays`, `solid_rays - solid_misses`), report null plus denominator 0 when no samples exist for a class, and default to a `5%` upper limit per applicable ratio, configurable via `max_collision_hit_mismatch_ratio`.
- **Material and UV readback scope.** PBR readback covers standard Principled BSDF numeric inputs and image links reachable through node links (names and destination channels), with `1e-5` absolute tolerance. UV binding readback covers layer names and canonical world-triangle-to-quantized-UV bindings, normalizing glTF's float32 V flip roundtrip; it is not a UV texture-space distortion or seam-quality metric. Material assignment readback binds canonical triangle geometry to per-face material names. Non-Principled shader graphs and custom node parameters are not fully fingerprinted; delivery/Rust must bind the actual staged file and reject unsupported shader content.
- **Texture bytes and pixels.** The tested glTF export path re-encodes an embedded PNG (base original 254-byte PNG, outputs 87-byte PNG); decoded 8x8 RGBA pixels were independently identical in the fixture, but byte-identical texture preservation is not claimed, and the script's `image_fidelity` explicitly marks decoded pixels as not verified by the script. Rust must decode/compare pixels or apply an approved byte-exact rule. Texture compression/budgeting and material merging remain deferred.
- **Digests and trust boundary.** `scripts/optimize.js` implements no SHA-256. Parent/artifact digests and bytes are caller-supplied echo fields (`digest_source: "caller_supplied"`); the delivery layer must compute and bind them with its own SHA-256 before/after staging, bind the real previous LOD artifact, and keep `expected` internal. Verify's surface error and source occupancy comparison are bound to the reopened artifact through canonical geometry and occupancy fingerprints computed from the actual artifact rather than re-reading separate source geometry; delivery must run derive itself and bind expected to the actual staged artifact.
- **CPU only.** All mesh operations, ray casts and measurements ran on CPU with Baku 0.7.5; GPU rendering and non-Linux x64 behavior were not tested.
