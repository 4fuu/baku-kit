---
name: baku-kit
description: "Builds, edits, compares and exports editable 3D assets with the Baku Kit bk CLI and Baku runtime. Use for creating or iterating on 3D models, chairs and backrests, importing or exporting GLB, inspecting dimensions and part IDs, comparing variants, or reviewing a scene in a live viewer from any shell."
---

# Baku Kit

Use `bk` from a shell to build and refine editable 3D assets. You plan the work, judge previews and decide what to change. Run `bk --help` and `bk <command> --help` first; the installed CLI is the source of truth.

## Start from the brief

1. Check the brief and any supplied files first. If the user wants to start from scratch, begin immediately.
2. If the source is unclear, ask once whether the user has relevant models, textures or animations. These can come from external AI tools the user chooses independently. Baku Kit does not call external AI providers, manage their credentials, run an internal agent loop or require MCP.
3. Import available `.glb` files with `bk import PATH --labels '{"<id-or-name>":"Label"}'` and set or change labels with `bk label '{"<id-or-name>":"Label"}'` by part ID or object name. Check scale, texture channels, skeleton compatibility and frame rate as applicable, and fill only the gaps.
4. If no assets are available, build the geometry, procedural materials or painted textures, rig and keyframes needed for the brief.
5. For an animation brief with only text or still images, include a short request for a reference video in the same optional asset question. Explain that a clip shows timing, pauses and weight shifts that a still image cannot. The user can share an existing clip or generate one with a tool of their choice; if they have none, hand-key the motion from the brief.

## Sessions, inspection and history

- Run `bk doctor` first to check the executable, pinned Baku version (0.7.5), devices, disk space and missing capabilities. CPU Cycles previews and headless work need no desktop or MCP server. Linux x64 is the tested platform; label GPU and platform limits.
- Use named sessions so separate shell calls reconnect to the same live scene (`--session NAME`, or `bk session use NAME`). `bk session list`, `bk session info`, `bk session open PATH`, `bk session reset`, `bk session save PATH` and `bk session close` manage sessions. By default only `session open` and `session reset` start sessions. `bk snapshot save --name NAME` creates a temporary snapshot that disappears on `session close`; `bk session save PATH` writes a durable `.blend`.
- Snapshot before destructive edits, check changes with `bk snapshot diff`, and restore with `bk snapshot restore --name NAME` or `--steps -1` when needed. After a snapshot restore, inspect the scene and run `bk sync` if the live scene differs from the recorded revision.
- Use `bk history` to read the active branch, head, sequence, pending requests and revision ancestry. `bk undo [REVISION]` restores an ancestor, `bk branch NAME [--from REV]` creates and selects a branch, and `bk switch NAME` switches branches. Pass `--expect-sequence N` from `bk history` on modeling commands to reject a stale head.
- Prefer `bk --json` and read returned file paths instead of printing mesh buffers. On failure read `error.code`, `error.message` and `error.fix_hint`. Exit codes are 0 ok, 1 failure, 2 usage, 3 not found, 5 state or conflict, 6 post step failed after commit, and 7 timeout or uncertain write.
- On exit 6 the edit committed; retry only the failed post step. On exit 7, `error.uncertain: true` or `commit.state: "uncertain"`, the write may already be applied: do not replay it. Run `bk inspect` and `bk history`; if a pending request remains, confirm the live scene and run `bk sync --reconcile REQUEST_ID` to preserve it. Other modeling commands stay blocked until that request is reconciled.
- Use `bk inspect` to read part IDs, parents, bounds and dimensions in metres, triangle counts, geometry fingerprints, and issue samples (`suspect_normals`, `degenerate_faces`, `non_manifold_edges`). Require `complete: true` for full bounds and check that `duplicate_ids` is empty.

## Edit parts

- Use `bk select` and `bk edit` before writing native scripts. Get the exact part ID from `bk inspect`, preview the selection with `bk select TARGET --selection JSON` (`by`: `part`, `region`, `normal`, `edge_angle` or `connectivity`), then apply `bk edit transform|bevel|extrude|mirror|boolean TARGET OPTIONS`. Inputs use metres, degrees and world coordinates; `bk select` is read-only. Inspect after each edit to confirm dimensions, IDs and unrelated parts.
- Use `bk script FILE --params JSON` for native Baku Psychoscript only when no supported command covers the edit, or for fine edits in the same scene. After a native script or direct `ba` edit, run `bk inspect` and `bk sync` before continuing. `bk sync` records the live scene as a non-replayable revision (`recorded: false`) and reports `missing_ids` and `duplicate_ids`; resolve any missing or duplicate part IDs, then inspect again before further edits. Use supported `bk` commands for steps you want to replay later.
- Use `bk preview --view front,right,isometric` for fixed-camera views and a contact sheet. `--view` accepts comma-separated `front`, `right`, `back`/`rear`, `left`, `top`, `bottom`, `isometric`/`iso`; later previews reuse the saved session camera and framing unless you change them or pass `--no-preset`. It returns image paths and a manifest.
- `bk render --path PATH` needs an active camera and uses the scene lighting with Cycles on CPU by default. Keep the camera and lights in a review copy for GLB workflows, or use `bk preview`. For long work use `bk render --background` with `bk job status|wait|cancel`; an accepted background render is not complete, `job wait` returns `ok: false` for failed or cancelled jobs, and a timeout is not terminal. Read returned preview and asset paths, and keep camera, lighting and framing fixed when judging shape.

## Chair iteration and review

- Chair parameters use metres and degrees: `bk chair --seat-width 0.4` also accepts `--seat-height` (0.36 to 0.56), `--backrest-angle` (0 to 30), `--leg-style splayed|straight|sled`, `--material wood|metal|solid`, and `--rebuild-as NAME`. `bk chair --help` lists ranges and defaults. `--rebuild-as` creates a new branch from recorded parameters and keeps freeform edits on the original branch.
- Change only the backrest with an absolute angle from vertical: `bk backrest 20` (0 to 30 degrees). Run `bk inspect` to confirm the backrest hinge, shell and frame moved while the seat, legs and other parts kept their dimensions and IDs.
- Compare variants from a common baseline with `bk compare main wide` under one locked camera, lighting rig and framing. Comparison leaves the working scene untouched and returns image paths plus changed parts, dimensions and triangle counts. Compare a reference with `bk compare ./refs/chair-side.png --view right`; later calls reuse the saved reference path, camera and framing, and a missing reference prompts for a new path without blocking modeling.
- Start `bk viewer --port 7400` in a separate shell for the same session. Forward that loopback port in a sandbox. The browser refreshes after published edits and reconnects automatically. Closing it leaves the session running. An empty scene has no GLB. If an edit committed but the preview failed, check the displayed revision and retry only `bk viewer --refresh`, never the edit.

## Export and GLB limits

- Export GLB with `bk export PATH` using a `.glb` path. It exports from an isolated copy, so the live scene and `.blend` state stay unchanged.
- Export covers only the active scene's static `MESH` and non-instanced `EMPTY` hierarchy in metres. Other scenes are ignored. Curves, cameras, lights, armatures and instanced empties fail before output. Import accepts broader GLB content, but unsupported objects must be removed before export; animations and nonstandard glTF features are outside this contract.
- Reopen the `.blend` or reimport the exported GLB to verify dimensions, part identity, hierarchy and any lost materials.

## Example

Use a fresh session name and output path. Reset replaces the live scene.

```sh
bk --session chair session reset
bk --session chair chair --seat-width 0.4
bk --session chair backrest 20
bk --session chair select baku-kit/chair/v1/object/seat.cushion
bk --session chair edit transform baku-kit/chair/v1/object/seat.cushion '{"translate":[0,0,0.02]}'
bk --session chair inspect
bk --session chair history
bk --session chair export chair.glb
```
