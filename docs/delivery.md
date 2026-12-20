# Phase 3 delivery core

The delivery core freezes a scene once, captures external dependencies as bytes, builds independent format outputs, verifies the actual files in fresh sessions, gates publication on planned internal checks bound to those exact artifacts, and publishes the whole package only to a new directory. The default run stays the first dual-format loop: a centimeter scene with an external texture and one closed shell delivered as a metric GLB that keeps part IDs and a Z-up millimeter STL. Explicit delivery profiles narrow the package to the outputs and evidence they need, and block publication whenever required profile evidence is unavailable instead of pretending to pass.

The module lives in `src/delivery/` and is exposed by `src/delivery/mod.rs`. The Baku-side helpers live in [scripts/delivery.js](../scripts/delivery.js). Later validation, optimization, rendering, material and UV work must run inside the delivery pipeline as internal rules measuring the same freeze package and output artifacts; arbitrary external pass reports are not accepted, and missing, skipped, failed, wrong-part or insufficient-evidence checks block publication.

No new Cargo dependencies were added. File digests use an in-module SHA-256 implementation in `src/delivery/sha256.rs`.

## CLI contract and wiring

`bk deliver <OUT_DIR>` delivers to a **new** package directory. It freezes the live session by default; `--branch NAME` and `--revision REV` freeze only that committed snapshot. `--expect-sequence N` is the shared global publication-sequence guard. `--profile NAME` selects one of `mobile`, `web`, `game`, `print`, `film` or `product`.

### Delivery profiles

Omitting `--profile` is the only dual-output mode. It keeps the existing 20 baseline rules and exports both GLB and STL. An explicit profile exports and checks only its applicable artifacts; for example `mobile` never exports STL and `film` exports no GLB or STL. The manifest records the profile configuration, required rules, check plan and produced outputs.

| Profile | Outputs | Fixed configuration | Additional required rules |
| --- | --- | --- | --- |
| `mobile` | GLB | `max_triangles: 50000`, `max_texture_px: 2048`, `max_glb_bytes: 10485760` | `mobile.max_triangles`, `mobile.texture_max_px`, `mobile.glb_bytes` |
| `web` | GLB | `max_triangles: 100000`, `max_texture_px: 2048`, `max_glb_bytes: 20971520` | `web.max_triangles`, `web.texture_max_px`, `web.glb_bytes` |
| `game` | GLB plus derived `game/lod1.glb` and `game/collision.glb` | `max_triangles: 200000`, `max_texture_px: 4096`, `lod_required: true`, `collision_required: true`, `lod_levels: 1`, fixed ratios/budgets below | `game.max_triangles`, `game.texture_max_px`, `game.lod_chain`, `game.collision_mesh` |
| `print` | STL | `min_wall_mm: 1.0`, `wall_numeric_tolerance_mm: 0.0001`, `effective_min_wall_mm: 0.9999`, `min_samples_per_non_degenerate_triangle: 1`, `min_coverage_ratio: 1.0`, `degenerate_triangles_allowed: 0`, comparator `min_sampled_wall_mm + tolerance_mm >= threshold_mm` | `print.wall_thickness_min`, `print.wall_thickness_coverage` |
| `film` | none (editable freeze plus dependencies) | `editable_source: true`, `frozen_dependencies: true`, `fresh_runtime_reopen: true` | `film.editable_source`, `film.dependencies`, `film.fresh_runtime_reopen` |
| `product` | GLB plus `renders/product-closeup.json` and seven bound 1024x1024 PNGs | `material_required: true`, `fixed_closeup_required: true`, `closeup_camera: "fixed"`, `closeup_view: "isometric"`, normalized direction `(1, -1, 1)`, `closeup_resolution: [1024, 1024]`, `closeup_samples: 16`, `closeup_seed: 20261219`, `closeup_engine: "CYCLES"`, `closeup_device: "CPU"`, seven output roles | `product.material`, `product.fixed_closeup` |

Print coverage is triangle sampling: `valid_measured_non_degenerate_triangles / total_triangles`, requiring 1.0 by default. Every non-degenerate triangle needs at least one valid wall sample; degenerate or missed triangles cannot pass. This is not a full-surface guarantee. For the `print` profile the delivery layer independently hashes the staged STL, invokes [scripts/validation.js](../scripts/validation.js) op `print_wall_thickness` in a fresh isolated runtime with the staging directory as `root`, relative path `print/asset.stl`, that digest, nominal `1.0` mm, coverage `1.0` and explicit numeric tolerance `0.0001` mm, then re-hashes the STL to prove measurement did not change it. The effective threshold is `0.9999` mm and the comparator is `min_sampled_wall_mm + tolerance_mm >= threshold_mm`; measured values are never rounded or modified. Rust verifies the JS envelope, scope, identity, digests, byte/triangle/degenerate counts and axis/unit/format fields against its own STL parse, and independently recomputes coverage, unresolved/missing counts, threshold and topology vetoes. Both wall checks fail and block publication when JS `passed=false`, coverage or threshold is missed, triangles are degenerate/unmeasured/unresolved, topology is not a closed outward manifold, self-intersections are non-zero, or `self_intersection_check_complete` is false. An incomplete self-intersection check with `self_intersections=0` is recorded as `incomplete_not_clear`, never as clear. Evidence preserves the complete raw JS envelope plus `validation_passed`, identity errors, vetoes, nominal/tolerance/effective thresholds, the self-intersection verdict and the Rust independent summary. A successful print manifest records `unmeasured.wall_thickness.status: "measured"` with the nominal, tolerance and effective limits; the default dual package does not run wall validation and explicitly reports `not_measured`.

The game profile runs the integrated optimizer loop: after the final baseline GLB is staged, it derives a LOD1 artifact and an independent collision artifact from that exact GLB, exports them to `game/lod1.glb` and `game/collision.glb`, verifies each in a fresh isolated runtime, parses each derived GLB independently in Rust, and binds the raw metrics and normalized derivation evidence before publication. Missing, failed, or invalid optimization evidence is retained as required `skipped` diagnostics and blocks publication. Film does not render; it requires the editable frozen source and dependencies to reopen in a fresh runtime with matching editable structure. Product compares source material preservation through raw GLB and readback, then runs the integrated studio capture on the reopened final GLB with the fixed 1024x1024 16-sample CYCLES CPU isometric rig, decodes and hashes all seven PNG outputs plus the studio JSON in Rust, binds the render stage to the final GLB, and reverifies every file before publication. Product requires exactly one visible MESH target and an opaque-only material policy; ambiguous multi-mesh scenes, transparent materials, missing or invalid studio evidence, and failed or incomplete checks block publication without guessing a target.

Existing output paths are refused with `OUTPUT_EXISTS`, whether they are files, directories, empty directories or symlinks; existing directories are never overwritten, moved aside or deleted. A final output path that is itself a symbolic link is rejected with `OUTPUT_EXISTS` (`details.symlink: true`) before `resolve_output_path` canonicalizes it, so a symlink is never resolved to another directory. Before staging, the canonicalized output path is checked against protected paths and refused with `OUTPUT_OVERLAP` when it overlaps the live source blend or its directory (including handwritten scripts and report files beside it), external dependency files or directories, the current working directory (as output or ancestor), or `BK_HOME` (inside, equal or ancestor). Existing delivery packages and their report directories are therefore also refused with `OUTPUT_EXISTS`. No external check-report option exists; `--check-report` is rejected as a usage error.

`DeliverArgs` includes `profile: Option<DeliveryProfile>` as shown in `src/delivery/mod.rs`. CLI wiring belongs to the shared CLI module and is intentionally not part of the delivery-only commit. The required integration is:

```rust
// src/main.rs
mod delivery;

enum Command {
    // ...
    Deliver(delivery::DeliverArgs),
}

// command_name and dispatch:
Command::Deliver(args) => delivery::run(config, args, expected),
// allow the global --expect-sequence flag for Command::Deliver(_)
```

```rust
// Public exports from src/delivery/mod.rs
pub fn freeze_scene(
    config: &Config,
    session: &str,
    request: &FreezeRequest,
    dest: &Path,
) -> Result<FreezePackage, BkError>;

pub fn deliver(
    config: &Config,
    session: &str,
    request: &DeliverRequest,
) -> Result<Value, BkError>;
```

`FreezeRequest { source: FreezeSource, expected_sequence: Option<u64> }` reuses `FreezeSource::Live`, `FreezeSource::Branch(name)`, or `FreezeSource::Revision(id)`. `DeliverRequest` adds `out`, the same source/sequence fields, and `profile: Option<DeliveryProfile>`. `DeliveryProfile` is re-exported with `output_formats`, `required_rules`, `profile_json`, `print_wall_effective_threshold_mm`, `PrintValidationRequest`, the nominal/tolerance/effective print constants and `PROFILE_SCHEMA`.

Command success, check passage and publication permission are separate fields everywhere:

| Field | Meaning |
| --- | --- |
| `command_ok` | The CLI returned `ok: true` (exit 0) |
| `checks_passed` | The required-check gate passed |
| `allowed_to_publish` | Checks passed and no pipeline error prevented publication |
| `published` | The staged package was moved into `<OUT_DIR>` |

A blocked or failed run returns `ok: false` and non-zero exit status while retaining diagnostics.

## Freeze API

`freeze_scene(config, session, &FreezeRequest, dest)` creates a new directory `dest` (it never overwrites an existing destination) containing:

```
<freeze>/
  manifest.json              bk.freeze/1
  source.blend               self-contained frozen copy
  dependencies/
    <sha256[:16]>-<name>     frozen external bytes
```

The freeze holds the session writer lock for the whole capture. It refuses pending requests with `REQUEST_PENDING`, verifies the global `expected_sequence` against `head.json` with `STALE_HEAD`, and records the runtime version (`ba --version`), the parsed `runtime_identity` (`baku_version`, `baku_commit`, `baku_date`, full version output and the actual `blender_version` reported by the runtime `inspect` action), session, frame, unit settings, frozen source digests and input digests.

### Default live freeze

Live freeze saves the scene with `session.save {copy: true}` while holding the lock. The copy is relocated and verified in isolated runtimes; the live session, its working file, head and history are not modified.

The manifest `source.tip_consistency` object states whether live can be proven to match the current tip:

- `no_tip`: no committed revision exists yet.
- `differs_from_tip` with `proof: "inspection_mismatch"` when the current `inspect.js` report differs from the head revision's recorded inspection.
- `matches_tip` or `differs_from_tip` with `proof: "inspection_and_snapshot_diff"` when inspection matches and `snapshot.diff` compares the saved live copy with the published tip snapshot. `snapshot_diff` records `added`, `changed`, `removed`. `matches_tip` is true only when all three are zero.
- The manifest notes that snapshot diff covers scene datablocks, not external dependency bytes; dependency digests are recorded separately. Two live saves at different times are never assumed to share source because they both say `live`.

Live freeze can still capture a drifted scene; the result clearly records that it differs from tip. Explicit freeze is different: it reads only the selected committed snapshot.

### Explicit branch and revision freeze

`FreezeSource::Branch(name)` and `FreezeSource::Revision(id)` resolve through `HistoryStore::resolve_history` under the lock, reject pending requests, and copy only the selected committed blend into the freeze package. The live session is never consulted, so untracked live edits cannot contaminate the snapshot. The manifest records `explicit_selection: true`, the requested kind/name, resolved branch/tip, selected revision metadata and `tip_consistency.status: "selected_snapshot"`.

Relative external paths inside a stored history revision cannot be safely resolved: history records do not retain the original `.blend` base directory. Rather than guessing a same-named file next to the stored revision, freeze fails with `DEPENDENCY_BASE_UNAVAILABLE`. Packed images and absolute external paths in the selected snapshot freeze normally.

### External dependencies

`scripts/delivery.js` action `inspect` reports every `D.images` entry with `filepath_raw`, `filepath`, `source`, `packed`, `packed_bytes`, `packed_files`, `dirty`, `missing`, `size`, `colorspace`, and usage entries mapping each image to scope, part ID/name, material, slot(s), node and channel where possible. It also reports `cache_files` from `D.cache_files` (filepath, sequence flag, axes, object paths, layers and library) and `external_caches` covering `MESH_CACHE` modifiers, `MESH_SEQUENCE_CACHE` modifiers and their `CacheFile` pointers, `CLOTH`/`SOFT_BODY` point caches, particle-system point caches, fluid-domain cache directories and `TRANSFORM_CACHE` constraint `cache_file` pointers. Modifier and cache structures are read strictly: an unreadable collection or property fails inspection instead of being reported as empty. The report also includes linked libraries and datablocks, actions, armatures and non-static objects.

For each image the freeze manifest records:

- `storage`: `file`, `packed`, or `generated`.
- `original.raw`, `original.base`, `original.resolved` for external files.
- `package_path` and the in-blend relative `blend_path` (`//dependencies/<file>`).
- `sha256`, `bytes`, `colorspace`, `size`, `packed`, `packed_bytes`, `dirty`, `missing`.
- `usages` (part, material, slot, channel, node, or world/unreferenced scope).

Rules and explicit failures:

| Condition | Result |
| --- | --- |
| External file missing or unreadable | `DEPENDENCY_MISSING` |
| Image has unsaved pixels (`is_dirty`) | `DEPENDENCY_DIRTY`; old disk bytes are never substituted |
| Linked libraries or linked datablocks | `DEPENDENCY_UNSUPPORTED` |
| Sequence, movie, UDIM/tile or other non-FILE/packed/generated source | `DEPENDENCY_UNSUPPORTED` |
| Relative external path without a known original base (including history snapshots) | `DEPENDENCY_BASE_UNAVAILABLE` |
| Source bytes or metadata change during copy | `DEPENDENCY_CHANGED` |
| External cache reference is resolvable and missing | `DEPENDENCY_MISSING` |
| External cache is present, empty/unconfigured, uses a sequence/pattern or cannot resolve against a blend base | `DEPENDENCY_UNSUPPORTED` |
| Cache inventory arrays or per-object modifier/constraint structures are missing or unreadable | `INVALID_SCENE_INVENTORY` |
| Frozen geometry/bounds differ after relocation | `FREEZE_VERIFY_FAILED` |

External cache references are never copied or relocated. `freeze_dependencies` validates the full cache inventory before any relocation, rejects every nonempty `cache_files` / `external_caches` entry with the bound cache details and `checked_caches`, and records empty `cache_files` and `external_caches` arrays in the freeze manifest. The manifest never silently treats unreadable cache structures as empty.

File dependencies are copied to `dependencies/<sha256[:16]>-<sanitized-name>`. The copier records size and modification time before the copy, writes through a temporary file while hashing, re-reads and re-hashes the source afterwards, and compares both size/mtime and digest; any change aborts the freeze. Duplicate references to the same resolved file share one frozen file.

Relocation runs on an isolated runtime opened at the package's `source.blend`: each external FILE image is pointed at `//dependencies/<file>`, reloaded and checked for readable dimensions and no dirty state, and the copy is saved in place so relative paths remain package-relative. Packed and generated images are validated without relocation. A second fresh runtime reopens the relocated `source.blend`, verifies every expected image (including unexpected-image rejection) and compares the full `inspect.js` report with the pre-relocation report. The manifest stores both input and final source digests.

## Script interface: `scripts/delivery.js`

Run through `ba script.run --path scripts/delivery.js --params '<json>'` or `bk script`/`script.run`.

| `action` | Params | Behavior and result |
| --- | --- | --- |
| `inspect` | none | Read-only scene inventory: filepath, scene name, frame/subframe/range/fps, unit system/scale/world_scale, objects (type, id, label, parent, library, instance type, modifiers with types and settings, visibility, material slots/data materials/face counts), base mesh topology counts/material indices/fingerprint, vertex groups, shape keys, constraints, cache_files and external_caches; materials and worlds with node properties, links and image channel links; images with usage entries; libraries/linked items; actions with id roots/frame ranges/curves/pose markers; armatures with bones and rest transforms; non-static objects and counts including actual modifier count. |
| `relocate` | `moves: [{name, path}]`, optional `save: true` | Requires an open disposable `.blend` copy. Refuses packed/non-FILE moves, duplicate targets, paths not starting with `//`; sets `filepath`/`filepath_raw`, reloads each image, requires readable size, `dirty:false`, and preserved path; validates packed/generated images; rejects external images with no move. With `save:true`, saves back to `D.filepath` in place. Throws `delivery.js: ...` on failure. |
| `verify` | `expected: [{name, storage, blend_path?, size?}]` | Rejects missing or unexpected images. For `file`: checks path, reloads from package, checks dimensions and clean state. For `packed`: checks packed data, dimensions, clean state. For `generated`: checks source, size, clean state. Returns image state list. |
| `export_stl` | `path` | Requires an open disposable `.blend` copy. Rejects active-scene objects other than static MESH/EMPTY and instanced EMPTY. Requires at least one MESH. Exports binary STL with `use_scene_unit:false`, `global_scale: 1000 * worldScale`, `forward_axis:"Y"`, `up_axis:"Z"`. Returns scale, global scale, units `millimeters`, axes. |
| `import_stl` | `path` | Calls `bpy.ops.wm.stl_import` with `global_scale: 0.001` so millimeter STL becomes metres in a fresh readback session. Returns imported objects. |

All errors use explicit messages; caller-side Rust maps freeze-specific failures to the codes above and retains script diagnostics on output pipeline failures.

## Internal check interface and publish gate

Every internal check record references the precomputed `CheckPlan` and is serialized with all fields present:

```json
{
  "stage": "raw-stl",
  "rule": "print.single_shell",
  "role": "stl",
  "lod": 0,
  "scope": "artifact",
  "part": null,
  "location": null,
  "measured": 1,
  "unit": "connected shells",
  "threshold": 1,
  "evidence": {
    "binding": {"policy_version": "bk.delivery.policy/1"},
    "measurement": {
      "role": "stl",
      "lod": 0,
      "artifact": {
        "role": "stl",
        "lod": 0,
        "path": "print/asset.stl",
        "sha256": "...",
        "bytes": 123,
        "parent_sha256": "...",
        "transform": {
          "kind": "stl_export",
          "runtime_version": "ba ...",
          "export_report": {"action": "export_stl", "units": "millimeters", "forward_axis": "Y", "up_axis": "Z"}
        },
        "part_mapping": [{"source_id": "shell", "output_id": null}]
      }
    }
  },
  "status": "pass",
  "severity": "required",
  "message": "..."
}
```

All required checks are produced inside the delivery pipeline against the same freeze package and staged outputs; no external report file is read and `--check-report` is rejected. Each record carries the exact package binding in `evidence.binding`. The manifest/top-level `binding` (`bk.delivery.policy/1`) records the profile, freeze manifest SHA-256, frozen source digest/bytes and input digest, the freeze runtime version and parsed `runtime_identity`, each frozen dependency, allowed frozen part IDs, and only the produced outputs with format, LOD (`0`), path, SHA-256, bytes and units. A bound `glb` output also records its independently parsed `raw_triangles`, `raw_diagonal_m`, `raw_texture_count` and `raw_max_texture_px` (0 for no images) so derived outputs can anchor triangle chains, error tolerances and texture budgets to the baseline GLB.

The plan (`bk.check-plan/1`) is built from the profile and freeze inventory before output checks run. It records `policy_version`, `profile`, sorted unique `target_parts`, sorted unique produced `outputs`, and a non-empty list of planned checks with `rule`, `stage`, `role`, `lod`, `scope`, `unit`, `threshold`, `comparison`, `parent_role` and `transform_kind`. Plan validation rejects empty fields, duplicate rules, unknown roles/parents/outputs, output roles not yet integrated, part references outside `target_parts`, missing LODs or wrong parents on bound-output checks, and coverage scopes that do not equal the target parts. `evaluate_checks(records: &[CheckRecord], plan: &CheckPlan, context: &CheckContext)` is exported from `src/delivery/mod.rs` with `CheckPlan`, `PlannedCheck`, `CheckScope`, `CheckComparison`, `CheckRecord`, `CheckStatus`, `Severity`, `CheckContext`, `POLICY_VERSION`, `CHECK_PLAN_SCHEMA` and `GateReport`. `gate_json(records, &GateReport, binding, &CheckPlan)` embeds the same binding and plan.

Publication is blocked when any required planned rule is missing or duplicated; an unknown rule appears; the record's stage, role, LOD, scope or part disagrees with the plan; a required check is `fail` or `skipped` (including profile checks with unavailable evidence); a measured value is missing or does not satisfy the planned comparator against the planned threshold and unit; an all-parts aggregate has an incomplete or different `part_scope`; evidence is missing the exact binding; or the evidence measurement artifact is missing, bound to the wrong file/digest/bytes/parent digest/transform/part mapping, or does not match the planned role/LOD. The gate also checks binding policy/profile/output set/input digest/allowed parts against the plan, and validates each bound output's role, format, canonical path, LOD, byte count, units and parent role/digest; a planned LOD must equal the bound output LOD. Advisory records never satisfy required rules.

Derived roles `lod` and `collision` are validated as bound game artifacts, while `render` is validated as a bound product studio render output linked to the final GLB. The normal `game` pipeline derives both game roles from the staged baseline GLB. When a plan declares game derived outputs, it must use the `game` profile and declare exactly the sorted outputs `["collision", "glb", "lod"]` together with an `optimization_lod` check at LOD 1 and an `optimization_collision` check at LOD `null`. A failed derive, rejected export, missing/failed fresh-runtime verify, or invalid evidence leaves that role unbound and emits its required check as `skipped` with the retained optimizer diagnostics, so publication is blocked. A plan with a `render` output must be `product` and declare exactly `["glb", "render"]`; `render` is accepted only when bound to the final GLB and its seven PNG files plus studio JSON reverify before publication.

### Game derived binding contract

The gate accepts two visual levels: baseline `glb` at LOD 0 (`web/asset.glb`) and one `lod` at LOD 1 (`game/lod1.glb`), plus one independent static `collision` artifact (`game/collision.glb`, LOD `null`). The baseline `glb` must carry positive `raw_triangles` and `raw_diagonal_m`. Each derived binding output records its canonical path, format `glb`, units `meters`, SHA-256, positive bytes, `parent_role: "glb"`, baseline `parent_sha256`, and a `derivation` object. Its path and digest must differ from the baseline, derived outputs must differ from each other, and `collision` must mark `independent: true`, must not reuse the baseline or LOD1 path/digest, and must not claim a visual LOD chain.

`derivation` binds `kind`, `level` (`1` for LOD1, `null` for collision), parent role/path/digest/bytes/LOD0, `source_triangles == glb.raw_triangles`, positive `artifact_triangles` strictly below the source, `source_diagonal_m`, the optimizer `parameters` (`action: derive`, matching kind/level, `ratio` in `(0,1)`, `min_part_triangles >= 1`, preserve/weld booleans, `max_bounds_error_ratio` and `max_surface_error_ratio` in `(0,1]`, `ba.mesh.decimate`, `COLLAPSE`, CPU, meters), `tool` (`baku-kit/optimize/1`, `bk.optimize/1`, CPU, `gpu_enabled: false`, runtime version/commit and Blender version that must equal both the project pin, Baku `0.7.5` commit `9664773` and Blender `5.3.0`, and the actual captured freeze `runtime_identity`), `budget` (game limits 200,000 triangles and 4096 px; actual triangle count and verdict; actual maximum texture edge `actual_texture_px`, `texture_count` and `texture_budget_met` where a missing field is rejected, a zero-edge result is valid only with `texture_count: 0`, and an over-budget or inconsistent verdict is rejected; matching error ratios), `parts` (sorted complete source/artifact IDs equal to planned target parts, mesh/empty counts, non-empty reduced list disjoint from preserved meshes, no missing parts) and `errors` (removed triangles, `kept_ratio`, `geometry_changed: true`, `duplicate_of_parent: false`, finite non-negative bounds/surface max and RMS errors with tolerances equal to ratio times source diagonal and `within_tolerance: true`). LOD1 additionally binds a two-entry `chain` with the exact baseline LOD0 artifact (path/digest/bytes/triangles) followed by the LOD1 artifact, with strictly decreasing triangles. The record's artifact measurement must carry the same exact `derivation` in its transform and the matching tool runtime version; `game.lod_chain` must measure exactly 2 levels and `game.collision_mesh` exactly 1 collision artifact, with complete part mappings that preserve every target ID. Delivery parses each staged derived GLB itself and fills triangle, texture-count and maximum-edge evidence from the real file (`GlbReport::max_texture_edge_px` returns `Some(0)` for no images and `None` when any image dimension cannot be verified), never trusting caller-supplied digest or measurement fields.

The normal `game` profile uses fixed optimizer configuration: `lod1_ratio: 0.5`, `collision_ratio: 0.2`, `min_part_triangles: 16`, `preserve_boundaries: true`, `preserve_sharp: false`, `weld_duplicate_vertices: true`, `max_bounds_error_ratio: 0.02`, `max_surface_error_ratio: 0.05`, `max_collision_hit_mismatch_ratio: 0.05`, `collision_ray_grid: 20` and collision scope promise `static_simplified_triangle_mesh` (static simplified triangle mesh candidate only, not solid/watertight/convex/rigid-body validation). Visual LOD uses `preserve_uv_seams: true` (with existing `preserve_boundaries: true`) while collision keeps the old `preserve_uv_seams: false`; the profile config records both `preserve_uv_seams: true` and `collision_preserve_uv_seams: false`. Baku's decimation preserves material-slot boundaries in the tested multi-slot fixtures, and dense one-sector alternating material or UV boundaries block with `NO_REDUCTION` instead of leaking assignments. If preservation constraints prevent any part from reducing, the optimizer returns `NO_REDUCTION`, the role stays unbound, its required check is `skipped`, and publication is blocked instead of emitting an unreduced or color-leaking visual LOD. Each derived artifact is produced from the staged final GLB in an isolated disposable session, exported through `scripts/glb.js`, reopened and verified by `scripts/optimize.js` in a second fresh isolated runtime, and then independently parsed and checked in Rust.

The normalized `materials` block requires the same source/artifact material names and finite numerically equal material/PBR details (JSON integer and float forms of equal numbers compare equal), effective channel links matching the baseline GLB, complete per-MESH material slot/face-count/assignment and UV layer/binding fingerprints, material readback plus verify material readback, preserved image inventory, and script image-fidelity status limited to `not_verified_by_script`. `image_pixels` requires `decoded: true`, `method: "decoded_rgba8_pixel_equality"`, `bit_depth_policy: "require_original_8_bit_source_and_artifact"`, `supported_bit_depths: [8]`, `original_bit_depth_required: true`, `byte_exact_required: false`, one entry per image with positive width/height, `source_bit_depth: 8`, `artifact_bit_depth: 8`, 4 decoded channels, equal decoded RGBA digests and matching decoded pixel checks; byte-identical PNG encoding is not required. PNG IHDR or JPEG SOF precision is parsed explicitly and any source or artifact above or below 8-bit is rejected before RGBA8 comparison, never silently down-converted or treated as lossless. Numeric evidence comparisons parse finite JSON numbers rather than relying on JSON value identity (so `0` and `0.0` agree), reject non-numeric or non-finite values, and still enforce tolerances. The `readback` block requires `bk.optimize.verify/1`, read-only, no changes, matching artifact path/digest/bytes, exact parent digest/path/bytes, LOD chain checks, material readback and occupancy match for collision. Derived `derive_checks` and `verify_checks` accept only the known check keys, require all true and reject unknown or forged fidelity claims.

The gate unit tests accept a valid two-level binding and verified zero/at-limit texture evidence, and reject counterexamples for wrong path, chain digest/bytes, parent digest/path, non-decreasing or forged chain triangles, wrong LOD, duplicate/collision-aliased artifacts, non-independent collision or collision claiming a visual chain, invalid parameters, wrong tool/device or missing/forged runtime version, commit or Blender identity (including consistently forged freeze identity and tool fields), missing or over-budget/inconsistent texture count, edge and budget verdict, budget overrun or mismatch, incomplete/missing parts, bounds/surface error or tolerance violations, forged measured level/collision counts, wrong transform runtime or mutated derivation metadata, wrong artifact digest/bytes/parent or part mapping, changed decoded pixels, byte-exact pixel claims, corrupted UV bindings, unknown image links, unknown fidelity checks, forged readback digests, role swaps, partial derived output plans, non-game profiles and missing derived binding outputs.

Transform checks include the runtime version; freeze transforms bind input and output source digests; GLB transforms require a real `export` report with a parts list; STL transforms require `export_stl` in `millimeters`, forward Y, up Z, positive finite global scale and at least one mesh object. Derived transforms require a `derivation` object exactly equal to the bound output's metadata and a runtime version equal to `derivation.tool.runtime_version`. Part mapping must cover every planned target part exactly once; GLB, LOD and collision mappings must preserve each ID and only STL can map an ID to null (loss reported explicitly).

Collision hit evidence uses separate class denominators both per part and in the summary: `mismatch_ratio = (solid_misses + hole_false_hits) / rays`, `hole_false_hit_ratio = hole_false_hits / hole_rays` (`null` when `hole_rays == 0`), `solid_miss_ratio = solid_misses / solid_rays` and `depth_mismatch_ratio = depth_mismatches / common_hits`. Rust recomputes all counts and ratios from the emitted per-part counts, requires `solid_rays == source_hits`, `hole_rays == rays - source_hits`, `common_hits == solid_rays - solid_misses`, `artifact_hits == common_hits + hole_false_hits`, summary totals/denominators equal to the sums of parts, actual solid rays and common hits, and every applicable ratio at most `0.05`. It rejects zero rays, no solid rays, no common solid hits, inconsistent class totals, forged summary ratios and over-threshold values. Unit tests pin `8/244` passing, `23/244` failing even when summary mismatch stays under 5%, zero-hole `null` ratios, and rejection of no-solid-ray/no-common-hit evidence.

Built-in baseline rules cover freeze integrity/dependencies, raw and fresh-readback GLB bounds/triangles/IDs/hierarchy/materials/textures/URIs, raw and fresh-readback STL millimeter/Z-up bounds and triangles, default print single shell, closed manifold/orientation/degenerate checks, explicit STL format-loss reporting, preservation reporting, and the artifact binding check (`delivery.binding`, 20 rules total for the default dual package). The full list is `REQUIRED_RULES` in `src/delivery/checks.rs`. Explicit profiles select only applicable baseline rules plus their profile rules; `required_rules(profile)` is the source of truth and is also recorded in the manifest. Print single-shell remains the default for print output; there is no relaxed multi-shell policy.

## Delivery pipeline and package layout

`deliver(...)` resolves `<OUT_DIR>`, creates a per-run staging directory in the output's parent directory (same filesystem), and builds only the selected profile's artifacts:

```
<OUT_DIR>/
  manifest.json              bk.delivery/1
  freeze/
    manifest.json            bk.freeze/1
    source.blend
    dependencies/...
  web/                       GLB profiles only; absent for print/film
    asset.glb
  print/                     print profile only; absent for GLB/film profiles
    asset.stl
  game/                      game profile only
    lod1.glb
    collision.glb
  renders/                   product profile only
    product-closeup.json     bk.studio/1 evidence, seven PNG file entries and checks
    product-closeup.png      primary
    product-closeup-mask.png target_mask
    product-closeup-target-only-mask.png target_only_mask
    product-closeup-no-target.png no_target_reference
    material-a.png / material-b.png / material-control.png
  reports/
    checks.json
    raw-glb.json             GLB profiles
    readback-glb.json        GLB profiles
    raw-lod1.json / raw-collision.json   game profile
    raw-stl.json             print profile
    readback-stl.json        print profile
    optimize-*.json          game profile
```

Film publishes only `manifest.json`, `freeze/` and `reports/checks.json`; the manifest's `outputs` and `binding.outputs` are empty.

- Before any staging, the output path must not exist (`OUTPUT_EXISTS`) and must not overlap protected source, dependency, working-directory or `BK_HOME` paths (`OUTPUT_OVERLAP`). A per-target output lock under `BK_HOME/locks/delivery-<hash>.lock` serializes concurrent deliveries to the same target; a waiting delivery fails with `OUTPUT_EXISTS` once the winner publishes, or `OUTPUT_BUSY` after `BK_LOCK_TIMEOUT_MS` (default 30 s).
- Each produced output gets its own independent copy of `freeze/source.blend` plus `freeze/dependencies/` under a temporary work directory; the frozen source is never edited by an exporter. `freeze.source_integrity` verifies its digest is unchanged after exports and readbacks. Work copies are removed before publication.
- The GLB copy is exported by the existing [scripts/glb.js](../scripts/glb.js) `export` action (METRIC scale to meters, unique IDs and labels preserved, extras only). Only the print copy runs `delivery.js export_stl`; unused exporters are not called.
- For the print profile, after export and before checks are assembled, a fresh isolated runtime runs `validation.js print_wall_thickness` against the staged STL with `root` set to the staging directory and path `print/asset.stl`. The STL is re-hashed before and after measurement; the raw validation envelope is preserved in both wall-check records and assessed against independent Rust parsing and vetoes.
- Readback runs in separate fresh temporary runtimes with empty sessions, opening the actual staged GLB/STL files (not the freeze source). Reports are normalized to the final package paths before publishing. Film instead opens the frozen source itself in a fresh isolated runtime, verifies frozen dependencies and compares editable structure and geometry.
- After output stages and all checks are produced, the report files and `manifest.json` are written. If any required check fails, is skipped, missing or mismatched, or any export/parse/readback step fails, the staging directory is renamed to a hidden sibling diagnostics directory `.<out-name>-failed-<pid>-<nanos>-<n>` and no existing output is touched.
- Immediately before publication, `verify_publish_bundle` rereads the staged manifest and reports, verifies plan/binding equality and exact output inventory, compares every manifest output's format/path/digest/bytes against the binding, re-evaluates every stored record through the gate, verifies `reports/checks.json`, and `verify_bound_artifacts` re-hashes the freeze manifest, frozen source, every frozen dependency and every produced output file against the binding. `check_output_path` then re-checks that the target still does not exist and has no protected overlap. Publication uses an OS no-replace directory rename: `renameat2(RENAME_NOREPLACE)` on Linux and `renamex_np(RENAME_EXCL)` on macOS. A target that appears between the recheck and rename, including a concurrently created empty directory, produces `OUTPUT_EXISTS` without replacing it; an unavailable primitive returns `PUBLISH_UNSUPPORTED`. There is no backup/swap path and no deletion or moving of any existing directory.
- The manifest embeds the profile configuration, check plan, binding, policy version, internal check records and gate. It also records freeze source/dependencies, only produced output digests, export/raw/readback reports (as applicable), `unmeasured` status (`not_measured` for default wall thickness, `measured` with nominal/tolerance/effective limits for print, `not_applicable` otherwise), `preservation` statuses and explicit `losses`.

Publication and binding failure codes: `OUTPUT_EXISTS`, `OUTPUT_OVERLAP`, `OUTPUT_BUSY`, `CHECKS_BLOCKED`, `INVALID_CHECK_PLAN`, `DELIVERY_BINDING_MISMATCH`, `PUBLISH_UNSUPPORTED`; all leave existing paths untouched.

## Independent raw verification and readback

Rust parsers in `src/delivery/formats.rs` independently read the produced files:

- **GLB**: validates header/chunks/JSON, resolves node transforms and hierarchy, reads every POSITION accessor, computes world bounds, counts TRIANGLES primitives, records each primitive's referenced raw material index, raw material name, `doubleSided` flag and triangle count separately from unreferenced material entries, extracts node `bk_id`/`bk_label` extras, names materials and maps texture channels to image digests, extracts embedded image bytes (checks PNG/JPEG dimensions and SHA-256), and reports any external buffer/image URI. glTF is Y-up with metre units: raw bounds are reported in glTF space and converted to Blender Z-up with `(x, y, z) <- (x, -z_gltf, y_gltf)` before comparing with source Z-up metre bounds. Part IDs and parent links are checked against export, raw nodes and fresh-session import/inspection.
- **STL**: validates binary header/length (ASCII is rejected explicitly), reads triangles/normals and bounds in millimeters, welds vertices with a tolerance derived from the model diagonal, builds undirected/directed edge use counts, counts connected shells via union-find, and reports open edges, non-manifold edges, degenerate triangles, orientation consistency and signed volume. Print checks require one shell by default, zero open/non-manifold/degenerate edges, consistent orientation and positive outward volume.

Readback uses fresh isolated Baku runtimes:

- GLB: fresh session reset, `glb.js import` into the empty scene, `inspect.js` bounds/triangles/parts, and `delivery.js inspect` material/image state. Bounds compare in metres (tolerance `1e-5` m), triangles are exact, IDs/parents are compared with export/raw nodes, material names and image-backed channels must survive, embedded texture bytes must match the frozen SHA-256, and readback images must be packed with matching dimensions.
- STL: fresh session reset (metric scale 1), `delivery.js import_stl` with `global_scale: 0.001`, `inspect.js` bounds/triangles. Bounds compare in metres (tolerance `1e-5` m) and triangles are exact.

Preservation uses statuses `preserved`, `partial`, `lost`, `not_present` or `unknown` for materials, hierarchy, IDs, skeleton, actions and textures. The GLB path reports material node-graph reduction (`partial` plus a loss entry) when nodes beyond Principled/Output/TexImage are present; static GLB does not carry skeletons or actions, and dependencies without a material output channel are reported as unembedded. STL never claims preserved materials/IDs/hierarchy/textures: every applicable format loss is recorded in `losses` and `print.format_losses` verifies the mapping. Missing capabilities are reported as `not_present`, never as passed.

Film reopens the frozen source in a fresh isolated runtime, verifies the expected external images via `delivery.js verify`, compares frozen geometry, and compares a canonical editable structure built from `delivery.js inspect`: objects with names, IDs, labels, parents, library/instance state, modifiers including types/settings, constraints, material slots, base-mesh topology counts/material indices/fingerprint, vertex groups and shape keys; material nodes/links and use_nodes; world nodes; image metadata (excluding paths) and usages; armatures/bones/rest transforms; actions with frame ranges/curves/pose markers; libraries/linked items/non-static objects, cache structures, scene name, units, frame and counts. Film evidence reports the actual modifier count from the reopened objects, not the object count. A baked substitute with identical bounds/triangles does not pass because the editable structure comparison fails. Game optimization runs through `scripts/optimize.js` and `scripts/glb.js` in isolated runtimes and is checked by Rust as described above; later UV/material pipelines must supply bound internal evidence through their rules. Product's `product.material` check requires source material names and PBR details to survive raw GLB and reopened readback; `product.fixed_closeup` requires the integrated studio capture from the reopened final GLB with fixed 50 mm camera, `isometric` view along normalized `(1, -1, 1)` (`0.5773502691896258, -0.5773502691896258, 0.5773502691896258`), 1024x1024 resolution, 16 samples, seed `20261219`, CYCLES CPU, one unique visible opaque MESH target and seven opaque 1024x1024 PNG outputs. Rust parses the studio JSON, checks all seven output files and hashes, decodes every PNG header/pixel size, verifies effective camera/direction and target identity against the raw final GLB, requires every studio, visibility and material check to be true, and reverifies the staged JSON and all eight files during pre-publish binding verification. The fixed camera check reconstructs the complete expected basis (`right = normalize(cross(forward, [0,0,1]))`, `up = normalize(cross(right, forward))`, local Z = fixed normalized view direction), compares all nine rotation entries and camera roll, verifies the translation column against the camera location, requires the full homogeneous row `[0, 0, 0, 1]`, and requires `rotation_euler` to match the fixed isometric orientation in both first binding and bound-output validation. It rejects a singular or zeroed rotation, an orthonormal but wrongly rolled or flipped basis, and an invalid homogeneous row. Material checks independently parse the actual final GLB target node primitives into referenced raw material indices, raw material names, `doubleSided` flags and primitive triangle totals, derive the expected slot order, and compare `target.material_slots` and `material_slots_restored` slot counts, indices, DATA links, names and data materials plus `target.used_materials` `material_index`, `raw_material_index`, `raw_material_name`, `name`, `double_sided`, `default_surface` and opacity target/visible records against those real primitive references. Nonexistent indices such as `99`, synchronized wrong indices or names, and extra material slots not referenced by any target primitive are rejected even when every self-reported list agrees; the normalized binding also requires every target material slot to be covered exactly once. Missing, failed, skipped, partial or tampered render evidence blocks publication. Multi-mesh ambiguity and transparent materials fail explicitly instead of selecting an arbitrary target or ignoring opacity.

## First sample and measured results

Fixture: `METRIC` scene with `scale_length = 0.01`; one closed 8-vertex box of 4 x 6 x 8 scene units (40 x 60 x 80 mm) with `bk_id = "shell"`, parent `EMPTY` `AssetRoot` translated by `(1, 2, 4)` scene units (`bk_id = "asset-root"`), a UV map, and `ShellPaint` Principled BSDF with an explicit 8-bit sRGB 8x8 external PNG (`319` bytes) connected to Base Color. The session was saved with a relative `//tex.png` path and published as `rev-000001` at sequence 1.

| Measurement | Result |
| --- | --- |
| Freeze source | kind `live`, session `live`, tip `rev-000001`, sequence 1, `matches_tip: true` via `inspection_and_snapshot_diff` with `added=changed=removed=0` |
| Frozen dependency | `//tex.png` resolved from the live blend base, frozen as `dependencies/a03f3058a8d687b6-tex.png`, 319 bytes, SHA-256 `a03f3058a8d687b6861d4c4d72f66797fdd2540f7c04d9a756409a769646b564`, colorspace sRGB, size 8x8, usage part `shell`, material `ShellPaint`, slot 0, channel `Base Color` |
| Source geometry | bounds min `[-0.01, -0.01, 0.0]` m, max `[0.03, 0.05, 0.08]` m, dimensions `[0.04, 0.06, 0.08]` m, 12 triangles |
| GLB raw | bounds in glTF Y-up metres min `[-0.01, 0.0, -0.05]`, max `[0.03, 0.08, 0.01]`; converted Z-up bounds match source; 12 triangles; nodes `asset-root`/`shell` with labels; material `ShellPaint` with `baseColorTexture`; embedded image 8x8 with digest equal to the frozen PNG; no external URIs |
| GLB readback | bounds min `[-0.0099999998, -0.0099999998, 0]`, max `[0.0299999993, 0.0499999989, 0.0799999982]` m; 12 triangles; IDs and parent preserved; image packed 8x8; Base Color image link preserved |
| STL raw | bounds mm min `[-10, -10, 0]`, max `[30, 50, 80]`; dimensions `[40, 60, 80]` mm Z-up; 12 triangles; 8 unique vertices; 1 connected shell; 0 open edges; 0 non-manifold edges; 0 degenerate triangles; orientation consistent; signed volume `192000` mm^3 |
| STL readback | `wm.stl_import` with `global_scale: 0.001` gives bounds min `[-0.01, -0.01, 0]`, max `[0.03, 0.05, 0.08]` m and 12 triangles |
| Preservation | GLB: materials, hierarchy, IDs, textures `preserved`; skeleton, actions `not_present`. STL: materials, hierarchy, IDs, textures `lost`; skeleton, actions `not_present`; all four STL losses explicitly listed |
| Checks | 20 internal required checks pass, 0 fail/skipped/blocking; every record carries the same `evidence.binding` with policy version, freeze manifest/source/dependency digests, allowed part IDs and output format/LOD/path/digest/bytes |

Failure and isolation results from the same test:

- Delivering to the existing package, the existing fixture directory, its parent or an existing empty directory failed `OUTPUT_EXISTS` without modifying any directory or file. Delivering to a final symlink failed `OUTPUT_EXISTS` with `details.symlink: true` and the link path unchanged, proving rejection before path resolution. Delivering to a new subdirectory inside the source directory or `BK_HOME` failed `OUTPUT_OVERLAP` without creating it. The isolated guard fixture (base blend, external texture and hand-edited script) kept identical tree hash, entries and file bytes throughout.
- The no-replace publication helper refused an existing empty destination directory with `OUTPUT_EXISTS`, leaving the directory empty and the staging package intact; this closes the check-to-rename window that could otherwise replace a concurrently created empty directory.
- Passing `--check-report` with a fabricated required pass record for a non-existent part failed as `USAGE_ERROR` exit 2 and created no output; no external report path is read.
- A two-shell scene passed all web checks but failed `print.single_shell` with measured 2 shells; the new target was not created, diagnostics retained the bound failing record, and the old package stayed unchanged.
- A pending intent returned `REQUEST_PENDING`; a wrong `--expect-sequence` returned `STALE_HEAD`; both left the target absent and the old package unchanged.
- `--revision rev-000001` on the live fixture's history (relative `//tex.png`, original base unavailable) failed with `DEPENDENCY_BASE_UNAVAILABLE` without guessing `src/tex.png`.
- A packed-texture fixture published a revision, switched to branch `alt`, then drifted live by translating the mesh +20 mm. `--branch alt` and `--revision rev-000001` both delivered the committed centered bounds (`[-0.02, -0.03, -0.04]`..`[0.02, 0.03, 0.04]` m) and left the drifted live scene unchanged.
- Missing texture failed `DEPENDENCY_MISSING`; unsaved image pixels failed `DEPENDENCY_DIRTY` while leaving the source texture untouched.
- Two concurrent deliveries from different sessions to the same new target produced exactly one published winner and one `OUTPUT_EXISTS` refusal; the package stayed valid and unchanged. When an external process created the target directory with a sentinel while a delivery was staging, the pre-publish recheck failed `OUTPUT_EXISTS`, the sentinel and directory tree remained identical, and no package files appeared there.
- With the original texture moved away, fresh-session imports of the published GLB and STL reproduced the same dimensions, triangles, IDs and packed texture/material link; the frozen `source.blend` loaded its image from `//dependencies/...`. The original source blend, texture and handwritten script hashes remained unchanged.

### Profile and gate verification

`tests/delivery.sh` stage 11 exercises the separated profile outputs and missing-evidence blocks on the fixtures:

- `mobile` on the single-shell fixture publishes a GLB-only package (16 checks, no STL path, no print rules, 50000 triangles / 2048 px / 10 MiB config) and records wall thickness `not_applicable`.
- `web` publishes a GLB-only package for a two-shell scene (100000 triangles / 2048 px / 20 MiB); default dual delivery and explicit `print` still reject that scene via `print.single_shell`.
- `print` on the single-shell scene publishes an STL-only package (13 checks: wall minimum 40 mm, coverage 1.0, raw JS `passed=true`, complete clear self-intersection check, no web output). The manifest records `unmeasured.wall_thickness.status: "measured"`, `min_wall_mm: 1.0`, tolerance `0.0001` mm and effective minimum `0.9999` mm, and the checks carry the relative request path `print/asset.stl`, both nominal and effective thresholds, the raw JS envelope and independent Rust triangle/digest checks. On two shells the same profile passes both wall checks and blocks only `print.single_shell`, retaining STL-only diagnostics.
- A centered 10 x 10 x 1 mm plate rotated 30 degrees about X passes with raw bounds reflecting the rotation (z dimension about 5.866 mm) and the unrounded raw minimum `1.0000000381579621` mm preserved in both the raw JS record and Rust summary (`threshold: 0.9999`, no rounding to 1.0). A 10 x 10 x 0.99995 mm plate passes within the explicit tolerance with raw measured minimum `0.9999499917030333` mm preserved unchanged.
- A 10 x 10 x 0.9998 mm plate is below the explicit 0.0001 mm tolerance around the 1.0 mm nominal minimum and fails both wall checks with unrounded raw minimum `0.9998000264167785` preserved, `threshold_met: false`, JS/Rust `passed: false`, empty identity errors, and a threshold veto naming `1 mm` and `0.0001 mm`. Diagnostics retain the STL, the self-intersection check remains complete and clear, and the target is not created.
- An 800-segment 40 mm diameter x 5 mm disc (3200 triangles, one closed shell) returns raw minimum 5 mm, coverage 1.0, `self_intersections: 0`, but `self_intersection_check_complete: false` and JS `passed=false` (skipped reason `self_intersection_check_truncated`). Both wall checks fail with verdict `incomplete_not_clear`; the veto list states that an incomplete check cannot prove absence plus `JS validation passed=false`, diagnostics retain the STL and raw evidence, the verdict is never reported as clear, and the target is not created.
- The default dual package does not run wall validation: it still blocks the two-shell scene on `print.single_shell` and records `unmeasured.wall_thickness.status: "not_measured"` on a published single-shell package.
- `game` on a 12-triangle closed shell passes realtime triangle/texture budgets, derives no reduction (`NO_REDUCTION`), retains required `skipped` `game.lod_chain` and `game.collision_mesh` diagnostics, binds only the baseline GLB, emits no derived files and does not publish or export STL.
- `game` on a 720-triangle textured closed shell plus a preserved 12-triangle bracket derives LOD1 (372 triangles) and independent collision (156 triangles) from the 732-triangle baseline GLB, passes fresh-runtime verify and Rust raw-checks, verifies original 8-bit image policy (`bit_depth_policy: "require_original_8_bit_source_and_artifact"`, decodes RGBA8 equality with `byte_exact_required: false`), material/channel links and image inventory, checks role-specific UV-seam settings (`preserve_uv_seams: true` for LOD, `false` for collision), recomputes collision class denominators/ratios (`8/244`-style or other class ratios accepted at `<= 0.05`, zero-hole `null` for the untextured bracket), records independent derivation evidence and publishes web GLB plus `game/lod1.glb` and `game/collision.glb` with retained reports and no STL.
- `product` publishes `web/asset.glb` plus `renders/product-closeup.json` and seven 1024x1024 PNGs (15 checks pass), binds the render stage to the final GLB digest/bytes/triangles, and records fixed isometric direction `[1, -1, 1]`, 50 mm camera, effective world matrix, target `shell` (`single_visible_mesh`, 12 triangles), visible ratio >= 0.5, material A/B localization and control equality; Rust independently decodes/hashes all eight render files and pre-publish reverification rejects any tamper or stray `renders/` directory. A two-mesh scene fails explicitly without guessing a target, and a transparent-material scene fails opaque-only validation; neither creates the target package or leaves stray outputs.
- First-binding probes on the real published product package: the original evidence passes first binding and old-binding reverify. Simultaneously zeroing the 3×3 rotation in locked and effective camera matrices, an orthonormal but wrongly rolled camera basis, synchronizing `raw_material_index: 99` across target and both opacity target lists, and adding a self-consistent but primitive-unreferenced `GhostPaint` slot all fail first binding with `invalid_render_camera` or `invalid_render_target`, and old-binding reverify also fails.
- Game regressions exercised outside the suite: the original M=8 sphere (`348` source triangles -> `180` LOD1 and `80` collision triangles) publishes with all 17 checks passing; with UV-seam protection enabled its LOD1 bounds delta is `0.000634446` m rather than zero. A separate subdivided 8x8 UV-island cube (`768` source triangles -> `384` LOD1 and `154` collision triangles) publishes with all 17 checks passing and exercises real zero-valued numeric evidence: both LOD1 derive and verify report wire JSON `max_delta_m: 0`, compared against normalized `0.0`, with surface max `1.862645149230957e-9` and collision `0/1200` mismatches. The M=6 sphere blocks with exit 5 and no publication, with `game.lod_chain` skipped (`BOUNDS_MISALIGNED`) and `game.collision_mesh` skipped after the real hole-false-hit measurement `19/284 = 6.69%` exceeds the 5% class threshold. The M=6 collision diagnostic binding retains only `web/asset.glb`.
- Visual LOD probes: the 24-sector red/blue UV-band sphere with one-sector alternating bands blocks LOD1 derivation with explicit `NO_REDUCTION` while collision still passes independently, and publication remains blocked. With six-sector wide bands, LOD1 publishes and independent centroid/source-sector sampling finds `0/148` miscolored triangles (baseline `0/384`; collision `0/86`). A two-material-slot sphere with 12-sector or 6-sector alternating `RedPaint`/`BluePaint` bands publishes with `0` material-assignment errors in sampled LOD1 triangles (`244` samples) and collision triangles (`122`/`136` samples), while one-sector alternating material slots block with `NO_REDUCTION`; no color or material misassignment silently passes as an optimized LOD.
- `film` publishes only the freeze package and `reports/checks.json` (6 checks; empty outputs) with editable structure, frozen dependency verify and fresh-runtime checks passing; evidence reports `modifiers: 0` on the base fixture and a second fixture with an Array modifier confirms `modifiers: 1` plus modifier type/settings (count 2). A unit test confirms a baked substitute with the same shape is rejected.
- External cache fixtures block shared freeze for film: an unsaved live session with a missing `MESH_CACHE` path fails `DEPENDENCY_UNSUPPORTED`; a saved session with missing relative `//never-here.pc2` fails `DEPENDENCY_MISSING`; an existing external cache file fails `DEPENDENCY_UNSUPPORTED`; and a Cloth point cache with missing directory fails `DEPENDENCY_MISSING`. Targets are never created.

The gate unit tests exercise the counterexample of a forged `web.raw_triangles` pass record targeting part A with stage `raw-stl`, 999 mm, threshold 10, LOD 0, and an old virtual STL digest, plus duplicate/missing/unknown/wrong-role/wrong-LOD/wrong-scope/insufficient-scope, unbound evidence, wrong measurement artifact/digest/bytes/parent/transform/runtime, invalid STL units/axes/GLB export report/part mapping, invalid plan, and profile/output mismatches. Additional probes reject bound GLB LOD 7 against planned/measured LOD 0, wrong binding format/path/parent metadata, a forged `render` pass reusing GLB path/format/digest/bytes or attaching render output to a non-product plan, wrong role/camera/checks, tampered visibility or material evidence, changed render files or a stray `renders/` directory, pixel/UV/material/fidelity/readback tamper (including 16-bit or changed bit-depth claims, changed decoded pixels, byte-exact claims and 8-vs-16-bit collision), collision class-denominator and no-hit counterexamples, and all game derived-binding counterexamples listed above. Render unit tests pin the fixed camera pose (valid real matrix accepted; zeroed 3×3 rotation, orthonormal wrong roll, non-canonical homogeneous row and mismatched `rotation_euler` rejected), GLB primitive material references (unreferenced raw material entries excluded by the parser), and target material binding (synchronized raw index `99`, self-consistent unreferenced extra slot, and synchronized wrong raw name rejected while the original binding passes). Game unit tests also cover original 8-bit PNG equality, low-bit 8-bit differences rejecting, 16-bit source/artifact rejection, 64 distinct 16-bit red values that collapse to the same 8-bit value rejecting, integer `0` vs float `0.0` numeric equality, nonzero equal numbers, tolerance mismatches, and non-numeric dimension rejection. All are rejected.

Run the regression test once the shared CLI wiring is present:

```sh
BK=target/debug/bk BK_BA="$HOME/.local/share/baku/current/bin/ba" tests/delivery.sh
```

The test uses ImageMagick 7 `magick` when available and falls back to ImageMagick 6 `convert`; set `MAGICK` to override. Set `DELIVERY_KEEP=1` to keep the temporary fixture, packages and diagnostics directory.
