# Baku Kit

Baku Kit is a Rust CLI (`bk`) for building and refining editable 3D assets with [Baku](https://github.com/anomalyco/baku), a headless Blender runtime. You can generate a chair or parametric geometry, build radial, path and surface-scatter patterns, edit mesh parts, manage part copies and a local component library, preview and pick geometry, compare variants, export GLB, and generate readable scripts from supported history. The CLI embeds the modeling scripts and a prebuilt TypeScript and Three.js viewer. You don't need Node.js to install or use it.

**Status: Phase 1 chair workflow verified on Linux x64. The Phase 2 command surface documented here (geometry, pattern, parts, expanded mesh editing, picking, code generation and trusted script runs) was verified against the Phase 2 transaction merge with Baku 0.7.5; Phase 2 milestone acceptance is still pending.** The CLI uses the pinned Baku 0.7.5 runtime. See the [roadmap](ROADMAP.md) for acceptance criteria.

## What you can do now

- Run named Baku sessions, temporary snapshots, Psychoscript, CPU Cycles renders, and background jobs.
- Generate `BK_Chair` from parameters, change its backrest angle, add parametric geometry (`revolve`, `rounded_box`, `extrude`, `sweep`, `loft`, `curve_mesh`), and build radial, path, or seeded surface-scatter pattern arrays.
- Inspect part IDs and dimensions in meters, preview selections by part, region, normal, edge angle, connectivity, material, boundary, curvature, length, area, edge ring, selection algebra, or saved selection, and preview/pick visible geometry with state-bound picking.
- Edit base-mesh parts with transform, bevel, extrude, mirror, boolean, inset, subdivide, smooth, weld, deformers, conform, bridge, loop cut, remesh, and sculpt; duplicate, instance, split, merge, replace, or build local library components; and exchange static parts through GLB import/export and labels.
- Keep successful modeling edits as branchable revisions, guard writes with `--expect-sequence`, capture native changes with `bk sync`, generate a standalone Psychoscript with `bk codegen` from supported committed history, and execute trusted scripts with `bk run` as non-replayable history revisions.

## Prerequisites

- **Baku 0.7.5:** Follow [docs/runtime.md](docs/runtime.md) to install and verify the Linux x64 runtime. Put `ba` on `PATH` or set `BK_BA` to its executable path. The headless runtime also passed a CPU smoke test on macOS ARM64. GPU rendering was not tested.
- **Rust toolchain with Cargo:** needed to build and install `bk`.
- The quick start uses `jq` to summarize JSON. The optional browser viewer requires WebGL 2.
- On Linux without a GPU, voxel `bk edit remesh` (`mesh.remesh`) additionally requires `libvulkan1` and `mesa-vulkan-drivers` for Mesa software Vulkan. CPU rendering and other commands do not require a Vulkan device.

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
bk --session demo session reset
bk --session demo chair --seat-width 0.44
bk --session demo backrest 24
bk --json --session demo inspect | jq '{complete: .data.complete, dimensions: .data.dimensions, parts: (.data.parts | length)}'
bk --session demo session save "$BK_HOME/chair.blend"
bk --session demo session close
```

The inspected scene reports `complete: true`, 12 parts, and dimensions measuring about `0.44` m wide, `0.607` m deep, and `0.769` m tall. `session save` writes a durable `.blend` file at `$BK_HOME/chair.blend`.

To generate and run a standalone script from supported recorded history:

```sh
bk --session recipe session reset
bk --session recipe geometry rounded_box box '{"size":[0.2,0.2,0.2]}'
bk --session recipe branch feature
bk --session recipe codegen feature --out box.js
bk --session target session reset
bk --session target run box.js --set 'box_size=[0.3,0.3,0.3]'
bk --json --session target inspect | jq '.data.dimensions'
```

The target reports dimensions `[0.3, 0.3, 0.3]`, and its `bk history` records one `script` revision with `recorded: false`. The generated `box.js` file is unchanged by `--set`. `bk codegen --out` accepts only a new or existing regular `.js` file: non-`.js` paths, directories, other non-regular files, and final symlinks fail with `INVALID_PATH` even with `--force`, and existing `.js` files are protected by `OUTPUT_EXISTS` unless `--force` replaces them atomically. Output paths used by `bk` (`session save`, `export`, `render --path`, picking `out_dir`, `codegen --out`) and `bk run` scripts resolving inside `$BK_HOME/scenes`, `$BK_HOME/runtime`, `$BK_HOME/locks`, or `$BK_HOME/session` fail with `RESERVED_PATH`.

## Documentation

- [docs/modeling.md](docs/modeling.md) covers sessions, the chair and edit workflows, history, branches, recovery, native scripts, and current limitations.
- [docs/geometry.md](docs/geometry.md), [docs/pattern.md](docs/pattern.md), and [docs/parts.md](docs/parts.md) cover parametric geometry, pattern arrays/scatter, part operations and the local component library.
- [docs/mesh.md](docs/mesh.md) and [docs/picking.md](docs/picking.md) cover mesh selection/editing, saved selections, remesh/sculpt requirements, preview passes, state-bound picking and exact selection limits.
- [docs/codegen.md](docs/codegen.md) covers the supported code-generation boundary, pure imports and unsupported operations, hand-edit protection, and trusted `bk run` history.
- [docs/runtime.md](docs/runtime.md) covers installing and verifying Baku 0.7.5, measured headless behavior, CPU preview checks, and runtime constraints.
- [Review a chair](docs/review.md) shows how to match a side reference, compare two seat widths and watch edits with `bk viewer`.
- [Baku Kit skill](skills/baku-kit/SKILL.md) guides a shell-capable agent through the workflow.
- [ROADMAP.md](ROADMAP.md) lists planned phases and acceptance criteria beyond the current implementation.

## Current limitations

- **Code generation boundary:** `bk codegen` emits only recorded `chair`, `backrest`, the six `geometry` operations, `label`, and the `transform`, `bevel`, `extrude`, `mirror`, and `boolean` edit actions. It never synthesizes `import` contents; a pure import produces no script. `pattern`, `parts`, `sync`, `script` (`bk run`), additional mesh actions and other unsupported revisions are omitted and taint existing parts so dependent edits are not replayed. `complete: true` requires proven empty-start evidence and no omissions. `--out` requires a new or regular `.js` file and rejects final symlinks even with `--force`; see [docs/codegen.md](docs/codegen.md).
- **Trusted runs and scripts:** `bk run` requires an existing regular script file outside `$BK_HOME/scenes`, `$BK_HOME/runtime`, `$BK_HOME/locks`, and `$BK_HOME/session`, then executes it as one non-replayable `script` revision (`recorded: false`, native gap) that codegen cannot regenerate. `bk script` and direct `ba` calls bypass history until `bk sync` captures a non-replayable sync revision. Uncertain writes leave pending requests that block modeling and codegen until `bk sync --reconcile REQUEST_ID`. Hand edits to generated scripts are preserved in the file and never reverse-sync to history.
- **Modeling scope:** One chair generator, base-mesh edits and selection on parts with unique string `bk_id` values; a scene holds at most one generated chair. Parts, pattern and mesh operations have action-specific guards (for example sheared transforms, unsupported mesh data, whole-part booleans, and base-mesh selection); see [docs/parts.md](docs/parts.md), [docs/pattern.md](docs/pattern.md), and [docs/mesh.md](docs/mesh.md).
- **Picking:** `bk picking` is read-only for scene and history and tracks the latest successful preview state per named session. Stale or mismatched states fail with `STALE_PICK`; section states are not pickable; see [docs/picking.md](docs/picking.md).
- **History and sessions:** History is stored per named session under `BK_HOME/scenes/<session>` and is not stored inside saved `.blend` files. Snapshots and background jobs do not survive session shutdown. Native scripts, snapshot restores, and direct Baku calls require `bk sync`; see [docs/modeling.md](docs/modeling.md#safe-recovery).
- **GLB and rendering:** `bk export` handles static `MESH` and `EMPTY` objects in the active scene; procedural shader graphs and unsupported object types do not pass through GLB unchanged. `bk import` expects `.glb`. `bk render` renders Cycles on CPU by default and requires a scene camera; GPU engines were not tested. Runtime details and fallbacks are in [docs/runtime.md](docs/runtime.md).
