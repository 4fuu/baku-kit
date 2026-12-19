# Parts: duplicate, instance, split, merge, replace and local components

`scripts/parts.js` implements Phase 2 part operations and an offline local component library for Baku 0.7.5 on CPU. It uses only Baku's Psychoscript globals (`C`, `D`, `bpy`, `ba`) and has no imports or network access. The `bk parts` CLI command embeds this script and records successful writes through the session history.

## Interface

Use the CLI command with positional operation and part:

```sh
bk parts <op> <part> '[options-json]'
```

`op` and `part` are positional. `<options-json>` is a JSON object, `@FILE`, or `-` for stdin; omit it for `library list`. The Rust command rejects `op` or `part` repeated inside `<options-json>` with `INVALID_ARGUMENT` (exit 2) before touching the scene. It passes the combined params object to the script:

```js
{ op, part, ...options }
```

For example, on a freshly generated chair:

```sh
bk --session parts-demo session reset
bk --session parts-demo chair --seat-width 0.44
bk --session parts-demo parts duplicate baku-kit/chair/v1/object/seat.cushion \
  '{"id":"dup-cushion","name":"CushionCopy","label":"Cushion Copy","translate":[0.5,0,0]}'
bk --session parts-demo parts library list
```

`bk parts library list` is read-only: it does not create a baseline, publish a revision, or take a snapshot. Every other `parts` operation writes through the normal history transaction and publishes a revision with `operation.kind: "parts"`, `version: 1`, and `params: {op, part, ...options}`. Validation errors leave the scene and history unchanged; interrupted or uncertain writes follow the reconciliation rules in [modeling.md](modeling.md#safe-recovery). The script can also be invoked directly with `bk script` or `ba script.run` for diagnostics, using the same `{op, part, ...options}` params object.

`<part>` is a unique non-empty string `bk_id` on a scene object for `duplicate`, `instance`, `split`, `merge` and `replace`; it is a component kind for `library`. Numeric or other non-string IDs never match. Duplicate string IDs are rejected before selection. `library` accepts `part: "list"` to return the local catalog without creating anything.

Supported operations:

| Operation | `part` | Purpose |
| --- | --- | --- |
| `duplicate` | unique `bk_id` of MESH/EMPTY | Deep copy with independent mesh data |
| `instance` | unique `bk_id` of MESH/EMPTY | Copy objects sharing mesh datablocks |
| `split` | unique `bk_id` of MESH | Split loose islands, material slots or selected faces |
| `merge` | unique `bk_id` of target MESH | Merge donor MESH parts into the target |
| `replace` | unique `bk_id` of MESH | Replace target geometry with another part or library component |
| `library` | `list` or `hinge`/`handle`/`gear`/`screw`/`cable`/`railing` | List or create an offline component |

All dimensions are metres, rotations and selectors use degrees where documented, Z is up, X is width, and -Y is front. `METRIC` scenes with a positive finite `scale_length` apply the same metre conversion as `scripts/inspect.js`, `scripts/edit.js` and `scripts/chair.js`.

### Results and errors

Success returns a structured envelope (inside `bk`'s `data.result` wrapper, or the `bk script`/`ba script` wrapper):

```json
{
  "ok": true,
  "op": "duplicate",
  "read_only": false,
  "changed": true,
  "part": {"id": "...", "label": "...", "name": "...", "type": "MESH", "parent": "..."},
  "result": {"mode": "copy", "data_sharing": "independent", "created": []}
}
```

`library` with `part: "list"` is read-only: `ok: true`, `read_only: true`, `changed: false`, `part: null`, and `result.components`.

Every validation, target, collision, selector or component error detected before the first scene write returns `ok: false` with `changed: false` and structured details:

```json
{
  "ok": false,
  "op": "duplicate",
  "changed": false,
  "error": {
    "code": "ID_CONFLICT",
    "message": "bk_id 'seat' already exists",
    "hint": "Choose an unused bk_id or omit id to derive a unique one",
    "details": {"id": "seat"}
  }
}
```

Error codes include `INVALID_PARAMS`, `INVALID_OP`, `INVALID_PART`, `INVALID_OPTION`, `TARGET_NOT_FOUND`, `DUPLICATE_TARGET_ID`, `TARGET_NOT_MESH`, `UNSUPPORTED_PART_TYPE`, `ID_CONFLICT`, `NAME_CONFLICT`, `MATERIAL_NOT_FOUND`, `PART_HAS_CHILDREN`, `INVALID_SELECTION`, `SELECTION_NOT_APPLICABLE`, `SPLIT_NOT_APPLICABLE`, `INVALID_TRANSFORM`, `UNSUPPORTED_MESH_DATA`, `UNSUPPORTED_LOOSE_GEOMETRY`, `COMPONENT_UNKNOWN` and `INVALID_COMPONENT_PARAM`.

Object names, mesh names, material names, collection names and `bk_id` values across object, mesh, material and collection datablocks are checked before writing. Explicit `id`/`name` collisions return `ID_CONFLICT`/`NAME_CONFLICT`; automatic derived names/IDs are disambiguated deterministically against the same planned and existing sets. Object and mesh names are limited to 63 characters.

After the first write, verification failures throw an `Error` instead of returning `ok: false`. Baku `script.run` rolls the scene back when a script throws (`SCRIPT_ERROR` with `details.rolled_back: true`). For example, a finite but unrepresentable `translate: [1e308, 0, 0]` fails during matrix assignment after the clone is created; the session returns a thrown error and the scene is restored. The tests assert both the pre-write structured error envelope and this thrown rollback path.

## duplicate and instance

```json
{"id": "new-root-id", "name": "NewName", "label": "New Label",
 "translate": [0.5, 0, 0], "recursive": true}
```

- `duplicate` creates new mesh datablocks for every copied MESH; `instance` keeps `clone.data === source.data`. Both copy the target's MESH/EMPTY descendants by default (`recursive: true`), preserving parent/child links, local transforms, parent inverse, world transforms, modifiers, custom properties and material slots. Set `recursive: false` to copy only the target object.
- New objects are linked into the source object's collections. The root copy stays in its original parent; copied descendants are reparented to the corresponding copied parent.
- World transforms match the source. An optional `translate` is a world-space offset in metres applied to the root copy, moving its descendants with it.
- Default labels append ` Copy` or ` Instance`; default root IDs append `/copy` or `/instance`; child IDs append the relative source-ID suffix under the new root ID. Duplicate mesh names append `_Mesh` and mesh IDs append `/mesh`; duplicated meshes also update `bk_object_id` when present.
- `duplicate`'s copied mesh props preserve source metadata with a new unique mesh `bk_id` and label; `instance` shares all mesh props because the datablock is shared.

Verified behavior on the default chair cushion (`0.46 m` wide, `888` faces, `890` vertices, materials `BK_Chair_Wood_Upholstery` and `BK_Chair_Wood_Hardware`):

| Check | Result |
| --- | --- |
| `duplicate` cushion (`dup-cushion`, `CushionCopy`) | `mesh_shared: false`, mesh `CushionCopy_Mesh`, mesh ID `dup-cushion/mesh`, same matrix/bounds/geometry fingerprint and materials |
| `instance` cushion (`inst-cushion`, `CushionInst`) | `mesh_shared: true`, same mesh name and ID `baku-kit/chair/v1/mesh/seat.cushion`, source mesh users became 2 |
| `duplicate` of EMPTY `backrest.pivot` with `translate:[0.5,0,0]` | Created pivot, shell and frame copies with parent links `pivot-copy -> pivot-copy/backrest.shell|frame`; every world matrix shifted by exactly `+0.5 m` on X; independent meshes and identical material slots |
| Save, shutdown and reopen in a fresh session | Same IDs, labels, parents, matrices, bounds, geometry fingerprints and data sharing (`instance` linked, `duplicate` independent); `duplicate_ids: []` |
| Direct write to `orig.data.vertices[0].co.z += 0.05` | Original and instance changed to the same geometry; duplicate kept its previous geometry fingerprint and bounds |

### Difference from `bk edit` copy-on-write

`scripts/edit.js` detaches a shared mesh when a single-part mesh edit runs (`ensureSingleUser`, called by bevel, extrude, vertex transform and deformers, inset, subdivide, smooth, weld, remesh, sculpt and boolean). The copy paths preserve mesh custom properties while keeping every independent mesh's ID unique and associated with its object:

- `ensureSingleUser`: copying a shared mesh for an instance or non-owner assigns the edited object a unique `<object-bk_id>/mesh` ID (with `-2`, `-3`, ... on collision) and updates `bk_object_id`; the old shared mesh keeps its original identity for the remaining users.
- Editing the owner of a shared mesh while other users remain keeps the original mesh ID and `bk_object_id` on the edited object. The old shared datablock stays with the remaining users and gets a unique ID derived from a deterministic remaining owner (sorted by object name), with `bk_object_id` updated accordingly.
- `rebuildMirror` (mirror), `commitRebuiltMesh` (bridge and loop_cut) and the evaluated result copy in boolean apply the same identity rules. Boolean also restores custom mesh properties from the prepared target mesh because `tempMesh.copy()` does not carry them.
- Editing a mesh with a single user keeps its existing custom properties unchanged.

Verified through the built `bk` binary on an ID-bearing chair cushion (`baku-kit/chair/v1/object/seat.cushion`, mesh ID `baku-kit/chair/v1/mesh/seat.cushion`, `bk_object_id` set):

1. `duplicate` creates `dup-cushion` with mesh ID `dup-cushion/mesh` and `bk_object_id: "dup-cushion"`; `instance` creates `inst-cushion` sharing the source mesh (`users: 2`).
2. `bk --session cow-chair edit transform inst-cushion '{"selection":{"by":"normal","normal":[0,0,1],"min_dot":0.9},"translate":[0,0,0.01]}'` succeeds with `scope: "vertices"`. The source keeps `baku-kit/chair/v1/mesh/seat.cushion` and its object association (`users: 1`); `inst-cushion` gets `inst-cushion/mesh` and `bk_object_id: "inst-cushion"` with the label and materials preserved; the duplicate is untouched. All mesh datablock IDs remain unique and every independent mesh's `bk_object_id` matches its object.
3. Saving, closing and reopening the `.blend` in a new session preserves the IDs, `bk_object_id` associations, hierarchy, geometry fingerprints and bounds.
4. Copying again from the edited instance produces an independent duplicate `inst-copy` (`inst-copy/mesh`, `bk_object_id: "inst-copy"`) and a shared instance `inst-copy-inst` (`inst-cushion/mesh`, `users: 2`). Editing `inst-copy-inst` afterwards detaches only it to `inst-copy-inst/mesh` with `bk_object_id: "inst-copy-inst"`.
5. The synthetic shared-box regression also checks owner-direction detach, mirror, boolean and bridge copy paths: `cow-inst-a` detaches to `cow-inst-a/mesh`; editing the owner `cow-source` keeps `cow-source/mesh` on the source and moves the remaining old mesh to `cow-inst-b/mesh`; mirror/boolean/bridge instances get their own unique IDs and preserve custom labels. Whole-object `bk edit transform` still moves an instance without detaching its mesh.

`duplicate` creates independent data by construction and also gives the copy a new mesh `bk_id`; `instance` deliberately shares both data and mesh metadata. `bk edit` detaches only the edited object for mesh edits; mesh datablock names may still receive Blender's `.001` suffix, while `bk_id`/`bk_object_id` follow the rules above.

## split

```json
{"by": "loose" | "material" | "selection", "selection": { ... },
 "id_prefix": "...", "name_prefix": "...", "label_prefix": "..."}
```

`by` defaults to `loose`. The source retains its `bk_id`, name, label, parent, object properties, world transform and complete original material slot list. New parts copy the source transform/hierarchy, collection membership, full material slot list, face material assignments, smooth flags, UV layers and mesh custom properties; their `bk_object_id` and `bk_id`/`bk_label` are updated.

- `loose`: connected face islands by shared vertices, ordered by each island's lowest face index. Group 0 stays on source; remaining groups become new parts.
- `material`: faces grouped by material index, ordered by slot index. At least two used material indices are required; group 0 stays on source and each other used material group becomes a new part. Every resulting mesh keeps all original slots.
- `selection`: the same selector schema as `scripts/edit.js` (`part`, `region`, `normal`, `edge_angle`, `connectivity`). Selected faces become one new part; unselected faces stay on source. A face-producing selection is required, `edge_angle` selects no faces, and selecting all or no faces is rejected before writing.
- Generated part `k` (1-based) has ID `<id_prefix>.<k>`, mesh ID `<id_prefix>.<k>/mesh`, object name `<name_prefix>_<k>`, mesh name `<name_prefix>_<k>_Mesh`, label `<label_prefix> <k>`. Defaults are `<source-id>/split`, `<source-name>_Split`, and `<source-label> Split`. Explicit prefixes that would collide with existing objects, meshes or IDs fail in preflight; automatic prefixes choose a free suffix.
- Rebuilding a mesh whose datablock is shared with another object detaches the target onto its own mesh while preserving custom mesh properties. Non-owner instances get a unique `<target-bk_id>/mesh` ID (with `-2`, `-3`, ... on collision) and `bk_object_id` set to the target; the old mesh keeps its owner's identity. When the target owns the shared mesh, the rebuilt target keeps its original `bk_id` and `bk_object_id`, while the old mesh stays with the remaining users under a deterministic owner (sorted by object name, preferring objects with a `bk_id`) with a unique `<remaining-bk_id>/mesh` ID and updated `bk_object_id`. Without an owner ID, `<old-id>__detached` is used and stale `bk_object_id` is removed. `merge` and `replace` use the same rules.

Measured examples:

| Fixture / operation | Observed result |
| --- | --- |
| Default chair cushion (`888` faces: 600-face island + 288-face piped island), `by:"loose"` | Source faces became `600`; one new part `.../split.1` with `288` faces, `288` vertices; both zero issue counts in `inspect` |
| Same cushion, `by:"material"` | Same split: 600 faces in slot-0 group, 288 faces in slot-1 group; full slot list preserved on both; `UVMap` values copied exactly |
| Custom 3-island mesh with 2 materials, UVs, alternating smooth flags and custom props | Three parts with `6` faces each; face materials `[0,...]`, `[1,...]`, `[0,...]`; smooth flags and UV floats preserved per face; parent matrix identical; `inspect` issues all zero |
| Default chair cushion, `by:"selection", {"by":"normal","normal":[0,0,1],"min_dot":0.9}` | Selected `172` faces (`229` vertices, `400` edges) moved to new part; source kept `716` faces; union of source/new bounds equals original cushion bounds |
| Split an instance of the cushion with explicit `cust-split`/`CustomSplit`/`Custom Part` prefixes | New part `cust-split.1`, `CustomSplit_1`, mesh `CustomSplit_1_Mesh`, ID `cust-split.1/mesh`; instance became `600` faces with mesh ID `split-inst/mesh` and `bk_object_id: "split-inst"`; original stayed `888` faces with original mesh ID and owner association |

Preflight rejects one-island `loose` or single-material splits (`SPLIT_NOT_APPLICABLE`), face-less or full-face selections, invalid selectors, and colliding prefixes without modifying the scene.

## merge

```json
{"parts": ["donor-bk-id", "..."], "remove_sources": true}
```

`parts` is a required non-empty array of unique donor MESH `bk_id` values; `remove_sources` defaults to `true`. The target keeps its ID, label, parent, world transform, object custom props and mesh custom props.

- Donor geometry is transformed into the target's local space (`inverse(target.matrix_world) * donor.matrix_world`); mirrors (negative determinant) reverse donor face winding so normals stay outward. Target geometry stays first, donor geometry follows in input order.
- Material slots remain target slots first, then donor material slots appended by material name. Target face material indices are unchanged; donor face indices are remapped. Donor-only material slots are appended once.
- Smooth flags are preserved per face. UV layers are the union of target layers first and donor-only layers afterward; missing donor layers get zero UVs and target faces get zero values in donor-only layers.
- Base meshes are rebuilt with face geometry, material slots, smooth flags, UV layers and custom properties. Meshes carrying vertex groups, shape keys, custom attributes/normals or loose vertices are rejected with `UNSUPPORTED_MESH_DATA`/`UNSUPPORTED_LOOSE_GEOMETRY`. Wire-only edges not carried by faces are not preserved by rebuilt meshes.
- When `remove_sources: true`, donors must have no child objects (`PART_HAS_CHILDREN`); donor objects are removed and their mesh datablocks are removed only if no other users remain and no fake user is set. With `remove_sources: false`, donors are untouched and their geometry is also merged into the target.
- Shared target and donor meshes follow the same identity rules as split. A non-owner target gets `<target-bk_id>/mesh` and `bk_object_id` target; an owner target keeps its original identity while the old shared mesh moves to the remaining deterministic owner. When `remove_sources: true` removes a donor owner whose mesh is still used by surviving objects, the mesh is reassigned to a deterministic surviving owner with a unique `<remaining-bk_id>/mesh` ID and `bk_object_id` updated; meshes with no users and no fake user are removed.

Measured fixture (`FixtureTarget`: 16 vertices, 12 faces, materials `FixtureMat1, FixtureMat2`, `UVMap`; `FixtureDonor` under a rotated/scaled parent: 8 vertices, 6 faces, materials `FixtureMat3, FixtureMat1`, `UVMap, UV2`; `FixtureDonor` world bounds unioned with target):

| Check | Result |
| --- | --- |
| Target after merge | 24 vertices, 18 faces; same ID/label/parent/matrix/mesh props; slots `FixtureMat1, FixtureMat2, FixtureMat3` |
| Face materials / smooth | Target 12 faces unchanged, donor `[0,1,0,1,0,1]` remapped to `[2,0,2,0,2,0]`; smooth flags concatenated unchanged |
| Transforms / bounds | `inverse(target) * donor` matched every donor vertex; merged `inspect` bounds equal the union of pre-merge target/donor bounds; `inspect` issues all zero |
| UVs | Target `UVMap` preserved, donor `UVMap` appended; target corners in `UV2` are `0.0`; donor `UVMap`/`UV2` values preserved |
| Mirrored donor (`scale [-1,1,1]`) | 12 faces, outward normals (`inspect` issues all zero), bounds `[0..0.8, 0..0.5, 0..0.3]` = union |
| No-material target + donor | 12 faces, 16 vertices, `material_slots: []` |
| Donor with a child | `PART_HAS_CHILDREN`, scene unchanged |
| `remove_sources: false` on chair cushion + apron | Cushion grew to `1488` faces; apron stayed bit-identical in probe; `removed: []` |
| Merge into a cushion instance | Instance detached to `1488` faces and mesh ID `merge-inst/mesh` with `bk_object_id: "merge-inst"`; original cushion stayed `888` faces with original mesh ID and owner association |

## replace

Requires exactly one of `with` or `component`:

```json
{"with": "donor-bk-id"}
{"component": "hinge", "component_params": {"width": 0.08}}
{"component": {"kind": "gear", "params": {"teeth": 12, "outer_radius": 0.05}}}
{"component": "screw", "material": "ExistingMaterialName"}
```

The target must be a MESH part. It keeps its ID, name, label, parent, world transform, object custom properties, mesh custom properties and mesh name. Its original material slots stay at their indices; materials required by the replacement are appended by name when missing.

- `with`: copies the source mesh's local geometry, face material assignments, smooth flags and UV layers into the target local frame. The source object transform is not applied; the target transform places the new shape. Material assignments map by material name into the target slot list, appending source materials only when needed. The source object stays untouched. Replacing with the target itself is rejected.
- `component`: runs the same local component builders as `library`. Component geometry is in metres and is divided by the target's physical world scale per local axis, so rendered dimensions in metres remain the component's physical dimensions even in `METRIC` scenes (`scale_length = 0.01`) or under scaled parents. Component faces use target material slot `0` unless `material` names an existing material; that material is found in or appended to the target slots and assigned to all component faces. `component` may be a kind string with optional `component_params`, or an object with `kind` and optional `params`.
- Rebuilt target meshes preserve target mesh custom properties and follow the split/merge shared identity rules: non-owner instances get `<target-bk_id>/mesh` and `bk_object_id` target, owners keep original identity while the old shared mesh moves to the remaining deterministic owner, unique targets keep their props, and meshes whose owner disappears get target-associated identity. The old mesh datablock is removed if unused. Unsafe mesh data (vertex groups, shape keys, custom attributes/normals) and loose source geometry are rejected in preflight.

Measured examples:

| Check | Result |
| --- | --- |
| Fixture target replaced `with` donor | Target identity, matrix, object/mesh props and target material prefix preserved; slots `FixtureMat1, FixtureMat2, FixtureMat3`; target 8 vertices/6 faces matching donor local geometry; face materials `[2,0,2,0,2,0]`; smooth and both UV layers match donor; source unchanged; `inspect` issues zero |
| Same target replaced with `component:"hinge"` (defaults) | Target matrix/props/slots preserved; 76 vertices, 46 faces, all material index 0, no UV layers, issues zero |
| Fixture islands replaced with object-form gear (`teeth 12`, `outer_radius 0.05`, `bore_radius 0.012`) | Target parent/matrix/props/mesh props/slots preserved; 192 vertices/192 faces; normalized params include defaults (`tooth_depth 0.008`, `thickness 0.012`); issues zero |
| `fixture-single-box` (slot `FixtureMat1`) replaced with screw + `material:"FixtureMat2"` | Slots appended to `[FixtureMat1, FixtureMat2]`; 60 vertices/90 edges/36 faces; every face material index `1` |
| No-material target replaced with cable | Slots stay `[]`; 200 vertices, 194 faces, no UV layers, issues zero |
| Metric-scene box replaced with gear (`outer_radius 0.05`) | Target matrix stayed identity; physical bounds spans `0.0998 × 0.0998 × 0.012 m`; target slot `MetricMat` preserved; 256 faces/vertices; issues zero |
| Library gear `g` + instance `i`, then replace `i` with `component:"screw"` | `g` stays 256 faces/512 edges/256 vertices with `g/mesh` and `bk_object_id: "g"`; independent `i` has 60/90/36 vertices/edges/faces with `i/mesh`, `bk_object_id: "i"` and preserved `Gear Mesh` label; `inspect` duplicate IDs `[]` |

## Local component library

`{"op":"library","part":"list"}` returns the read-only local catalog (`schema: "baku-kit/parts/library/v1"`) with all six kinds, axes descriptions, defaults and allowed ranges. Creating a component:

```json
{"op": "library", "part": "hinge", "id": "cabinet-hinge-1",
 "name": "CabinetHinge1", "label": "Cabinet Hinge",
 "parent": "optional-parent-bk-id", "location": [0.5, 0, 0],
 "rotation_deg": [0, 0, 90], "material": "OptionalExistingMaterial",
 "params": {"height": 0.1, "width": 0.08}}
```

- Geometry is generated locally in `scripts/parts.js` in metres; there are no network requests, imports or external assets. `replace` reuses the same builders.
- Default ID is `baku-kit/parts/library/v1/object/<kind>` (unique suffix `-2`, ... on collision); default object name is `BK_Library_<Label>`; default label is the component label. Default material is `BK_Library_<Label>_Material` with ID `baku-kit/parts/library/v1/material/<kind>`; passing `material` reuses an existing material datablock by exact name.
- `parent` must name a unique MESH/EMPTY `bk_id`. `location` is a local offset in metres and `rotation_deg` is local XYZ Euler degrees. Physical component size in metres is preserved under `METRIC` `scale_length` and a parent's uniform scale/rotation by choosing the object's local scale compensation.
- Objects and meshes carry `bk_library`, `bk_component`, `bk_component_params` (JSON string of normalized params), `bk_kind`, `bk_role`, `bk_units`, mesh `bk_object_id`, and object `bk_library_axes`. Geometry is single-material slot 0 and closed; `inspect.js` reports zero suspect normals, degenerate faces and non-manifold edges for all default/custom test variants.

| Kind | Axes | Defaults (metres unless noted) | Additional validation |
| --- | --- | --- | --- |
| `hinge` | Pin along Z from base Z=0; leaves span X, thickness along Y | `height 0.10`, `width 0.09`, `thickness 0.003`, `knuckle_radius 0.006`, `pin_radius 0.003`, `pin_extension 0.003` | `width > 2*knuckle_radius + 0.001`; `pin_radius < knuckle_radius` |
| `handle` | Bar along X; projection along +Y from mounting plane Y=0; Z up | `width 0.16`, `projection 0.045`, `bar_radius 0.008`, `mount_radius 0.014`, `corner_radius 0.01`, `mount_height 0.006` | `width > 2*max(bar_radius,mount_radius)+0.001`; `projection > 1.5*bar_radius`; `corner_radius <= min(width/4, projection/3)`; `mount_height < projection - bar_radius` |
| `gear` | Axis along Z, centered at origin, thickness spans Z | `teeth 16` (int 6-96), `outer_radius 0.06`, `tooth_depth 0.008`, `thickness 0.012`, `bore_radius 0.012` | `tooth_depth < outer_radius`; `bore_radius = 0` or `< 0.9*(outer_radius - tooth_depth)` |
| `screw` | Axis along Z from tip Z=0 to head top Z=length | `shaft_radius 0.0035`, `length 0.035`, `head_radius 0.0075`, `head_height 0.004`, `tip_length 0.004`, `head "hex"` (`hex`/`round`) | `head_radius > shaft_radius`; `length > head_height + tip_length` |
| `cable` | Runs along X from -length/2 to +length/2; sags toward -Z; Y=0 | `length 0.30`, `sag 0.08`, `radius 0.006`, `segments 24` (int 4-256), `sides 8` (int 3-32) | Parameter ranges only |
| `railing` | Spans X centered at origin; base Z=0 to height; depth along Y | `length 0.90`, `height 0.90`, `post_radius 0.02`, `rail_radius 0.016`, `posts 2` (int 2-64), `rails 2` (int 1-4), `balusters 0` (int 0-64) | `length > 4*post_radius`; post spacing `>= 2*post_radius`; `height > 3*rail_radius + 0.005` |

Measured default/custom catalog checks: all six custom components built with the expected 76/46 (hinge), 224/188 (handle), 192/192 (gear), 96/54 (round screw), 168/162 (cable) and 176/106 (railing) vertex/face counts; `library` inside a metric scene with a rotated/scaled parent produced physical bounds `0.05 × 0.2 × 0.028 m` for a `0.2 m` handle at the expected physical centre.

## Verification and current limitations

Run the regression suite with Baku 0.7.5 and a built `bk` binary (for the copy-on-write section):

```sh
BK_BA=/path/to/ba BK=/path/to/bk bash tests/parts.sh
```

The suite exercises the merged params contract directly through `ba script`, plus `bk script`, `bk sync`, `bk edit` and `bk session save/open` for the copy-on-write and reopen checks. It asserts:

- 6 library components build locally, are closed/manifold, carry metadata, work in metric scenes and reject bad params/names/IDs/materials/parts without mutation.
- `duplicate`/`instance` independence/sharing, pivot subtree hierarchy and world transforms, save/reopen IDs/geometry/sharing, direct shared-mesh mutation, and `bk edit` copy-on-write detachment with unique associated mesh IDs on instances, owners, duplicates, mirror, boolean and bridge paths, including real-chair save/reopen/re-copy.
- `split` loose/material/selection groups, UV/smooth/material/property preservation, prefix preflight, shared-target detachment with owner separation and errors.
- `merge` across transformed/mirrored parents, material remapping/appending, UV union, bounds union, donor removal/retention, child-donor refusal, shared-target detachment, owner separation and surviving references after donor owner removal.
- `replace` with parts and components, material override, no-material targets, metric sizing, target identity/transform/property preservation and shared instance/owner separation.
- Structured pre-write errors leave the scene unchanged; a post-write matrix failure throws and Baku rolls back the whole scene.

`tests/runtime.rs` covers CLI argument assembly, read-only `library list` (no baseline or history record), and revision recording.

Current limitations and gaps:

- Successful `bk parts` writes publish history revisions with their operation params, but code generation does not support the `parts` operation kind. `bk codegen` omits those revisions and taints existing parts; see [codegen.md](codegen.md#supported-operations).
- Operations edit base mesh data; modifiers are copied by `duplicate`/`instance` but are not applied by split/merge/replace. Inspect evaluated results with `bk inspect` after modifier-stack interactions.
- Rebuilt meshes (split, merge, replace, detach) preserve face geometry, material slots, smooth flags, UV layers and custom properties, but refuse meshes with vertex groups, shape keys, custom attributes/custom normals or loose vertices. Wire-only edges are not carried through rebuilds.
- `duplicate`/`instance` support MESH and EMPTY parts; split/merge/replace require MESH. Merge refuses donors with children when removing them so the remaining hierarchy is not broken.
- Components are simple closed single-material meshes with flat faces; they are local parametric geometry, not a general mechanical constraints/rig library. `replace` component faces use target slot 0 unless a material override is supplied.
- Baku's `ba script` output may spill large results to `result_file`; the Rust script result reader resolves this automatically, and the test harness normalizes spilled files before validating. No network or GPU rendering is used.
