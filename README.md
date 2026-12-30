# <img src="docs/baku-kit.svg" width="40" height="40" align="absmiddle" alt=""> Baku Kit

Baku Kit is a Rust CLI (`bk`) for building and refining editable 3D assets with [Baku](https://github.com/anomalyco/baku), a headless Blender runtime. It generates and edits procedural 3D assets, authors PBR materials, UV layouts and surface maps, validates scenes, renders review and final images, publishes delivery packages, and keeps branchable history. Modeling scripts and a prebuilt viewer are embedded so you don't need Node.js to install or use it.

**Tested on Linux x64 with Baku 0.7.5 and CPU Cycles.** Animation workflows include mechanical assemblies and single-armature characters with named clips. GPU tests cover simulation gate decisions only, not hardware rendering.

## Highlights

- Build chairs, parametric geometry, pattern arrays, part copies and local library components.
- [Animate hinges and sliding rails](docs/modeling.md#mechanical-motion), scrub the viewer timeline and export the assembly as one GLB clip.
- Build [mirrored rigs and controls](docs/rigging.md), [audit skin weights](docs/skinning.md), save [body poses and facial keys](docs/poses-facial.md), and [edit and retarget walks](docs/clips.md). Use reference video to mark poses and times for hand-keying; there is no automatic motion extraction.
- [Bake rigid bodies, soft bodies and cloth](docs/simulation.md), reopen the scene and replay the caches. `bk render` and `bk deliver` block unbaked or stale simulations.
- Inspect, select, edit, pick, preview and compare base-mesh and GLB assets.
- Author PBR materials, procedural patterns and wear effects, UV seam/unwrap/pack layouts, and read-only scene validation or isolated repair previews.
- Capture deterministic CPU Cycles studio renders, multi-view batches, turntables, lens/DOF and controlled lighting.
- Publish `mobile`, `web`, `game`, `print`, `film` and `product` delivery packages from a live session or a committed snapshot, with internal checks bound to the frozen source and exported files.
- Bake base-color, tangent-space normal and static self-occluded AO maps with `bk bake`.
- Derive game LOD1 and collision GLBs, and make independent asset copies with PNG recompression, material merging or coordinate conversion.
- Keep branchable history, capture out-of-band changes with `bk sync`, generate scripts from supported history with `bk codegen`, and run trusted scripts with `bk run`.

## Prerequisites

- **Baku 0.7.5:** Follow [docs/runtime.md](docs/runtime.md) to install and verify the Linux x64 runtime. Put `ba` on `PATH` or set `BK_BA` to its executable path. The headless runtime also passed a CPU smoke test on macOS ARM64. GPU rendering was not tested.
- **Rust toolchain with Cargo:** needed to build and install `bk`.
- The quick start uses `jq`. The optional viewer requires WebGL 2.
- On Linux without a GPU, `bk edit remesh` requires `libvulkan1` and `mesa-vulkan-drivers` for Mesa software Vulkan. Other commands, CPU rendering and baking do not require a Vulkan device.

## Install

```sh
# After setting up Baku 0.7.5 as described in docs/runtime.md:
cargo install --locked --path .
export PATH="$HOME/.cargo/bin:$PATH"
# Also put the directory containing Baku's ba on PATH, or set BK_BA=/path/to/ba.
export PATH="$HOME/.local/bin:$PATH"
bk doctor
```

`bk doctor` should report `version: 0.7.5 (expected 0.7.5, verified=true, matches=true)` and `release_gate: {"required":"0.7.5","satisfied":true}`. On a GPU-less machine it also reports that GPU rendering, EEVEE, and Workbench are missing; CPU Cycles is the tested render path.

## Quick start

```sh
export BK_HOME="$(mktemp -d "${TMPDIR:-/tmp}/bk-quickstart.XXXXXX")"
export BK_OUT="$(mktemp -d "${TMPDIR:-/tmp}/bk-quickstart-out.XXXXXX")"
export BK_PKG="$(mktemp -d "${TMPDIR:-/tmp}/bk-quickstart-pkg.XXXXXX")"
bk --session demo session reset
bk --session demo chair --seat-width 0.44
bk --session demo backrest 24
bk --json --session demo inspect | jq '{complete: .data.complete, dimensions: .data.dimensions, parts: (.data.parts | length)}'
bk --session demo session save "$BK_OUT/chair.blend"
bk --session demo export "$BK_OUT/chair.glb"
bk studio "$BK_OUT/chair.glb" --out "$BK_OUT/shots" --views front,isometric
bk --session demo deliver "$BK_PKG/web-package" --profile web
bk --session demo session close
```

The inspected scene reports `complete: true`, 12 parts, and dimensions measuring about `0.44` m wide, `0.607` m deep, and `0.769` m tall. `session save` writes a durable `.blend` file; `export` writes a GLB, `studio` writes review PNGs and `render.json` under `shots/review/`, and `deliver` publishes a checked web GLB package to a new directory named `web-package`. `bk deliver` and `bk bake` need a live session or a committed branch/revision; outputs must be fresh and must not overlap the source, dependencies or `BK_HOME`.

## Try a character clip

From the repository root, use a fresh session and a new package path. The [example scene](examples/synthetic-character.js) includes a skinned character, facial shape keys, a gaze target and two clips, `Walk` and `Wave`.

```sh
bk --session walk session reset
bk --session walk run examples/synthetic-character.js
bk --session walk clip inspect
bk --session walk session save walk.blend
bk --session walk export character.glb
bk --session walk anim-deliver walk-package --clips Walk --sequence-frames 4
bk --session walk session close
```

`Walk` spans one second (25 frames at 24 fps). `character.glb` contains both clips. The [animation package](docs/delivery.md#animation-packages) contains just `Walk` in `web/clips.glb`, four CPU preview frames, a baked scene and `manifest.json`. Keep `walk.blend` for editable controls. Use the [paired viewer](docs/review.md#compare-two-motion-clips) or [offline report](docs/clip-report.md) to compare two exports.

## Surface baking and asset copies

```sh
# From an open session (or pass --session NAME), replace PART_ID and UV_LAYER using bk inspect and bk uv report.
bk bake "$BK_PKG/bake-basecolor" --params \
  '{"op":"basecolor","part":"PART_ID","target_uv":"UV_LAYER"}'
# Supply an extension-free GLB with an embedded 8-bit PNG. The quick-start chair uses extensions.
bk asset-copy source.glb --out "$BK_PKG/smaller.glb" \
  --params '{"kind":"repack_png"}'
```

`bk bake` writes `freeze/`, `<op>.png` and `bake.json` for `basecolor`, `normal` or `ao`; `output` is forbidden in its params. `bk asset-copy` writes only a new `.glb` (for `repack_png` or `merge_materials`) or a geometry-only `.json` (for `convert_basis`) and never changes its parent; `repack_png` skips without publishing when no supported PNG shrinks. See [docs/basecolor.md](docs/basecolor.md), [docs/normal.md](docs/normal.md), [docs/ao.md](docs/ao.md) and [docs/optimize.md](docs/optimize.md).

## Safety and limitations

- **Trusted execution:** `bk run` executes trusted code and records a non-replayable `script` revision. `bk script` and direct `ba` edits bypass history, and change detection is not exhaustive, so inspect the scene and run `bk sync` after out-of-band changes.
- **Code generation:** `bk codegen` replays a [subset of recorded operations](docs/codegen.md#supported-operations), including simple materials, mechanical tracks, rig templates, rest edits, bone keys and explicit gaze keys on generated targets. It skips unsupported steps and their dependents. It cannot reconstruct imported or scripted characters, including the example above. Check `report.status` and `report.omitted` before replaying a generated `.js` file. Hand edits never flow back into history.
- **Internal paths:** Output and `bk run` script paths cannot target Baku Kit internal state; rejected paths fail with `RESERVED_PATH`. See [docs/codegen.md](docs/codegen.md) and [docs/modeling.md](docs/modeling.md).
- **Modeling and exchange:** Modeling uses base-mesh data and guards per action; a scene holds at most one generated chair. History belongs to the named session. `bk export` handles static models, mechanical motion or [character clips](docs/phase4-contracts.md) with skeleton, skin and morph animation. Reimport a Baku Kit clip into an empty metre scene. Use `bk anim-deliver` for animation packages. The `web` and `mobile` profiles of `bk deliver` check raw vertex bounds and can reject deformed characters.
- **Delivery:** `bk deliver` publishes only to a new directory and refuses existing paths, symlinks and protected overlaps. Default delivery includes print single-shell rules; explicit profiles narrow outputs and checks. Print wall thickness and game collision are sampled checks, collision output is a simplified static triangle-mesh candidate, and product capture requires one visible opaque mesh. Delivery accepts no external check reports and does not run material/UV/bake authoring. History snapshots with relative external paths fail `DEPENDENCY_BASE_UNAVAILABLE`; linked libraries and external caches are rejected. See [docs/delivery.md](docs/delivery.md).
- **Baking and rendering:** CPU Cycles is the tested path. Base-color baking requires a static target without modifiers or shape keys; AO requires a flat-shaded static target; normal baking adds a flat-shaded high source and rejects smooth/sharp/custom normals. Modifiers, shape keys, transparent/glass/complex shaders and high-to-low AO are outside the current bake contracts. General `bk studio` renders output square PNG; product delivery uses a fixed opaque-only capture. See [docs/render.md](docs/render.md), [docs/studio.md](docs/studio.md), [docs/uv.md](docs/uv.md) and [docs/material.md](docs/material.md).
- **Optimization and copies:** `bk deliver --profile game` derives LOD1 and collision or blocks on `NO_REDUCTION`. `bk asset-copy` requires embedded, extension-free GLBs; PNG repacking supports only 8-bit non-interlaced PNGs and replaces only when strictly smaller; material merging skips named or unequal materials; coordinate conversion emits geometry-only JSON and rejects reflections. See [docs/optimize.md](docs/optimize.md).

## Documentation

- [docs/modeling.md](docs/modeling.md): sessions, chair and edit workflows, history, branches, recovery, native scripts, limitations.
- [docs/geometry.md](docs/geometry.md), [docs/pattern.md](docs/pattern.md), [docs/parts.md](docs/parts.md): parametric geometry, pattern arrays/scatter, part operations and local components.
- [docs/mesh.md](docs/mesh.md), [docs/picking.md](docs/picking.md): mesh selection and editing, saved selections, previews, state-bound picking, exact-selection limits.
- [docs/material.md](docs/material.md): PBR materials, textures, presets, procedural patterns/effects, copy-on-write and limits.
- [docs/uv.md](docs/uv.md): seam marking, unwrap, packing, texel density and overlap reports.
- [docs/validation.md](docs/validation.md): read-only scene validation, isolated repair previews and print wall-thickness measurement.
- [docs/codegen.md](docs/codegen.md): code-generation boundary, native gaps, labels, imports, override units, hand-edit protection, trusted `bk run` history.
- [docs/runtime.md](docs/runtime.md): Baku 0.7.5 setup, measured headless behavior, CPU previews, runtime constraints.
- [docs/review.md](docs/review.md), [docs/render.md](docs/render.md), [docs/studio.md](docs/studio.md): side-reference review, live viewer, general studio renders and the fixed product capture.
- [docs/delivery.md](docs/delivery.md): delivery profiles, freeze/dependencies, package layout, checks and publication gates.
- [docs/basecolor.md](docs/basecolor.md), [docs/normal.md](docs/normal.md), [docs/ao.md](docs/ao.md): CPU Cycles base-color, tangent-space normal and self-occluded AO baking.
- [docs/optimize.md](docs/optimize.md): game LOD/collision optimization and independent asset copies.
- [skills/baku-kit/SKILL.md](skills/baku-kit/SKILL.md): shell-agent workflow.
- [ROADMAP.md](ROADMAP.md): phase acceptance criteria.

## License

Baku Kit is licensed under the [MIT + NO CLAUDE License (MITNC-1.0)](LICENSE). Bundled third-party code and fonts retain their [original licenses](viewer/licenses/).
