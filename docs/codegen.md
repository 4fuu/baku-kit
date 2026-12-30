# Recipe code generation

`bk codegen` turns recorded Baku Kit history for a committed branch or revision into a standalone, readable Psychoscript module. It emits only recorded Baku Kit operations with a supported generator. It never infers construction steps from an external model, a finished mesh, inspection data, a scene diff, hand-edited scripts, or arbitrary edits, and it never synthesizes replacements for unsupported steps.

## CLI usage

```sh
bk codegen <variant> --out PATH [--force]
```

- `<variant>` is a named branch or committed revision ID from `bk history`. A missing name, a snapshot name, or an external file fails with `SOURCE_NOT_FOUND` (exit 3) because only branches and committed revisions are history-bound.
- Resolution happens under the writer lock without starting or opening a scene and without switching the workspace, active branch, or head. While an interrupted request is pending, `bk codegen` fails with `REQUEST_PENDING` (exit 5) and writes no file.
- The report separates the selected branch (`branch`) from the branch recorded on the tip revision (`tip_branch`), since switching branches or undoing does not rewrite the tip record. The same distinction appears in the generated script header.
- When there is no script to emit, `bk codegen` writes no file, returns `written: false` and `out: null`, and leaves any existing destination untouched.
- `--out` must name a `.js` file (extension check is case-insensitive) and either a new path or an existing regular file. Paths without a `.js` extension (including `.blend` and `.glb` sources), directories, and other non-regular files fail with `INVALID_PATH` (exit 2) even with `--force`, leaving the target untouched. A final symlink at `--out` is rejected with `INVALID_PATH` even with `--force`, so hand-edited scripts, source scenes, and imported assets are never overwritten through a link.
- Resolved output paths inside Baku Kit internal state (`$BK_HOME/scenes`, `$BK_HOME/runtime`, `$BK_HOME/locks`, and `$BK_HOME/session`) fail with `RESERVED_PATH` (exit 2) even with `--force`. Existing path components are canonicalized, so a symlinked parent directory cannot redirect output into internal state either.
- When a script exists and `--out` is a valid non-symlink `.js` path, `bk codegen` refuses to overwrite an existing destination with `OUTPUT_EXISTS` (exit 2) unless `--force` is passed. This protects hand-edited generated files. Without `--force` it creates the destination exclusively and removes a partial new file on failure; with `--force` it writes a temporary file in the same directory and renames it into place, so a failed write leaves the previous destination intact. Missing parent directories are created after path validation.
- `--json` returns `variant`, `source` (`kind` and `name`), `branch`, `tip`, `empty_start`, `out`, `written`, and `report`. The report uses schema `bk.codegen.report/1` and includes `status` (`complete`, `partial`, or `nothing`), `complete`, `empty_start`, `start`, `branch`, `tip_branch`, `tip`, `emitted`, `omitted`, `parameters`, and `warnings`.
- `status: "complete"` and `complete: true` require a proven empty start, non-empty history, an emitted script, and no omitted revisions. Missing start evidence, imports, unsupported operations, or blocked dependencies make the result partial or nothing; the command still exits 0 when it resolved history and wrote no script.

## Supported operations

Native gaps take precedence over whitelist eligibility: a revision carrying a native gap is never emitted even when its kind appears below, and it is treated as an unknown write. Supported operations require no native gap plus the recorded `kind`, `version: 1`, and canonical `params`. Edit `material`, `motion`, `rig` and `keyframe` parameters directly in their generated spec functions, including face indices and keyframes. These steps add no `--set` parameters.

| Operation | Accepted parameters | Parts created / read / written |
| --- | --- | --- |
| `baseline` (root only) | Proven empty start via resolver `empty_start` | No code. Never emitted. A root baseline without proven empty start is reported as `unproven_start` and prevents `complete`. |
| `chair` v1 | `seat_width` 0.34..0.62 m (0.46), `seat_height` 0.36..0.56 m (0.46), `backrest_angle` 0..30 deg (12), `leg_style` `splayed`/`straight`/`sled`, `material` `wood`/`metal`/`solid` | Creates collection/root/pivot/mesh parts/materials under `baku-kit/chair/v1/...`; leg IDs depend on `leg_style` (`leg.fl`... or `leg.rail_l`...). No part reads. |
| `backrest` v1 | `backrest_angle` 0..30 deg | Reads and writes `baku-kit/chair/v1/object/{root,backrest.pivot}` and reads `backrest.shell`, `backrest.frame`; writes are blocked if any reference is missing or tainted. |
| `geometry` v1 | `op` in `revolve`, `rounded_box`, `extrude`, `sweep`, `loft`, `curve_mesh`; common `part`, `label`, `location`; op fields per [geometry.md](geometry.md) | Creates `baku-kit/geometry/v1/{collection,root,object,mesh}/<part>`. No part reads. All geometry specs are preflighted in one `bkPreflightGeometry(plans)` call and committed in history order with `bkCommitGeometryPlan(plan)`. |
| `edit` v1 | `transform`, `bevel`, `extrude`, `mirror`, `boolean` only. Where an action accepts a selection, codegen supports only `part`, `region`, `normal`, `edge_angle` and `connectivity`. | Reads `target` (and `operand` for `boolean`); writes `target`. Other selectors such as `area` return `unsupported_selector` even when the live edit succeeded. Codegen omits the edit and blocks dependent steps. |
| `material` v1 | `op`: `create`, `update` or `assign`; `part`, integer `slot` ≥ 0 and `faces`: `"all"`, a nonempty array of unique nonnegative integer indices or `{"by":"indices","indices":[...]}`. `create` and `update` also accept `name` (1..63 UTF-16 units, no NUL), sRGB `base_color` (`#RGB`, `#RRGGBB` or three channels in 0..1), `roughness`, `metallic`, `alpha` in 0..1 and `ior` in 1..3. | Reads and writes one known mesh. [Slot and face rules](material.md) apply in recorded order. |
| `motion` v1 | Integer `fps` 1..32767, integer `frames` 2..1048574 and nonempty `tracks`. Each track requires `part`, `kind` (`hinge` or `rail`), `axis` (`X`, `Y`, `Z`), increasing `limits` and at least two `[frame,value]` pairs in `keys`. Frames strictly increase within 1..`frames`; values stay within limits. Hinges require a world `pivot` triple in metres and limits within ±180 degrees. Rails use metres and forbid `pivot`. Optional `followers` array and `interpolation` (`LINEAR` default or `BEZIER`). | Binds distinct top-level roots and followers from emitted creators. Use `baku-kit/geometry/v1/root/door` or `BK_Geometry_door_Root`, not the child mesh. Tracks affect the entire bound hierarchy. |
| `rig` v1 | `template`: optional `name` (default `ArmRig`), `target`, `mirror` (default true), `mirror_axis` (`X` only) and nonempty `bones` array. Each bone has `name`, `head`, `tail` and optional `parent`, `roll`, `use_connect`. Mirroring requires nonnegative X and `.L` names and parents. Omit `bones` for the [built-in arm](rigging.md). | Creates `baku-kit/rig/v1/<name>` or appends to an emitted armature selected by `target`. |
| `rig` v1 | `edit_bones`: optional `rig`, `space` (`armature` or `world`) and at least one change in `renames`, `joints` or `rest_pose`. Use pre-edit names. Rename destinations must be unused. Partial joint fields are finite `head`/`tail` triples in metres, `roll` in radians, `parent` (bone name or null) and boolean `use_connect`. | Reads and writes the rig. Codegen tracks bone names and parents through appends, mirroring and renames; the embedded script checks connected joints against the actual rest geometry. |
| `keyframe` v1 | `bones`: optional `rig`, nonempty `tracks` with `bone`, `keys`, optional `channel` (`rotation_euler` default, `rotation_quaternion`, `location`, `scale`), `index` (default 0, 0..3 for quaternions or 0..2 otherwise) and `interpolation`. Each key is `[frame, finite number]`. | Writes existing bones of an emitted rig, using its current action or creating `<rig>.Body`. |
| `keyframe` v1 | `gaze_mouth`: gaze only. `gaze.keys` contains `[frame, [x,y,z]]` pairs. Specify `gaze.bone` with optional `rig` for Euler rotation, or `gaze.target` with an exact emitted Empty name for location. Optional `gaze.interpolation`. | Reads and writes the selected rig or Empty. No scene search for gaze targets. |
| `label` v1 | `action: "label"`, `labels` map keyed by a known object ID or emitted object name | Emitted targets must have proven stable identity. Labels whose target comes from a non-trusted source, or can only be resolved by object-name fallback after an import without proof, are omitted rather than guessed; unresolved or conflicting keys also omit the revision without inventing targets. |
| `import` v1 | `action: "import"`, relative or external path | Never emitted. The import revision records the action and path, not a deterministic mapping of resulting imported IDs. A pure import history produces `script: None`, `status: "nothing"`, and no file. Edits targeting imported IDs are omitted as `dependency_blocked`. Existing supported parts are independent of an import because `glb.js` only creates new imported datablocks, so a later independent creator can still emit a partial script after an import. |

Both [keyframe actions](poses-facial.md) require nonempty, strictly increasing integer frames in 1..1048574. Optional `frames` in that range limits and pads the keys; optional `fps` is an integer in 1..32767. Neither changes the clock in a scene without character clips. Interpolation is `LINEAR` (default) or `BEZIER`.

The following recorded revisions are omitted and handled conservatively:

- Unrecognized writes, including `pattern`, `parts`, `uv`, `skin`, `pose`, `clip`, `sim` and `script` (from `bk run`), taint existing known parts. Later reads of affected targets are omitted with `dependency_blocked` and `blocked_by` revisions. Independent new geometry can still emit. Some known unsupported edits have a narrower effect: for example, omitting `grip_driver` blocks the affected rig without blocking an independent rig.
- `sync` revisions are omitted with `unsupported_native_sync` and likewise taint existing parts because their scope is unknown.
- `bk picking` previews are read-only and do not create history revisions. They are not codegen input and never appear as emitted or omitted revisions.
- Chronological call order is always preserved. Functions are grouped by part for hand editing, but `bkMain` calls them in recorded history order; for example, `boolean(A, B)` followed by moving `B` emits the boolean before the move.

## Generated script format

A generated script is a self-contained, trusted Psychoscript module intended for review and hand editing. Its header names the required Baku runtime version, the same version checked by `bk doctor`.

1. **Header and parameters.** The header records the source session, selected branch, tip, tip branch, status, units, and trust boundary. `bk run` reads `// bk-codegen-unit-contract:` before execution. Lengths accept `m`, `cm`, or `mm`, angles accept `deg`, and counts reject all suffixes. Bare numbers use the declared units. A malformed or duplicate contract returns `INVALID_SCRIPT`; removing the header disables suffix checks. `bkDefaults` documents defaults, ranges, choices, parts and source operations. The script checks parameter names, kinds and ranges before writing.
2. **Hand-editable part functions.** Each part group has nameable spec and wrapper functions with unique zero-padded serial suffixes derived from emitted step order, such as `bkChairSpec_0001` / `bkBuildChair_0001`, `bkGeometrySpec_0003` / `bkBuildVase_0003`, `bkEditSeatCushion_0004`, `bkSetChairBackrest_0002`, and `bkLabelVase_0006`. Edit a part function without touching other part functions.
3. **Runtime helpers.** Small helpers build a registry of existing scene IDs and planned claims, resolve available targets, register creator names and IDs across Blender namespaces, validate backrest/edit/label inputs, and convert post-write failure envelopes into thrown errors.
4. **Shared implementations embedded once.** The generator embeds each required script (`chair.js`, `backrest.js`, `geometry.js`, `edit.js`, `material.js`, `motion.js`, `rig.js`, `keyframe.js`) in an isolated function scope. The generated file has no repository imports or relative module paths. The script checks references against the planned registry before writing. Each implementation then checks the actual scene at its turn, when prior meshes, slots and bindings exist. A failure throws and rolls back the batch.
5. **Preflight.** Validates overrides, creator parameters, planned names and IDs across all creators, geometry collisions in one batch call, edit targets/operands/options, backrest references, and label targets before writing anything. Shared names/IDs are checked per Blender namespace (collection, object, mesh, material) plus global `bk_id`; conflicting creators are omitted as `write_conflict`.
6. **Recorded call order.** `bkMain` awaits the generated functions in history order and returns `{ok: true, generated: true, changed: true, steps: N}`. Any failure after a write has started throws, so Baku `script.run` rolls back partial datablocks. The script never writes `.blend` files, script files, or history.

## Running a script and history

```sh
bk run FILE [--set name=value]...
```

`bk run` requires an existing regular Psychoscript file outside Baku Kit internal state. Missing paths or non-files return `NOT_FOUND` (exit 3). A script whose resolved path is inside `$BK_HOME/scenes`, `$BK_HOME/runtime`, `$BK_HOME/locks`, or `$BK_HOME/session` is rejected with `RESERVED_PATH` (exit 2) before any scene change or history write. Symlinks are canonicalized first, so a link whose target is internal state is rejected too. `bk run` treats the script file's directory as its root and passes `--set` overrides as the script's `params` object for that run only; the file on disk is never modified. The `--set` parser accepts numbers with `m`/`cm`/`mm`/`deg` suffixes, booleans, JSON arrays/objects, and plain strings. Duplicate keys, missing `=`, empty names, unknown units, and non-finite numbers fail with `INVALID_OVERRIDE` (exit 2) before any scene work. For generated scripts, preflight then validates each override against the declared parameter kind and unit and range before writing, so one run can change parameters without changing defaults or the source recording.

Among scripts passed to `bk run`, only generated scripts have this parameter and preflight contract. Handwritten Psychoscript files passed to `bk run` are arbitrary trusted code: `bk run` executes them as-is and records the result without validating parameter names, units, kinds, targets or scene effects. Hand-editing a generated script can likewise break its contract, and edits are never reverse-synchronized into history.

`bk run` is trusted script execution wrapped as one history transaction. A successful run publishes a non-replayable revision with `operation.kind: "script"`, `version: 1`, params `{path, overrides}`, a native gap, and `recorded: false`; the result contains the script return value and `dimensions`, and the command reports the new `sequence`. A script that throws is rolled back and publishes no script revision (`commit.state: "rolled_back"`). If publication is uncertain (exit 7), the request stays pending: confirm the session is idle, inspect the live scene, and run `bk sync --reconcile REQUEST_ID` before further modeling or code generation.

Running a script directly with `bk script` or `ba script.run` bypasses Baku Kit history. Any such out-of-band edit can leave history stale; inspect the scene and run `bk sync` after it. When Baku Kit detects a difference between the live scene and the published revision (through inspection evidence or snapshot comparison), modeling commands and branch switches fail with `UNTRACKED_CHANGES` (exit 5) until `bk sync` records a non-replayable sync revision (`recorded: false`). Inspection cannot cover every possible native change, so absence of `UNTRACKED_CHANGES` does not prove history matches the live scene. Running a generated file through `bk script` or `ba script.run` is not the same as `bk run`: only `bk run` records the trusted script revision. The generated script itself never writes history; its header note about not creating history records describes direct script execution. `bk codegen` cannot regenerate a `script` revision and omits it; hand edits to a generated script stay in that file and are never reverse-synchronized into history.

## Dependencies and start evidence

- **Empty start requires evidence.** Only `empty_start == true` from the history resolver allows `complete`. `empty_start == false` always yields `partial` or `nothing` and keeps the warning that history start is not proven empty; codegen never derives start evidence from `gaps`, `recorded`, or inspection.
- **No history or only a baseline** has nothing to generate: a session with no resolvable branch tip fails with `SOURCE_NOT_FOUND`; a committed history with only a baseline or sync revision returns `status: "nothing"` and no file.
- **Old records or external starts** are partially replayable only for independent creators. Edits on baseline or imported parts have no known creator state and are omitted; the report lists the start, sync, or import revision in `blocked_by`.
- **Pure imports write no script.** Importing a `.glb` records the import action and path, not a deterministic mapping of the resulting imported IDs. The generator does not embed or synthesize external asset contents, so imported identifiers cannot be resolved from history; an import followed by an independent geometry creator can still emit that creator as a partial script.

## Verified CLI example

On Baku 0.7.5, with a source session containing geometry, a transform, and a label, then a branch:

```sh
bk --session recipe session reset
bk --session recipe geometry rounded_box box '{"size":[0.2,0.2,0.2],"label":"Box"}'
bk --session recipe edit transform baku-kit/geometry/v1/object/box '{"translate":[0.01,0,0]}'
bk --session recipe label '{"baku-kit/geometry/v1/object/box":"Named Box"}'
bk --session recipe branch feature
bk --session recipe codegen feature --out box.js
```

Observed report: `status` `complete`, `complete: true`, `empty_start: true`, `branch` `feature`, `tip_branch` `main`, emitted `geometry/rounded_box`, `edit/transform`, and `label/label`, zero omitted revisions, 5 parameters, and `written: true`. The source session's history store was byte-identical before and after codegen, and its active workspace stayed unchanged. Repeating `bk codegen feature --out box.js` after adding a hand-edit marker failed with `OUTPUT_EXISTS` (exit 2) and left the edit in place; adding `--force` replaced the file atomically.

Path guards were checked separately. `--force` with `--out` pointing at existing `.blend`, `.glb`, `.txt`, or extensionless files all failed with `INVALID_PATH` (exit 2) and preserved their bytes; an existing directory failed with `INVALID_PATH`; a final symlink failed with `INVALID_PATH` and remained a symlink with its target unchanged. `--out` inside `$BK_HOME/scenes`, runtime, `locks`, or `session`, and `--out` through a symlinked directory into scenes, failed with `RESERVED_PATH` (exit 2) without creating a file or changing history. `bk run` of a script under `$BK_HOME/runtime` or a symlink to it failed with `RESERVED_PATH` (exit 2) without changing history; a missing script failed with `NOT_FOUND` (exit 3); a valid external script ran and advanced the sequence.

In a fresh target session:

```sh
bk --session target session reset
bk --session target run box.js --set 'box_size=[0.3,0.3,0.3]'
bk --session target inspect
bk --session target history
```

Observed result: `result` `{ok: true, generated: true, changed: true, steps: 3}`, dimensions `[0.3, 0.3, 0.3]` m, `baku-kit/geometry/v1/object/box` labelled `Named Box`, and history ancestry `[baseline, script]` where the `script` revision has `recorded: false`, a native gap, and `params.overrides.box_size = [0.3, 0.3, 0.3]`. The script file remained unchanged. `bk codegen main --out after-run.js` on that target returned `written: false`, `out: null`, `status: "nothing"`, omitted the `script` revision, and created no file.

A separate pure-import session (`bk import box.glb`) returned `written: false`, `status: "nothing"`, omitted the `import` revision as `external_import`, and created no file. Adding a later independent `bk geometry rounded_box fresh` then produced a partial script containing only that geometry, with the import still omitted. Picking previews leave history unchanged and therefore never appear in codegen reports.

## Replay bone keys

Use fresh sessions and a new script path. This example generates the rig and its keys from recorded edits. It does not require a character clip registry.

```sh
bk --session arm session reset
bk --session arm rig template
bk --session arm keyframe bones '{"rig":"ArmRig","tracks":[{"bone":"upper_arm.L","index":2,"keys":[[1,0],[10,0.43],[20,-0.2]]}]}'
bk --json --session arm codegen main --out arm.js | jq '.data | {written, status:.report.status, omitted:.report.omitted}'
```

Expect `written:true`, `status:"complete"` and no omissions. Review `arm.js`, then compare the world matrices at the same frames, including a frame between keys:

```sh
bk --session replay session reset
bk --session replay run arm.js
for s in arm replay; do
  bk --json --session "$s" rig measure '{"bones":["hand.L"],"frames":[1,5,10,20]}' | jq '.data.frames'
  bk --session "$s" session close
done
```

## Rust caller contract

For in-process callers the only generation entry point is:

```rust
pub fn generate_with_context(
    records: &[RevisionRecord],
    empty_start: bool,
    selected_branch: Option<&str>,
) -> CodegenOutcome;
```

The caller supplies the chronological committed `RevisionRecord` slice for the selected tip and the resolver's `empty_start` verdict, and passes `ResolvedHistory.branch` as `selected_branch` so the report can distinguish the selected branch from `tip_branch`. Codegen itself does not parse history, guess start evidence from `gaps` or `recorded`, or inspect scene evidence to map parts.

## Verification

```sh
cargo test --test codegen
cargo test --test codegen_baku
```

`tests/codegen_baku.rs` requires Baku 0.7.5 (`BK_BA` or `ba` on `PATH`) and skips with a notice when it is absent. CLI behavior for branch selection, `.js`/regular-file/symlink/internal-state output protection, internal script-path rejection, import/unsupported omissions, and the real `bk run` round trip is covered in `tests/runtime.rs`.

## Current limitations

- `import` mapping is intentionally not generated. Pure imports write no script; operations that depend on imported IDs are omitted. The import revision records only the action and path, not a deterministic mapping of imported IDs; supporting imported dependencies later would require such mapping and a relative input path policy fixed before publication.
- `label` uses a small generated label helper for known object IDs; `glb.js` is not embedded. Labels whose targets come from non-trusted sources, baseline or imported objects, or can only be resolved by name fallback after an import without proof are omitted as unresolved.
- Only the version 1 operations in the supported table are accepted. Native gaps take precedence over the whitelist for every revision; `pattern`, `parts`, `script`, `sync`, all additional mesh edit actions beyond `transform`, `bevel`, `extrude`, `mirror`, and `boolean`, and future operation kinds are conservatively omitted and taint existing state.
- Material, motion and armature references resolve to emitted IDs. Name fallback requires a trusted start and no intervening import or unknown write. Missing or tainted dependencies produce `dependency_blocked`; `blocked_by` lists the source revisions.
- A new rig needs a trusted object namespace so its ID is predictable. Use an emitted rig's exact name or ID; omit `rig` only for a single trusted armature. Rig and bone names must be nonblank, at most 63 UTF-8 bytes, without NUL or line breaks, and cannot be `__proto__`. Keyed bone names cannot contain double quotes or backslashes.
- Codegen omits `ik_fk` and `grip_driver` because it does not track evaluated controller and driver state. An omitted controller or invalid bone edit blocks later operations on that rig. Unknown writes, including `pose`, `skin`, `clip`, `script` and `sync`, block all existing rigs.
- No emitted creator supplies shape keys or character clips. `shape_keys`, `blend`, mouth curves, implicit gaze targets and named clips are excluded. Running `examples/synthetic-character.js` does not establish a replayable rig or mesh. Codegen skips dependent steps, including otherwise supported bone tracks, and never substitutes an inferred template.
- Material presets, textures, patterns, effects, region selection and other unlisted options produce `unsupported_material_params` for known v1 mutations. Skipping a material write taints its target, including for updates to other slots on the same mesh. Independent parts remain eligible. `inspect` generates no step.
- Motion reparents roots under controllers. Once bound, the roots, followers and their descendants block later reads, including static edits and repeat bindings, even when the binding itself was emitted. The report cites that motion revision. An unrelated part can still be edited. A partial script may therefore retain an earlier clip when a replacement was omitted.
- The generated script is a trusted source artifact with the parameter contract above. Handwritten Psychoscript files passed to `bk run` have no parameter, unit, target or preflight contract. Hand edits are preserved in the file and never reverse-synchronized into history. `bk run` execution is recorded as a non-replayable `script` revision and is never emitted by codegen.
- `bk codegen --out` accepts only new or regular `.js` paths, rejects final symlinks even with `--force`, and rejects paths inside internal state (`scenes`, runtime, `locks`, `session`); `bk run` similarly rejects scripts resolving inside that internal state.
