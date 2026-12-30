# Baku Kit roadmap

The goal is to let an agent build a 3D asset quickly, refine individual parts, compare alternatives and keep the construction logic as editable code. The same workflow should work in a local shell and in a cloud sandbox such as an Amp Orb.

Checked items have passed their acceptance checks. Use `bk --help` for the installed interface. Each phase ends with a task that must work before the phase is complete.

| Phase | Deliverable | Acceptance example |
| --- | --- | --- |
| [0](#phase-0-runtime-and-cli) | Headless runtime and CLI | Reopen a saved scene from a fresh shell without a GPU |
| [1](#phase-1-build-and-compare-a-chair) | First editable asset and live viewer | Compare two backrests without changing the legs |
| [2](#phase-2-modeling-and-code-generation) | General modeling tools and editable scripts | Rebuild a mechanical enclosure and a vase at different sizes |
| [3](#phase-3-surfaces-rendering-and-delivery) | Materials, rendering and export profiles | Deliver web and print variants from one source |
| [4](#phase-4-rigging-animation-and-physics) | Rigging, motion and simulation | Compare two walks and replay baked cloth |
| [5](#phase-5-optional-generators) | Independently installable generators | Combine a character, clothing and props in one scene |

## Phase 0: Runtime and CLI

Use a separately installed, pinned Baku release. Reuse its sessions, script execution, snapshots and render jobs instead of maintaining a fork or wrapping every Blender operation.

- [x] Document [installation and measurements](docs/runtime.md). Have `bk doctor` report the executable path, version, available devices, disk space and missing capabilities. Measure cold start, resident memory, disk use and time to first preview before recommending a sandbox size.
- [x] Let separate shell calls reconnect to the same named session. List, switch, save, restore and close sessions. Isolate concurrent jobs and distinguish temporary snapshots from durable `.blend` files.
- [x] Provide command help, structured `--json` output, stable exit codes and actionable errors. Return file paths for previews and assets. Keep mesh buffers out of the agent transcript. Support status, wait and cancellation for long jobs.
- [x] Test CPU previews, geometry subscriptions and snapshot recovery. If live updates are unavailable, label the fallback and refresh after edits.

### One skill for existing assets and work from scratch

The calling agent owns planning, visual judgment and iteration. The skill should work with any harness that can run shell commands. It should explain command discovery, review, recovery and when to use native Baku scripts.

1. Check the brief and supplied files first. If the user wants to start from scratch, begin immediately.
2. If the source is unclear, ask once whether the user has relevant models, textures or animations. These can come from external AI tools the user chooses independently.
3. Import available files by path. Check scale, texture channels, skeleton compatibility and frame rate as applicable. Fill only the gaps.
4. If no assets are available, construct the geometry, author procedural materials or paint textures, build the rig and animate with keyframes as needed.

For animation briefs with only text or still images, include a short reference video in the same optional request. Explain that a clip can show timing, pauses and weight shifts that a still image cannot. The user can share an existing clip or make one with a video generation tool of their choice. If they have no clip, proceed with hand-keyed motion from the brief.

Baku Kit will not call external AI providers, manage their credentials, run an internal agent loop or require MCP.

**Acceptance:** From clean local and Orb environments, create a mesh, reconnect from another shell, edit it, render on CPU, save, close and reopen it. Verify dimensions and part identity. Run without a desktop or an MCP server and document any runtime limitations.

## Phase 1: Build and compare a chair

### Keep parts editable across operations

- [x] Create, open and save `.blend` scenes. Import and export GLB. Manage units, origins, transforms, hierarchy, dimensions and bounding boxes. Assign stable part IDs and allow manual labels on imports.
- [x] Generate a chair from seat width, seat height, backrest angle and leg style. Retain part relationships, material slots and parameters. Include wood, metal and solid-color presets.
- [x] Preview selections by part, region, normal, edge angle or connectivity. Transform, bevel, extrude, mirror and apply booleans. Allow native scripts in the same scene and check part references after edits.
- [x] Snapshot before destructive edits. Show differences and restore previous states. Rebuild in a copy by default when regeneration could overwrite freeform edits.
- [x] Record successful, supported Baku Kit construction steps with their parameters, inputs, part references and branch. Keep abandoned branches, undone steps, failed attempts and inspection calls out of the active recipe history used for Phase 2 code generation.

### Compare references and alternatives without exporting first

`bk compare ./refs/chair-side.png --view right` should accept a local image directly. A subsequent `bk compare` should reuse the path, camera and framing. Support front, side and rear references, manual lens matching, scale, translation and overlay opacity. A missing reference should prompt for a new path without blocking modeling.

`bk compare chair-a chair-b` should accept named variants, snapshots or asset revisions. Branch both from a common baseline and keep both editable. Comparing must leave the working scene untouched. The CLI should return image paths and structured differences without requiring the viewer.

| Available by | Subject | Controls and outputs |
| --- | --- | --- |
| Phase 1 | Shape and proportions | Lock camera, lighting and framing. Preserve real scale by default. Return side-by-side views, overlays, difference images, dimensions, triangle counts and changed parts. |
| Phase 3 | Materials and lighting | Vary only the property under review. Compare matching close-ups under controlled conditions. |
| Phase 4 | Poses, clips and simulations | Synchronize playback by elapsed time or normalized progress. Compare frames, poses and joint paths. |

### Show the same scene to the user and the agent

- [x] Produce orthographic and isometric views, contact sheets, close-ups and wireframes. Report dimensions, triangle counts, suspect normals, degenerate faces and non-manifold geometry by location.
- [x] Start the viewer with `bk viewer --port 7400`. Serve the page and updates on one loopback port by default. Use platform port forwarding in a sandbox. Closing the page must leave the modeling session running.
- [x] Support orbit, pan, zoom, part focus, ID copying, hierarchy, dimensions, wireframe and refresh after edits. Display the scene revision, flag stale frames and reconnect after interruptions. Reuse CLI comparison settings for reference overlays and variant review. Timeline controls belong with Phase 4 animation.

**Acceptance:** Build a chair from a side reference. Change the backrest without moving the legs. Compare two seat widths at the same scale, watch the viewer update, roll back, reopen and reimport the exported GLB. Verify dimensions at each step.

See the [review walkthrough](docs/review.md) and [CLI regression test](tests/workflow.py). The Linux CPU check used a rendered side reference. In Chromium with software WebGL, the viewer matched `bk inspect` before and after rollback. At 200 pixels per meter, the 40 cm and 50 cm variants measured 80 and 100 pixels across.

## Phase 2: Modeling and code generation

### Make precise edits without relying on vertex numbers

- [x] Build rounded solids, profiles, revolved surfaces, sweeps, lofts and meshes from curves. Support bridges, insets, radial and path arrays, and seeded surface scattering.
- [x] Bend, twist, taper, deform with lattices and conform to surfaces. Edit edge loops, subdivide locally, smooth, weld, remesh and sculpt.
- [x] Select by material, boundary, curvature, length and area. Combine, invert and save selections. Generate ID, depth, normal, silhouette and section views. Map a preview point or rectangle to visible geometry and reject stale picks after camera or topology changes.
- [x] Duplicate, instance, split, merge and replace parts. Organize a local library of reusable components such as hinges, handles, gears, screws, cables and railings.

### The recipe is the script

`bk codegen chair-a --out chair.js` emits a readable Psychoscript module for [supported operations](docs/codegen.md#supported-operations) in the selected variant. Parameters and defaults appear near the top. Functions are grouped by named part so an agent can change the backrest without editing the legs. Agents can also start with a handwritten script.

**Codegen has a strict boundary:** emit only recorded Baku Kit operations with a supported code generator. Never infer construction steps from an external model, a finished mesh, a scene diff or arbitrary edits. Do not synthesize replacements for unsupported steps.

| Input | Expected behavior |
| --- | --- |
| Recorded, supported operation | Emit editable code with explicit parameters and part references. |
| Existing model, texture or clip | Reference the supplied file only when a supported operation needs it. Never generate code for its contents. |
| Unsupported or unrecorded edit | Emit no code for the edit. Report the omission and skip dependent steps that cannot replay correctly. |
| No supported steps | Report that there is nothing to generate. Do not write a placeholder script. |

Keep the script as the source of truth after export. Never overwrite hand edits by default. Track units, parameter ranges, random seeds, relative input paths and dependency versions. Validate inputs before changing a scene. A command such as `bk run chair.js --set width=50cm` should override a parameter for one run. No reverse synchronization with the recording is required.

**Verified on Linux x64 with Baku 0.7.5:** [The modeling workflow](tests/modeling.py) rebuilt an enclosure and a vase in clean sessions with matching part IDs, dimensions and fixed-camera previews. A hand-edited function survived two sizes without changing the original asset. Import-only history produced no script, and mixed history reported omitted edits and blocked dependencies.

## Phase 3: Surfaces, rendering and delivery

| Area | Supported workflow |
| --- | --- |
| [Materials](docs/material.md) | Assign PBR textures and presets by slot or face, layer patterns and wear, and isolate edits to shared materials. |
| [UVs](docs/uv.md) and baking | Mark seams, unwrap, pack and check density, overlap and bounds. Bake [direct base color](docs/basecolor.md), [high-to-low normals](docs/normal.md) and [self-occlusion](docs/ao.md) on frozen copies. Normal and AO targets require flat shading. |
| [Rendering](docs/render.md) | Frame review and final views with lens, depth of field, lighting, HDRI and transparency controls. Render turntables and [compare materials](docs/studio.md) under fixed lighting. |
| [Validation](docs/validation.md) | Locate geometry, texture and budget issues by part, distinguish skipped checks from passes and preview repairs in isolation. |
| [Optimization](docs/optimize.md) | Derive a reduced LOD and a separate collision mesh for games. On [standalone copies](docs/asset_copy.md), merge equivalent anonymous materials, recompress PNGs losslessly or convert axes and units to mesh JSON. |

`bk deliver` freezes the editable scene and dependencies and reopens the exported GLB and STL. Choose a [profile](docs/delivery.md) for game, mobile, web, film, print or product checks. Only the explicit print profile screens sampled wall thickness. The default dual export does not certify printability.

**Verified on Linux x64 with Baku 0.7.5:** [The surfaces workflow](tests/surfaces.py) exported and reopened web and print copies of the same bracket without changing the source or its history. Two materials differed at 6,820 of 25,600 pixels under identical lighting. Missing textures and over-budget images blocked publication. Web delivery reported lost subsurface shading, and product delivery rejected that loss.

## Phase 4: Rigging, animation and physics

### 4A: Mechanical motion

- [x] Animate a [cabinet](examples/cabinet.js) with [keyed hinges and rails](examples/cabinet-motion.json). Keep the hinge pivot fixed, enforce travel limits and make handles follow their parents. Play, pause, scrub and step through the clip in the viewer.

**Verified on Linux x64 with Baku 0.7.5:** In the [cabinet walkthrough](docs/modeling.md#mechanical-motion), the door opened 95° and the drawer extended 32 cm at frame 49. The editable source and reimported GLB matched at seven sampled frames across three seconds (frames 1–73 at 24 fps). The [motion regression test](tests/motion.py) covers the export and reimport workflow.

### 4B: Synchronized clip review

- [x] Compare the same door opening over two seconds at 24 fps and four seconds at 30 fps. Pause, scrub and step both clips together. Default to elapsed time: at one second the clips should be 50% and 25% complete. Switch to normalized progress: at 50% the clips should show one and two seconds respectively.
- [x] Produce side-by-side video, pose sheets and trajectories for matching parts or joints. Check that the handle follows an arc while the hinge stays fixed.

**Verified on Linux x64 with Baku 0.7.5 and Chromium:** The [paired cabinet exports](tests/clips.py) reached frames 25 and 31 at one second, then frames 25 and 61 at 50% normalized progress in the [viewer](docs/review.md#compare-two-motion-clips). The [report test](tests/report.py) checked both [videos, pose sheets and trajectories](docs/clip-report.md) at 30 fps. Across 121 samples per mode, the handle traced a 95° arc of radius 0.55288 m with no measured hinge drift.

### 4C: Skeletons and controls

- [x] Build a mirrored arm rig from a template. Edit bones, joint positions, names and the rest pose. Switch between inverse and forward kinematics (IK/FK) without a jump in wrist position or orientation.
- [x] Add constraints and drivers. Drive two fingers from one grip control, verify their limits and reopen the scene to check that the control still works.

**Verified on Linux x64 with Baku 0.7.5:** Across three [IK/FK cycles](tests/rigging.py), wrist displacement stayed below 0.1 mm and rotation error below 0.01°. Both modes reopened without measurable drift. The [grip control](docs/rigging.md) still drove both fingers to their separate limits after reopening.

### 4D: Skinning

- [x] Generate weights, mirror them and transfer them to a second mesh. Locate unbound vertices and bad influences during an elbow bend and a squat. Correct the weights manually, normalize them and verify the influence limit on each vertex.

**Verified on Linux x64 with Baku 0.7.5:** The [skinning checks](tests/skinning.py) located unbound, cross-side and over-limit vertices in both poses. After [weight correction](docs/skinning.md), all 500 vertices had at most four influences and their weight sums differed from one by less than 0.000001. Transferring to a reordered mesh preserved weights within the same tolerance.

### 4E: Body poses and facial animation

- [x] Save and reuse body poses from a pose library. Blend facial shape keys and keyframe gaze and mouth movement. Reset the expression without changing the body pose, then reset the body without losing the facial animation.

**Verified on Linux x64 with Baku 0.7.5:** A saved [body pose](docs/poses-facial.md) matched in a fresh session. The [facial animation checks](tests/poses_face.py) measured less than 0.000001 m of error in the three-shape blend. Resetting the expression preserved the body across 25 frames. Resetting the body kept the eyes moving, and both Walk and Wave retained their eye curves after reopening.

### 4F: Clip editing and retargeting

- [x] Edit keyframes and curves, trim and loop a walk, then blend into another clip. Check the loop boundary for a pose jump and verify that root motion preserves the intended travel distance.
- [x] Map bones and retarget the walk to a character with different proportions. Compare both walks using 4B and measure foot sliding during ground contact.

**Verified on Linux x64 with Baku 0.7.5:** The [trimmed walk](tests/clips_edit.py) traveled 1.0667 m over two cycles with less than 1 mm of pose discontinuity. Retargeting to 25% longer legs scaled root travel from 0.8 m to 1 m. The [contact check](docs/clips.md#measure-sliding-during-contact) flagged both synthetic walks for exceeding 5 cm of sliding and distinguished a planted foot from 12 cm of injected drift.

When a reference video is available, use it as a visual guide for hand-keyed animation. Identify key poses and their timestamps, block out the motion, then compare the preview with the reference at matching times. For a jump, check the crouch, takeoff, apex and landing. This workflow requires no automatic motion extraction.

### 4G: Physics and simulation caches

- [x] Test rigid and soft bodies against a collider under gravity. Pin and seam cloth, add wind and bake the result. Change the collider and verify that the old cache is rejected. Rebake, reopen and replay the cloth frame by frame.
- [x] Detect unbaked simulations before GPU rendering and offer a supported bake or CPU path. Verify that a stale cache cannot silently produce a final render.

**Verified on Linux x64 with Baku 0.7.5:** [Rigid, soft-body and cloth caches](tests/physics.py) replayed all 24 frames after reopening with no measured drift. The pins held as the seam closed from 24 cm to under 0.05 mm. Changing the collider, wind cutoff or cloth time scale invalidated the bake. The [output checks](tests/render_deliver_gates.py) blocked stale renders and packages and preserved existing files. CPU Cycles rendered after rebaking; GPU requests exercised the gate without GPU hardware.

### 4H: Animation delivery and replay

- [x] Bake constraints and simulations on a copy, render a sequence and export supported clips. Distinguish editable controls, baked motion and render-only effects. Reopen the source and confirm that its controls remain editable.
- [x] Extend code generation only to supported material, rig and keyframe operations recorded by Baku Kit. Replay the generated script in a clean session and compare sampled poses. Report unsupported edits and skip dependent steps.

**Verified on Linux x64 with Baku 0.7.5:** The [animation package](tests/anim_delivery.py) included four CPU previews, a baked scene and sampled motion. The source file stayed byte-identical, and moving the IK target after reopening moved the hand by 0.296 m. Temporary preview lights stayed out of both scenes and the GLB. [Code generation](tests/codegen_baku.rs) reproduced 35 sampled transforms in a clean session with no measured error. Changing one key produced a maximum matrix difference of 0.274. Unsupported edits and dependent steps were reported and skipped.

**Phase 4 acceptance:** Compare two walks at different speeds, replay baked cloth after reopening the scene and reimport the exported character clip. Check duration, frame rate, skeleton and sampled poses against the source. A missing track or stale simulation must block delivery.

**Verified on Linux x64 with Baku 0.7.5:** The [end-to-end check](tests/phase4_acceptance.py) compared one- and two-second walks at 61 samples per synchronization mode. All 50 cloth vertices replayed without measurable drift across 25 frames after reopening. The reimported one-second clip played at 24 fps without rebinding actions. All 20 bones retained their hierarchy, and bone endpoints and skinned vertices matched the source within 0.001 mm. Missing tracks and stale caches blocked delivery without changing existing outputs.

## Phase 5: Optional generators

Static generators can start once Phase 2 establishes part and script conventions. Animated characters and simulated clothing depend on Phase 4.

| Extension | Initial scope |
| --- | --- |
| Furniture and props | Tables, chairs, cabinets, sofas, lamps, containers and everyday objects |
| Architecture | Rooms, walls, doors, windows, stairs, roofs and modular layouts |
| Mechanical parts and vehicles | Housings, mechanisms, wheels, body panels, fuselages and hulls |
| Natural environments | Trees, plants, rocks, terrain, paths and repeatable scattering |
| Characters | Body measurements, proportions, facial features, expressions, poses and rig-ready meshes, informed by [Humanoit](https://github.com/azakhary/humanoit) |
| Hair and clothing | Guide curves, grooming, brows, beards, garment panels, sewing, fitting, cloth, footwear and accessories |

**Acceptance:** Install each extension independently. Generate an example, locate and edit one part, then export it. Combine a character, clothing and props in a single scene. The core must work without any extensions. Use synthetic fixtures and verify rights to code, models, textures and datasets separately before distributing assets.

## Baku upgrades

Use the upstream [runtime guide](https://github.com/anomalyco/baku/blob/978158901e74e6d4086ed1ad6a69d2ea76e811e2/README.md), [session subscription protocol](https://github.com/anomalyco/baku/blob/978158901e74e6d4086ed1ad6a69d2ea76e811e2/SESSION-WATCH.md), [script module loader](https://github.com/anomalyco/baku/blob/978158901e74e6d4086ed1ad6a69d2ea76e811e2/crates/ba-commands/src/handlers/script_modules.rs) and [extension format](https://github.com/anomalyco/baku/blob/978158901e74e6d4086ed1ad6a69d2ea76e811e2/extensions/README.md) as design references. Verify each capability against the actual release before relying on it.

Test candidate releases in isolation against the available chair, enclosure, vase, cabinet and character fixtures. Compare dimensions, part references, fixed-camera renders, sampled animation frames and reimported files. Keep the previous pin on regressions and report missing runtime capabilities upstream.
