# Delivery packages

Choose `bk anim-deliver` for sampled animation, a baked scene and CPU previews. Use `bk deliver` for a profile-specific package, or `bk deliver OUT --profile film` for a frozen editable source with dependencies. Both require a new output directory.

## Animation packages

Start from a live character scene such as the [example walk](../README.md#try-a-character-clip). Keep the editable source separately. `bk anim-deliver` takes a disposable copy of the live scene, without branch or revision selection.

```sh
bk clip inspect
bk session save editable.blend
bk anim-deliver walk-package --clips Walk --sequence-frames 4
jq '{clock, clips: [.baked_motion.clips[].name], frames: [.sequence.frames[].frame]}' walk-package/manifest.json
```

For a single-armature character, omit `--clips` for all registered clips or pass a comma-separated list. The command filters in **scene order**. The first selected clip sets the clock for the preview sequence and simulation bake. For [mechanical motion](modeling.md#mechanical-motion), omit `--clips`: there is one `Motion` animation. A scene without either registry fails with `ANIM_DELIVERY_NO_CLIPS`.

Every requested name must exist. For example, `--clips Walk,Absent` fails with `INVALID_CLIPS` even if `Walk` exists. Before baking, the command checks the selected clips' actions, bindings and declared tracks. If it reports `MISSING_ANIMATION_TRACK`, restore the named action, binding or curve in the source and retry. The baked scene keeps the selected `bk_clips` entries, including `source_tracks` and `expected_tracks` when present.

`--sequence-frames` selects 2–16 evenly spaced samples including endpoints (default 4). Choose no more samples than clip frames to avoid duplicate rounded frame numbers. `--width` and `--height` each accept 32–1024 pixels (default 192 × 144), `--samples` accepts 1–64 (default 2). CPU Cycles uses an external view; a scene camera is unnecessary. The example produces frames 1, 9, 17 and 25.

Read `manifest.json` (`bk.anim-delivery/1`) alongside the files:

- `editable_controls` identifies source controls such as IK targets, gaze and shape keys. Edit the original `.blend`. The copy samples evaluated bone rotations and mutes pose constraints; arbitrary constrained scale or translation is not guaranteed to survive.
- `baked_motion` lists the clips, `baked/source.blend` and `web/clips.glb`. The [GLB checks](phase4-contracts.md#character-glb-exchange) run before publication. When physics is present, `simulation-replay.json` records world vertices by object and frame. GLB tracks do not encode that point cache.
- `render_only.lighting_and_cameras` lists source lights and cameras excluded from the GLB. If the scene has no light objects, `anim-deliver` adds three temporary sun lights for the PNGs and records them in `render_only.preview_lights`. They never enter the saved scene or GLB as objects. With existing lights, the command leaves the lighting as authored and `preview_lights` is empty.
- `sequence.frames` lists PNG paths, frame numbers and seconds. Each frame must match the requested size and have visible contrast. After ignoring the lowest and highest 0.1% of values in each 8-bit RGB channel, at least one channel must span 12 levels. This rejects near-black noise while allowing still poses and identical loop endpoints. If a frame fails, check the scene lights and framing before retrying.

`bk anim-deliver` checks the source simulation before changing the clip clock. If it reports `STALE_SIMULATION_CACHE`, run `bk sim bake` on the source and retry. An unbaked source is allowed: the command bakes supported simulations only on the copy, saves it and reopens it for `bk sim verify` before recording replay or rendering. The source remains unchanged. For `bk render` and `bk deliver`, follow the [simulation gate](#simulation-cache-gate-on-delivery) below.

## Usage

```sh
bk deliver OUT \
  [--profile mobile|web|game|print|film|product] \
  [--branch NAME | --revision REV] \
  [--expect-sequence N]
```

- `OUT` must be a new directory. Existing files, directories, empty directories and symlinks are refused with `OUTPUT_EXISTS`. A target equal to or containing the current working directory, or overlapping the source, dependency directories or `BK_HOME`, is refused with `OUTPUT_OVERLAP`.
- Omitting `--profile` produces the default dual GLB + STL package. An explicit profile exports and checks only its own outputs.
- The live session is frozen by default. `--branch NAME` and `--revision REV` freeze only the selected committed snapshot and never include untracked live edits. `--expect-sequence N` rejects stale writes with `STALE_HEAD`.
- There is no external check-report option; `--check-report` is rejected as a usage error. Publication requires every planned check to be present, passing and bound to the exact frozen source and staged outputs.

| Profile | Outputs | Configuration and additional checks |
| --- | --- | --- |
| none | GLB + STL | 20 baseline checks; print single-shell and closed-manifold rules apply |
| `mobile` | GLB | `50000` triangles, `2048` px max texture edge, `10485760` byte GLB cap |
| `web` | GLB | `100000` triangles, `2048` px max texture edge, `20971520` byte GLB cap |
| `game` | GLB + `game/lod1.glb` + `game/collision.glb` | `200000` triangles, `4096` px max texture edge; LOD1 and independent collision required; fixed optimizer settings in [optimize.md](optimize.md) |
| `print` | STL | Sampled wall thickness with nominal `1.0` mm, `0.0001` mm numeric tolerance, effective `0.9999` mm minimum, full triangle coverage and single closed shell |
| `film` | none | Freeze and dependency verification only; editable frozen source and structure must reopen in a fresh runtime |
| `product` | GLB + `renders/` | Material preservation, GLB readback and the fixed opaque single-target studio capture |

## Package layout

```text
OUT/
  manifest.json              bk.delivery/1
  freeze/
    manifest.json            bk.freeze/1
    source.blend
    dependencies/...
  web/asset.glb              GLB profiles
  print/asset.stl            print profile
  game/lod1.glb              game profile
  game/collision.glb
  renders/                   product profile: product-closeup.json and seven PNGs
  reports/
    checks.json
    raw-*.json / readback-*.json / optimize-*.json
```

`film` publishes only `manifest.json`, `freeze/` and `reports/checks.json`; its `outputs` and `binding.outputs` are empty. The manifest records the profile, check plan, check records and gate result, freeze source and dependencies, output digests, preservation statuses, explicit format losses and wall-thickness measurement status (`not_measured`, `measured` with limits, or `not_applicable`).

On success the JSON result separates `command_ok`, `checks_passed`, `allowed_to_publish` and `published`. A failed or blocked run returns `ok: false` with a non-zero exit code, leaves the target absent and moves the staging directory to a hidden sibling diagnostics directory for inspection.

## Freeze and dependencies

Freezing holds the session writer lock, records the Baku runtime identity, session, frame, unit settings and input digests, and saves a copy of the scene in `freeze/source.blend`. The manifest records whether the live scene matches the current history tip (`no_tip`, `matches_tip` or `differs_from_tip` with inspection/snapshot-diff proof). Snapshot diff covers scene datablocks, not external dependency bytes, which have their own digests.

External `FILE` images are copied to `dependencies/<sha256[:16]>-<name>`, re-read and re-hashed during the copy, and relocated in an isolated runtime before being verified again in a fresh runtime. Packed and generated images are validated without relocation. The frozen source and dependencies are never modified by exporters.

| Condition | Failure |
| --- | --- |
| Missing or unreadable external file | `DEPENDENCY_MISSING` |
| Image has unsaved pixels | `DEPENDENCY_DIRTY` |
| Linked libraries or linked datablocks | `DEPENDENCY_UNSUPPORTED` |
| Sequence, movie, UDIM/tile or other unsupported image source | `DEPENDENCY_UNSUPPORTED` |
| Relative external path without a known original base, including history snapshots | `DEPENDENCY_BASE_UNAVAILABLE` |
| Source bytes or metadata change during copy | `DEPENDENCY_CHANGED` |
| Resolvable external cache is missing | `DEPENDENCY_MISSING` |
| External cache is present, empty/unconfigured, a sequence or cannot resolve | `DEPENDENCY_UNSUPPORTED` |
| Unreadable cache/modifier inventory | `INVALID_SCENE_INVENTORY` |
| Frozen geometry or bounds change after relocation | `FREEZE_VERIFY_FAILED` |

External cache references are never copied or relocated; every non-empty cache inventory blocks delivery. Relative external paths inside a committed history revision fail with `DEPENDENCY_BASE_UNAVAILABLE` because stored revisions do not retain their original `.blend` base directory; packed images and absolute paths in a selected snapshot freeze normally.

## Profile checks

- **GLB profiles (`mobile`, `web`, default):** export happens on a disposable copy. Rust independently parses the raw GLB header/chunks/JSON, node transforms and hierarchy, POSITION bounds, triangle counts, referenced primitive material indices, `doubleSided` flags, embedded image dimensions and digests, and rejects external buffer/image URIs. A fresh session reimports the actual staged GLB and compares bounds in metres (tolerance `1e-5` m), exact triangles, IDs, parents, material names and image-backed channels. Preservation reports `preserved`, `partial`, `lost`, `not_present` or `unknown`; STL never claims preserved materials, IDs, hierarchy or textures and lists those losses explicitly.
- **Print (`print` and default dual):** binary STL is parsed in millimeters with Z up. Print requires one connected shell, zero open/non-manifold/degenerate edges, consistent outward orientation and positive volume. For `--profile print`, a fresh isolated runtime runs the wall-thickness measurement on the staged STL, re-hashes it afterwards, and Rust independently recomputes coverage, threshold, topology and self-intersection vetoes. The check requires full triangle coverage, `min_sampled_wall_mm + 0.0001 >= 1.0` without rounding measured values, and a complete clear self-intersection check. An incomplete self-intersection check is never treated as clear. Wall thickness is deterministic sampled screening, not a continuous CAD or manufacturing proof.
- **Game (`game`):** derives `game/lod1.glb` and independent `game/collision.glb` from the staged baseline `web/asset.glb`, each in isolated disposable sessions, exports through `scripts/glb.js`, verifies in fresh isolated runtimes, and binds Rust raw GLB checks, optimizer reports, decoded 8-bit RGBA pixel equality (byte-identical PNG encoding is not required), material/UV readback and collision occupancy evidence. Missing/rejected derive, export, verify or evidence leaves the derived role unbound and its required check `skipped`, blocking publication. See [optimize.md](optimize.md).
- **Film (`film`):** publishes only the frozen editable source and dependencies. A fresh runtime reopens the freeze, verifies external images and compares geometry plus a canonical editable structure (objects, IDs, labels, parents, modifiers with settings, constraints, material slots, topology, vertex groups, shape keys, material/world nodes, armatures, actions and cache inventory). A baked substitute with matching bounds and triangles fails.
- **Product (`product`):** requires one visible opaque MESH target and runs the fixed `bk.studio/1` capture on the reopened final GLB: 50 mm isometric camera along normalized `(1, -1, 1)`, `1024 × 1024`, 16 samples, seed `20261219`, CPU Cycles, opaque materials only. It publishes `renders/product-closeup.json` and seven 1024×1024 PNGs, binds the capture to the final GLB digest, verifies the fixed camera basis/roll and real GLB primitive material references, and re-verifies all eight render files before publication. Multi-mesh ambiguity and transparent/cutout/transmissive materials fail instead of selecting a target or ignoring opacity.

All required checks are produced inside the pipeline against the same freeze package and staged outputs. Each record carries the package binding; publication is blocked by a missing, duplicated, failed, skipped, wrong-role, wrong-LOD, wrong-scope or unbound record, by a threshold/threshold-unit mismatch, or by a forged or changed output. Immediately before publication the pipeline re-reads the staged bundle, re-hashes the freeze, dependencies and every output, re-evaluates the gate and rechecks the target path. Publication uses an OS no-replace directory rename; an existing path or concurrently created directory yields `OUTPUT_EXISTS` and is never replaced. Other failure codes include `OUTPUT_OVERLAP`, `OUTPUT_BUSY`, `CHECKS_BLOCKED`, `INVALID_CHECK_PLAN`, `DELIVERY_BINDING_MISMATCH` and `PUBLISH_UNSUPPORTED`.

## Reading material losses

A successful Web export can still lose shader settings. Check `preservation.glb.materials` and `losses` in `manifest.json`. For example, a Wax material with a subsurface weight of `0.87` reads back as `0` in GLB. The package reports `partial` and lists the material, socket and both values under `material_parameters`. The `product` profile blocks publication for changed or unverified active parameters.

The comparison checks the active Principled shader's unlinked values, link state and backface culling after reimport. It does not prove arbitrary shader graphs render identically. For linked inputs, the material and texture checks examine image channels and dependencies separately. If a parameter and its controlling weight are unlinked on both sides and both weights are exactly zero, changes to that parameter appear in `evidence.inactive_parameter_changes` instead of blocking publication. For example, changing the emission color has no effect at zero emission strength.

## Limitations

- Delivery checks and packages the current scene. It does not run material or UV authoring or `bk bake`; profile-specific checks (print wall measurement, fixed product capture, game optimization) run inside their own profiles.
- GLB profiles run the same clip checks as `bk export` **plus** their own geometry checks. `web` and `mobile` compare raw, statically transformed GLB `POSITION` bounds with evaluated source bounds. These can differ on a skinned or morphed character. Both profiles reject the example character with `CHECKS_BLOCKED` (`web.raw_bounds_m`) even though `bk export` and `bk anim-deliver` succeed. Use [animation packages](#animation-packages) for playback. STL carries no animation.
- Linked libraries, external caches, sequence/movie/UDIM images and unsupported object types are rejected rather than approximated.
- Print wall thickness and game collision checks are sampled: print coverage proves a sample per non-degenerate triangle, not every surface point, and collision output is a simplified static triangle mesh candidate, not a solid, watertight, convex or rigid-body-validated proxy.
- Product capture accepts only one visible opaque target; transparent, cutout and transmissive materials are outside its opaque comparison.
- CPU rendering on Linux x64 with Baku 0.7.5 is the tested path; GPU rendering was not tested.

### Simulation cache gate on delivery

`bk deliver` checks the frozen `.blend` before building artifacts. For cloth, soft bodies and active rigid bodies, missing bakes (`UNBAKED_SIMULATION`) or stale caches (`STALE_SIMULATION_CACHE`) stop publication. The command exits nonzero with `data.published:false` and no final package. Run `bk sim bake`, check `bk --json sim verify` for `data.valid:true`, then deliver the corrected scene or revision. Baking the live scene does not repair an older revision. See [cache fingerprints and gate policy](simulation.md#verification-and-output-policy).
