# Recipe code generation

`src/codegen.rs` turns recorded Baku Kit history into a readable, standalone Psychoscript module. It implements the strict boundary in [ROADMAP.md](../ROADMAP.md#the-recipe-is-the-script): emit only recorded Baku Kit operations with a supported generator. It never infers construction steps from an external model, a finished mesh, inspection data, a scene diff, or arbitrary edits, and it never synthesizes replacements for unsupported steps.

The caller supplies the chronological `RevisionRecord` slice returned by the history resolver for one selected committed tip and the resolver's `empty_start` verdict. Codegen does not parse history itself, does not guess start evidence from `gaps` or `recorded`, and does not inspect scene evidence to map parts.

## Module contract

```rust
pub fn generate(records: &[RevisionRecord], empty_start: bool) -> CodegenOutcome;
pub fn generate_with_context(
    records: &[RevisionRecord],
    empty_start: bool,
    selected_branch: Option<&str>,
) -> CodegenOutcome;
pub fn write_script(path: &Path, script: &str, force: bool) -> Result<(), BkError>;
pub fn parse_overrides(specs: &[String]) -> Result<Map<String, Value>, BkError>;
```

`generate_with_context` is the preferred entry when the selected branch matters, because `ResolvedHistory.branch` can differ from the branch stored on the tip revision after branch switches or undo. The report keeps `branch` (the selected branch, falling back to the tip branch when no context was supplied) separate from `tip_branch` (the branch recorded on the tip revision).

`CodegenOutcome` contains:

- `script: Option<String>`. It is `None` when nothing can be generated. Callers must not create a placeholder or output file in that case.
- `report`: `bk.codegen.report/1` serialized as JSON with:
  - `status`: `complete`, `partial`, or `nothing`;
  - `complete`: true only when `empty_start` is true, the history is non-empty, a script exists, and no revision was omitted;
  - `empty_start` and `start` (`proven_empty`, root baseline `revision`, `reason`);
  - `branch`, `tip_branch`, and `tip`;
  - `emitted`: revision, sequence, operation kind/action, generated function, read part IDs, write part IDs;
  - `omitted`: revision, sequence, kind/action, `reason_code`, reason text, `blocked_by` revisions, and affected part IDs;
  - `parameters`: name, kind, unit, bounds, choices, default value, part, and source revision/operation;
  - `warnings`.

`write_script` protects existing files. Without `force`, it creates the destination with `create_new` and fails with `OUTPUT_EXISTS`; with `force`, it writes a temporary file in the same directory and renames it into place. A failed write leaves no partial destination file.

`parse_overrides` converts `--set name=value` expressions into a JSON object that can be passed as the Psychoscript `params` global. Plain numbers, `m`/`cm`/`mm`/`deg` suffixes, booleans, JSON arrays/objects, and plain strings are accepted. Duplicate keys, missing `=`, empty names, unknown units, and non-finite numbers fail with `INVALID_OVERRIDE`.

## Operation whitelist and part dependencies

Supported operations require the recorded `kind`, `version: 1`, and canonical `params`. Defaults and ranges are validated and materialized in the generated defaults block.

| Operation | Accepted parameters | Part IDs created / read / written |
| --- | --- | --- |
| `baseline` (root only) | Proven empty start via `empty_start` | No code. Never emitted. Root baseline without proven empty start is reported as `unproven_start` and prevents `complete`. |
| `chair` v1 | `seat_width` 0.34..0.62 m (0.46), `seat_height` 0.36..0.56 m (0.46), `backrest_angle` 0..30 deg (12), `leg_style` `splayed`/`straight`/`sled`, `material` `wood`/`metal`/`solid` | Creates collection/root/pivot/mesh parts/materials under `baku-kit/chair/v1/...`; leg part IDs depend on `leg_style` (`leg.fl`... or `leg.rail_l`...). No part reads. |
| `backrest` v1 | `backrest_angle` 0..30 deg | Reads and writes `baku-kit/chair/v1/object/{root,backrest.pivot}` and reads `backrest.shell`, `backrest.frame`; writes are blocked if any reference is missing or tainted. |
| `geometry` v1 | `op` in `revolve`, `rounded_box`, `extrude`, `sweep`, `loft`, `curve_mesh`; common `part`, `label`, `location`; op fields per [docs/geometry.md](geometry.md) | Creates `baku-kit/geometry/v1/{collection,root,object,mesh}/<part>`; object IDs are `.../object/<part>` (mesh) and `.../root/<part>` (empty). No part reads. All geometry specs are preflighted in one `bkPreflightGeometry(plans)` call and committed in history order with `bkCommitGeometryPlan(plan)`. |
| `edit` v1 | `action` in `transform`, `bevel`, `extrude`, `mirror`, `boolean` with the options and defaults from `scripts/edit.js` | Reads `target` (and `operand` for `boolean`); writes `target`. |
| `label` v1 | `action: "label"`, `labels` map keyed by known object ID or emitted object name | Keys are resolved at generation time to stable object IDs. Reads/writes those IDs. Unresolved or conflicting keys omit the revision without inventing targets. |
| `import` v1 | `action: "import"`, relative/external path | Never emitted; external contents and resulting imported IDs are not synthesized. A pure import history produces `script: None` and no file. Edits targeting imported IDs are omitted as `dependency_blocked`. Existing supported parts are independent of an import because `glb.js` only creates new imported datablocks. |

Unknown operation kinds, unsupported versions/actions/geometry ops, malformed parameters, and `sync` revisions are omitted. They are treated as unknown writes with an unknown part set: all existing known parts are tainted, later operations that read them are omitted with `dependency_blocked` and their `blocked_by` revisions, and only later creators of brand-new independent parts can resume. Already-tainted writes are propagated so dependent edits remain blocked. This keeps the report honest and prevents a later hole or transform from replaying against the wrong state.

Chronological call order is always preserved. Functions are grouped by part for hand editing, but `bkMain` calls them in recorded history order. For example, `boolean(A, B)` followed by moving `B` emits the boolean before the move; reordering by part would change the hole.

## Generated script format

A generated script is self-contained, trusted Psychoscript:

1. **Header and parameters.** A comment block records the source session, selected branch, tip, tip branch, status, units, and the trust boundary. Parameters and defaults come next in `bkDefaults`, with a comment for each parameter's type/unit/range/choices. `bkOverrides` reads the Psychoscript `params` global for one-run `--set` overrides; `bkPreflight` rejects unknown parameter names before any scene write.
2. **Hand-editable part functions.** Each part group has nameable spec and wrapper functions with unique zero-padded serial suffixes derived from emitted step order, for example `bkChairSpec_0001` / `bkBuildChair_0001`, `bkGeometrySpec_0003` / `bkBuildVase_0003`, `bkEditSeatCushion_0004`, `bkSetChairBackrest_0002`, and `bkLabelVase_0006`. Agents can edit a part function without touching other part functions.
3. **Runtime helpers.** Small helpers build a registry of existing scene IDs and planned claims, resolve available targets, register creator name/ID claims across namespaces, validate edit/backrest/label inputs, and convert post-write failure envelopes into thrown errors.
4. **Shared implementations embedded once.** `scripts/chair.js`, `scripts/backrest.js`, `scripts/geometry.js`, and `scripts/edit.js` are included once each when their operation is present. Each is wrapped in an isolated function scope, and its top-level entry `return` is removed; the generated file has one top-level `return await bkMain();`. `geometry.js` is reused through `bkPreflightGeometry` and `bkCommitGeometryPlan` rather than reimplementing geometry algorithms.
5. **Preflight.** `bkPreflight` validates overrides, creator parameters, planned names and IDs across all creators, geometry collisions in one batch call, edit targets/operands/options, backrest references, and label targets before writing anything.
6. **Recorded call order.** `bkMain` awaits the generated functions in history order and returns `{ ok: true, generated: true, changed: true, steps: N }`.

Any failure after a write has started throws, so Baku's `script.run` atomic rollback removes partial datablocks. In particular, `edit.js` returns `{ok:false,...}` response envelopes; the generated `bkRunEditStep` checks `ok === true` and throws on failure. `bkCommitGeometryPlan` and chair/backrest failures throw directly; `bkApplyLabels` throws on mismatched targets.

The script never writes `.blend` files, script files, or history. It uses no repository imports or relative module paths, so it runs from another working directory with no repository scripts and an old `BK_HOME`. Running a handwritten or generated script is trusted script execution; it does not create Baku Kit history revisions and is not a reverse-sync mechanism.

## Dependencies and start evidence

- **Empty start requires evidence.** Only `empty_start == true` from the resolver allows `complete`. `empty_start == false` always yields `partial` (or `nothing`) and keeps the warning that history start is not proven empty; codegen never derives start evidence from `gaps`, `recorded`, or inspection.
- **Empty baseline alone** has nothing to generate: `script: None`, `status: "nothing"`, no output file.
- **Old records or external starts** are partially replayable only for independent creators. Edits on baseline/imported parts have no known creator state and are omitted; the report lists the start omission or import revision in `blocked_by`.
- **Unknown writes taint existing state.** `sync` and unsupported/invalid operations block operations that read existing parts. New creators after the gap are independent and may resume, but the report is never complete.
- **Shared names/IDs are checked.** Creator claims are tracked per Blender namespace (collection, object, mesh, material) plus global `bk_id`; a second creator claiming the same name/ID is omitted as `write_conflict` rather than emitting a script that fails preflight.

## Handwritten scripts and `--set`

Handwritten Psychoscript files are trusted inputs to the run path. `--set` values parsed by `parse_overrides` are passed as the `params` JSON object for that one run; the file on disk is untouched. Generated scripts read those values from `bkDefaults` through `bkParam`, validate them before writes, and therefore apply overrides once per run without changing defaults or the source recording. A caller must pass the selected branch from `ResolvedHistory.branch` into `generate_with_context` so the report distinguishes it from the tip revision's original branch.

## Verification

Run the pure unit suite and the real Baku 0.7.5 integration suite:

```sh
cargo test --test codegen
cargo test --test codegen_baku
```

`tests/codegen_baku.rs` requires Baku 0.7.5 (`BK_BA` or `ba` on `PATH`) and skips with a notice when it is absent. Until the geometry prototype branch is merged, the codegen branch uses a local untracked copy of `scripts/geometry.js` for `include_str!`; the file is intentionally not committed by the codegen change.

The real Baku checks cover:

- vase `revolve` source vs generated part IDs, bounds, matrices, geometry fingerprints, labels, parent links, triangles and issues, plus a fixed-camera isometric Cycles preview comparison;
- enclosure `enclosure.body` (rounded box), `enclosure.panel` (extrude), `enclosure.knob` (revolve), and `enclosure.cable` (curve mesh) with the same comparisons and fixed-camera preview;
- all six geometry ops, chair + backrest + transform + geometry + label mixed history, and `boolean` before moving its operand;
- `--set seat_width=50cm` one-time overrides, source scene and generated file unchanged, and `--set` parsing units/errors;
- a hand-edited generated vase function run at two sizes, edit preserved across runs, source asset unchanged;
- preflight rejection of conflicting names/IDs and invalid/unknown overrides before any scene write;
- post-write edit failure converted to a thrown error with `rolled_back` and restored scene;
- partial mixed history with `sync` (`dependency_blocked` follow-up edits, independent new parts still emitted), and old records (`unproven_start`) still producing a runnable partial script.

`tests/codegen.rs` additionally checks report fields, selected vs tip branch, empty baseline/empty history, import-only and import-dependent cases, label/edit edge cases, all geometry parameter names, name-conflict omission, unique generated function names, single top-level return, one embedded copy per implementation, chronological call order, and `write_script` overwrite protection.

## Current limitations

- `import` mapping is intentionally not generated yet. Pure imports write no script; operations that depend on imported IDs are omitted. Supporting imported dependencies later requires a deterministic recorded result ID mapping and relative input path policy fixed before publication.
- `label` uses a small generated label helper for known object IDs; `glb.js` itself is not embedded. Label operations targeting baseline or imported objects are omitted as unresolved.
- Only version 1 operations in the tables above are accepted. New geometry operations or future modeling operations must be added to the Rust whitelist/schema and generated runtime entry exports; unsupported kinds are conservatively omitted.
- Supported edit/backrest/label dependencies are tracked by stable part IDs from emitted creators. Future operations that alter parent/child relations or share mesh data across objects would need explicit affected-ID metadata before they can be emitted safely.
- The generated script is a trusted source artifact. Hand edits are preserved in the file, but Baku Kit does not reverse-synchronize them into history, and `bk run`/`bk script` execution is not recorded as a history revision.
