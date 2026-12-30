# General studio renderer

`bk studio` is the callable general-purpose renderer for Phase 3 review and final stills. It is separate from the fixed product evidence capture in [studio.md](studio.md): the product `render_product` API keeps schema `bk.studio/1` and its seven files under `renders/`, while this module writes schema `bk.studio.render/1` under `<out>/<mode>/`. Both use real standalone Baku `0.7.5` CPU Cycles and need no user Node dependency.

`scripts/render.js` is the Baku-side capture. `src/studio/render.rs` is the Rust orchestration, independent capture validation, readback and evidence writer. The module reuses the existing raw GLB preflight, opaque-independent scene validation, PNG decoder and SHA-256 helpers from `src/studio.rs` without adding a second digest implementation.

## Render a GLB

Export a static scene first. Use a new output directory, or put a review and a final render under the same root. Each mode refuses to overwrite its previous output.

```sh
bk export chair.glb
bk studio chair.glb --out shots --views front,isometric --turntable 4 --transparent-background
bk studio chair.glb --out shots --mode final --lighting studio --views front
```

The first batch writes six PNGs in `shots/review/renders/`. The final front view goes to `shots/final/renders/front.png`. Each mode has its own `render.json` with the camera, lights and image checks.

| Flag | Meaning |
| --- | --- |
| `GLB` | Final `.glb` to reopen in an isolated copy |
| `--out DIR` | Output root; writes `<out>/<mode>/renders/*.png` and `<out>/<mode>/render.json` |
| `--mode review\|final` | Quality tier, default `review` |
| `--target BK_ID` | Visible MESH used for auto-framing bounds and default DOF focus; all visible meshes still render |
| `--views` | Comma-separated or repeated `front,back,left,right,top,bottom,isometric`; default `isometric` |
| `--turntable N` | Full 360-degree orbit with `2..=72` frames at 15 degrees elevation |
| `--lens MM` | Focal length `12..=300`, default `50` |
| `--dof-fstop N` | Enable depth of field with aperture f-stop `0.1..=64` |
| `--focus BK_ID` | Visible MESH focus target; requires `--dof-fstop` |
| `--lighting three_point\|studio` | Lighting preset, default `three_point` |
| `--hdri PATH` | Local `.hdr` or `.exr` environment map |
| `--transparent-background` | RGBA PNG with transparent film background |
| `--resolution N` | Square output size; tier limits apply |
| `--samples N` | Cycles CPU samples; tier limits apply |
| `--seed N` | Fixed seed default `20261219` |

## Quality tiers and parameters

| Mode | Default resolution | Resolution bounds | Default samples | Sample bounds |
| --- | --- | --- | --- | --- |
| `review` | `512` | `16..=1024` | `8` | `1..=16` |
| `final` | `1024` | `1024..=8192` | `32` | `16..=65535` |

Seed bounds are `0..=2147483647`. Validation happens before Baku starts or any output directory is created.

Requests combine views and turntable frames in order: explicit views first, then `turntable-00`, `turntable-01`, and so on. A request with neither views nor turntable defaults to one `isometric` shot; a turntable without views renders only turntable frames. Turntable frames use a fixed orbit distance fitted across all frames, so the subject scale stays locked through the turn. Filenames are `<view>.png` and `turntable-XX.png`.

Every shot is auto-framed independently from the eight corners of the framing AABB. With `--target`, framing bounds and the default focus center come from that visible MESH; without it they come from all visible MESH geometry. The NDC framing margin is `0.88`, with a `36 mm` horizontal sensor, `50 mm` default lens and `PERSP` camera aimed at the framing center. Focal length changes both the reported camera transform and the fitted camera distance. Source-object visibility is never restricted by `--target`; it controls framing, not rendering membership.

Depth of field uses the actual camera-to-focus-center distance in Blender units. `--focus` selects a visible MESH center; otherwise the framing center is used. The capture reports `use_dof`, aperture, focus distance and expected physical distance, and Rust checks all of them against the actual camera matrix.

## Controlled rig

| Setting | Value |
| --- | --- |
| Engine and device | Cycles, CPU, fresh Baku `0.7.5` session |
| Scale | Scene `METRIC` `unit_settings.scale_length`; bounds reported in metres |
| Camera | Perspective, 36 mm horizontal sensor, default 50 mm, clip `max(0.001, 0.001 * distance)` to `100 * distance + 1000` |
| Exposure and color | Exposure `0.0`, gamma `1.0`, sRGB display, `Standard` view transform, look `None`, curve mapping off |
| Sampling | Fixed seed, animated seed off, adaptive sampling off, denoising off, dither `0` |
| Output | Square PNG, 8-bit, RGB (or RGBA with `--transparent-background`), percentage `100`, pixel aspect `1:1` |
| World | Flat color `[0.13, 0.145, 0.17]` strength `1.0`, or the staged HDRI with `TEX_ENVIRONMENT` |
| Three-point lighting | Three SUN lights: key 1.5 W angle 0.05; fill 0.55 W angle 0.10; rim 0.9 W angle 0.04 |
| Studio lighting | Three AREA rectangle softboxes scaled by `frame_width_m^2`: key 30 W/m² `0.9 x 0.6`; fill 10 W/m² `1.1 x 1.1`; rim 18 W/m² `0.5 x 0.25` |

Light positions, sizes and aim are built in each shot's camera basis and recorded per shot. Source lights in the reopened scene are muted for the render and restored afterward. Source materials are untouched except for temporary raw-`doubleSided` backface-culling overrides, which are restored and reported.

Raw GLB checks are the same strict contract as the product capture: unique non-empty `extras.bk_id` on active mesh nodes, no external URIs, no instancing, skinning, morphs, active animation, compressed or non-`TRIANGLES` primitives. The reopened topology, material slots and `doubleSided` flags must match the raw contract. Unlike the fixed product capture, this general renderer does not impose the opaque-only product policy; transparent or textured source materials are allowed as long as the raw contract and reopened scene are valid.

HDRI files are read into memory, copied to the private work directory and loaded as `BK_Studio_Render_HDRI`. The source HDRI is hashed before and after and must stay unchanged. Invalid extension, unreadable file or Baku load failure rejects the render before output publication.

Transparent background renders use RGBA PNG with `film_transparent` enabled. Readback accepts a subject whose coverage is at least `max(16, pixels / 1000)` pixels with `alpha > 0`, with transparent margins of at least one pixel, at least `max(16, pixels / 100)` transparent pixels, an `alpha == 0` border fraction of at least `0.95`, and `alpha_min == 0`. The subject may be entirely semi-transparent, so no fully opaque pixel is required, and a pure-black silhouette is valid even with one RGB color and zero luma variation. A fully transparent frame or an isolated stray alpha speck is still rejected as `TRANSPARENT_BACKGROUND_FAILED`. The fixed product capture keeps its separate opaque-only policy.

## Isolation, outputs and evidence

A render runs in a private temporary runtime and a fresh reset Baku session. The already-read GLB bytes are copied to `work/input.glb` and imported with `scripts/glb.js`; the original GLB is never opened for writing. `scripts/render.js` runs on that reused session and restores helpers, culling overrides, source lights, camera, world and render settings before returning. Rust compares scene inspection and datablock fingerprints before and after, re-hashes the source GLB and HDRI, and fails with `SCENE_NOT_RESTORED` or `SOURCE_CHANGED` on mismatch.

Output paths are:

```text
<out>/<mode>/renders/<shot>.png
<out>/<mode>/renders/turntable-XX.png
<out>/<mode>/render.json
```

If `<out>/<mode>` already exists as a file, directory or symlink, the render fails with `OUTPUT_EXISTS` (exit code 5) before Baku starts and leaves every existing file untouched. Publication uses create-new writes, decodes each published PNG again and compares its SHA-256 and byte count with the verified work file, then writes `render.json`; a failed publish removes files created in that attempt so no partial mode directory remains. Existing outputs are never overwritten or deduplicated.

`render.json` uses schema `bk.studio.render/1` and contains:

- `quality`: tier, resolved resolution/samples/seed, defaults, bounds and `final_delivery_floor`.
- `runtime`: Baku version, expected version, `CYCLES`/`CPU` and `reopened_final_glb`.
- `input`: report-relative GLB path, path kind, byte count, SHA-256 before/after and `unchanged`.
- `hdri`: `null` or report-relative path, byte count, SHA-256 before/after, `unchanged`, `loaded`, and sanitized loaded-image metadata (`staged_file` only; no temporary absolute path).
- `reopen`: fresh-session import report and `inspect.js` evidence.
- `request`: normalized requested target, views, turntable, lens, DOF, focus, lighting, HDRI path, transparency, resolution, samples and seed.
- `target`, `framing_bounds`, `frame_center_m`, `frame_radius_m`, `camera_settings`, `lighting`, `world_settings`, `render_settings`, `culling` and `source_lights` from the independent capture.
- `asset_contract`: the `bk.glb.contract/1` raw contract.
- `output_paths`: report-relative PNG paths.
- `shots`: one record per shot with actual camera type/lens/sensor/matrix/direction/distance, framing bounds and projected NDC corners, DOF values, actual light types/energies/sizes/locations/beam directions, world nodes/environment image, render and color-management state, Baku render reply and PNG readback (`sha256`, `bytes`, dimensions, alpha/transparency, non-empty statistics and subject bounds).
- `checks`: named booleans including `fresh_glb_reopen`, `raw_glb_contract_verified`, `backface_culling_faithful`, `input_digest_bound`, `hdri_digest_bound`, `target_selection_bound`, `auto_framing_verified`, `camera_transform_verified`, `lens_applied`, `dof_policy_verified`, `dof_enabled`, `lighting_applied`, `world_verified`, `hdri_loaded`, `transparent_policy_verified`, `mode_quality_valid`, `renders_non_empty`, `outputs_published_and_read_back`, `source_unchanged` and `scene_restored`.
- `isolation`: fresh runtime/session, source read-only, digest before/after, inspection and fingerprint equality, cleanup report, fresh-output flags and fingerprint SHA-256.

### Direct `scripts/render.js` contract

Direct callers must create a fresh reset session, import the final GLB, create an empty `out_dir`, and pass `--root` covering both `glb`/`hdri` and `out_dir`:

```sh
ba --runtime-dir "$RT" --session studio session.reset --width 64 --height 64
ba --runtime-dir "$RT" --session studio script.run --path scripts/glb.js \
  --params '{"action":"import","path":"/abs/final.glb"}'
ba --runtime-dir "$RT" --session studio script.run --path scripts/render.js \
  --root "$WORK" \
  --params '{"action":"render","glb":"/abs/final.glb","out_dir":"/abs/out/review/renders","mode":"review","views":["front"],"resolution":512,"samples":8,"seed":20261219}'
```

The capture parameters are `action: "render"`, `glb`, `out_dir`, `mode`, and optional `views`, `turntable`, `target`, `lens_mm`, `dof_fstop`, `focus`, `lighting`, `hdri`, `transparent_background`, `resolution`, `samples`, `seed`. The script returns `bk.studio.render.capture/1`; Rust independently validates that capture before publishing evidence. The script never saves the scene; thrown errors roll back through Baku.

## Verification

`tests/render_studio.sh` uses real Baku `0.7.5` CPU and Python 3 stdlib only (no Node, no ImageMagick). With `BK_BA` set or `ba` on `PATH`:

```sh
BK_BA=/path/to/ba tests/render_studio.sh
KEEP=1 BK_BA=/path/to/ba tests/render_studio.sh
BK_BA=/path/to/ba BK=/path/to/bk tests/render_studio.sh   # also exercises wired CLI
```

The test builds a three-depth cube fixture (`near`, `mid`, `far`, each with a distinct opaque material), exports it through `scripts/glb.js`, and renders it in fresh isolated sessions. It also derives a translucent BLEND fixture and builds a pure-black silhouette fixture for transparent-background acceptance. It covers positive and negative cases for multi-view, focal length, lens/DOF bounds, DOF focus behavior, studio vs three-point lighting, HDRI loading and source hash preservation, transparent RGBA backgrounds including semi-transparent and black subjects, review/final quality floors, batch plus turntable output, explicit target framing, source-light muting and restoration, stale output protection, empty scenes, source tree/GLB/HDRI immutability, reopened scene restoration and optional CLI wiring.

Representative measured results at `192 px`, seed `1`:

- Multi-view `front`/`right`/`isometric` at 35 mm gave distinct images; mean pixel differences were `5.593`, `5.214` and `3.840`.
- Focal length `35 mm` vs `85 mm` auto-framed the same front view at distances `1.954 m` and `3.595 m`; mean pixel difference was `1.735`.
- DOF `f/0.5` focus `near` vs `far` gave focus distances `1.861 m` and `3.101 m`; blue-edge blur gradient was `5.501` (`near`, `f/0.5`), `9.665` (`far`, `f/0.5`) and `12.253` (`near`, `f/22`), confirming the sharp far edge and off-focus blur.
- Studio AREA lighting vs three-point SUN lighting changed the front image by mean `12.376`.
- Adding the synthetic 8x4 HDRI changed the front image by mean `115.108`; the source `.hdr` hash was unchanged.
- Transparent background produced RGBA color type 6 with transparent border pixels and an opaque subject. A chair-like BLEND fixture (`baseColorFactor` alpha `0.15`, `doubleSided: true`) at `128 px / 16 samples` passed with `3,030` semi-transparent subject pixels, `alpha_max = 151` and no opaque pixels. A pure-black opaque silhouette at `64 px / 4 samples` passed with `3,283` subject pixels, one unique color and zero luma. A fully transparent frame and an isolated alpha speck are rejected.
- Batch `front,right` plus 4-frame turntable produced six distinct images with equal orbit distances; review defaults (`512`/`8`) and final (`1024`/`16`) matched their evidence.

Rust checks with the CLI module wired (`mod studio;` plus the `studio` command): `cargo fmt --check` passed, `cargo clippy --locked --all-targets -- -D warnings` passed, and `cargo test --locked studio` passed all 16 studio tests (10 existing product/helper tests plus 6 renderer tests). The optional wrapper block passed `bk studio` review and final runs, verified `bk.studio.render/1` evidence and published readback, refused a repeat with exit `5`/`OUTPUT_EXISTS` without modifying files, rejected a final below its floor without creating output, and accepted translucent and pure-black transparent-background renders.

## Current limits

- Output is square PNG; batch and turntable are sequential and do not parallelize across frames. GPU rendering and `.exr` output are not supported.
- HDRI is merged only as the world background environment; it does not replace or participate in the three-point/studio light rig.
- The fixed product evidence API (`render_product`, `bk.studio/1`, material A/B and masks) is unchanged and documented separately in [studio.md](studio.md). General renders do not create the product material-comparison files.
- Raw GLB strictness matches the product capture: unsupported or mutated sources fail rather than being repaired.

### Simulation cache gate before rendering

`bk render` checks simulation readiness on a disposable `.blend` copy of the live scene
immediately before submitting `render.frame`. It invokes `sim.js` `gate` (`purpose: "render"`)
with the requested render device (`CPU`, `GPU` or `AUTO`) and applies the independent Rust
policy `src/sim_gate.rs`:

- **Stale caches always block** (`STALE_SIMULATION_CACHE`) on both CPU and GPU device requests
  and never produce or overwrite a render output file.
- **Unbaked simulations block final render** (`UNBAKED_SIMULATION`) for `CPU` and `GPU`
  device requests; remediation reports both supported paths (`bk sim bake` to bake, or an
  explicit CPU live-simulation preview via `bk sim` `gate` with `purpose: "preview"`,
  `device: "CPU"`, `allow_live_cpu: true`).
- Scenes without simulation objects are unaffected.

Platform note: GPU-device gate behavior is verified by passing `device: "GPU"` through the
policy and CLI gate paths on a GPU-less Linux CPU environment; physical GPU hardware
rendering is not claimed.
