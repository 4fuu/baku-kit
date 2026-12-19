# Phase 3 delivery core

The delivery core freezes a scene once, captures external dependencies as bytes, builds independent web and print outputs, verifies the actual files in fresh sessions, gates publication on internal checks bound to those exact artifacts, and publishes the whole package only to a new directory. It covers the first dual-format loop: a centimeter scene with an external texture and one closed shell delivered as a metric GLB that keeps part IDs and a Z-up millimeter STL.

The module lives in `src/delivery/` and is exposed by `src/delivery/mod.rs`. The Baku-side helpers live in [scripts/delivery.js](../scripts/delivery.js). Later validation, optimization, rendering, material and UV work must run inside the delivery pipeline as internal rules measuring the same freeze package and output artifacts; arbitrary external pass reports are not accepted, and missing, skipped, failed, wrong-part or insufficient-evidence checks block publication.

No new Cargo dependencies were added. File digests use an in-module SHA-256 implementation in `src/delivery/sha256.rs`.

## CLI contract and wiring

`bk deliver <OUT_DIR>` delivers to a **new** package directory. It freezes the live session by default; `--branch NAME` and `--revision REV` freeze only that committed snapshot. `--expect-sequence N` is the shared global publication-sequence guard.

Existing output paths are refused with `OUTPUT_EXISTS`, whether they are files, directories, empty directories or symlinks; existing directories are never overwritten, moved aside or deleted. A final output path that is itself a symbolic link is rejected with `OUTPUT_EXISTS` (`details.symlink: true`) before `resolve_output_path` canonicalizes it, so a symlink is never resolved to another directory. Before staging, the canonicalized output path is checked against protected paths and refused with `OUTPUT_OVERLAP` when it overlaps the live source blend or its directory (including handwritten scripts and report files beside it), external dependency files or directories, the current working directory (as output or ancestor), or `BK_HOME` (inside, equal or ancestor). Existing delivery packages and their report directories are therefore also refused with `OUTPUT_EXISTS`. No external check-report option exists; `--check-report` is rejected as a usage error.

CLI wiring belongs to the shared CLI module and is intentionally not part of the delivery-only commit. The required integration is:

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

`FreezeRequest { source: FreezeSource, expected_sequence: Option<u64> }` reuses `FreezeSource::Live`, `FreezeSource::Branch(name)`, or `FreezeSource::Revision(id)`. `DeliverRequest` adds `out` and the same source/sequence fields.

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

The freeze holds the session writer lock for the whole capture. It refuses pending requests with `REQUEST_PENDING`, verifies the global `expected_sequence` against `head.json` with `STALE_HEAD`, and records the runtime version (`ba --version`), session, frame, unit settings, frozen source digests and input digests.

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

`scripts/delivery.js` action `inspect` reports every `D.images` entry with `filepath_raw`, `filepath`, `source`, `packed`, `packed_bytes`, `packed_files`, `dirty`, `missing`, `size`, `colorspace`, and usage entries mapping each image to scope, part ID/name, material, slot(s), node and channel where possible. It also reports linked libraries and datablocks, actions, armatures and non-static objects.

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
| Frozen geometry/bounds differ after relocation | `FREEZE_VERIFY_FAILED` |

File dependencies are copied to `dependencies/<sha256[:16]>-<sanitized-name>`. The copier records size and modification time before the copy, writes through a temporary file while hashing, re-reads and re-hashes the source afterwards, and compares both size/mtime and digest; any change aborts the freeze. Duplicate references to the same resolved file share one frozen file.

Relocation runs on an isolated runtime opened at the package's `source.blend`: each external FILE image is pointed at `//dependencies/<file>`, reloaded and checked for readable dimensions and no dirty state, and the copy is saved in place so relative paths remain package-relative. Packed and generated images are validated without relocation. A second fresh runtime reopens the relocated `source.blend`, verifies every expected image (including unexpected-image rejection) and compares the full `inspect.js` report with the pre-relocation report. The manifest stores both input and final source digests.

## Script interface: `scripts/delivery.js`

Run through `ba script.run --path scripts/delivery.js --params '<json>'` or `bk script`/`script.run`.

| `action` | Params | Behavior and result |
| --- | --- | --- |
| `inspect` | none | Read-only scene inventory: filepath, scene name, frame/subframe/range/fps, unit system/scale/world_scale, objects (type, id, label, parent, library, instance type, modifiers, material slots/data materials/face counts), materials and worlds with node lists and image channel links, images with usage entries, libraries/linked items, actions, armatures, non-static objects, counts. |
| `relocate` | `moves: [{name, path}]`, optional `save: true` | Requires an open disposable `.blend` copy. Refuses packed/non-FILE moves, duplicate targets, paths not starting with `//`; sets `filepath`/`filepath_raw`, reloads each image, requires readable size, `dirty:false`, and preserved path; validates packed/generated images; rejects external images with no move. With `save:true`, saves back to `D.filepath` in place. Throws `delivery.js: ...` on failure. |
| `verify` | `expected: [{name, storage, blend_path?, size?}]` | Rejects missing or unexpected images. For `file`: checks path, reloads from package, checks dimensions and clean state. For `packed`: checks packed data, dimensions, clean state. For `generated`: checks source, size, clean state. Returns image state list. |
| `export_stl` | `path` | Requires an open disposable `.blend` copy. Rejects active-scene objects other than static MESH/EMPTY and instanced EMPTY. Requires at least one MESH. Exports binary STL with `use_scene_unit:false`, `global_scale: 1000 * worldScale`, `forward_axis:"Y"`, `up_axis:"Z"`. Returns scale, global scale, units `millimeters`, axes. |
| `import_stl` | `path` | Calls `bpy.ops.wm.stl_import` with `global_scale: 0.001` so millimeter STL becomes metres in a fresh readback session. Returns imported objects. |

All errors use explicit messages; caller-side Rust maps freeze-specific failures to the codes above and retains script diagnostics on output pipeline failures.

## Internal check interface and publish gate

Every internal check record follows this schema (serialized with all fields present):

```json
{
  "stage": "raw-stl",
  "rule": "print.single_shell",
  "part": null,
  "location": null,
  "measured": 1,
  "unit": "connected shells",
  "threshold": 1,
  "evidence": {"shells": 1, "shell_details": [], "binding": {"policy_version": "bk.delivery.policy/1", "...": "..."}},
  "status": "pass",
  "severity": "required",
  "message": "print delivery defaults to exactly one connected shell"
}
```

All required checks are produced inside the delivery pipeline against the same freeze package and staged outputs; no external report file is read and `--check-report` is rejected. Each record inherits the package binding in `evidence.binding`. The manifest/top-level `binding` (`bk.delivery.policy/1`) records the freeze manifest SHA-256, frozen source blend digest/bytes, each frozen dependency path/digest/bytes, the allowed frozen part IDs, and for each output (`glb`/`stl`) format, LOD (`0`), path, SHA-256, bytes and units.

`evaluate_checks(records, required_rules, CheckContext { binding, allowed_parts })` is exported from `src/delivery/mod.rs` with `CheckRecord`, `CheckStatus`, `Severity`, `CheckContext`, `POLICY_VERSION` and `GateReport`. Publication is blocked when any required rule is missing, not `pass` (including `fail` or `skipped`), references a part ID outside the frozen scene, lacks a measured value/unit/threshold, has a non-object or thin evidence object, lacks `evidence.binding`, or carries a binding different from the package binding. Unknown required rules also block. Advisory records do not satisfy required rules.

Built-in required rules cover freeze integrity/dependencies, raw and fresh-readback GLB bounds/triangles/IDs/hierarchy/materials/textures/URIs, raw and fresh-readback STL millimeter/Z-up bounds and triangles, default print single shell, closed manifold/orientation/degenerate checks, explicit STL format-loss reporting, preservation reporting, and the artifact binding check (`delivery.binding`, 20 rules total). The full list is `REQUIRED_RULES` in `src/delivery/checks.rs`.

Future validation, optimization, material and UV work must be integrated as internal rules measuring the same frozen package and output artifacts under this binding; offline unbound pass reports are not accepted. Print defaults to one connected shell; profiles that change this policy are not implemented yet.

## Delivery pipeline and package layout

`deliver(...)` resolves `<OUT_DIR>`, creates a per-run staging directory in the output's parent directory (same filesystem), and builds:

```
<OUT_DIR>/
  manifest.json              bk.delivery/1
  freeze/
    manifest.json            bk.freeze/1
    source.blend
    dependencies/...
  web/
    asset.glb
  print/
    asset.stl
  reports/
    checks.json
    raw-glb.json
    readback-glb.json
    raw-stl.json
    readback-stl.json
```

- Before any staging, the output path must not exist (`OUTPUT_EXISTS`) and must not overlap protected source, dependency, working-directory or `BK_HOME` paths (`OUTPUT_OVERLAP`). A per-target output lock under `BK_HOME/locks/delivery-<hash>.lock` serializes concurrent deliveries to the same target; a waiting delivery fails with `OUTPUT_EXISTS` once the winner publishes, or `OUTPUT_BUSY` after `BK_LOCK_TIMEOUT_MS` (default 30 s).
- Each output gets its own independent copy of `freeze/source.blend` plus `freeze/dependencies/` under a temporary work directory; the frozen source is never edited by an exporter. `freeze.source_integrity` verifies its digest is unchanged after both exports and readbacks. Work copies are removed before publication.
- The web copy is exported by the existing [scripts/glb.js](../scripts/glb.js) `export` action (METRIC scale to meters, unique IDs and labels preserved, extras only). The print copy is exported by `delivery.js export_stl`.
- Readback runs in separate fresh temporary runtimes with empty sessions, opening the actual staged GLB and STL files (not the freeze source). Reports are normalized to the final package paths before publishing.
- After both outputs and all checks are produced, the report files and `manifest.json` are written. If any required check fails/is skipped/is missing/wrong-part/has insufficient or unbound evidence, or any export/parse/readback step fails, the staging directory is renamed to a hidden sibling diagnostics directory `.<out-name>-failed-<pid>-<nanos>-<n>` and no existing output is touched.
- Immediately before publication, `verify_bound_artifacts` re-hashes the freeze manifest, frozen source, every frozen dependency, and both output files against the binding, then `check_output_path` re-checks that the target still does not exist and has no protected overlap. Publication uses an OS no-replace directory rename: `renameat2(RENAME_NOREPLACE)` on Linux and `renamex_np(RENAME_EXCL)` on macOS. A target that appears between the recheck and rename, including a concurrently created empty directory, produces `OUTPUT_EXISTS` without replacing it; an unavailable primitive returns `PUBLISH_UNSUPPORTED`. There is no backup/swap path and no deletion or moving of any existing directory.
- The manifest and `reports/checks.json` embed the binding, policy version, internal check records and gate; the manifest also records freeze source/dependencies, output digests, export/raw/readback reports, `preservation` statuses and explicit `losses`.

Publication and binding failure codes: `OUTPUT_EXISTS`, `OUTPUT_OVERLAP`, `OUTPUT_BUSY`, `CHECKS_BLOCKED`, `DELIVERY_BINDING_MISMATCH`, `PUBLISH_UNSUPPORTED`; all leave existing paths untouched.

## Independent raw verification and readback

Rust parsers in `src/delivery/formats.rs` independently read the produced files:

- **GLB**: validates header/chunks/JSON, resolves node transforms and hierarchy, reads every POSITION accessor, computes world bounds, counts TRIANGLES primitives, extracts node `bk_id`/`bk_label` extras, names materials and maps texture channels to image digests, extracts embedded image bytes (checks PNG/JPEG dimensions and SHA-256), and reports any external buffer/image URI. glTF is Y-up with metre units: raw bounds are reported in glTF space and converted to Blender Z-up with `(x, y, z) <- (x, -z_gltf, y_gltf)` before comparing with source Z-up metre bounds. Part IDs and parent links are checked against export, raw nodes and fresh-session import/inspection.
- **STL**: validates binary header/length (ASCII is rejected explicitly), reads triangles/normals and bounds in millimeters, welds vertices with a tolerance derived from the model diagonal, builds undirected/directed edge use counts, counts connected shells via union-find, and reports open edges, non-manifold edges, degenerate triangles, orientation consistency and signed volume. Print checks require one shell by default, zero open/non-manifold/degenerate edges, consistent orientation and positive outward volume.

Readback uses fresh isolated Baku runtimes:

- GLB: fresh session reset, `glb.js import` into the empty scene, `inspect.js` bounds/triangles/parts, and `delivery.js inspect` material/image state. Bounds compare in metres (tolerance `1e-5` m), triangles are exact, IDs/parents are compared with export/raw nodes, material names and image-backed channels must survive, embedded texture bytes must match the frozen SHA-256, and readback images must be packed with matching dimensions.
- STL: fresh session reset (metric scale 1), `delivery.js import_stl` with `global_scale: 0.001`, `inspect.js` bounds/triangles. Bounds compare in metres (tolerance `1e-5` m) and triangles are exact.

Preservation uses statuses `preserved`, `partial`, `lost`, `not_present` or `unknown` for materials, hierarchy, IDs, skeleton, actions and textures. The GLB path reports material node-graph reduction (`partial` plus a loss entry) when nodes beyond Principled/Output/TexImage are present; static GLB does not carry skeletons or actions, and dependencies without a material output channel are reported as unembedded. STL never claims preserved materials/IDs/hierarchy/textures: every applicable format loss is recorded in `losses` and `print.format_losses` verifies the mapping. Missing capabilities are reported as `not_present`, never as passed.

## First sample and measured results

Fixture: `METRIC` scene with `scale_length = 0.01`; one closed 8-vertex box of 4 x 6 x 8 scene units (40 x 60 x 80 mm) with `bk_id = "shell"`, parent `EMPTY` `AssetRoot` translated by `(1, 2, 4)` scene units (`bk_id = "asset-root"`), a UV map, and `ShellPaint` Principled BSDF with an sRGB 8x8 external PNG (`344` bytes) connected to Base Color. The session was saved with a relative `//tex.png` path and published as `rev-000001` at sequence 1.

| Measurement | Result |
| --- | --- |
| Freeze source | kind `live`, session `live`, tip `rev-000001`, sequence 1, `matches_tip: true` via `inspection_and_snapshot_diff` with `added=changed=removed=0` |
| Frozen dependency | `//tex.png` resolved from the live blend base, frozen as `dependencies/65110c419168ea66-tex.png`, 344 bytes, SHA-256 `65110c419168ea662fc4eee44f900e21adcd340880e572826243bb31624a266a`, colorspace sRGB, size 8x8, usage part `shell`, material `ShellPaint`, slot 0, channel `Base Color` |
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

Run the regression test once the shared CLI wiring is present:

```sh
BK=target/debug/bk BK_BA="$HOME/.local/share/baku/current/bin/ba" tests/delivery.sh
```

The test uses ImageMagick 7 `magick` when available and falls back to ImageMagick 6 `convert`; set `MAGICK` to override. Set `DELIVERY_KEEP=1` to keep the temporary fixture, packages and diagnostics directory.
