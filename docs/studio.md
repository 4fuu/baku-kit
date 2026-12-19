# Controlled studio capture and material comparison

Phase 3 rendering starts with one controlled, reproducible product close-up of the reopened final GLB and one same-lighting material comparison. `scripts/studio.js` is the Baku-side capture; `src/studio.rs` is the Rust orchestration and evidence writer. The capture runs on real standalone Baku 0.7.5 CPU and needs no user Node dependency. This sample intentionally ships one locked rig, one controlled material pair, raw GLB fidelity checks, backface-culling handling and target visibility/contribution proofs; this `bk.studio/1` product contract and its seven files under `renders/` stay fixed. The callable general renderer (`bk studio`, with extra views, lens/DOF, lighting presets, HDRI, transparent backgrounds, batches and turntables) is documented separately in [render.md](render.md) and writes its own `bk.studio.render/1` outputs under `<out>/<mode>/`.

The product defaults are a normalized isometric `(1,-1,1)` view at `1024 × 1024`, 16 samples and seed `20261219`. The opaque-only policy rejects targets and visible scene materials that are transparent, cut out/clipped or transmissive, because their appearance cannot be proved from the opaque studio comparison.

## Wiring contract

Shared CLI and delivery wiring are owned by the CLI module. `src/studio.rs` is self-contained and adds no Cargo dependencies. Wire the module and call:

```rust
// src/main.rs
mod studio;

// Product delivery staging or a standalone studio command:
let report = studio::render_product(
    &config,
    &studio::StudioRequest {
        glb: staging.join("web").join("asset.glb"),
        out_root: staging.clone(),
        target: None,     // required only when >1 visible MESH part exists
        resolution: None, // default 1024
        samples: None,    // default 16
        seed: None,       // default 20261219
    },
)?;
```

Product wiring should pass `None` for resolution, samples and seed to use those fixed defaults. The optional fields remain available for small fixture captures in tests.

The same module also exports the general callable renderer (`StudioArgs`, `StudioRenderRequest`, `render_studio`, `run_studio`) without changing `render_product` or the `bk.studio/1` evidence contract. Its CLI wiring, parameters, evidence and tests are documented in [render.md](render.md).

`render_product`:

1. Validates the `.glb` input, output paths, Baku `0.7.5` executable and request ranges before starting Baku.
2. Refuses any existing expected output path (`OUTPUT_EXISTS`, exit 5), a symlinked/non-directory `renders` path, and invalid output roots.
3. Preflights the raw GLB JSON chunk before the importer can sanitize anything. It rejects external buffer/image URIs (`EXTERNAL_URI`; embedded `data:` URIs are allowed), missing/invalid or duplicate `extras.bk_id` values on active nodes (`INVALID_BK_ID`, `DUPLICATE_BK_ID`), instancing/cycles, skinning, active-node animations, morph weights/targets, non-`TRIANGLES` primitives and Draco/meshopt compression (`UNSUPPORTED_GLB`), and malformed indices/accessors/materials (`INVALID_GLB`). It records the `bk.glb.contract/1` contract from original primitive material indices and raw `doubleSided` flags (default `false`).
4. Creates a private temporary Baku runtime and fresh session, resets it, imports the GLB through `scripts/glb.js import`, and captures `scripts/inspect.js` evidence plus a scene fingerprint. The already-read input bytes are copied to `work/input.glb` and passed as `params.glb` so the script checks the same raw bytes.
5. Runs `scripts/studio.js`. Before any render file is created, the script verifies the reopened scene against the raw contract, runs the opaque-only material preflight, and checks that the target has at least one camera-facing triangle under raw GLB winding and `doubleSided`.
6. Independently decodes every rendered PNG and validates locked settings, raw contract equality (`GLB_CONTRACT_MISMATCH`), target visibility and contribution, non-empty images, A/B differences, the exact same-material control, culling evidence, opacity evidence and cleanup. Raw opacity is resolved by the actual primitive material index recorded for each visible mesh slot.
7. Re-hashes the source GLB bytes and verifies the reopened scene's inspection and datablock fingerprint match the baseline before studio ran.
8. Publishes all seven PNGs and `product-closeup.json` under `<out_root>/renders/` with create-new writes, then returns the same `bk.studio/1` evidence object. A failed capture or rejected guard publishes no files and leaves existing files untouched.

With `out_root = "staging"`, the artifacts are:

```text
staging/renders/product-closeup.png                  source-material close-up
staging/renders/product-closeup-mask.png             visible target with occluders (white/black emission)
staging/renders/product-closeup-target-only-mask.png isolated target, same camera (white emission)
staging/renders/product-closeup-no-target.png        target hidden, same lights/world/occluders
staging/renders/material-a.png                       controlled material A
staging/renders/material-b.png                       controlled material B
staging/renders/material-control.png                 material A again (same-material control)
staging/renders/product-closeup.json                 bk.studio/1 evidence
```

The source GLB is never rewritten; only `<out_root>/renders/` is created. The source GLB digest is recorded before and after and must match.

### Direct `scripts/studio.js` contract

`scripts/studio.js` runs on the already-reopened disposable session. Direct callers must create a fresh isolated runtime and session, reset it, import the final GLB with `scripts/glb.js import` (or open a disposable copy), create an empty `out_dir`, and pass `--root` covering both `out_dir` and `glb`:

```sh
ba --runtime-dir "$RT" --session studio session.reset --width 64 --height 64
ba --runtime-dir "$RT" --session studio script.run --path scripts/glb.js \
  --params '{"action":"import","path":"/abs/final.glb"}'
ba --runtime-dir "$RT" --session studio script.run --path scripts/studio.js \
  --root "$WORK" \
  --params '{"action":"capture","glb":"/abs/final.glb","out_dir":"/abs/staging/renders","target":"shell"}'
```

Parameters: `action: "capture"`; `glb` (required path to the raw reopened GLB under `--root`); `out_dir` (existing directory under `--root`); optional `target` (non-empty string `bk_id`; required when more than one visible MESH exists; omitted only for a single visible MESH); `resolution` (integer `16..8192`, default `1024`); `samples` (integer `1..65535`, default `16`); `seed` (integer `0..2147483647`, default `20261219`). Unknown keys and invalid values fail before scene changes. Existing expected PNGs fail before scene changes, so old or stale renders are never reused. The raw GLB contract, importer-fidelity, camera-facing and opaque-only preflights all fail before scene changes and before creating render files. The script never saves the scene; it restores the source scene state and removes every helper datablock it created before returning success. On a thrown error, Baku rolls the scene back.

The script returns a `bk.studio.capture/1` object containing target metrics, `asset_contract`, culling evidence, used-material opacity records with raw indices, the shared locked snapshot, the four material variants, mask/target-only/no-target reports, material readbacks and cleanup confirmation. `src/studio.rs` validates that result and turns it into the published `bk.studio/1` evidence.

## Locked rig

The rig is fixed before any material override; all four material variants, the visibility masks and the target-removed reference must return the locked camera/render/color/target settings. These values are also recorded in `locked.parameters` with `locked.sha256`.

| Setting | Locked value |
| --- | --- |
| Target | One explicit visible MESH `bk_id` (or the only visible MESH); world bounds and dimensions are read in metres; used materials must be opaque |
| Camera | Perspective, 50 mm lens, 36 mm horizontal sensor, normalized isometric view direction `(1,-1,1) / sqrt(3)`, aimed at target bounds center, `1.35 ×` target bounding-radius margin fit, `clip_start = max(0.001, 0.001 × distance)`, `clip_end = 100 × distance + 1000` |
| Scale | Recorded `distance_m`, `frame_width_m`, `pixels_per_meter` and 4×4 camera matrix; identical across variants |
| Lighting | Three SUN lights (Key 1.5 W, 0.05 rad; Fill 0.55 W, 0.10 rad; Rim 0.9 W, 0.04 rad) placed in camera basis; source lights muted |
| World | Background color `[0.13, 0.145, 0.17]`, strength `1.0` |
| Exposure | `0.0`, gamma `1.0` |
| Color management | Display device `sRGB`, view transform `Standard`, look `None`, curve mapping off |
| Resolution | Square, default `1024 × 1024`, percentage `100`, pixel aspect `1:1`, PNG RGB 8-bit |
| Sampling | Cycles, CPU, samples default `16`, fixed seed default `20261219`, animated seed off, adaptive sampling off, denoising off |
| Other render state | Film transparent off, dither `0`, compositing/sequencer/Freestyle off, frame `1` |
| Source isolation | Fresh private runtime and fresh session; only the reopened GLB is in the scene; no camera, image or saved state is reused |

Target units honour `METRIC` `unit_settings.scale_length`, matching `preview.js` and `inspect.js`. A fresh GLB reopen normally has scale `1`. Scenes containing renderable non-MESH geometry are rejected explicitly.

## Controlled materials, culling and target masks

| Material | Base color (linear RGBA) | Metallic | Roughness | IOR | Specular IOR level |
| --- | --- | --- | --- | --- | --- |
| `BK_Studio_Material_A` | `[0.72, 0.16, 0.08, 1.0]` | `0.0` | `0.82` | `1.45` | `0.5` |
| `BK_Studio_Material_B` | `[0.06, 0.28, 0.78, 1.0]` | `0.0` | `0.16` | `1.45` | `0.5` |

Each override replaces every material slot on the target with an object-linked override for the duration of that render only; source material datablocks and other objects are never edited. A target with zero material slots gets a temporary single-user mesh-data copy with one appended slot, restored and removed during cleanup. The order is: source-material primary, A, B, A again as the same-material control, target visibility mask, isolated target-only mask, then the target-removed reference. The same-material control is expected to match A byte-for-byte under the fixed seed. All non-material parameters stay identical between A and B, including camera, scale, lighting, exposure, color management, resolution and seed.

### Raw GLB contract and backface culling

The raw GLB JSON chunk is authoritative for original `bk_id`s, active node membership, triangle counts, primitive material indices and `doubleSided` flags. Mesh nodes must carry their original non-empty `extras.bk_id`; importer-generated IDs, missing IDs, duplicate IDs and external dependency URIs are rejected. Primitive-to-material slot order follows first use in the raw primitives; only actual primitive material indices are inspected, so an unused material such as a transparent `ShellPaint.001` in the materials array does not affect an opaque primitive at index `0`. Blender numeric suffix matching and material-name guesses are not used.

The reopened scene is checked against the contract before any render: exact mesh object count and IDs, material slot count and order, triangle counts per slot, triangle-only polygons, polygon material indices and the importer `use_backface_culling` flag (`=== !doubleSided`). Any mismatch fails rather than accepting a geometry or material rewrite.

Cycles does not apply Blender's viewport backface-culling flag directly, so single-sided surfaces are rendered through copied materials that mix the original shader with a `ShaderNodeBsdfTransparent` driven by `ShaderNodeNewGeometry` Backfacing. This culling is applied consistently to source-mode and controlled A/B/control target materials, single-sided occluders and the visibility/no-target passes; source materials remain untouched and are restored. A pre-render winding check rejects a single-sided target with no camera-facing triangle before any render file exists, while `doubleSided: true` remains a control that can pass from either side. A back-facing single-sided occluder is culled and does not occlude the target; a front-facing single-sided occluder does occlude it and is measured.

### Opaque-only policy

Before creating any render, `scripts/studio.js` inspects every material actually referenced by polygons of visible meshes (`polygon.material_index` resolving through `material_slots[slot].material`). Unassigned slots and a target with zero slots use the opaque default surface and remain supported; material slots that no polygon uses are not inspected. For each used material the script requires nodes enabled, a Material Output whose single Surface link comes from a Principled BSDF, no transparent/glass/refraction/holdout nodes, unlinked Alpha with value `1`, unlinked Transmission Weight with value `0`, `blend_method` not `BLEND`/`CLIP`, `surface_render_method` not `BLENDED`, and refraction disabled. Any non-opaque target or visible scene material throws before scene changes or render files are created. The failure names the object, material and slot, and distinguishes `target MESH` from another `visible MESH`.

`src/studio.rs` independently enforces the policy twice. It checks the capture's `opacity` and `target.used_materials` evidence and binds each record to the raw contract slot and actual raw primitive material index, then parses the raw GLB JSON chunk from the already-read source bytes and checks that indexed material. Raw checks reject `alphaMode` `MASK`, `BLEND` or unknown/non-string values; a `baseColorFactor` alpha below `1`; any transmission or diffuse-transmission texture; nonzero or missing transmission factors when no texture exists; and `KHR_materials_volume` or `KHR_materials_dispersion`. The raw check is necessary because the importer can fold a `MASK` material with alpha `1` into an apparently opaque Principled Alpha of `1`, losing the cutout metadata. A target material whose actual raw index is missing or non-opaque fails as `TARGET_NOT_OPAQUE`; a visible scene material that is non-opaque, unbound to the raw contract or already flagged by the capture fails as `SCENE_NOT_OPAQUE`; a missing target in the raw active-mesh contract fails as `TARGET_MATERIAL_UNRESOLVED`.

### Visibility and contribution proofs

All three auxiliary renders keep the locked camera, resolution, samples, seed, exposure, color management and target, and Rust verifies their locked reports.

- `product-closeup-mask.png` keeps all visible meshes with consistent raw culling, renders the target white emission and other visible meshes black emission on a black world with studio lights hidden. It measures unoccluded/isolated target visibility under the exact framing.
- `product-closeup-target-only-mask.png` hides every non-target mesh and renders only the target as white emission with the same camera and settings. It is the isolated target silhouette for occlusion comparison.
- `product-closeup-no-target.png` hides the target but keeps the source scene, occluder culling, world, lights and camera settings. It is the target-removed reference used to prove the target actually contributes to the primary image.

Decoded mask pixels are those with luma `>= 0.5`. `visible_ratio = visible_pixels / target_only_pixels` and `occlusion_ratio = 1 - visible_ratio`; the visible ratio must be greater than zero and at least `0.5` (50%), otherwise capture fails with `TARGET_OCCLUDED`. Both masks must be valid: at least `max(16, pixels / 200)` pixels, coverage at most `0.95`, every frame margin at least `1 px`, and centroid within 35% of image center. A front occluder leaving only `2686 / 11084 = 0.2423` of the target visible is recorded and rejected; a back-facing occluder leaves ratio `1.0` and passes.

Inside the visible mask, Rust compares the primary render against the target-removed reference: channel difference `>= 8` counts as a significant target contribution, requiring at least `max(64, mask_pixels / 4)` significant pixels and at least half the mask pixels to change, otherwise capture fails with `TARGET_NO_CONTRIBUTION`. The primary region's luma standard deviation (`0.005` threshold), distinct colors and background-difference fraction are diagnostics only, not a pass gate, so a pure-color low-variance front panel can pass when target contribution and visibility are proven.

## Evidence and checks

`renders/product-closeup.json` uses schema `bk.studio/1` and owns:

- `input`: report path, `path_kind`, SHA-256, bytes, before/after digest and `unchanged`. A GLB inside `out_root` is recorded relative to `out_root` (`relative_to_out_root`); an external GLB is recorded by basename (`basename`). No absolute staging path is written, so all reported paths remain valid after the staging directory is renamed as a whole.
- `reopen`: fresh-session import result and `inspect.js` report (parts, bounds, triangles, duplicates, scale); the import entry carries the same report-relative `path` and `path_kind`.
- `asset_contract`: `bk.glb.contract/1` active-scene nodes, original `bk_id`s, primitives, material indices, `doubleSided` flags and slot triangle counts.
- `culling`: policy `raw_primitive_double_sided_default_false`, method `backfacing_transparent_mix`, importer slot-mapping verification and cross-pass consistency flags.
- `target`: locked identity, selection mode, bounds/dimensions/center/radius, vertex and triangle counts, baseline and restored material slots, plus `opaque`, `opacity_policy` and `used_materials` from polygons with raw material indices, `doubleSided` and default-surface flags.
- `opacity`: `opaque_only` policy result, target/scene opacity booleans, target-used material details, visible material findings checked count, and raw-GLB material records aggregated by material index with `scopes`, `double_sided`, `default_surface` and opacity.
- `locked`: `bk.studio.locked/1`, SHA-256, all locked parameters, identical-variant proof, mask and target-only/no-target lock verification.
- `render`: resolution, samples, seed, engine/device, exposure, color management, camera, lights, world, scene unit scale.
- `outputs`: each of the seven PNGs with relative path, SHA-256, bytes, dimensions, format, opaque/alpha stats, unique colors, luma stats, background/foreground stats, non-empty result and render reply stats.
- `target_visibility`: decoded visible and target-only mask counts, coverage, bounding boxes, margins, centroids, clipping/centering/validity, `visible_pixels`, `target_only_pixels`, `visible_ratio`, `occlusion_ratio`, `minimum_visible_ratio`, primary-region statistics, target contribution comparison, diagnostics and named checks.
- `material_evidence`: source baseline/restoration, controlled material specs and hashes, locked-parameter hash, exact control comparison (`changed_pixels = 0`, matching SHA-256), A/B pixel comparison (significant changed pixels, mean/max channel delta, inside/outside mask, inside-mask changed and significant counts and thresholds), target-region mean RGB and color distance, and non-empty flags.
- `isolation`: fresh runtime/session, scene restored, inspection and fingerprint unchanged, source GLB digest before/after, cleanup flags and fingerprint SHA-256.
- `checks`: named gate booleans, including `raw_glb_contract_verified`, `backface_culling_faithful`, `target_visible_fraction`, `target_contribution`, `target_and_scene_opaque` and `material_change_half_mask`. `material_change_localized_to_target` is `true` only when the scene has one visible mesh and all A/B changes outside a 3 px dilated target mask are zero; for multi-mesh scenes it is `null` and localization is not asserted.

Verification thresholds:

- Decoded image: PNG signature/chunks/CRC/zlib decode, dimensions equal locked resolution, opaque, at least 2 unique colors, luma range `> 0.01`, foreground pixels `>= max(16, pixels / 10000)`.
- Raw GLB contract: unique original non-empty `extras.bk_id` on mesh nodes, embedded-only dependencies, TRIANGLES-only static geometry without compression/skinning/morphs/active animation/instancing, valid accessor/material references, exact reopened slot/triangle/`doubleSided` fidelity, and equality with the pre-import contract.
- Opaque policy: capture reports `opaque_only`, opaque target/scene and opaque used target materials; every used raw material index matches the primitive contract and passes raw `alphaMode`/alpha/transmission/diffuse-transmission/volume/dispersion checks.
- Visibility masks: both visible and target-only masks valid (`max(16, pixels / 200)` pixels, coverage `<= 0.95`, margin `>= 1 px`, centroid within 35% of image center); `visible_pixels / target_only_pixels >= 0.5` with both counts nonzero.
- Target contribution: at least `max(64, mask_pixels / 4)` mask pixels differ by channel delta `>= 8` from the target-removed reference, and they cover at least half the mask. `luma_std < 0.005` is recorded as `diagnostics.low_luma_variance` only and does not fail.
- Material A/B: different SHA-256; at least half the target-mask pixels changed (`inside_target_mask_changed * 2 >= mask_pixels`); at least `max(64, mask_pixels / 4)` target-internal significant changed pixels (`inside_target_mask_significant`) and at least the same global significant count; mean channel delta `>= 2.0`; target-region color distance `>= 20.0`. Inside-mask changes cannot be replaced by indirect-light changes elsewhere in the frame.
- Same-material control: identical SHA-256 and zero changed pixels versus material A.
- Failure codes include `OUTPUT_EXISTS`, `INVALID_GLB`, `EXTERNAL_URI`, `INVALID_BK_ID`, `DUPLICATE_BK_ID`, `UNSUPPORTED_GLB`, `GLB_CONTRACT_MISMATCH`, `RENDER_FAILED`, `RENDER_BLANK`, `EMPTY_RENDER`, `RENDER_DIMENSION_MISMATCH`, `RENDER_MODE_MISMATCH`, `TARGET_NOT_VISIBLE`, `TARGET_OCCLUDED`, `TARGET_NO_CONTRIBUTION`, `TARGET_NOT_OPAQUE`, `TARGET_MATERIAL_UNRESOLVED`, `SCENE_NOT_OPAQUE`, `MATERIAL_OVERRIDE_FAILED`, `MATERIALS_IDENTICAL`, `CONTROL_MISMATCH`, `MATERIAL_COMPARISON_FAILED`, `MATERIAL_CHANGE_NOT_LOCALIZED`, `SOURCE_CHANGED`, `SOURCE_MATERIAL_CHANGED`, `SCENE_NOT_RESTORED`, `REOPEN_VERIFICATION_FAILED`, `TARGET_MISMATCH`, `RUNTIME_VERSION_MISMATCH` and `LOCKED_PARAMS_CHANGED`.

## Verification

`tests/studio.sh` runs on real standalone Baku 0.7.5 CPU with Python 3 only (stdlib PNG decoder; no Node, no ImageMagick required). With `BK_BA` set or `ba` on `PATH`:

```sh
BK_BA=/path/to/ba tests/studio.sh
KEEP=1 BK_BA=/path/to/ba tests/studio.sh
```

The test builds a centimetre-scale GLB fixture (`METRIC` `scale_length = 0.01`, EMPTY parent plus beveled closed `Shell`), exports it through `scripts/glb.js`, reopens it in a fresh isolated runtime, runs the default 1024 px / 16-sample / seed `20261219` capture into `staging/renders/`, and independently checks all seven decoded PNGs, locked settings, raw contract/culling evidence, visible and target-only masks, contribution, opacity evidence, material comparison and thresholds. It also covers a two-mesh GLB with a zero-material-slot target at 128 px / 4 samples / seed `123`, target omission and hidden-target failures, stale-output refusal, parameter errors, empty-scene failure, scene restoration and source hashes.

Opaque-only regressions build a `Target` cube in front of a `Backer` cube along the locked view and derive GLB variants from that single fixture: transparent `alphaMode BLEND` alpha `0`, cutout `MASK` alpha `0.25`, and `KHR_materials_transmission` `0.9`. The real Baku test asserts that a transparent target in front of the opaque backer, the reverse direction with a transparent occluder, the cutout target and the transmissive target are all rejected before publishing any render, and that the guard fixture, GLB variants and source hashes stay unchanged.

Single-sided/culling/visibility regressions synthesize raw GLB panels and occluders around the same locked view:

- Pure-color front-facing single-sided panel at 512 px / 16 samples / seed `1` passes with low luma variance (`luma_std = 0.00276`, diagnostic only); mask `43,868`, bbox `[161, 92, 376, 419]`, A/B changed `44,280`, control exact.
- Back-facing single-sided panel is rejected before renders with `no camera-facing triangles under raw GLB winding and doubleSided`; its output directory stays empty.
- Double-sided reverse-winding control passes at 256 px / 4 samples (`double_back`, mask `11,084`, bbox `[80, 46, 188, 210]`, A/B changed `11,084`, control exact).
- Back-facing single-sided occluder is culled; target mask stays `11,084` pixels and visible ratio is `1.0`.
- Front-facing single-sided occluder leaves `2686 / 11084 = 0.2423` visible (occlusion `0.7577`); the JS capture records both masks and the ratio evidence, and importers/wrappers binding the visibility gate reject it as `TARGET_OCCLUDED`.
- Unused transparent `ShellPaint.001` in the GLB materials array does not reject the actual opaque primitive material index `0`; capture at 128 px / 4 samples passes with mask `2,998`, bbox `[36, 26, 88, 98]`, A/B changed `2,998`.
- Duplicate and missing raw mesh-node `bk_id` variants are rejected before renders and write no files.

Rust unit tests cover 10 cases: raw GLB preflight IDs/external URIs/unsupported geometry, raw material-index opacity for target and scene, unused transparent material, visibility-ratio and contribution thresholds (including `45,252 / 187,016` below 50%, `49/100` fails, `50/100` passes, contribution `199/400` fails, `200/400` passes), half-mask boundary (`199/400` fails, `200/400` passes), PNG parsing rechecks, blank-image rejection, dilation and SHA-256 vectors. Temporary end-to-end scratch wiring also verified the Rust wrapper on the delivery fixture GLB and guard variants, report path relocation, stale outputs and raw preflight errors while writing no files.

A real delivery fixture was built through the `origin/phase3/delivery` pipeline (centimetre cube with embedded 8×8 texture, `asset-root`/`shell`, `ShellPaint`, bounds `(x 0.03, y 0.05, z 0.08) m`) and its `web/asset.glb` was run through temporary wiring of `studio::render_product`. The default 1024 px / 16-sample capture passed all gates: target `shell`, visible mask `302,560` and target-only mask `302,560` (`visible_ratio = 1.0`, `occlusion_ratio = 0.0`), target contribution `302,557 / 302,560 = 0.999990` significant pixels (max channel delta `105`, mean `42.91`), A/B comparison `303,541` changed globally with all `302,560` mask pixels changed, mean delta `19.56`, region color distance `131.29`, zero changes outside the 3 px dilated mask, control hash exactly equal to A, raw `doubleSided: true` material index `0` mapped and culled consistently, and all outputs/source/reopen checks true.

Measured on this Linux x64 orb with Baku `0.7.5 (9664773 2026-12-18)`, 2 vCPU, no GPU:

- Default 1024 px / 16-sample main fixture: target `shell`, bounds `0.04 × 0.06 × 0.08 m`, 188 triangles; visible mask `187,016` pixels (`17.84%`), bbox `[295, 218, 710, 789]`, A/B changed `187,762` pixels, control SHA-256 exactly equal to A; source GLB, fixture directory and reopened scene restored unchanged.
- Zero-slot target fixture at 128 px: target `bare` with no material slots restored to zero slots, temporary mesh copy removed, mask `5,339` pixels, bbox `[21, 22, 106, 113]`, A/B changed `5,918` pixels, all material and mask thresholds passed, source unchanged.
- `tests/studio.sh` covers all seven sections, real Baku captures and negative guards in about 55 seconds including the 1024 px case. Rust module checked with temporary `pub mod studio;` wiring: `cargo fmt --check` passed, `cargo clippy --locked --all-targets -- -D warnings` passed and `cargo test --locked studio` passed all 15 studio tests (10 product/helper tests plus 5 general-renderer tests); general-renderer end-to-end coverage is in `tests/render_studio.sh` and [render.md](render.md).

## Current limits and deferred work

- This product API remains the fixed minimal evidence sample: one locked camera/lighting rig, one fixed material pair and seven `renders/` files. Additional views, focal lengths, depth of field, HDRI, transparent backgrounds, batch renders and turntables are implemented by the separate general renderer in [render.md](render.md); they do not alter this product contract. It does not approve a product delivery profile or the full render list; those await review.
- The opaque-only policy covers materials actually used by visible mesh polygons and raw GLB material metadata. It rejects transparent/cutout/transmissive targets and visible occluders rather than attempting to validate them. The target-removed contribution pass and isolated target mask are implemented for opaque scenes.
- Raw GLB fidelity is deliberately strict: external dependency URIs, instancing, skinning, active-node animation, morph targets/weights, non-TRIANGLES geometry and compressed primitives are rejected instead of approximated. The importer must preserve the raw contract; a mismatch fails with `GLB_CONTRACT_MISMATCH` or a fidelity error rather than being repaired.
- The Rust wrapper is not wired into `src/main.rs`, the `bk` CLI or `src/delivery` here; that shared wiring is owned by the CLI/delivery change. Its module compiles and was verified end-to-end through temporary scratch wiring.
- Non-MESH renderable objects in the reopened scene are rejected; helper name collisions fail explicitly. GPU rendering is untested, as elsewhere in this repository.
- Multi-mesh material-change localization is reported but not required to be zero outside the mask because indirect light can legitimately reach neighboring geometry.
- Publication in `src/studio.rs` refuses existing files but does not deduplicate repeated captures into the same directory; callers should pass the fresh delivery staging directory.
