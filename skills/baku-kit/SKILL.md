---
name: baku-kit
description: "Builds, edits, patterns, compares, previews, and exports editable 3D assets with the Baku Kit bk CLI and Baku runtime. Use for creating or iterating on 3D models, chairs, parametric geometry, radial/path/scatter arrays, part operations and local components, mesh editing, selections, picking, GLB import/export, recipe code generation, trusted script runs, or live viewer review from any shell."
---

# Baku Kit

Use `bk` from a shell to build and refine editable 3D assets. You plan the work, judge previews and decide what to change. Run `bk --help` and `bk <command> --help` first; the installed CLI is the source of truth.

## Start from the brief

1. Check the brief and any supplied files first. If the user wants to start from scratch, begin immediately.
2. If the source is unclear, ask once whether the user has relevant models, textures or animations. These can come from external AI tools the user chooses independently. Baku Kit does not call external AI providers, manage their credentials, run an internal agent loop or require MCP.
3. Import available `.glb` files with `bk import PATH --labels '{"<id-or-name>":"Label"}'` and set or change labels with `bk label '{"<id-or-name>":"Label"}'` by part ID or object name. Check scale, texture channels, skeleton compatibility and frame rate as applicable, and fill only the gaps.
4. If no assets are available, build the geometry, procedural materials or painted textures, rig and keyframes needed for the brief.
5. For an animation brief with only text or still images, include a short request for a reference video in the same optional asset question. Explain that a clip shows timing, pauses and weight shifts that a still image cannot. The user can share an existing clip or generate one with a tool of their choice; if they have none, hand-key the motion from the brief.

## Sessions, inspection, and errors

- Run `bk doctor` first to check the executable, pinned Baku version (0.7.5), devices, disk space and missing capabilities. Headless CPU rendering was tested on Linux x64 and macOS ARM64 without a desktop or MCP server. Check GPU availability separately.
- Use named sessions so separate shell calls reconnect to the same live scene (`--session NAME`, or `bk session use NAME`). `bk session list`, `bk session info`, `bk session open PATH`, `bk session reset`, `bk session save PATH` and `bk session close` manage sessions. By default only `session open` and `session reset` start sessions. `bk snapshot save --name NAME` creates a temporary snapshot that disappears on `session close`; `bk session save PATH` writes a durable `.blend`. Output paths for `session save`, `export`, `render --path`, picking `out_dir` and `codegen --out` must resolve outside `$BK_HOME/scenes`, `$BK_HOME/runtime`, `$BK_HOME/locks` and `$BK_HOME/session` or fail with `RESERVED_PATH` (exit 2).
- Snapshot before destructive edits, check changes with `bk snapshot diff`, and restore with `bk snapshot restore --name NAME` or `--steps -1` when needed. After a snapshot restore, inspect the scene and run `bk sync` if the live scene differs from the recorded revision.
- Prefer `bk --json` and read returned file paths instead of printing mesh buffers. On failure read `error.code`, `error.message` and `error.fix_hint`. Exit codes are 0 ok, 1 failure, 2 usage, 3 not found, 5 state or conflict, 6 post step failed after commit, and 7 timeout or uncertain write.
- On exit 6 the edit committed; retry only the failed post step. On exit 7, `error.uncertain: true` or `commit.state: "uncertain"`, the write may already be applied: do not replay it. Run `bk inspect` and `bk history`; if a pending request remains, confirm the live scene is idle and run `bk sync --reconcile REQUEST_ID` to preserve it. Modeling commands and `bk codegen` stay blocked until that request is reconciled.
- `bk inspect` reports evaluated geometry sorted by part name: part IDs, parents, bounds and dimensions in metres, triangle counts, geometry fingerprints, and issue samples (`suspect_normals`, `degenerate_faces`, `non_manifold_edges`). Require `complete: true` for full bounds and check that `duplicate_ids` is empty.

## Generate and edit parts

- `bk chair --seat-width 0.34..0.62` also accepts `--seat-height` (0.36..0.56), `--backrest-angle` (0..30), `--leg-style splayed|straight|sled`, `--material wood|metal|solid`, and `--rebuild-as NAME`. `--rebuild-as` creates a new branch from recorded parameters and keeps freeform edits on the original. `bk backrest 0..30` changes only the generated chair backrest hinge; see `bk chair --help`.
- `bk geometry <op> <part> <options-json>` builds `revolve`, `rounded_box`, `extrude`, `sweep`, `loft` or `curve_mesh` parts under `baku-kit/geometry/v1/...`. `bk pattern radial|path|scatter <part> <options-json>` copies a source mesh part (read-only) into named arrays; scatter can sample an independent `surface` MESH. Successful writes publish `geometry` and `pattern` revisions.
- `bk parts <op> <part> [options-json]` supports `duplicate`, `instance`, `split`, `merge`, `replace` and local library `library`. `bk parts library list` is read-only and creates no baseline or revision; `library hinge|handle|gear|screw|cable|railing` creates components from the offline library. Options may be omitted for `library list`; never repeat `op` or `part` inside the options object.
- Use `bk select TARGET --selection JSON` (read-only) and `bk edit ACTION TARGET OPTIONS` for base-mesh work. Selectors include `part`, `region`, `normal`, `edge_angle`, `connectivity`, `material`, `boundary`, `curvature`, `length`, `area`, `edge_ring`, `combine`, `invert` and `saved`; save a selector with `bk edit save_selection`. Get exact IDs from `bk inspect`, preview with `bk select`, then inspect after each edit.
- `bk edit` actions include `transform`, `bevel`, `extrude`, `mirror`, `boolean`, `inset`, `save_selection`, `bridge`, `bend`, `twist`, `taper`, `lattice`, `conform`, `loop_cut`, `subdivide`, `smooth`, `weld`, `remesh` and `sculpt`. Inputs use metres, degrees and world coordinates; selections use the base mesh, not evaluated modifiers. Bevel/inset/weld require uniform unsheared transforms, rebuilt topology rejects unsupported mesh data, and booleans act on whole parts. On GPU-less Linux, `remesh` (`mesh.remesh`) needs `libvulkan1` and `mesa-vulkan-drivers` for software Vulkan; without them it fails. Details are in `docs/mesh.md`.
- `bk picking preview|pick|box|selection <options-json>` renders read-only diagnostic passes and visible picks. A successful preview stores the latest state per session; `pick`, `box` and `selection` must pass that exact `state` or fail with `STALE_PICK` (exit 5). Re-run `preview` after any camera, geometry, branch, undo or recovery change. Section previews are not pickable (`SECTION_PICK_UNSUPPORTED`).

## History, code generation, and trusted runs

- Use `bk history` to read the active branch, head, sequence, pending requests and revision ancestry. `bk undo [REVISION]` restores an ancestor, `bk branch NAME [--from REV]` creates and selects a branch, and `bk switch NAME` switches branches. Pass `--expect-sequence N` from `bk history` on modeling commands to reject a stale head.
- `bk codegen <branch-or-revision> --out PATH [--force]` resolves committed history read-only and writes a standalone, hand-editable Psychoscript only when supported operations can be emitted. Supported: recorded `chair`, `backrest`, the six `geometry` operations, `label`, and `edit` `transform`/`bevel`/`extrude`/`mirror`/`boolean`. It never emits `import`, `pattern`, `parts`, `sync` or `script` revisions; unknown writes taint existing parts and dependent edits are omitted, while independent later creators may produce a partial script. A pure import or baseline-only history writes no file. `complete: true` requires proven empty start, non-empty history, a script and no omissions. `--out` must be a new or regular `.js` file: non-`.js` paths, directories/non-regular files and final symlinks fail `INVALID_PATH` (exit 2) even with `--force`, and internal state paths fail `RESERVED_PATH` (exit 2). Existing regular `.js` files, including hand-edited scripts, fail `OUTPUT_EXISTS` (exit 2) unless `--force` atomically replaces them; failed writes leave no partial file, and hand edits are never reverse-synchronized to history.
- `bk run FILE [--set name=value]...` requires an existing regular Psychoscript outside `$BK_HOME/scenes`, `$BK_HOME/runtime`, `$BK_HOME/locks` and `$BK_HOME/session` (symlinks canonicalized first; internal scripts fail `RESERVED_PATH`, missing paths/non-files `NOT_FOUND` exit 3). It runs with the file's directory as root and one-run `params` overrides without modifying the file. A successful run records a non-replayable `script` revision (`recorded: false`, native gap, params `{path, overrides}`); a thrown script rolls back and publishes none; uncertain publication leaves a pending request for `bk sync --reconcile`. Codegen omits `script` revisions, so `bk run` is not a replayable record. `bk script` and direct `ba` calls bypass history; after mutations, run `bk inspect` then `bk sync` (sync revisions are `recorded: false` with a native gap).
- Use supported `bk` commands for steps you want to replay later. After a native script (`bk script`), direct `ba` edit, or snapshot restore, inspect and run `bk sync` before further modeling.

## Preview, review, and export

- Use `bk preview --view front,right,isometric` for fixed-camera views and a contact sheet. `--view` accepts comma-separated `front`, `right`, `back`/`rear`, `left`, `top`, `bottom`, `isometric`/`iso`; later previews reuse the saved session camera and framing unless you change them or pass `--no-preset`. It returns image paths and a manifest.
- Compare variants from a common baseline with `bk compare main wide` under one locked camera, lighting and framing; comparison leaves the working scene untouched and returns image paths plus changed parts, dimensions and triangle counts. Compare a reference with `bk compare ./refs/chair-side.png --view right`; later calls reuse the saved reference path, camera and framing, and a missing reference prompts for a new path without blocking modeling.
- Start `bk viewer --port 7400` in a separate shell for the same session. Forward that loopback port in a sandbox. The browser refreshes after published edits and reconnects automatically. Closing it leaves the session running. An empty scene has no GLB. If an edit committed but the preview failed, check the displayed revision and retry only `bk viewer --refresh`, never the edit.
- `bk render --path PATH` needs an active camera and uses the scene lighting with Cycles on CPU by default. Keep the camera and lights in a review copy for GLB workflows, or use `bk preview`. For long work use `bk render --background` with `bk job status|wait|cancel`; an accepted background render is not complete, `job wait` returns `ok: false` for failed or cancelled jobs, and a timeout is not terminal. Read returned preview and asset paths, and keep camera, lighting and framing fixed when judging shape.
- Export GLB with `bk export PATH` using a `.glb` path. It exports from an isolated copy, so the live scene and `.blend` state stay unchanged. Export covers only the active scene's static `MESH` and non-instanced `EMPTY` hierarchy in metres; other scenes are ignored. Curves, cameras, lights, armatures and instanced empties fail before output. Import accepts broader GLB content, but unsupported objects must be removed before export; animations and nonstandard glTF features are outside this contract. Reopen the `.blend` or reimport the exported GLB to verify dimensions, part identity, hierarchy and any lost materials.

## Example

Use fresh session names and close each session when finished. Reset replaces the live scene.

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
