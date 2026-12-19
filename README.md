# Baku Kit

Baku Kit is a Rust CLI (`bk`) for building and refining editable 3D assets with [Baku](https://github.com/anomalyco/baku), a headless Blender runtime. You can generate a chair, edit individual parts and compare variants against a reference image or each other. The CLI embeds the modeling scripts and a prebuilt TypeScript and Three.js viewer. You don't need Node.js to install or use it.

**Status: early Phase 1 implementation.** The CLI and workflow below work with the pinned Baku 0.7.5 runtime. Features planned for later phases, including code generation, are tracked in [ROADMAP.md](ROADMAP.md) and are not part of this CLI yet.

## What you can do now

- Run named Baku sessions, temporary snapshots, Psychoscript, CPU Cycles renders, and background jobs.
- Generate the `BK_Chair` asset from parameters, change its backrest angle, inspect part IDs and dimensions in meters, and preview selections by part, region, normal, edge angle, or connectivity.
- Edit mesh parts with transform, bevel, extrude, mirror, and boolean operations, then exchange static parts through GLB import/export and labels.
- Keep every successful modeling edit as a branchable revision, keep variants on branches and switch between them, guard writes with `--expect-sequence`, and preserve native or freeform changes with `bk sync`.

## Prerequisites

- **Baku 0.7.5:** Follow [docs/runtime.md](docs/runtime.md) to install and verify the Linux x64 runtime. Put `ba` on `PATH` or set `BK_BA` to its executable path. The headless runtime also passed a CPU smoke test on macOS ARM64. GPU rendering was not tested.
- **Rust toolchain with Cargo:** needed to build and install `bk`.
- The quick start uses `jq` to summarize JSON. The optional browser viewer requires WebGL 2.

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

## Documentation

- [docs/modeling.md](docs/modeling.md) covers the current Rust CLI modeling workflow in detail: chair generation, selection and edit syntax, GLB labels and exchange, branch history, recovery, native script recipes for units, origins, parenting, and transforms, and current limitations.
- [docs/runtime.md](docs/runtime.md) covers installing and verifying Baku 0.7.5, measured headless behavior, CPU preview checks, and runtime constraints.
- [Review a chair](docs/review.md) shows how to match a side reference, compare two seat widths and watch edits with `bk viewer`.
- [Baku Kit skill](skills/baku-kit/SKILL.md) guides a shell-capable agent through the workflow.
- [ROADMAP.md](ROADMAP.md) lists planned phases and acceptance criteria beyond the current implementation.

## Current limitations

- This is a Phase 1 subset. It includes one chair generator and base-mesh edits on parts with unique string `bk_id` values. It does not generate replayable scripts yet.
- Native scripts, snapshot restores, and direct Baku calls bypass history. `bk sync` records the resulting live scene as a non-replayable revision (`recorded: false`). Baku Kit history is stored per named session under `BK_HOME/scenes/<session>` and is not stored inside saved `.blend` files.
- Selection and editing use base-mesh geometry, and several edits have explicit guards (for example, bevel requires a uniform, unsheared transform, mirror rejects meshes carrying data it cannot rebuild, and booleans act on whole parts). See [docs/modeling.md](docs/modeling.md#current-limitations) for the full list.
- `bk export` handles static `MESH` and `EMPTY` objects in the active scene; procedural shader graphs and unsupported object types do not pass through GLB unchanged. `bk import` expects `.glb`.
- `bk render` renders Cycles on CPU by default and requires a scene camera; GPU engines were not tested. Runtime details and fallbacks are in [docs/runtime.md](docs/runtime.md).
