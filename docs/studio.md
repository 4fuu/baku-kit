# Controlled studio capture and material comparison

Phase 3 rendering starts with one controlled, reproducible product close-up of the reopened final GLB and one same-lighting material comparison. `scripts/studio.js` is the Baku-side capture; `src/studio.rs` is the Rust orchestration and evidence writer. This sample intentionally ships one locked rig and one controlled material pair; the full render list (extra views, lens/DOF presets, HDRI, transparent backgrounds, batches and turntables) is deferred until review.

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
        resolution: None, // default 512
        samples: None,    // default 16
        seed: None,       // default 20261219
    },
)?;
```

`render_product`:

1. Validates the `.glb` input, output paths, Baku `0.7.5` executable and request ranges before starting Baku.
2. Refuses any existing expected output path (`OUTPUT_EXISTS`, exit 5) and any symlinked/non-directory `renders` path.
3. Creates a private temporary Baku runtime and fresh session, resets it, imports the GLB through `scripts/glb.js import`, and captures `scripts/inspect.js` evidence plus a scene fingerprint.
4. Runs `scripts/studio.js` with the private work renders directory and script root.
5. Independently decodes every rendered PNG and validates locked settings, target visibility, non-empty images, material A/B differences, the exact same-material control, and cleanup.
6. Re-hashes the source GLB and verifies the reopened scene's inspection and datablock fingerprint match the baseline before studio ran.
7. Publishes all five PNGs and `product-closeup.json` under `<out_root>/renders/` with create-new writes, then returns the same `bk.studio/1` evidence object.

With `out_root = "staging"`, the artifacts are:

```text
staging/renders/product-closeup.png        source-material close-up
staging/renders/product-closeup-mask.png   white target emission on black (visibility mask)
staging/renders/material-a.png             controlled material A
staging/renders/material-b.png             controlled material B
staging/renders/material-control.png       material A again (same-material control)
staging/renders/product-closeup.json       bk.studio/1 evidence
```

The source GLB is never rewritten; only `<out_root>/renders/` is created. A failed capture publishes no files and leaves any existing files untouched. The source GLB digest is recorded before and after and must match.

### Direct `scripts/studio.js` contract

`scripts/studio.js` runs on the already-reopened disposable session. Direct callers must create a fresh isolated runtime and session, reset it, import the final GLB with `scripts/glb.js import` (or open a disposable copy), create an empty `out_dir`, and pass `--root` covering `out_dir`:

```sh
ba --runtime-dir "$RT" --session studio session.reset --width 64 --height 64
ba --runtime-dir "$RT" --session studio script.run --path scripts/glb.js \
  --params '{"action":"import","path":"/abs/final.glb"}'
ba --runtime-dir "$RT" --session studio script.run --path scripts/studio.js \
  --root "$WORK" \
  --params '{"action":"capture","out_dir":"/abs/staging/renders","target":"shell"}'
```

Parameters: `action: "capture"`; `out_dir` (existing directory under `--root`); optional `target` (non-empty string `bk_id`; required when more than one visible MESH exists; omitted only for a single visible MESH); `resolution` (integer `16..8192`, default `512`); `samples` (integer `1..65535`, default `16`); `seed` (integer `0..2147483647`, default `20261219`). Unknown keys and invalid values fail before scene changes. Existing expected PNGs fail before scene changes, so old or stale renders are never reused. The script never saves the scene; it restores the source scene state and removes every helper datablock it created before returning success. On a thrown error, Baku rolls the scene back.

The script returns a `bk.studio.capture/1` object containing target metrics, the shared locked snapshot, the four material variants, the mask report, material readbacks and cleanup confirmation. `src/studio.rs` validates that result and turns it into the published `bk.studio/1` evidence.

## Locked rig

The rig is fixed before any material override; all four material variants must return byte-identical locked snapshots. These values are also recorded in `locked.parameters` with `locked.sha256`.

| Setting | Locked value |
| --- | --- |
| Target | One explicit visible MESH `bk_id` (or the only visible MESH); world bounds and dimensions are read in metres |
| Camera | Perspective, 50 mm lens, 36 mm horizontal sensor, isometric view direction `[1,-1,1]` normalized, aimed at target bounds center, `1.35 ×` target bounding-radius margin fit, `clip_start = max(0.001, 0.001 × distance)`, `clip_end = 100 × distance + 1000` |
| Scale | Recorded `distance_m`, `frame_width_m`, `pixels_per_meter` and 4×4 camera matrix; identical across variants |
| Lighting | Three SUN lights (Key 1.5 W, 0.05 rad; Fill 0.55 W, 0.10 rad; Rim 0.9 W, 0.04 rad) placed in camera basis; source lights muted |
| World | Background color `[0.13, 0.145, 0.17]`, strength `1.0` |
| Exposure | `0.0`, gamma `1.0` |
| Color management | Display device `sRGB`, view transform `Standard`, look `None`, curve mapping off |
| Resolution | Square, default `512 × 512`, percentage `100`, pixel aspect `1:1`, PNG RGB 8-bit |
| Sampling | Cycles, CPU, samples default `16`, fixed seed default `20261219`, animated seed off, adaptive sampling off, denoising off |
| Other render state | Film transparent off, dither `0`, compositing/sequencer/Freestyle off, frame `1` |
| Source isolation | Fresh private runtime and fresh session; only the reopened GLB is in the scene; no camera, image or saved state is reused |

Target units honour `METRIC` `unit_settings.scale_length`, matching `preview.js` and `inspect.js`. A fresh GLB reopen normally has scale `1`. Scenes containing renderable non-MESH geometry are rejected explicitly.

## Controlled materials and target mask

| Material | Base color (linear RGBA) | Metallic | Roughness | IOR | Specular IOR level |
| --- | --- | --- | --- | --- | --- |
| `BK_Studio_Material_A` | `[0.72, 0.16, 0.08, 1.0]` | `0.0` | `0.82` | `1.45` | `0.5` |
| `BK_Studio_Material_B` | `[0.06, 0.28, 0.78, 1.0]` | `0.0` | `0.16` | `1.45` | `0.5` |

Each override replaces every material slot on the target with an object-linked override for the duration of that render only; source material datablocks and other objects are never edited. A target with zero material slots gets a temporary single-user mesh-data copy with one appended slot, restored and removed during cleanup. The order is: source-material primary, A, B, A again as the same-material control, then the target mask. The same-material control is expected to match A byte-for-byte under the fixed seed.

The target mask pass keeps the locked camera, resolution, samples, seed, exposure and color management, hides lights and the world, and replaces target geometry with white emission and other visible meshes with black emission. Decoded mask pixels therefore show unoccluded target visibility under the exact locked framing, not an independent auto-frame.

## Evidence and checks

`renders/product-closeup.json` uses schema `bk.studio/1` and owns:

- `input`: path, SHA-256, bytes, before/after digest and `unchanged`.
- `reopen`: fresh-session import result and `inspect.js` report (parts, bounds, triangles, duplicates, scale).
- `target`: locked identity, selection mode, bounds/dimensions/center/radius, vertex and triangle counts, baseline and restored material slots.
- `locked`: `bk.studio.locked/1`, SHA-256, all locked parameters, identical-variant proof and mask lock comparison.
- `render`: resolution, samples, seed, engine/device, exposure, color management, camera, lights, world, scene unit scale.
- `outputs`: each PNG with relative path, SHA-256, bytes, dimensions, format, opaque/alpha stats, unique colors, luma stats, background/foreground stats, non-empty result and render reply stats.
- `target_visibility`: decoded mask pixel count, coverage, bounding box, margins, centroid, clipping/centering and primary-image content inside the mask (`differs_from_background_fraction >= 0.2`, `luma_std >= 0.005`, at least 2 colors), plus named checks.
- `material_evidence`: source baseline/restoration, controlled material specs and hashes, locked-parameter hash, exact control comparison (`changed_pixels = 0`, matching SHA-256), A/B pixel comparison (significant changed pixels, mean/max channel delta, inside/outside mask), target-region mean RGB and color distance, and non-empty flags.
- `isolation`: fresh runtime/session, scene restored, inspection and fingerprint unchanged, source GLB digest before/after, cleanup flags and fingerprint SHA-256.
- `checks`: named gate booleans. `material_change_localized_to_target` is `true` only when the scene has one visible mesh and all A/B changes outside a 3 px dilated target mask are zero; for multi-mesh scenes it is `null` and localization is not asserted.

Verification thresholds:

- Decoded image: PNG signature/chunks/CRC/zlib decode, dimensions equal locked resolution, opaque, at least 2 unique colors, luma range `> 0.01`, foreground pixels `>= max(16, pixels / 10000)`.
- Mask: luma `>= 0.5` target pixels `>= max(16, pixels / 200)` (0.5%), coverage `<= 0.95`, every frame margin `>= 1 px`, centroid within 35% of image center.
- Material A/B: different SHA-256; significant changed pixels `>= max(64, mask_pixels / 4)`; mean channel delta `>= 2.0`; target-region color distance `>= 20.0`; at least half the mask pixels changed.
- Same-material control: identical SHA-256 and zero changed pixels versus material A.
- Failure codes include `OUTPUT_EXISTS`, `RENDER_FAILED`, `RENDER_BLANK`, `RENDER_MODE_MISMATCH`, `TARGET_NOT_VISIBLE`, `CONTROL_MISMATCH`, `MATERIAL_COMPARISON_FAILED`, `MATERIAL_CHANGE_NOT_LOCALIZED`, `SOURCE_CHANGED`, `SCENE_NOT_RESTORED`, `RUNTIME_VERSION_MISMATCH` and `LOCKED_PARAMS_CHANGED`.

## Verification

`tests/studio.sh` runs on real standalone Baku 0.7.5 CPU with Python 3 only (stdlib PNG decoder; no Node, no ImageMagick required). With `BK_BA` set or `ba` on `PATH`:

```sh
BK_BA=/path/to/ba tests/studio.sh
KEEP=1 BK_BA=/path/to/ba tests/studio.sh
```

The test builds a centimetre-scale GLB fixture (`METRIC` `scale_length = 0.01`, EMPTY parent plus beveled closed `Shell`), exports it through `scripts/glb.js`, reopens it in a fresh isolated runtime, runs the default 512 px / 16-sample / seed `20261219` capture into `staging/renders/`, and independently checks every decoded PNG, the locked settings, the target mask and the material comparison. It also covers a two-mesh GLB with a zero-material-slot target at 128 px / 4 samples / seed `123`, target omission and hidden-target failures, stale-output refusal, parameter errors, empty-scene failure, scene restoration and source hashes.

Measured on this Linux x64 orb with Baku `0.7.5 (9664773 2026-12-18)`, 2 vCPU, no GPU:

- 512 px, 16-sample capture (primary, A, B, control and mask): target `shell`, bounds `0.04 × 0.06 × 0.08 m`, 188 triangles; mask 46,873 pixels (`17.88%`), bbox `[148, 109, 355, 394]`, margins at least 109 px, centroid `(251.1, 246.3)`; A/B changed 47,259 pixels (47,028 significant), max channel delta 193, mean delta 12.33, target-region color distance 133.1 (A mean RGB `[143.5, 75.8, 58.9]`, B `[51.6, 96.2, 153.1]`); control SHA-256 exactly equal to A; zero changed pixels outside the 3 px dilated mask; source GLB, source fixture directory and reopened scene restored unchanged. `tests/studio.sh` completed in about 11 seconds.
- Zero-slot target fixture at 128 px: target `bare` with no material slots restored to zero slots, temporary mesh copy removed, material A/B/control and mask checks passed, source unchanged.

## Current limits and deferred work

- This is the minimal review sample: one locked camera/lighting rig and one fixed material pair. Additional view presets, focal lengths, depth of field, HDRI, transparent backgrounds, batch renders and turntables are not implemented yet.
- The Rust wrapper is not wired into `src/main.rs`, `bk` CLI or `src/delivery` here; that shared wiring is owned by the CLI/delivery change. Its module compiles and was verified end-to-end through temporary scratch wiring; `cargo test studio` (once `mod studio;` exists) covers its SHA-256 and image-analysis helpers.
- Non-MESH renderable objects in the reopened scene are rejected; helper name collisions fail explicitly. GPU rendering is untested, as elsewhere in this repository.
- Multi-mesh material-change localization is reported but not required to be zero outside the mask because indirect light can legitimately reach neighboring geometry.
- Publication in `src/studio.rs` refuses existing files but does not deduplicate repeated captures into the same directory; callers should pass the fresh delivery staging directory.
