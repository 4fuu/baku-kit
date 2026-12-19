# Baku Kit

Baku Kit is a Rust CLI (`bk`) for building and refining editable 3D assets with [Baku](https://github.com/anomalyco/baku), a headless Blender runtime. It generates and edits procedural 3D assets, manages branchable history, and embeds its modeling scripts and a prebuilt viewer so you don't need Node.js to install or use it.

**Status: Phase 1 chair workflow verified on Linux x64. Phase 2 commands are implemented and documented; Phase 2 milestone acceptance is pending.** The CLI uses the pinned Baku 0.7.5 runtime. See the [roadmap](ROADMAP.md) for acceptance criteria.

## Highlights

- Build chairs, parametric geometry, pattern arrays, part copies and local library components.
- Inspect, select, edit, pick, preview and compare base-mesh and GLB assets.
- Keep branchable history, capture out-of-band changes with `bk sync`, generate scripts from supported history with `bk codegen`, and run trusted scripts with `bk run`.

## Prerequisites

- **Baku 0.7.5:** Follow [docs/runtime.md](docs/runtime.md) to install and verify the Linux x64 runtime. Put `ba` on `PATH` or set `BK_BA` to its executable path. The headless runtime also passed a CPU smoke test on macOS ARM64. GPU rendering was not tested.
- **Rust toolchain with Cargo:** needed to build and install `bk`.
- The quick start uses `jq`. The optional viewer requires WebGL 2.
- On Linux without a GPU, `bk edit remesh` requires `libvulkan1` and `mesa-vulkan-drivers` for Mesa software Vulkan. Other commands and CPU rendering do not require a Vulkan device.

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

## Safety and limitations

- **Trusted execution:** `bk run` executes trusted code and records a non-replayable `script` revision. `bk script` and direct `ba` edits bypass history, and change detection is not exhaustive, so inspect the scene and run `bk sync` after out-of-band changes.
- **Code generation:** `bk codegen` emits only supported recorded history, writes only to a new or regular `.js` file, rejects final symlinks even with `--force`, and never reverse-synchronizes hand edits. Native gaps, imports, untrusted labels and unsupported operations are omitted; see [docs/codegen.md](docs/codegen.md).
- **Internal paths:** Output and `bk run` script paths cannot target Baku Kit internal state; rejected paths fail with `RESERVED_PATH`. See [docs/codegen.md](docs/codegen.md) and [docs/modeling.md](docs/modeling.md).
- **Scope:** Modeling uses base-mesh data and guards per action; a scene holds at most one generated chair. `bk export` covers static `MESH` and `EMPTY` objects only. History is stored per named session, not in `.blend` files, and GPU rendering was not tested.

## Documentation

- [docs/modeling.md](docs/modeling.md): sessions, chair and edit workflows, history, branches, recovery, native scripts, limitations.
- [docs/geometry.md](docs/geometry.md), [docs/pattern.md](docs/pattern.md), [docs/parts.md](docs/parts.md): parametric geometry, pattern arrays and scatter, part operations and local components.
- [docs/mesh.md](docs/mesh.md), [docs/picking.md](docs/picking.md): mesh selection and editing, saved selections, previews, state-bound picking, exact-selection limits.
- [docs/codegen.md](docs/codegen.md): code-generation boundary, native gaps, labels, imports, override units, hand-edit protection, trusted `bk run` history.
- [docs/runtime.md](docs/runtime.md): Baku 0.7.5 setup, measured headless behavior, CPU previews, runtime constraints.
- [docs/review.md](docs/review.md): side-reference review, width comparison, live viewer.
- [skills/baku-kit/SKILL.md](skills/baku-kit/SKILL.md): shell-agent workflow.
- [ROADMAP.md](ROADMAP.md): phase acceptance criteria.
