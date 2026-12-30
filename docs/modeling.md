# Modeling with the Baku Kit CLI

Install `bk` and Baku 0.7.5 using the [README](../README.md) and [runtime setup guide](runtime.md). See the [agent skill](../skills/baku-kit/SKILL.md) for planning and the [review guide](review.md) for previews and comparisons. Focused references cover [geometry](geometry.md), [pattern arrays and scatter](pattern.md), [mesh selection and editing](mesh.md), [parts and the component library](parts.md), [picking](picking.md), and [code generation](codegen.md). These examples ran on Linux x64 with CPU rendering. Use fresh session names and close each session with `bk --session NAME session close` when finished.

## Sessions, output, and exit codes

`bk` operates on named Baku sessions. `--session NAME` selects a session for one command; `bk session use NAME` persists the selection under `BK_HOME`; otherwise the persisted selection or `default` is used. Session names must be 1 to 64 ASCII letters, digits, `.`, `_`, or `-`, starting with a letter or digit.

`BK_HOME` defaults to `$HOME/.baku-kit`. It contains the runtime root at `$BK_HOME/runtime`, the persisted session selection, and modeling history under `$BK_HOME/scenes/<session>`. `BK_BA` overrides the Baku `ba` executable path or name.

Only `session reset` and `session open PATH` start working sessions. Pass `--no-start` to prevent auto-starting. Commands that inspect or edit the live scene require a running session. `bk export` runs its export in a disposable session internally, but still needs the source session running.

```sh
bk --session demo session reset
bk --session demo session info
bk --session demo session save scene.blend
bk --session demo session open scene.blend
bk --session demo session list
bk --session demo session close
```

`session reset` starts a clean scene and accepts optional `--width`, `--height`, `--samples`, and `--fps`. `session open` opens an existing `.blend`. `session save` writes a durable `.blend`. Output paths used by `session save`, `export`, `render --path`, `picking` (`out_dir`), and `codegen --out` must resolve outside Baku Kit internal state (`$BK_HOME/scenes`, `$BK_HOME/runtime`, `$BK_HOME/locks`, and `$BK_HOME/session`); otherwise they fail with `RESERVED_PATH` (exit 2), including through symlinked parent directories. `session close` stops the session and discards temporary snapshots, while the history store in `$BK_HOME/scenes/<session>` remains. `session info` never starts a session.

Human output is the default. `--json` emits one `bk.result/1` object with `schema`, `ok`, `command`, `session`, `job_id`, `exit_code`, `data`, `commit`, `preview`, `warnings`, and `error`. Errors include `code`, `message`, `fix_hint`, and optional `details`; `commit.state` reports `none`, `committed`, `rolled_back`, `partial`, or `uncertain` when relevant. Exit codes are `0` for success, `1` for failure, `2` for usage errors, `3` for not found, `5` for state or conflict errors, `6` for a failed post step after commit, and `7` for timeout or uncertain writes.

`bk doctor` checks executable discovery, version verification, CPU/GPU devices, disk space, and runtime capabilities. With Baku 0.7.5 installed it should report `matches=true`, `release_gate.satisfied=true`, and CPU Cycles verified. See [runtime.md](runtime.md) for installation details and known GPU-less limitations.

## Generate and inspect a chair

`bk chair` adds one procedural chair to the active scene. Parameters and defaults:

| Option | Values and units | Default |
| --- | --- | --- |
| `--seat-width` | `0.34` to `0.62` meters | `0.46` |
| `--seat-height` | `0.36` to `0.56` meters to top of cushion | `0.46` |
| `--backrest-angle` | `0` to `30` degrees from vertical | `12` |
| `--leg-style` | `splayed`, `straight`, or `sled` | `splayed` |
| `--material` | `wood`, `metal`, or `solid` | `wood` |

Out-of-range values fail with `INVALID_ARGUMENT` (exit 2) before publication. The generator creates collection `BK_Chair`, a root EMPTY, a backrest pivot EMPTY, and MESH parts for the cushion, apron, legs or sled, and backrest shell and frame. Parts carry stable IDs such as `baku-kit/chair/v1/object/seat.cushion`, along with labels, roles, and root metadata for parameters, units, axes, and generator schema. Units are meters, Z is up, X is width, and -Y is front. Existing names, data, materials, collections, and `bk_id` values are checked first; a second chair in the same scene is refused and history is not changed.

```sh
bk --session chair-demo session reset
bk --session chair-demo chair --seat-width 0.44
```

`bk backrest ANGLE` sets the generated chair backrest angle from `0` to `30` degrees. It resolves the root, pivot, shell, and frame by exact `bk_id`, validates their types, parent chain, roles, generator/schema metadata, and hinge rotation, then changes only the hinge local X rotation and root `bk_params` / `bk_param_backrest_angle`. Legs and other geometry stay untouched. It fails if the generated chair is missing, IDs are ambiguous, or the hierarchy or metadata was altered.

```sh
bk --session chair-demo backrest 24
```

`bk inspect` reports evaluated geometry sorted by part name. Top-level fields are `parts`, `bounds`, `dimensions`, `triangles`, `complete`, `scale`, and `duplicate_ids`. Each part includes `id`, `label`, `name`, `parent`, `type`, `evaluated`, `matrix`, `bounds`, `dimensions`, `triangles`, `geometry` (a 16-character fingerprint of evaluated local geometry and topology), and `issues` (`suspect_normals`, `degenerate_faces`, `non_manifold_edges`, each with a full `count` and up to 8 `samples`). Bounds, dimensions, matrix translations, and sample locations are in meters. When `C.scene.unit_settings.system == "METRIC"` and `scale_length` is positive, values are multiplied by `scale_length` and `scale` reports that factor; otherwise the effective scale is `1`. Parts missing from the evaluated depsgraph have `evaluated: false` and null evaluated fields; top-level `complete: false` marks partial aggregates.

```sh
bk --json --session chair-demo inspect | jq '{complete: .data.complete, dimensions: .data.dimensions, parts: (.data.parts | length), duplicate_ids: .data.duplicate_ids}'
```

## Geometry, patterns, and parts

`bk geometry <op> <part> <options-json>` builds parametric parts with stable `baku-kit/geometry/v1/...` names and IDs. Operations are `revolve`, `rounded_box`, `extrude`, `sweep`, `loft`, and `curve_mesh`; `op` and `part` are positional only, and successful writes publish a `geometry` revision. See [geometry.md](geometry.md) for every field, validation rule, and the multi-part batch preflight helpers.

```sh
bk --session parts-demo session reset
bk --session parts-demo geometry rounded_box block '{"size":[0.05,0.03,0.02]}'
```

`bk pattern <op> <part> <options-json>` creates radial, path, or seeded surface-scatter copies from a source MESH part. The source (and scatter surface) stays read-only, copies have independent mesh data, names and IDs derive only from source `part` and `op`, and successful writes publish a `pattern` revision. See [pattern.md](pattern.md) for transforms, sampling, stable names, preflight collisions, and rollback guarantees.

```sh
bk --session parts-demo pattern radial baku-kit/geometry/v1/object/block '{"count":4,"axis":[0,0,1],"angle_deg":360}'
```

`bk parts <op> <part> [options-json]` duplicates, instances, splits, merges, or replaces parts, or builds a component from the local offline library (`hinge`, `handle`, `gear`, `screw`, `cable`, `railing`). `bk parts library list` is read-only and does not create a baseline or revision; other operations publish a `parts` revision. See [parts.md](parts.md) for copy-on-write mesh identity, material/UV preservation, and component parameters.

```sh
bk --session parts-demo parts duplicate baku-kit/geometry/v1/object/block '{"id":"block-copy","name":"BlockCopy"}'
bk --session parts-demo parts library list
```

## Preview selections

`bk select TARGET --selection JSON` previews a base-mesh selection without changing the scene, selection flags, history, or sequence. `TARGET` must be the unique non-empty string `bk_id` on a MESH part in the active scene. Numeric or non-string IDs never match; duplicate string IDs fail with `DUPLICATE_TARGET_ID`, missing targets with `TARGET_NOT_FOUND`, empty results with `EMPTY_SELECTION`, and invalid selectors with `INVALID_SELECTION` or `INVALID_PARAMS`. The response includes the normalized selector, `summary` counts for vertices, edges, and faces, world bounds, vertex centroid `location`, `scale`, and up to 8 vertex samples.

| Selector | Fields | Matches |
| --- | --- | --- |
| `{"by":"part"}` | none, default | The whole mesh |
| `{"by":"region",...}` | `min` and `max` are three-number vectors with `min[i] <= max[i]`; optional `space` is `world` or `local`, default `world` | Vertices inside the box; edges with both endpoints inside; faces with all vertices inside |
| `{"by":"normal",...}` | `normal` is a nonzero three-number direction; optional `min_dot` is in `[-1,1]` and defaults to `0.7`; optional `space` is `world` or `local`, default `world` | Faces whose direction dot product is at least `min_dot`, plus their vertices and edges |
| `{"by":"edge_angle",...}` | `min_degrees` is in `(0,180]` | Two-face edges with mesh-local dihedral angle at least `min_degrees`, plus their vertices; never selects faces |
| `{"by":"connectivity",...}` | `seed` is a three-number point; optional `space` is `world` or `local`, default `world`; optional `max_seed_distance` is positive | Connected vertex island containing the nearest vertex to `seed`; if `max_seed_distance` is exceeded, returns an empty selection |
| `{"by":"material",...}` | non-empty slot name or non-negative slot index | Faces assigned to matching non-empty material slots |
| `{"by":"boundary"}` | none | Edges used by exactly one face |
| `{"by":"curvature",...}`, `{"by":"length",...}`, `{"by":"area",...}` | at least one of `min` or `max` | Vertices by Gaussian curvature, edges by world length, or faces by world area |
| `{"by":"edge_ring",...}` | `seed`, optional `space`, optional `max_seed_distance` | Quad-opposite edge ring around the edge nearest `seed` |
| `{"by":"combine",...}`, `{"by":"invert",...}`, `{"by":"saved",...}` | `op`/`selections`, child `selection`, or saved `name` | One-domain selection algebra, complement, or a saved selector from `bk edit save_selection` |

World coordinates and distances are meters. Local coordinates use mesh-local coordinates multiplied by the scene scale factor (the `METRIC` `scale_length` when active, otherwise `1`), so local values are meters relative to the object origin and local axes after unit scaling. Invalid or empty selectors return structured errors with hints. Full semantics and examples are in [mesh.md](mesh.md).

These previews were run on the default chair cushion (`baku-kit/chair/v1/object/seat.cushion`, 890 vertices, 1776 edges, 888 faces):

```sh
bk --session select-demo session reset
bk --session select-demo chair
TARGET=baku-kit/chair/v1/object/seat.cushion

bk --session select-demo select "$TARGET"
bk --session select-demo select "$TARGET" --selection '{"by":"normal","normal":[0,0,1],"min_dot":0.9}'
bk --session select-demo select "$TARGET" --selection '{"by":"region","min":[-0.24,-0.23,0.389],"max":[0.24,0.23,0.395]}'
bk --session select-demo select "$TARGET" --selection '{"by":"edge_angle","min_degrees":30}'
bk --session select-demo select "$TARGET" --selection '{"by":"connectivity","seed":[0.1,0.1,0.46]}'
```

| Selector | Vertices | Edges | Faces |
| --- | --- | --- | --- |
| `part` | 890 of 890 | 1776 of 1776 | 888 of 888 |
| `normal [0,0,1]`, `min_dot 0.9` | 229 of 890 | 400 of 1776 | 172 of 888 |
| `region` above | 81 of 890 | 144 of 1776 | 64 of 888 |
| `edge_angle 30` | 404 of 890 | 408 of 1776 | 0 of 888 |
| `connectivity` seed above | 602 of 890 | 1200 of 1776 | 600 of 888 |

Counts depend on chair parameters and modifiers; get current bounds from `bk inspect` or a preview before choosing selector coordinates.

## Edit mesh parts

`bk edit ACTION TARGET OPTIONS` edits one MESH part selected by its unique string `bk_id`. `OPTIONS` is a JSON object, `@FILE`, or `-` for stdin. `action` and `target` are positional arguments and must not be repeated inside `OPTIONS`. Successful edits publish a history revision and return `result` details, including `after` counts and bounds. Validation or selection failures leave the scene, selection flags, and history unchanged.

Edits operate on the target's base mesh, while `bk inspect` reports evaluated geometry. For example, on a cube with an Array modifier of count 2, `bk select` sees the 8 base vertices and 6 base faces, while `bk inspect` reports 24 evaluated triangles and the expanded bounds.

| Action | Options | Behavior |
| --- | --- | --- |
| `transform` | `translate` `[x,y,z]` meters, `rotate` `{"axis":[x,y,z],"angle_deg":degrees}`, `scale` positive number or `[x,y,z]`, optional `pivot` `[x,y,z]` meters | Requires at least one of `translate`, `rotate`, or `scale`. Applies scale, then rotation about `pivot`, then translation. `pivot` defaults to the selection bounding-box center. Omitted selection or `{"by":"part"}` changes the whole object (`scope: "object"`), with descendants following, and rejects transforms that would need shear in the target local basis. A geometric selector changes only selected vertices (`scope: "vertices"`) and requires an invertible target matrix. |
| `bevel` | `width` positive meters, `segments` integer `1` to `32` default `1`, `affect` `"edges"` or `"vertices"` default `"edges"`, optional `selection` | Selection defaults to the whole part and must match edges or vertices for the chosen `affect`. Target world transform must be uniform and unsheared; nonuniform or sheared transforms fail with `UNSUPPORTED_BEVEL_TRANSFORM`. |
| `extrude` | `selection` required and not `{"by":"part"}`, `offset` nonzero `[x,y,z]` world meters, `scale` positive number default `1` | Selection must cover at least one face; vertex-only selections such as `edge_angle` fail with `SELECTION_NOT_APPLICABLE`. |
| `mirror` | `plane` with `normal` `[x,y,z]` and optional `point` `[x,y,z]` default world origin, optional `duplicate` boolean default `true` | With `duplicate: true`, adds a mirrored copy of selected faces and vertices; selection must produce faces. With `duplicate: false`, reflects selected vertices in place; selection must produce vertices. Rejects singular matrices and targets carrying vertex groups, shape keys, user mesh attributes, or custom normals with `UNSUPPORTED_MIRROR_DATA`. Rebuilt meshes preserve material assignments, smooth flags, UV layers, and mesh custom properties. |
| `boolean` | `operand` unique `bk_id` of a different MESH part, `operation` `"union"`, `"difference"`, or `"intersect"`, optional `selection` only `{"by":"part"}` or omitted | Operates on whole parts with an exact Boolean and replaces the target mesh. The operand part stays in the scene. |

`bk edit` also accepts `inset`, `save_selection`, `bridge`, `bend`, `twist`, `taper`, `lattice`, `conform`, `loop_cut`, `subdivide`, `smooth`, `weld`, `remesh`, and `sculpt`; see [mesh.md](mesh.md) for their options, topology/UV preservation rules, and failure guards. All successful CLI edits, including `save_selection`, publish an `edit` revision; `bk select` remains read-only. On GPU-less Linux, voxel `remesh` requires `libvulkan1` and `mesa-vulkan-drivers` for Mesa software Vulkan (see [runtime.md](runtime.md#prerequisites)).

These examples were checked individually against a freshly generated default chair. Each uses its own fresh session so the examples are independent and can be run in order:

```sh
CUSHION=baku-kit/chair/v1/object/seat.cushion
LEG=baku-kit/chair/v1/object/leg.fl
APRON=baku-kit/chair/v1/object/seat.apron

bk --session edit-move session reset
bk --session edit-move chair
bk --session edit-move edit transform "$CUSHION" '{"translate":[0,0,0.02]}'

bk --session edit-verts session reset
bk --session edit-verts chair
bk --session edit-verts edit transform "$CUSHION" '{"selection":{"by":"normal","normal":[0,0,1],"min_dot":0.9},"translate":[0,0,0.01]}'

bk --session edit-bevel session reset
bk --session edit-bevel chair
bk --session edit-bevel edit bevel "$LEG" '{"selection":{"by":"edge_angle","min_degrees":45},"width":0.001,"segments":1}'

bk --session edit-extrude session reset
bk --session edit-extrude chair
bk --session edit-extrude edit extrude "$CUSHION" '{"selection":{"by":"normal","normal":[0,0,1],"min_dot":0.95},"offset":[0,0,0.01]}'

bk --session edit-mirror session reset
bk --session edit-mirror chair
bk --session edit-mirror edit mirror "$LEG" '{"plane":{"normal":[1,0,0]}}'

bk --session edit-boolean session reset
bk --session edit-boolean chair
bk --session edit-boolean edit boolean "$APRON" '{"operand":"baku-kit/chair/v1/object/seat.cushion","operation":"difference"}'
```

Observed effects on the default chair:

| Action | Observed result |
| --- | --- |
| `transform` whole part | `scope: "object"`, moved 890 vertices; cushion Z bounds changed from `[0.39, 0.46]` to `[0.41, 0.48]` meters |
| `transform` top-facing vertices | `scope: "vertices"`, moved 229 selected vertices; cushion Z max changed from `0.46` to `0.47` meters |
| `bevel` leg edges | Selected 32 edges; leg grew from 304 vertices and 290 faces to 336 vertices and 322 faces |
| `extrude` cushion top | Selected 100 faces and 121 vertices; cushion grew from 890 vertices and 888 faces to 930 vertices and 928 faces; Z max became `0.47` meters |
| `mirror` leg across X=0 | Duplicated 304 vertices and 290 faces; leg grew to 608 vertices and 580 faces; X bounds spanned `-0.2236` to `0.2236` meters |
| `boolean` apron minus cushion | Apron grew from 604 vertices and 600 faces to 688 vertices and 638 faces; all 12 parts remained |

### Mechanical motion

From the repository root, use a fresh session and an unused output directory:

```sh
out=$(mktemp -d)
bk --session cabinet session reset
bk --session cabinet run examples/cabinet.js
bk --session cabinet motion @examples/cabinet-motion.json
bk --session cabinet session save "$out/cabinet.blend"
bk --session cabinet export "$out/cabinet.glb"
bk --session cabinet viewer --port 7400
```

Play, pause, drag the timeline or step one frame at a time. The viewer samples the exported clip without moving the source scene's playhead. To change the motion, edit the JSON and run `bk motion` again in the source session. Each call replaces the whole clip and records a revision. `bk undo` restores the previous revision.

`bk motion JSON|@FILE|-` takes an integer `fps`, a last frame `frames` and a nonempty `tracks` array. Frame 1 is time zero, so 73 frames at 24 fps span three seconds. Each track binds one `part` by exact name or `bk_id` and optional `followers` that move with it. Use unparented parts in a metric scene with applied rotation and scale. A part cannot belong to two tracks.

- A `hinge` rotates around a world-space `pivot` in metres. Use degrees for `limits` and key values, within −180 to 180.
- A `rail` translates from the rest position. Omit `pivot` and use metres for `limits` and key values.
- Set `axis` to `X`, `Y` or `Z`. Give at least two `[frame, value]` pairs in increasing frame order in `keys`. Values must lie within the inclusive `[minimum, maximum]` limits. Choose `LINEAR` (default) or `BEZIER` interpolation.

Keep the `.blend` and JSON for editing. GLB contains sampled transforms, not the source controls. Import the clip into an empty metre scene with `bk import`; the first frame, rate and duration are restored. Studio rendering and coordinate conversion still require static assets. Motion is not replayed by `bk codegen`.

### GLB exchange and labels

`bk import PATH [--labels MAP]` imports a `.glb` into the active scene. Existing scene parts are not modified and their `bk_id` values are reserved. Imported MESH parts and EMPTY ancestors get unique non-empty string `bk_id` values: valid unique IDs are kept, while collisions and missing or invalid IDs get deterministic suffixed or slugged IDs. In METRIC scenes imported roots are scaled once by `1/scale_length`. `--labels` applies labels to imported parts by ID or object name; ambiguous or unmatched keys fail. `bk label MAP` updates labels on existing parts by unique `bk_id` or object name; keys are not matched against current label text.

`bk export PATH` writes the active scene to a `.glb` using a disposable session, leaving the live scene and history unchanged. It accepts `MESH` and non-instanced `EMPTY` objects, applies modifiers and scales unit roots once. It preserves public `bk_id` and `bk_label` extras on scene objects and clears other custom properties from objects, mesh data, materials and the scene. Mechanical clips include `bk_fps` and `bk_frames` on the exported scene. Procedural shader graphs and bump nodes reduce to glTF-supported material data; collection membership and material custom properties do not round-trip on import. Export validates the disposable copy before publishing, so a missing motion track or failed export leaves an existing destination unchanged.

```sh
GLB="${TMPDIR:-/tmp}/bk-chair.glb"
bk --session glb-demo session reset
bk --session glb-demo chair --seat-width 0.44
bk --session glb-demo export "$GLB"
bk --session imported session reset
bk --session imported import "$GLB" --labels '{"BK_Chair_Seat_Cushion":"Cushion"}'
bk --session imported label '{"baku-kit/chair/v1/object/seat.cushion":"Seat Cushion Label"}'
bk --session imported inspect
```

## Picking previews and visible picks

`bk picking preview|pick|box|selection <options-json>` embeds `scripts/picking.js` for diagnostic ID, depth, normal, silhouette, and separate section previews, one-shot visible point/box picks, and exact base-mesh selection proposals. Picking is read-only for scene data, selection flags, and history: it writes requested PNGs and stores the latest successful `preview` state per named session under `$BK_HOME/scenes/<session>/picking_state.json`. A successful preview does not create a baseline or revision or change the sequence.

`pick`, `box`, and `selection` must pass the exact latest preview `state` from the same session. Missing or stale state fails with `STALE_PICK` (exit 5) and lists changed categories (`projection`, `resolution`, `frame`, `section`, or `geometry`) before invoking the script. Section previews are non-pickable and reject picks with `SECTION_PICK_UNSUPPORTED` (exit 2). Edited or malformed tokens return `INVALID_STATE` (exit 2). Re-run `bk picking preview` after any camera or geometry change, branch switch, undo, or recovery, then pass the new state unchanged. See [picking.md](picking.md) for state fields, camera and section conventions, output path guards, and exact-selection limits.

## History, branches, and freeform work

Every successful modeling edit publishes an immutable revision in `$BK_HOME/scenes/<session>/` with operation metadata, a `.blend` copy and inspection evidence. The CLI checks arguments such as seat width before creating the initial baseline (`operation.kind: "baseline"`). A fresh `session reset` records a trusted empty-start claim bound to Baku's read-only `session.info --digest true` scene digest plus the reset-time zero filepath, inspection and scene metadata; this leaves the user snapshot stack untouched. When the first baseline observes that exact scene empty, it stores `start.kind: "empty"` with the reset token and inspection, no external gap, and `recorded: true`. If a native scene edit or opening another `.blend` changes that evidence before the first baseline, the claim is not reused and the baseline records `start.kind: "insufficient"`. The digest is valid only with a non-empty `scene` string and a `cameras` object; a missing or malformed digest leaves no trusted claim and makes the first baseline `insufficient` without blocking modeling, while transport failures still fail normally. Opening an external `.blend` through `bk session open` records `start.kind: "external"` with an external gap, while a scene changed by scripts or lacking a claim records `start.kind: "insufficient"` with an external gap; neither can claim an empty start. A first edit rejected by Blender can leave this recovery point, but never a recorded edit. Read `bk history` for the current sequence before retrying.

`bk history` reads the store without starting a session and reports `head`, `sequence`, `branch`, `branches` (the latest revision per branch), `pending`, `start`, `empty_start`, and active `ancestry`. Each ancestry entry includes `revision`, `parent`, `branch`, `operation`, `recorded`, `gaps`, `dimensions`, `changed` part IDs, and `removed` part IDs. `recorded` is `false` for external or insufficient baselines, sync revisions that record out-of-band changes, and trusted `script` revisions from `bk run`; it is `true` for supported recorded modeling operations. Undone revisions and revisions on other branches are excluded from active ancestry. `bk history --branch NAME` or `bk history --revision ID` resolves a committed tip and its parent-ordered ancestry under the writer lock without switching the workspace or opening a scene; it rejects pending requests and snapshot names that are not bound to a revision.

`--expect-sequence N` applies to modeling commands and returns exit 5 `STALE_HEAD` without publishing when the selected sequence differs. Read the sequence from `bk history` or from the previous command's result to guard agent writes.

```sh
export BK_HOME="$(mktemp -d "${TMPDIR:-/tmp}/bk-history.XXXXXX")"
bk --session hist session reset
bk --session hist chair --seat-width 0.44
bk --session hist edit transform baku-kit/chair/v1/object/seat.cushion '{"translate":[0,0,0.01]}'
bk --session hist backrest 24
bk --session hist chair --rebuild-as wide --seat-width 0.50 --material metal
bk --session hist switch main
bk --session hist history
```

In this flow, `main` records the 0.44 m chair, the freeform cushion move, and the 24 degree backrest. `bk chair --rebuild-as wide` creates branch `wide` from the revision before the recorded chair, regenerates the chair from the recorded chair parameters, the latest recorded backrest angle (24 degrees), and the new `--seat-width 0.50` and `--material metal` options, then switches to it. It does not copy freeform edits. `bk switch main` restores the moved cushion, 0.44 m wood chair, and 24 degree backrest.

`bk chair --rebuild-as NAME` fails with `NO_CHAIR` when the active ancestry has no recorded chair operation and with `BRANCH_EXISTS` when the branch name already exists. `bk branch NAME [--from REVISION]` creates and switches to a branch from the current head or a specific committed revision. `bk switch NAME` stages and opens that branch's recorded revision in the live session; when the head changes it writes a copy at `$BK_HOME/scenes/<session>/working.blend`. `bk undo [REVISION]` returns the branch head to an ancestor revision (the parent by default), refuses the initial revision or non-ancestors, and advances the sequence. Branch, switch, and undo compare recorded inspection evidence and snapshots and fail with `UNTRACKED_CHANGES` (exit 5) when they detect that the live scene differs from the published revision, until `bk sync` records the live scene. This check cannot observe every possible native change, so inspect the scene and run `bk sync` after any out-of-band edit even when no error appears.

Freeform work stays on its branch: `bk edit`, `bk label`, `bk import`, `bk geometry`, `bk pattern`, `bk parts`, and `bk run` publish revisions on the current branch, while `--rebuild-as` creates a fresh branch instead of overwriting the original. `session save PATH` writes durable scene data, but history remains in `$BK_HOME/scenes/<session>`. `session reset` on a session with existing history starts a clean live scene without clearing that history; the next modeling command reports `UNTRACKED_CHANGES` and `bk sync` captures the reset scene (reporting removed old parts in `missing_ids`). Use a fresh session name for an unrelated asset.

## Code generation and trusted runs

`bk codegen <branch-or-revision> --out PATH [--force]` resolves committed history read-only, without switching the workspace or opening a scene, and writes a standalone, hand-editable Psychoscript module when supported operations can be emitted. Codegen supports recorded `chair`, `backrest`, the six `geometry` operations, these five `edit` actions (`transform`, `bevel`, `extrude`, `mirror`, `boolean`), and `label`. It never emits `import`, `pattern`, `parts`, `sync`, or `script` revisions, and unsupported operations taint existing known parts so dependent edits are omitted; independent later creators can still produce a partial script. A pure-import or baseline-only history produces `status: "nothing"` with no file. `complete: true` requires a proven empty start, non-empty history, an emitted script, and no omitted revisions. `--out` must be a `.js` path (case-insensitive extension) that is new or an existing regular file: non-`.js` paths, directories/other non-regular files, and final symlinks fail with `INVALID_PATH` (exit 2) even with `--force`, and paths inside internal state fail with `RESERVED_PATH` (exit 2). Existing regular `.js` files, including hand-edited generated scripts, are protected by `OUTPUT_EXISTS` (exit 2) unless `--force` replaces them atomically. Hand edits stay in the script and are never reverse-synchronized into history. See [codegen.md](codegen.md) for the full whitelist, report fields, and verified examples.

`bk run FILE [--set name=value]...` executes an existing regular Psychoscript file outside Baku Kit internal state with the file's directory as root and passes one-run overrides through the script's `params` object without editing the file. A script resolving inside `$BK_HOME/scenes`, `$BK_HOME/runtime`, `$BK_HOME/locks`, or `$BK_HOME/session` fails with `RESERVED_PATH` (exit 2) before scene or history work; missing paths or non-files fail with `NOT_FOUND` (exit 3); symlink targets are canonicalized before the check. A successful run publishes a non-replayable revision with `operation.kind: "script"`, `version: 1`, params `{path, overrides}`, a native gap, and `recorded: false`. A script that throws is rolled back and publishes no script revision; an uncertain publication leaves a pending request for `bk sync --reconcile`. Codegen omits `script` revisions and taints existing parts, so `bk run` is not a replayable modeling record or a reverse-sync path. In contrast, `bk script` and direct `ba script.run` bypass history entirely until `bk sync` captures a `recorded: false` sync revision.

## Safe recovery

On a running chair session, `bk --session chair-demo edit transform baku-kit/chair/v1/object/seat.cushion '{"scale":0}'` returns exit 2 `INVALID_OPTION` and leaves the scene and history unchanged.

After reopening a saved scene, Baku Kit checks for changes to materials and custom properties as well as geometry. If the revision's temporary snapshot is gone, it compares a copy of the live scene against the stored `.blend` in a disposable session. Omit `--no-start` for this check. If you see `UNTRACKED_CHANGES`, inspect the scene and use `bk sync` to preserve it before switching branches or undoing an edit. These checks are not exhaustive, so preserve any out-of-band work with `bk sync`.

Use `bk undo` to roll back published modeling revisions; it moves the branch head to an ancestor and removes undone steps from active ancestry. Use temporary snapshots as a guard before native scripts or risky experiments:

```sh
bk --session recover session reset
bk --session recover chair
bk --session recover snapshot save --name before-native
# Run a native script or experiment against the recover session.
bk --session recover snapshot diff --name before-native
bk --session recover snapshot restore --name before-native
```

Snapshots are temporary files in the runtime scratch directory. Duplicate names fail with `SNAPSHOT_EXISTS`, and `session close` or session shutdown deletes them. `snapshot restore` accepts either `--name` or `--steps` (not both) and defaults to the current snapshot. Snapshot restores are out-of-band changes: they do not create a history revision, so inspect the scene and use `undo` or `sync` as needed afterward.

Interrupted or uncertain writes exit with code 7 and `error.uncertain: true`, `commit.state: "uncertain"` (for example `TIMEOUT_UNCERTAIN`, `OUTPUT_LIMIT_UNCERTAIN`, or `PUBLICATION_UNCERTAIN`). Do not retry blindly. Confirm the session is idle with `bk --session NAME session info` and check background jobs with `bk job status` or `bk job wait`; inspect live geometry with `bk inspect` and `bk select`; then run `bk --session NAME history` and check `pending` request entries, each with `request_id` and `operation`. While a request is pending, modeling commands fail with `REQUEST_PENDING` (exit 5). Once the session is idle and the live scene is understood, run:

```sh
bk --session NAME sync --reconcile REQUEST_ID
```

This publishes the current live scene as a non-replayable sync revision (`recorded: false`) without replaying the edit, and clears the pending request only after the new revision commits. If snapshot capture or publication fails, including an uncertain write result, the pending request remains as the recovery basis; confirm the session is idle and retry `bk sync --reconcile REQUEST_ID`. On success `pending` is empty, and `bk undo` can return to the previous revision if desired. Passing an ID that is not pending fails with `NOT_PENDING`. While a request is pending, modeling commands and `bk codegen` fail with `REQUEST_PENDING` and codegen writes no file. An interrupted `bk run` enters this same pending flow; reconcile its live scene before retrying work. After recovery, a switch, or any geometry change, the stored picking state is stale, so call `bk picking preview` again before picks.

Native scripts report `commit.state` as `committed`, `rolled_back`, `partial`, or `uncertain`. In a real check, a script that mutated a part and then threw returned exit 1 `SCRIPT_ERROR` with `commit.state: "rolled_back"`, and Baku restored the previous scene. If a script ends with `partial` or `uncertain`, inspect before retrying. A `--post` failure returns exit 6 `POST_ERROR` with `commit.state: "committed"`; the script edit is committed, so retry only the failed post step. Large script output can be spilled to `result_file`; Baku keeps mesh buffers out of the transcript.

Background renders accepted with `bk render --background` return a job ID before completion. Use `bk job status` or `bk job wait` and check terminal state before using the image path; `job wait` returns `timed_out: true` with `terminal: false` on non-terminal timeout, and jobs do not survive session shutdown or restart.

## Native scripts for units, origins, parenting, and transforms

`bk script FILE` runs Psychoscript in the active session; use `bk script -` to read the program from stdin. Options are `--params JSON|@FILE|-`, `--post JSON|@FILE|-`, `--root DIR`, `--module-paths`, and `--timeout-ms`. Scripts run under the session writer lock and use the Baku globals `C`, `D`, `bpy`, and `ba` as shown in [runtime.md](runtime.md) and the repository scripts.

`bk script` bypasses Baku Kit history. Any out-of-band change can leave history stale, and inspection cannot observe every possible native change, so after a native script or direct Baku edit inspect the live scene and run `bk sync`; sync revisions are `recorded: false` and carry a native gap. When Baku Kit detects a difference between the live scene and the published revision through inspection evidence or snapshot comparison, modeling commands and branch switches fail with `UNTRACKED_CHANGES` (exit 5) until `bk sync` records the live scene; absence of that error does not prove history matches. Take a snapshot before risky scripts, then inspect with `bk inspect` (and `bk select` when needed) and sync. To run a trusted source script as one explicit non-replayable `script` revision instead, use `bk run` (see [codegen.md](codegen.md#running-a-script-and-history)); neither `bk script` nor `bk run` creates a replayable modeling operation, and neither reverse-synchronizes hand edits. The examples below each assume a freshly generated chair in a fresh session unless noted.

### Units

Baku Kit converts geometry to meters using `C.scene.unit_settings.scale_length` when the unit system is `METRIC` and the length is a positive finite number; otherwise it uses a factor of `1`. `bk inspect`, `bk select`, and `bk edit` all use this conversion. `bk chair`, `bk import`, and `bk export` account for unit scale once. Changing units on an existing scene requires rescaling root transforms by `old_scale / new_scale` (location and scale) so physical dimensions stay fixed.

A fresh metric scene authored in centimeters (40 raw units = 0.4 m at `scale_length = 0.01`):

```sh
bk --session metric session reset
bk --session metric script - <<'JS'
const units = C.scene.unit_settings;
units.system = "METRIC";
units.scale_length = 0.01;
await bpy.ops.mesh.primitive_cube_add({size: 40, location: [30, -25, 10]});
const cube = C.active_object;
cube.name = "MetricCube";
cube["bk_id"] = "metric-cube";
C.view_layer.update();
return { scale_length: units.scale_length, raw_dimensions: Array.from(cube.dimensions) };
JS
bk --session metric inspect
bk --session metric sync
```

The script returns `raw_dimensions: [40, 40, 40]` and `scale_length` near `0.01`. `inspect` reports `scale` near `0.01`, cube dimensions `[0.4, 0.4, 0.4]` m, and bounds from `[0.1, -0.45, -0.1]` to `[0.5, -0.05, 0.3]` m. `bk sync` records the live scene as a sync revision.

Converting an existing chair to centimeters while keeping its physical dimensions:

```sh
bk --session metric-chair session reset
bk --session metric-chair chair
bk --session metric-chair script - <<'JS'
const units = C.scene.unit_settings;
units.system = "METRIC";
units.scale_length = 0.01;
const root = D.objects.get("BK_Chair_Root");
root.scale = [root.scale[0] * 100, root.scale[1] * 100, root.scale[2] * 100];
C.view_layer.update();
return { scale_length: units.scale_length, root_scale: Array.from(root.scale) };
JS
bk --session metric-chair inspect
bk --session metric-chair sync
```

Here `100 = old_scale / new_scale`. The root scale changed to `[100, 100, 100]` and `inspect` still reported the same approximate dimensions (`0.46` m wide by `0.548` m deep by `0.794` m tall) with `scale` near `0.01`. For scenes with multiple roots, scale each root transform and nonzero root location by the same factor, then verify with `bk inspect`. `bk chair` in a scene already configured with `METRIC` and `scale_length = 0.01` also generates a chair with the correct physical size.

### Origins

Generated chair parts have origins suited to their roles: the cushion and apron origins coincide with the root at world origin, leg origins sit at their tops, and backrest shell and frame are children of the pivot at the hinge. `bk edit transform` uses the selection bounding-box center as its default pivot, so object origins matter mainly for local transforms, hierarchy, and GLB export. A native script can move an object's origin without moving its geometry by shifting mesh coordinates by `delta` and moving the object location by `delta`:

```sh
bk --session origin session reset
bk --session origin chair
bk --session origin script - <<'JS'
const ob = D.objects.get("BK_Chair_Seat_Cushion");
const delta = [0, 0, 0.39];
const me = ob.data;
const co = new Float32Array(me.vertices.length * 3);
me.vertices.foreach_get("co", co);
for (let i = 0; i < me.vertices.length; i++) {
  co[3 * i] -= delta[0];
  co[3 * i + 1] -= delta[1];
  co[3 * i + 2] -= delta[2];
}
me.vertices.foreach_set("co", co);
me.update();
ob.location = [ob.location[0] + delta[0], ob.location[1] + delta[1], ob.location[2] + delta[2]];
C.view_layer.update();
return { location: [ob.location[0], ob.location[1], ob.location[2]] };
JS
bk --session origin inspect
bk --session origin sync
```

The cushion origin moved to its bottom center at `[0, 0, 0.39]`. `inspect` showed the same world bounds within float precision, moved the `matrix` translation to Z `0.39`, and changed the local `geometry` fingerprint. This simple subtraction works because the cushion's parent and object transforms are identity with scale 1. For rotated, scaled, or parented objects, convert the offset through the object and parent transforms so world geometry stays fixed, then verify bounds with `bk inspect`.

### Parenting

Assigning `child.parent = parent` keeps the child's local transform, so a parent with a non-identity transform changes the child's world placement. To preserve world placement, compensate the child's local transform relative to the parent. For an unrotated, unscaled parent and an identity-rotated child, subtracting the parent location from the child's world position is enough:

```sh
bk --session parent session reset
bk --session parent chair
bk --session parent script - <<'JS'
C.view_layer.update();
const child = D.objects.get("BK_Chair_Seat_Cushion");
const world = [child.matrix_world[0][3], child.matrix_world[1][3], child.matrix_world[2][3]];
const parent = D.objects.new("Cushion_Parent", null);
C.scene.collection.objects.link(parent);
parent.location = [0.1, 0, 0.4];
parent["bk_id"] = "cushion-parent";
parent["bk_label"] = "Cushion Parent";
child.parent = parent;
child.location = [
  world[0] - parent.location[0],
  world[1] - parent.location[1],
  world[2] - parent.location[2],
];
C.view_layer.update();
return {
  parent: child.parent.name,
  world: [child.matrix_world[0][3], child.matrix_world[1][3], child.matrix_world[2][3]],
};
JS
bk --session parent inspect
bk --session parent sync
```

The script returned parent `Cushion_Parent` and world position `[0, 0, 0]`. `inspect` showed the cushion's `parent` as `cushion-parent` with unchanged bounds, and listed a new EMPTY part with ID `cushion-parent` and label `Cushion Parent`. Give parent empties a `bk_id` so `inspect` and other reports can resolve the parent ID; an empty without `bk_id` still appears in the scene but produces a null parent ID. For rotated or scaled parents or children, compute the child local transform from the inverse parent world matrix and verify world bounds. Reparenting the generated backrest pivot, shell, or frame breaks the hierarchy validation in `bk backrest`, so leave those generated relationships intact if you need that command.

### Transforms

Baku object transforms expose parent-relative `location`, `rotation_euler` in radians, and `scale`. Use a native script for direct local transforms or operations that `bk edit transform` does not express, and use `bk edit transform` for meter-based world transforms with optional pivot and selection scopes.

```sh
bk --session xform session reset
bk --session xform chair
bk --session xform script - <<'JS'
const ob = D.objects.get("BK_Chair_Seat_Cushion");
ob.location = [ob.location[0] + 0.01, ob.location[1], ob.location[2]];
ob.rotation_euler = [ob.rotation_euler[0], ob.rotation_euler[1], ob.rotation_euler[2] + 0.05];
ob.scale = [ob.scale[0] * 1.05, ob.scale[1] * 0.95, ob.scale[2]];
C.view_layer.update();
return { location: Array.from(ob.location), rotation_euler: Array.from(ob.rotation_euler), scale: Array.from(ob.scale) };
JS
bk --session xform inspect
bk --session xform sync
```

The cushion received local location `[0.01, 0, 0]`, rotation Z `0.05` radians, and scale `[1.05, 0.95, 1]`. `inspect` reported dimensions of approximately `[0.5006, 0.4401, 0.0700]` m from the original `[0.46, 0.4416, 0.07]` m and updated bounds. `bk sync` then stored the change as a sync revision with `recorded: false`. Any non-replayable native transform is handled this way; run `bk edit transform` instead when you want a recorded modeling operation with meter inputs and selection scoping.

## Current limitations

- **Scope and status:** This guide covers the Phase 2 command surface merged for documentation checks: one chair generator, six geometry operations, radial/path/scatter patterns, duplicate/instance/split/merge/replace/library parts, expanded base-mesh mesh editing, picking, and limited code generation. Phase 2 milestone acceptance is still tracked in [ROADMAP.md](../ROADMAP.md). A scene holds at most one generated chair because generated names, data, and IDs collide; a second `bk chair` fails before publication.
- **Backrest constraints:** `bk backrest` requires an intact generated chair: root, pivot, shell, and frame IDs, types, parent chain, roles, generator and schema metadata, and local-X hinge rotation are validated. Missing or ambiguous IDs, wrong types or parents, unexpected hinge children, non-X hinge rotation, or edited metadata cause validation errors. `bk chair --rebuild-as` requires a recorded chair operation in the active ancestry and reuses recorded chair and backrest parameters.
- **Selection and edit constraints:** Targets must be MESH parts with a unique non-empty string `bk_id`. Selections, deformers, topology edits, remesh, and sculpt use base-mesh geometry, not the evaluated modifier stack; `edge_angle` selects only two-face edges and no faces. Bevel, inset, and weld require uniform, unsheared transforms; whole-object transforms reject shear and vertex transforms require an invertible matrix. Extrude requires an explicit face-producing selection and nonzero offset. Mirror and rebuilt topology actions reject unsupported mesh data (vertex groups, shape keys, user attributes/custom normals); Boolean operates on whole parts with a different operand mesh. See [mesh.md](mesh.md) for action-specific guards and remesh applicability.
- **Parts and pattern constraints:** Part operations rebuild or copy base-mesh data as documented in [parts.md](parts.md); split/merge/replace do not apply modifiers, rebuilt meshes refuse unsupported mesh data, and the component library is local parametric geometry rather than a general rig. Pattern copies read source/surface base meshes, reject sheared source transforms, derive names and IDs only from source `part` and `op` (so a second scatter of the same source/op onto another surface collides in preflight), and use area-weighted flat surface sampling. See [pattern.md](pattern.md) and [parts.md](parts.md).
- **Picking constraints:** Picking previews and picks are read-only for scene data, selection flags, and history; they write PNGs and the latest preview state per named session. `pick`, `box`, and `selection` require the exact latest preview state from that session, reject stale states with `STALE_PICK` (exit 5), reject section states with `SECTION_PICK_UNSUPPORTED` (exit 2), and return `INEXACT_REGION_SELECTION` or `UNMAPPABLE_BASE_SELECTION` when an exact selector cannot represent evaluated geometry. State tokens are deterministic invalidation hashes, not security signatures. See [picking.md](picking.md).
- **Codegen and trusted run constraints:** `bk codegen` emits only the version 1 operations and edit actions listed in [codegen.md](codegen.md#supported-operations), never `import`, `pattern`, `parts`, `sync`, or `script` revisions, and never infers steps from finished meshes, scene diffs, or hand edits. `--out` accepts only new or regular `.js` paths (case-insensitive), rejects final symlinks and non-regular/non-`.js` destinations even with `--force`, and rejects internal state paths; existing `.js` files require `--force`, hand edits are preserved in the script and never reverse-synchronized to history. `bk run` requires a regular script file outside `$BK_HOME/scenes`, runtime, `locks` and `session` (symlinks canonicalized first), and records a non-replayable `script` revision (`recorded: false`, native gap) that codegen omits; `bk script` and direct `ba` calls bypass history until `bk sync`. Uncertain writes leave pending requests that block modeling and codegen until `bk sync --reconcile REQUEST_ID`.
- **History and session constraints:** History is stored per session name under `BK_HOME/scenes/<session>`, separate from saved `.blend` files. `session reset` does not clear existing history, so resetting or opening a different scene under a used session name requires `bk sync` before further modeling or branch switching. `bk script` calls, snapshot restores, and direct Baku calls bypass history; `bk sync` captures them as non-replayable revisions with `recorded: false`. `bk run` captures trusted script execution as a `recorded: false` script revision instead. Branch, switch, and undo require the live scene to match the published revision. Temporary snapshots and background jobs do not survive session shutdown.
- **GLB and material constraints:** `bk import` accepts `.glb` only. `bk export` supports static `MESH` and `EMPTY` objects in the active scene only; it rejects instanced EMPTY objects and other object types such as cameras, lights, curves, or armatures, and publishes nothing on failure. Export applies modifiers, keeps public `bk_id` and `bk_label` extras on scene objects, and clears other custom properties from objects, mesh data, materials, and the scene. Procedural shader graphs and bump nodes reduce to glTF-supported material data; collection membership and material custom properties do not round-trip on import.
- **Unit constraints:** Conversions apply only when `unit_settings.system == "METRIC"` with a positive finite `scale_length`; otherwise the factor is `1`. Changing units on an existing scene without scaling root transforms changes reported physical size. In metric scenes, local selector coordinates are mesh-local coordinates multiplied by the scale factor.
- **Render and runtime constraints:** GPU rendering, EEVEE, and Workbench were unavailable or untested on the CPU-only orb. `bk render` defaults to Cycles on CPU, leaves user lighting untouched, and requires a scene camera. For a temporary camera and lighting, use `bk preview --view isometric`. Background render jobs must reach a terminal state before their output path is used. On Linux without a GPU, voxel `remesh` (`mesh.remesh`) requires `libvulkan1` and `mesa-vulkan-drivers` for Mesa software Vulkan (`lvp`); install them before using `bk edit remesh`. See [runtime.md](runtime.md) for platform coverage.
