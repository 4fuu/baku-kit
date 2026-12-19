---
name: baku-kit
description: "Builds, edits, patterns, compares, previews, exports, and generates scripts for editable 3D assets with the Baku Kit bk CLI and Baku runtime. Use for chairs, parametric geometry, radial/path/scatter arrays, part operations and library components, mesh selection and editing, picking, GLB import/export, recipe code generation, trusted script runs, or live viewer review from a shell."
---

# Baku Kit

Use `bk` from a shell to build and refine editable 3D assets. You plan the work, judge previews and decide what to change. Run `bk --help` and `bk <command> --help` first; the installed CLI is the source of truth. Focused contracts live in `docs/modeling.md`, `docs/codegen.md`, `docs/mesh.md`, `docs/parts.md`, `docs/pattern.md`, and `docs/picking.md`.

## Start from the brief

1. Check the brief and any supplied files first. If the user wants to start from scratch, begin immediately.
2. If the source is unclear, ask once whether the user has relevant models, textures or animations. These can come from external AI tools the user chooses independently. Baku Kit does not call external AI providers, manage their credentials, run an internal agent loop or require MCP.
3. Import available `.glb` files with `bk import PATH --labels '{"<id-or-name>":"Label"}'` and set or change labels with `bk label '{"<id-or-name>":"Label"}'` by part ID or object name. Check scale, texture channels, skeleton compatibility and frame rate as applicable, and fill only the gaps.
4. If no assets are available, build the geometry, procedural materials or painted textures, rig and keyframes needed for the brief.
5. For an animation brief with only text or still images, include a short request for a reference video in the same optional asset question. Explain that a clip shows timing, pauses and weight shifts that a still image cannot. The user can share an existing clip or generate one with a tool of their choice; if they have none, hand-key the motion from the brief.

## Sessions, inspection, and errors

- Run `bk doctor` first to verify the Baku 0.7.5 runtime, devices, disk space and capabilities. Headless CPU rendering was tested on Linux x64 and macOS ARM64 without a desktop or MCP server; check GPU availability separately.
- Use named sessions so separate shells reconnect to the same live scene (`--session NAME`, or `bk session use NAME`). Only `session open` and `session reset` start sessions. `session save PATH` writes a durable `.blend`; snapshots and background jobs are temporary. Output paths and `bk run` scripts must stay outside Baku Kit internal state (`$BK_HOME` scenes, runtime, locks, session) or fail with `RESERVED_PATH`.
- `bk snapshot save|diff|restore` guards risky edits. After a snapshot restore or other out-of-band change, inspect the scene and run `bk sync` when history is stale.
- Use `bk --json` and read returned paths instead of printing mesh buffers. Exit codes: 0 ok, 1 failure, 2 usage, 3 not found, 5 state or conflict, 6 post step failed after commit, 7 timeout or uncertain write. On exit 6 the edit committed; retry only the post step. On exit 7 do not replay: check `bk history` and `bk inspect`, confirm the session is idle, and reconcile a pending request with `bk sync --reconcile REQUEST_ID`.
- `bk inspect` reports evaluated geometry, dimensions in metres, parent IDs, geometry fingerprints and issue samples. Require `complete: true` and empty `duplicate_ids` before relying on bounds.

## Generate and edit parts

- `bk chair` generates `BK_Chair` from parameters; `bk backrest ANGLE` changes only its hinge. `bk chair --rebuild-as NAME` creates a branch from recorded chair and backrest parameters without copying freeform edits.
- `bk geometry`, `bk pattern`, and `bk parts` create and manipulate parametric parts, arrays/scatter copies, part copies/splits/merges/replacements and local library components. `bk parts library list` is read-only; other successful writes publish history revisions.
- Use `bk select TARGET --selection JSON` (read-only) and `bk edit ACTION TARGET OPTIONS` for base-mesh work. Get exact IDs from `bk inspect`, preview selections first, and inspect after each edit. Selection and edits use base-mesh data, not evaluated modifiers; action-specific guards are in `docs/mesh.md`.
- On GPU-less Linux, `bk edit remesh` needs `libvulkan1` and `mesa-vulkan-drivers` for Mesa software Vulkan.
- `bk picking preview|pick|box|selection` is read-only and binds picks to the latest successful preview state per session. Re-run `preview` after camera, geometry, branch, undo or recovery changes; stale states fail with `STALE_PICK`, and section previews are not pickable.

## History, codegen, and trusted runs

- `bk history` reports the branch, head, sequence, pending requests and ancestry. `bk undo`, `bk branch`, `bk switch` move between revisions and branches; pass `--expect-sequence N` to reject stale writes.
- `bk codegen VARIANT --out PATH [--force]` resolves committed history read-only. It emits only supported recorded operations; native gaps take precedence over the whitelist, imports and unsupported kinds are omitted with taint, and unproven labels are skipped. A pure-import or empty history writes no file. `--out` must be a new or regular `.js` file, final symlinks fail even with `--force`, and existing files need `--force`. Hand edits are never reverse-synchronized.
- `bk run FILE [--set name=value]...` executes an existing regular script outside those internal paths, with the file directory as root and one-run params overrides. Success records a non-replayable `script` revision; a thrown script rolls back and publishes none; uncertain writes leave a pending request. Generated scripts enforce parameter kinds and units; handwritten scripts are arbitrary trusted code with no parameter contract.
- `bk script` and direct `ba` calls bypass history. After out-of-band changes run `bk inspect` and `bk sync`; change detection is not exhaustive, so do not rely on `UNTRACKED_CHANGES` alone.

## Preview, review, and export

- `bk preview --view ...` renders fixed-camera views and a contact sheet; `bk compare` compares branches, revisions, snapshots or a reference image under one locked camera and framing.
- `bk viewer --port 7400` serves the loopback viewer; forward the port in a sandbox. Refresh follows published edits. If an edit committed but preview failed, use `bk viewer --refresh` instead of repeating the edit.
- `bk render --path PATH` needs a scene camera and uses CPU Cycles by default. For background jobs, check `bk job status|wait`; an accepted job is not complete and jobs do not survive session shutdown.
- `bk export PATH` exports only the active scene's static `MESH` and non-instanced `EMPTY` hierarchy in metres; unsupported object types fail before output. Reopen or reimport to verify dimensions, identity and lost materials.

## Example

Use fresh session names and close each session when finished.

```sh
bk --session chair session reset
bk --session chair chair --seat-width 0.44
bk --session chair backrest 20
bk --session chair select baku-kit/chair/v1/object/seat.cushion
bk --session chair edit transform baku-kit/chair/v1/object/seat.cushion '{"translate":[0,0,0.02]}'
bk --session chair inspect
bk --session chair history
bk --session chair export chair.glb
```
