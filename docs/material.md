# PBR materials, slots and procedural effects

`scripts/material.js` authors PBR materials, assigns material slots and face scopes, and applies procedural patterns and wear effects for Baku 0.7.5. Use the CLI command with positional operation and part:

```sh
bk material <op> <part> '[options-json]'
bk material create chair/seat '{"slot":0,"faces":"all","name":"SeatOak","preset":"wood"}'
```

`op` and `part` are positional and must not be repeated inside `<options-json>`. The command merges them into the single Psychoscript params object `{op, part, ...options}`; `<options-json>` is a JSON object, `@FILE`, or `-` for stdin and may be omitted when the operation has no options. For direct diagnostics, invoke the same object with Psychoscript `script.run`:

```sh
"$BA" --session demo script.run --path scripts/material.js \
  --params '{"op":"create","part":"chair/seat","slot":0,"faces":"all","name":"SeatOak","preset":"wood"}'
```

The tests invoke `ba script.run --path scripts/material.js` directly, matching the Phase 2 script suites. See [docs/runtime.md](runtime.md) for the pinned Baku 0.7.5 install.

## Common contract

Units are metres in world space, +Z is up, +X is width and the front faces -Y. Every operation accepts:

| Name | Type | Meaning |
| --- | --- | --- |
| `op` | string, required | `create`, `update`, `assign` or `inspect`. |
| `part` | nonempty string, required | Unique string `bk_id` of an active-scene `MESH` part. Numeric IDs never match; duplicate string IDs are rejected with `DUPLICATE_TARGET_ID`. |
| `slot` | integer `>= 0` | Explicit zero-based material slot index. Required for `create`, `update` and `assign`; optional filter for `inspect`. |
| `faces` | face scope, required for mutating ops | Explicit face domain: `"all"`, an index array `[0,1,...]`, `{"by":"indices","indices":[...]}` or `{"by":"region","min":[x,y,z],"max":[x,y,z],"space":"world"|"local"}`. Indices are zero-based, unique and in range. Region faces are selected by polygon centroid in world metres (default) or local mesh coordinates multiplied by scene `scale_length` (metres). |
| `name` | string, 1 to 63 characters | Resulting material datablock name for `create`/`update`. If omitted, `create` derives `BK_Mat_<slug>_<slot>[_<preset>]`; `update` derives a copy name only when copy-on-write is required. |

Slots and face scopes are never implicit:

- `create` appends the next empty slot (`slot` must equal the current slot count) and assigns the resolved face scope to it. Creating slot 0 on a mesh with no slots applies to every face, so the face scope must be `"all"`.
- `update` requires an existing populated slot and its `faces` must resolve to **exactly** the faces currently using that slot. Pass exact indices, or `"all"` when every face uses the slot.
- `assign` requires an existing populated slot and reassigns exactly the resolved face scope to that slot. A no-op assignment succeeds with `changed: false`, empty `affected` and empty `writes`.
- `inspect` is read-only and accepts an optional `slot` filter.

## Operations

### `create`

Creates a new material from a preset, explicit PBR values, external textures, a procedural pattern and/or procedural effects, then appends it to the target mesh at `slot` and sets `material_index = slot` on the face scope. Existing slots and faces outside the scope keep their assignments. Name and `bk_id` collisions are rejected before writing.

```json
{
  "op": "create",
  "part": "sample/a",
  "slot": 1,
  "faces": [2, 3, 4],
  "name": "SampleAccent",
  "preset": "metal",
  "base_color": "#2d7fb8",
  "roughness": 0.35,
  "textures": {
    "base_color": {"path": "/abs/textures/albedo.png", "uv": "AccentUV"},
    "roughness": {"path": "/abs/textures/orm.png", "channel": "g"},
    "normal": {"path": "/abs/textures/normal.png", "uv": "AccentUV", "strength": 0.7, "convention": "+Y"}
  }
}
```

### `update`

Updates the material in an existing `slot`. A non-structural update (explicit Principled scalar options such as `base_color`, `metallic`, `roughness`, `ior`, etc., optionally with `name`) is applied **in place** after copy-on-write isolation. The update resolves the active `Material Output` node's directly linked `Principled BSDF`, requires every explicitly requested scalar socket to be unconnected, and writes only those requested sockets. Every other node, link, socket value and procedural parameter remains untouched, so a hand-edited pattern or effect parameter (for example a changed Wave `Distortion`) survives a scalar-only update. If an explicitly requested scalar input is connected to a texture, pattern or effect chain, the update rejects before writing with `BINDING_CONFLICT` kind `requested_input_connected`; pass an explicit `textures`, `pattern` or `effects` replacement to rebuild that region instead.

Before any write, `update` still reconciles live bindings with stored metadata. Live scalar values and direct texture bindings are captured from the live node tree, blend-relative `//` image paths are resolved against the current `.blend` directory, and correctly located image datablocks are reused instead of loading old absolute paths or creating `.001` duplicates. Captured bindings keep their UV layer, mapping, interpolation, extension, alpha mode, packed channel and normal strength. This preserves direct edits such as a swapped base-color image or hand-edited metallic value and keeps relocated copies independent of the original texture directory.

Stored pattern/effects/AO/height records are preserved only when the live graph structure still represents them; live texture nodes are re-read from their current location. Explicit options override live values or channels. Pass `pattern: null`, `effects: null` or a texture channel set to `null` to remove fields; passing `preset` starts from that preset's defaults. A material without `bk_spec` can still receive an in-place scalar update: its live graph is preserved, and metadata is reported as `unverified` rather than pretending it was synchronized.

Metadata honesty is tracked explicitly. `create` and successful structural rebuilds write a graph snapshot (`bk_graph_snapshot`) and mark `bk_metadata_sync: "synced"`. An in-place scalar update compares the live graph against that recorded snapshot: when identical, metadata stays `synced`; when the live graph differs (for example a hand-edited procedural parameter) or no snapshot exists, the result reports `metadata.status` `"stale"` or `"unverified"`, `metadata.synced: false`, `recorded_spec_complete: false`, and a `material.metadata_sync` warning check. Requested scalar fields and recaptured direct texture paths are written, but arbitrary procedural node parameters are not recaptured and recorded `bk_spec` fields for unrequested nodes must not be treated as synchronized when that status is not `synced`.

A structural update (`preset`, `textures`, `pattern` or `effects`) rebuilds the node tree from the reconciled spec only when the recorded graph snapshot proves the live graph matches the record except for changes inside the explicitly replaced regions (pattern, effects, or requested texture channel). Missing/invalid snapshots, hand-edited nodes or links outside the requested region, unrecorded live nodes, or unmanaged hand-built graphs that cannot be captured all reject **before writing** with `BINDING_CONFLICT`, `changed: false`, and `error.details.conflicts`; no mesh, material or image clones are created. Explicit `pattern` replacement may rebuild the pattern region even when old pattern parameters were tuned by hand, and a successful rebuild writes a new snapshot and marks metadata `synced`. Live binding conflicts unrelated to the request (for example a recorded texture channel replaced by an unrecognized procedural chain, an unresolved/missing/incorrectly coloured image binding, or a procedural record contradicted by a direct texture) also reject pre-write with `BINDING_CONFLICT`. Passing an explicit replacement for the conflicted channel or pattern lets the request win.

If the material is shared by another slot, object or mesh, copy-on-write clones it before applying in-place writes or rebuilding nodes. If the slot is data-linked and its mesh has more than one user, the mesh is copied first, preserving UV layers, material slots and face assignments, and the detached mesh receives owner/non-owner identity following the parts rules below; then the material clone is bound to the target mesh's slot. Object-linked slots (`slot.link === "OBJECT"`) keep the shared mesh untouched and only clone an object-override material when it is shared.

```json
{
  "op": "update",
  "part": "sample/a",
  "slot": 1,
  "faces": [2, 3, 4],
  "textures": {
    "base_color": {"path": "/abs/textures/albedo_changed.png", "uv": "AccentUV"}
  }
}
```

Copy names are deterministic: `<old_name>_<8-hex hash of old_name|part|slot>`, truncated to 63 characters and suffixed with `_2`, `_3`, ... if that name already exists. The old material keeps its name, graph and users. An exclusive material is updated in place and keeps its existing `bk_id`.

### `assign`

Reassigns an explicit face scope to an existing populated slot without changing material nodes. Shared mesh data is copied before changing face `material_index` values, with the detached mesh identity following the same parts owner/non-owner rules as `create` and `update`. Returns the number of faces whose index actually changed.

### `inspect`

Returns a read-only inventory of the target part: UV layers, every slot (`index`, `link`, `slot_name`, `material`, `material_bk_id`, `data_material`, `data_material_bk_id`, `face_count`), detailed material reports (PBR inputs, node types/counts, image paths/colour spaces/alpha modes/sizes, packed channel map, alpha convention, normal map space/UV, texture UV names, procedural node types), `checks` and `losses`. It never writes scene datablocks or images.

## PBR channels and textures

Scalar options accepted by `create` and `update`:

| Option | Rules | Default |
| --- | --- | --- |
| `base_color` | `#RGB`/`#RRGGBB` or sRGB `[r,g,b]` in 0..1; converted to linear for Principled BSDF | `#CCCCCC` |
| `metallic`, `roughness`, `alpha`, `specular`, `transmission`, `coat`, `coat_roughness`, `sheen`, `sheen_roughness`, `subsurface`, `anisotropic` | finite 0..1 | `0`, `0.5`, `1`, `0.5`, `0`, `0`, `0.03`, `0`, `0.5`, `0`, `0` |
| `ior` | finite 1..3 | `1.5` |
| `subsurface_scale_m` | finite metres > 0 | `0.001` |
| `subsurface_radius` | positive relative `[r,g,b]` | `[1, 0.2, 0.1]` |
| `emission_color` | sRGB `#RGB`/`#RRGGBB` or `[r,g,b]` 0..1 | `#000000` |
| `emission_strength` | finite `>= 0` | `0` |

External textures are passed under `textures` keyed by channel:

| Channel | Principled target | Colour space | Notes |
| --- | --- | --- | --- |
| `base_color` | Base Color (+ Alpha if `alpha: true`) | `sRGB` | `alpha` boolean links the image alpha output to Principled Alpha with `alpha_mode: STRAIGHT` by default. |
| `emission` | Emission Color | `sRGB` | Base colour/emission textures are always `sRGB`. |
| `metallic` | Metallic | `Non-Color` | Scalar channels support packed `channel: "r"|"g"|"b"|"a"`. |
| `roughness` | Roughness | `Non-Color` | Scalar channel with optional packed selector. |
| `ao` | Multiplies Base Color | `Non-Color` | Optional packed selector; multiplication adds a `MIX_RGB` node reported as a GLB loss. |
| `normal` | Normal Map (`TANGENT`) | `Non-Color` | Tangent-space `+Y` (OpenGL) only; `convention: "-Y"`/DirectX is rejected. `strength` 0..1, default 1. |
| `alpha` | Alpha | `Non-Color` | Without `channel`, uses image luminance; `channel: "a"` uses the image alpha output. |
| `height` | Bump Height | `Non-Color` | `strength` 0..1 default 0.5; `distance_m` metres > 0 default `0.001`. |

Each texture spec accepts:

| Field | Rules |
| --- | --- |
| `path` | Required **absolute** file path (`/...` or drive-qualified). Relative paths fail with `INVALID_TEXTURE_PATH`. Missing or unreadable files fail before writing with `TEXTURE_LOAD_FAILED` and leave no image datablocks. |
| `uv` | Optional existing UV layer name on the target mesh. When omitted, the first UV layer is used and recorded in the resolved spec/result. Missing UV layer -> `MISSING_UV`; unknown name -> `UV_LAYER_NOT_FOUND`. The image node gets an explicit `UVMAP` node and the Normal Map node stores the same `uv_map`. |
| `channel` | Optional packed selector `"r"|"g"|"b"|"a"` (also accepts `red`, `green`, `blue`, `alpha`). Not allowed on `base_color`/`normal`/`emission`. Selecting a channel on a shared image creates one image node and a `SEPARATE_COLOR` node, sets `alpha_mode: CHANNEL_PACKED` and records the channel in the packed map. |
| `interpolation` | `Linear` (default), `Closest`, `Cubic` or `Smart` (case-insensitive). |
| `extension` | `REPEAT` (default), `EXTEND`, `CLIP` or `MIRROR`. |
| `mapping` | Optional `{location:[x,y,z], rotation_deg:[x,y,z], scale:[x,y,z]}` UV transform through a `MAPPING` node. Scale components must be nonzero; dimensions are UV-space. |
| `alpha` | Boolean (`base_color` only) to drive Principled Alpha from the image alpha output. |
| `alpha_mode` | `straight`, `premultiplied`, `channel_packed` or `none`. Default is `CHANNEL_PACKED` when a packed channel selector is used, otherwise `STRAIGHT`. Conflicts for the same file path are rejected with `TEXTURE_ALPHA_CONFLICT`. |
| `strength` | 0..1 for `normal` (default 1) and `height` (default 0.5). |
| `distance_m` | Height bump distance in metres > 0 (default `0.001`). |
| `convention` | Normal map convention. Only `+Y` / `OpenGL` / `OpenGL+Y` are accepted and stored as `+Y`; Blender's Normal Map node uses tangent space (`space: "TANGENT"`). |

Packed ORM example:

```json
{
  "textures": {
    "roughness": {"path": "/abs/textures/orm.png", "channel": "g"},
    "metallic": {"path": "/abs/textures/orm.png", "channel": "b"},
    "ao": {"path": "/abs/textures/orm.png", "channel": "r"}
  }
}
```

The same file path used by several data channels shares one image datablock/node. Using one file as both an sRGB base/emission map and a Non-Color data map is rejected with `COLORSPACE_CONFLICT`. If an existing image datablock has the same path but a different colour space/alpha mode, a separate image datablock is loaded so other materials are not mutated.

Input colour values (`base_color`, `emission_color`, pattern/effect colours) are sRGB and converted to linear for Blender sockets. External base colour and emission maps are `sRGB`; all data maps (metallic, roughness, normal, AO, alpha, height) are `Non-Color`.

Blender may rewrite an absolute external path to a `//...` path relative to the saved `.blend` when the file is saved. `scripts/material.js` resolves `//...` paths against the **current** `.blend` base directory (`bpy.path.abspath`) for probing, live capture, metadata and `inspect`, so a moved `.blend` plus its `tex/` directory uses the new location even when the stored old absolute directory is still readable with different content or is unavailable. Matching images compares resolved absolute paths and reuses the existing correctly located datablock; `inspect` reports both `filepath_raw` and absolute `resolved_path`. Tests verify texture file bytes are never modified.

## Presets

Presets provide non-default PBR values and, where applicable, a procedural pattern so they never pass as a flat grey material. Explicit options override preset values.

| Preset | Key characteristics | Default pattern |
| --- | --- | --- |
| `wood` | Base `#8B5A2B`, roughness 0.55 | `wood` grain |
| `metal` | Metallic 1.0, roughness 0.28, anisotropic 0.25 | `brushed` |
| `glass` | Transmission 1.0, IOR 1.45, roughness 0.03 | none |
| `plastic` | Base `#C23B33`, roughness 0.32, coat 0.25 / coat roughness 0.08 | none |
| `stone` | Base `#8C8A85`, roughness 0.85 | `marble` |
| `fabric` | Roughness 0.9, sheen 0.6 / sheen roughness 0.4 | `weave` |
| `skin` | Subsurface 0.35, `subsurface_scale_m: 0.004` (4 mm), radius `[1,0.35,0.18]` | fine `noise` |
| `eyes` | Roughness 0.12, coat 1.0 / coat roughness 0.03, IOR 1.4 | `voronoi` iris cells |

## Procedural patterns and effects

Patterns drive Base Color through object-space coordinates mapped to metres: `scale_m` is the pattern period in object-space mesh metres. Rotation is in degrees; bumps use `bump_distance_m` in metres.

| Pattern `type` | Node | Default colours | Default `scale_m` |
| --- | --- | --- | --- |
| `wood` | Wave bands (`TEX_WAVE`) + Color Ramp | brown pair | 0.35 |
| `marble` | Noise (`TEX_NOISE`) + Color Ramp | grey pair | 0.35 |
| `brushed` | anisotropic Noise + Color Ramp | steel pair | 0.15 |
| `weave` | two Wave textures multiplied + Color Ramp | blue pair | 0.012 |
| `checker` | Checker (`TEX_CHECKER`) | light/dark pair | 0.1 |
| `noise` | Noise + Color Ramp | grey pair | 0.1 |
| `voronoi` | Voronoi distance + Color Ramp | grey-blue pair | 0.04 |
| `gradient` | Gradient + Color Ramp | dark/light pair | 0.5 |

Pattern fields: `type`, `colors: [colorA, colorB]` (sRGB), `scale_m` (> 0), `detail` 0..16, `distortion` 0..20, `direction` (`X`/`Y`/`Z`/`DIAGONAL`), `contrast` 0..1, `rotation_deg: [x,y,z]`, `bump_strength` 0..1 and `bump_distance_m` metres. A base-colour texture and a pattern are mutually exclusive; setting one replaces the other unless both are supplied in one call (error).

Effects layer ordered procedural masks onto Base Color, Roughness, Metallic and Normal (Bump). Up to 16 effects are allowed. All `scale_m`, `depth_m` and `ao_distance_m` values are metres.

| Effect `type` | Fields (defaults) | Behaviour |
| --- | --- | --- |
| `blend` | `color` `#808080`, `amount` 0.5, `mode` `mix`/`multiply`/`add`/`screen`, `scale_m` 0.1, `detail` 2 | Noise-masked colour blend into Base Color. |
| `scratches` | `color` `#D8D8D8`, `amount` 0.35, `scale_m` 0.08, `depth_m` 0.0008, `roughness` 0.65, `direction` `X`/`Y`/`Z` | Anisotropic noise streaks mixed into Base Color, Roughness and Bump. |
| `edge_wear` | `color` `#D6CEC0`, `amount` 0.5, `scale_m` 0.06, `depth_m` 0.0005, `roughness` 0.7 | Geometry pointiness + noise mask exposing worn edges. |
| `rust` | `color` `#8A3B16`, `dark_color` `#4E2410`, `amount` 0.4, `scale_m` 0.06, `depth_m` 0.001, `roughness` 0.85, `metallic` 0 | Noise patches blend two rust colours, lower metallic toward `metallic`, raise roughness and add Bump. |
| `dirt` | `color` `#2A2118`, `amount` 0.25, `scale_m` 0.05, `depth_m` 0.0004, `ao_distance_m` 0.05, `roughness` 0.85 | Ambient Occlusion crevices (`ao_distance_m` metres) + noise darken Base Color, raise roughness and add Bump. |

## Results, checks and losses

Successful mutating operations return:

```json
{
  "ok": true,
  "changed": true,
  "read_only": false,
  "generator": "baku-kit/material",
  "schema": 1,
  "operation": "update",
  "params": {"op": "update", "part": "sample/a", "slot": 1, "faces": {"by": "indices", "count": 3, "indices": [2, 3, 4], "truncated": false}, "name": "SampleAccent_7fc337f2", "preset": null, "textures": ["base_color", "roughness", "normal"], "pattern": null, "effects": []},
  "spec": {"...": "fully resolved material spec with sRGB colours, textures, pattern and effects"},
  "units": "meters",
  "axes": {"up": "Z", "width": "X", "front": "-Y"},
  "target": {"id": "sample/a", "name": "SampleA", "label": "SampleA", "type": "MESH", "mesh_name": "SampleMesh.001", "mesh_users": 1, "vertices": 8, "faces": 6},
  "slot": {"index": 1, "link": "DATA", "slot_name": "SampleAccent_7fc337f2", "material": "SampleAccent_7fc337f2", "material_bk_id": "baku-kit/material/v1/material/SampleAccent_7fc337f2", "data_material": "SampleAccent_7fc337f2"},
  "face_scope": {"requested": {"...": "..."}, "count": 3, "indices": [2, 3, 4], "truncated": false, "slot_face_count": 3, "changed_count": 0},
  "cow": {"link": "DATA", "mesh_users_before": 2, "mesh_copied": true, "mesh_name_before": "SampleMesh", "mesh_name_after": "SampleMesh.001", "material_users_before": 1, "material_copied": true, "material_name_before": "SampleAccent", "material_name_after": "SampleAccent_7fc337f2", "material_copied_from": "SampleAccent"},
  "affected": {"ids": ["sample/a", "baku-kit/material/v1/material/SampleAccent_7fc337f2"], "objects": ["SampleA"], "meshes": ["SampleMesh.001"], "materials": ["SampleAccent_7fc337f2"], "slots": [{"part": "sample/a", "slot": 1, "link": "DATA"}], "faces": 0},
  "reads": {"objects": ["SampleA"], "meshes": ["SampleMesh"], "materials": ["SampleAccent"], "images": ["albedo_accent.png", "orm.png", "normal.png"], "uv_layers": ["UVMap", "AccentUV"]},
  "writes": {"objects": ["SampleA"], "meshes": ["SampleMesh.001"], "materials": ["SampleAccent_7fc337f2"], "images": ["albedo_changed.png"], "slots": [{"part": "sample/a", "slot": 1, "link": "DATA"}]},
  "metadata": {"status": "synced", "synced": true, "recorded_spec_complete": true, "reason": null, "update_mode": "rebuild", "live_graph_preserved": false, "requested_scalars": []},
  "derived": {"material_name": "SampleAccent_7fc337f2", "material_bk_id": "baku-kit/material/v1/material/SampleAccent_7fc337f2", "material_action": "copy", "material_copied_from": "SampleAccent", "mesh_copy_of": "SampleMesh", "mesh_name": "SampleMesh.001", "slot": 1, "slot_link": "DATA", "name_derived": true, "face_count": 3, "changed_faces": 0, "update_mode": "rebuild", "requested_scalars": []},
  "material": {"...": "inspection report for the resulting material"},
  "checks": [],
  "losses": []
}
```

`material` contains `name`, `bk_id`, `users`, `preset`, `normal_convention: "OpenGL +Y"`, node count/types/nodes, links, `images` (`filepath_raw`, `resolved_path`, `colorspace`, `alpha_mode`, `size`, `missing`, `packed`, `source`), `normal_map` (`space`, `uv_map`, `convention`), `packed` channel map, `alpha` convention, `texture_uvs`, `uv_layers`, `channels`, `pbr` values and `procedural_node_types`.

For `create` and `update`, `metadata` reports `status` (`synced`, `stale`, or `unverified`), `synced`, `recorded_spec_complete`, `reason`, `update_mode` (`create`, `in_place`, or `rebuild`), `live_graph_preserved` and `requested_scalars`. `derived.update_mode` and `derived.requested_scalars` mirror the update mode. When `metadata.synced` is false, `spec` and stale fields inside stored `bk_spec` are recorded/merged metadata and must not be treated as a complete live capture; the `material` inspection report reflects the actual live graph. A `material.metadata_sync` warning check is included for stale/unverified updates.

`checks` contains binding-friendly entries with `rule`, `status` (`pass`/`warn`/`fail`), `severity`, `part`, `material`, `slot`, `measured`, `unit`, `threshold` and `evidence` for texture colour spaces, normal +Y convention, UV layers, slot/face assignment, copy-on-write flags, metadata synchronization and procedural fidelity. `losses` reports fidelity limits explicitly:

- Non-portable procedural shader nodes (patterns, effects, mapping, AO multiply, colour ramps, bump, math, noise, geometry, occlusion, combine colour) produce a `{format:"glb", kind:"procedural_shader_nodes", ...}` loss entry; the material stays native in the `.blend` and `scripts/material.js` does not bake maps.
- A scalar update on a hand-built material preserves its live graph (so unrequested procedural nodes such as `TEX_NOISE` stay and are reported as `procedural_shader_nodes` losses with metadata `unverified`). A structural rebuild of an uncapturable hand-built graph rejects pre-write with `BINDING_CONFLICT` instead of replacing nodes.
- A pure solid or image-textured Principled material using only Principled/Output/Image Texture/UV Map/Normal Map/Separate Color nodes reports zero losses.

`inspect` returns `{ok:true, changed:false, read_only:true, operation:"inspect", target, uv_layers, slots, materials, counts, checks, losses}`.

## Stable metadata and IDs

Material datablocks created by this script store:

| Property | Value |
| --- | --- |
| `bk_id` | `baku-kit/material/v1/material/<material name>` (in-place updates may keep an existing nonempty `bk_id`) |
| `bk_generator` | `baku-kit/material` |
| `bk_schema` | `1` |
| `bk_kind` | `material` |
| `bk_preset` | Preset name or `custom` |
| `bk_spec` | JSON of the recorded/merged spec (sRGB colours, textures with absolute paths and resolved UV names, pattern, effects); unrequested procedural fields may be stale when `bk_metadata_sync` is not `synced` |
| `bk_textures`, `bk_packed`, `bk_alpha`, `bk_effects`, `bk_pattern` | JSON summaries used by `inspect` after reopen |
| `bk_graph_snapshot` | JSON build-time graph proof (node descriptors/regions and links) used to compare live graphs for metadata status and rebuild safety; not rewritten by a stale in-place update |
| `bk_metadata_sync` | `synced`, `stale`, or `unverified` metadata status |
| `bk_metadata_reason` | Human-readable reason when metadata is `stale` or `unverified` |
| `bk_normal_convention` | `OpenGL +Y` |
| `bk_color_space` | `sRGB base_color/emission; Non-Color data textures` |
| `bk_units`, `bk_up_axis`, `bk_width_axis`, `bk_front_axis` | `meters`, `Z`, `X`, `-Y` |

`bk_spec` and the JSON summaries are updated for what the script knows on a successful request (requested scalars, reconciled direct texture bindings and relocated paths), but they are not a full live capture of arbitrary procedural node edits. Check `bk_metadata_sync` and the result's `metadata` block: when status is `stale` or `unverified`, unrequested recorded fields such as pattern parameters may be stale even though the live node graph was preserved. A successful rebuild replaces `bk_graph_snapshot` and marks metadata `synced`.

Material copy-on-write copies receive a new material name and matching `bk_id`. Mesh copy-on-write copies for `create`, `update` (data-linked slots) and `assign` follow the same owner/non-owner rules as `scripts/parts.js`:

- A non-owner target (its `bk_id` is not the shared mesh's effective owner) gets a unique `<target-bk-id>/mesh` `bk_id` (with `-2`, `-3`, ... suffixes on collision across all datablock IDs) and `bk_object_id` set to the target's `bk_id`; the old shared mesh keeps its owner's identity for the remaining users.
- An owner target keeps the original mesh `bk_id`/`bk_object_id` on its new detached copy while the old shared mesh stays with the remaining users and is assigned a deterministic owner (alphabetically first remaining object with a string `bk_id`) with a unique `<remaining-bk-id>/mesh` ID and updated `bk_object_id`.
- If the old mesh carries only one of `bk_id`/`bk_object_id`, or has an owner association that no longer remains, the same presence and fallback rules as `scripts/parts.js` apply; custom mesh properties are preserved and other users' IDs stay unique.

Copied mesh datablocks keep Blender's normal copy naming (for example `SampleMesh.001`) while preserving UV layers, material indices and mesh custom properties; identities survive save/reopen. Commit verifies the applied mesh identity and throws if it does not match.

## Preflight, failures and atomic commit

Before the first scene write, the script validates all parameters, resolves the unique target and slots, resolves and compares face scopes, probes every external image (loading and immediately removing a temporary image when it is new), validates UV layers/colour spaces/alpha modes/normal convention and checks material name/`bk_id` collisions. Pre-write failures return the `scripts/edit.js`/`scripts/geometry.js` failure envelope:

```json
{"ok":false,"changed":false,"error":{"code":"FACE_SCOPE_MISMATCH","message":"material: update face scope does not match the 4 faces currently using slot 0","hint":"Pass exactly the faces assigned to slot 0 (faces:'all' works when every face uses the slot)","details":{"slot":0}}}
```

Error codes include `INVALID_PARAMS`, `INVALID_OPTION`, `UNSUPPORTED_OPERATION`, `INVALID_TARGET`, `TARGET_NOT_FOUND`, `DUPLICATE_TARGET_ID`, `SLOT_OUT_OF_RANGE`, `SLOT_OCCUPIED`, `SLOT_EMPTY`, `EMPTY_FACE_SCOPE`, `FACES_OUT_OF_RANGE`, `FACE_SCOPE_MISMATCH`, `UNSUPPORTED_PRESET`, `UNSUPPORTED_PATTERN`, `UNSUPPORTED_EFFECT`, `INVALID_TEXTURE_PATH`, `TEXTURE_LOAD_FAILED`, `MISSING_UV`, `UV_LAYER_NOT_FOUND`, `UNSUPPORTED_NORMAL_CONVENTION`, `COLORSPACE_CONFLICT`, `TEXTURE_ALPHA_CONFLICT`, `BINDING_CONFLICT`, `COLLISION`, `INTERNAL_ERROR` and `STALE_PLAN` (commit-time changes).

`BINDING_CONFLICT` includes `error.details.conflicts`, an array of entries with `channel`, `kind`, `message` and record/live evidence such as `record_path`, `record_pattern`, `record_effects`, `live_node_type`, `live_node_name`, `socket`, `source_node`, `node` or `node_region`. Kinds include `requested_input_connected`, `active_principled_not_direct`, `live_chain_replaced_texture`, `procedural_record_vs_live_texture`, `unpreserved_live_node_change`, `unrecorded_live_node_added`, `unpreserved_live_link_change`, `graph_snapshot_missing`, `graph_snapshot_invalid` and `unmanaged_graph_rebuild_unproven`. It is detected entirely during preflight; the scene, node trees, mesh/material clones and image datablocks remain unchanged.

Once commit starts, failures throw material errors (`bkMaterial`, `bkCode`, `bkMessage`, `bkHint`, optional `bkDetails`) instead of returning `ok:false`, so Baku `script.run` rolls back the whole batch, including newly created/copied materials, meshes, nodes and image datablocks. Commit re-checks target identity, face count, slot state, mesh/material sharing and name/ID collisions immediately before writing, then verifies the detached mesh identity.

For generated Psychoscript sources and tests the script exposes:

| Helper | Behaviour |
| --- | --- |
| `bkPlanMaterial(rawParams)` | Validates/builds a plan and throws on pre-write errors; returns the live plan (contains Baku datablock references and is valid inside the same `script.run` program). |
| `bkPreflightMaterial(rawParams)` | Returns `{ok:true, changed:false, generator, schema, operation, target, slot, face_scope, cow, derived, params, plan}` without writes, or the failure envelope. Serialized `plan` omits live object references; use `bkPlanMaterial` + `bkCommitMaterialPlan` in the same program when committing. |
| `bkCommitMaterialPlan(plan)` | Commits a preflighted plan; re-validates current state and throws on any failure. Returns the success result. |
| `bkRunMaterial(rawParams)` | Single-operation entry used by `script.run`; returns the failure envelope for preflight errors and throws for commit errors. |

Same-source pattern:

```js
const p = bkPreflightMaterial(params);
if (!p.ok) return p;
return bkCommitMaterialPlan(p.plan);
```

## Dual-slot textured sample

`tests/material.sh` section 1 is the executable dual-slot textured sample:

1. A 0.5 m cube mesh has two UV layers (`UVMap`, `AccentUV`) and two material slots: slot 0 `SampleBase` (sRGB albedo, packed Non-Color ORM roughness/metallic, +Y normal) covering 3 faces, and slot 1 `SampleAccent` (accent sRGB albedo on `AccentUV`, packed roughness, +Y normal on `AccentUV`) covering faces `[2,3,4]`.
2. A second object `sample/b` shares the same mesh datablock, so both objects initially share both slots and their materials.
3. Updating `sample/a` slot 1 faces `[2,3,4]` with a new absolute sRGB albedo texture triggers both mesh and material copy-on-write: only `sample/a` receives a copied mesh and cloned slot-1 material; `sample/b`, its mesh, its slot-1 material and slot 0 on both objects remain unchanged.
4. A fixed-camera CPU Cycles render before and after the update is deterministic (0-pixel repeat difference); the changed object's image half differs while the unchanged object's half has 0 changed pixels. After saving the `.blend`, closing, reopening in a fresh GPU-less session and rendering again, the image is pixel-identical and `inspect` matches after normalizing Blender's rewritten relative `//` paths to their absolute `resolved_path` values.

The fixture remains in `tests/material.sh` as the shared-write isolation, copy-on-write, CPU render and save/reopen regression. Its two UV layers are created only to exercise texture bindings and are not unwrapped, and its maps are constant-colour placeholders; do not promote it as a positive UV/baking example. A positive UV/baking fixture needs separated islands and asymmetric spatial maps from the UV author.

## Current limits and open points

- **CLI wiring:** the shared Rust `bk material` command wiring is owned by the coordinator; the script contract is positional `bk material <op> <part> [options-json]` merged into `{op, part, ...options}`. `scripts/material.js`, `tests/material.sh` and this doc are the branch deliverables and the tests run the script directly with `ba script.run`.
- **Object-linked slot creation:** existing object-linked slots are inspected, updated and protected correctly (material cloned only when shared, mesh untouched), but the script does not expose an option to create a new object-slot override that avoids copying a shared mesh for data slots; data slots use copy-on-write mesh copies as required.
- **Zero-face slots:** `update` requires an explicit nonempty face scope equal to the faces using the slot, so updating a slot that currently has 0 faces assigned cannot be expressed; assign faces to the slot first, or decide whether a separate slot-only edit is needed.
- **Update and metadata semantics:** Non-structural scalar updates preserve the live node graph and write only explicitly requested unconnected Principled inputs; connected scalar requests reject pre-write. Structural updates rebuild only when the recorded graph snapshot proves unrequested live nodes/links are unchanged (or explicit preset resets the material), otherwise they reject pre-write with `BINDING_CONFLICT` and no clones. In-place updates on hand-edited or unrecorded graphs keep live values/links but mark metadata `stale` or `unverified` instead of claiming synchronization.
- **Baking:** procedural patterns/effects remain native Blender nodes and are reported as GLB reductions/losses; this script does not generate baked textures. Unwrapping, packing and baking belong to the UV author/workstream (`phase3/uv`).
- **Procedural coordinates:** patterns/effects use Blender's Texture Coordinate `Object` output with mapping scale `1 / scale_m`. `scale_m` is in object-local mesh metres, not world-space metres; scene `scale_length` is not applied to procedural coordinates. A shared material on differently scaled objects scales its pattern with the object; world-space mapping is not implemented.
- **Render/GPU scope:** CPU Cycles rendering and save/reopen were tested on Baku 0.7.5 Linux x64; GPU rendering and EEVEE were not tested.
- **Texture path storage:** inputs require absolute paths; Blender can rewrite saved image paths to `//...` relative to the `.blend`. Updates and `inspect` resolve `//...` against the current blend directory and reuse correctly located image datablocks; `inspect` exposes both `filepath_raw` and absolute `resolved_path`, and downstream delivery/freeze tooling should record both as it already does for dependencies.
- **Shared fixture promotion:** keep the dual-slot fixture as the shared-write isolation regression. A UV/baking/export positive example needs a separate unwrapped, asymmetric fixture owned by the UV author rather than extracting this placeholder-UV fixture.

## Tests

Run `bash tests/material.sh` with Baku 0.7.5 (`BK_BA` or `ba` on `PATH`; requires `python3`, `jq` and ImageMagick `magick`/`convert`). Set `MATERIAL_KEEP=1` to keep temporary outputs. The suite covers the dual-slot textured sample with shared mesh/material copy-on-write, CPU Cycles render difference isolation, save/reopen, relocated copies with the old texture directory readable/different and unavailable, preservation of hand-edited bindings and values, `BINDING_CONFLICT` no-write rejection, live-preserving scalar updates with actual node/link probes (hand-edited wood Distortion 7.25, unmodified wood and save/reopen, connected-input rejection, unproven rebuild rejection without clones, explicit pattern replacement and bystander links), mesh COW identity owner/non-owner rules across create/update/assign plus reopen, all PBR channels and packed ORM/alpha/+Y normal/UV conventions, all eight presets, all eight procedural patterns, all five effects and blend modes, inspect read-only behaviour, 58 structured validation failures with zero scene/image residue, metric world/local face regions, assign/no-op and update face scopes, update merge and hand-material capture, separate-mesh shared-material and object-linked slot copy-on-write, preflight helper serialization without writes, post-write commit throws and uncaught rollback restoring scene and image datablocks, and unchanged external texture bytes.
