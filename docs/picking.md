# Picking and preview passes

`scripts/picking.js` generates ID, depth, normal, silhouette and section previews, one-shot visible point and box picks, and exact semantic selectors for base meshes. It is one Psychoscript program for Baku 0.7.5, embedded by the `bk picking` CLI command:

```sh
bk picking preview '<options-json>'
bk picking pick '<options-json>'
bk picking box '<options-json>'
bk picking selection '<options-json>'
```

Each options argument is a JSON object, `@FILE`, or `-` for stdin. The lower-level program can also be run with `ba --session demo script.run --path scripts/picking.js --params JSON`; the CLI adds the per-session latest-preview state guard described under [State binding and integrity](#state-binding-and-integrity), output-path checks, and structured error mapping. Picking is read-only for the scene, selection flags and history; it writes only the requested preview PNGs and, for `bk picking`, the per-session record of the latest successful preview state. Section previews are separate operations:

```sh
# Ordinary pickable preview passes through the CLI.
bk --session demo picking preview '{
  "view": "front",
  "target": [0, 0, 0],
  "ortho_scale": 0.8,
  "resolution": 256,
  "out_dir": "./picking-out",
  "passes": ["id", "depth", "normal", "silhouette"]
}'

# Section pass must be requested alone and returns a non-pickable state.
bk --session demo picking preview '{
  "view": "front",
  "target": [0, 0, 0],
  "ortho_scale": 0.8,
  "resolution": 256,
  "out_dir": "./picking-out",
  "passes": ["section"],
  "section": {"axis": "z", "value": 0.22}
}'
```

Equivalent direct-script calls replace `bk --session demo picking preview` with `ba --session demo script.run --path scripts/picking.js --params`; `tests/picking.sh` uses that lower-level form. In `bk picking`, `out_dir` and `prefix` are validated before preview runs: outputs resolving inside Baku Kit internal state (`$BK_HOME/scenes`, `$BK_HOME/runtime`, `$BK_HOME/locks`, `$BK_HOME/session`) are rejected with `RESERVED_PATH` (exit 2), and the CLI refuses to overwrite the options source file or write a preview file through a symlink (`INVALID_PATH`, exit 2).

All user-input failures return a structured object instead of throwing:

```json
{
  "ok": false,
  "action": "pick",
  "read_only": true,
  "changed": false,
  "error": {"code": "STALE_PICK", "message": "...", "hint": "...", "details": {}}
}
```

## Coordinates and part conventions

The script reuses the physical conventions of [preview.js](../scripts/preview.js) and [inspect.js](../scripts/inspect.js):

- Physical values and returned coordinates are metres, Z is up and the front view looks toward +Y from -Y.
- `view` is one of `front`, `back`, `left`, `right`, `top`, `bottom`, `isometric`.
- `target` is `[x, y, z]` metres. `ortho_scale` is the square frame width in metres. Perspective uses `lens` in millimetres plus `distance` in metres, with sensor width 36 mm, horizontal fit, shift 0 and square output.
- The camera basis, orthographic camera distance `max(2, 10 * ortho_scale)`, frame span `distance * 36 / lens`, clip range `clip_start = max(0.001, distance * 0.001)` and `clip_end = distance * 100 + 1000` match `preview.js`. `distance` in returned camera settings is the camera-to-target distance in metres for both modes.
- Scene METRIC `scale_length` converts translated world positions, matrices and geometry to metres exactly as `inspect.js` does. `matrix` and the 16-hex `geometry` fingerprint use the same evaluated-mesh conventions as `inspect.js`.
- Parts are evaluated visible `MESH` objects in the active scene sorted by object name. `id` comes from `bk_id`, `label` from `bk_label` (falling back to the object name), and `parent` is the parent `bk_id`. `focus` uses strict `bk_id` equality for strings and numbers, like `preview.js`.
- `hide_render` objects are excluded. Non-mesh geometry types supported by `preview.js` (curves, surfaces, text, metas, volumes, point clouds, grease pencil) are not included.

## State binding and integrity

Every `preview` returns a `bk-picking-state/2` state:

```json
{
  "schema": "bk-picking-state/2",
  "preview_kind": "geometry",
  "pickable": true,
  "section": null,
  "section_token": "16 lowercase hex characters",
  "token": "16 lowercase hex characters",
  "frame": 1,
  "subframe": 0,
  "resolution": 256,
  "projection_token": "16 lowercase hex characters",
  "geometry_token": "16 lowercase hex characters",
  "camera_token": "16 lowercase hex characters",
  "camera": {"view": "...", "target": [], "mode": "...", "...": "preview settings"},
  "geometry": {
    "unit_scale_length": 1,
    "focus": null,
    "parts": 2,
    "triangles": 24,
    "visible_objects": ["BackPanel", "FrontBlock"]
  }
}
```

The tokens bind:

| Field | Bound values |
| --- | --- |
| `frame`, `subframe` | Active-scene `frame_current` and `frame_subframe` used for evaluation. |
| `resolution` | Preview square pixel resolution. |
| `projection_token` | View, target, mode, orthographic scale or lens/distance, sensor width, shift, derived clip start/end, frame span, camera location and Euler rotation. |
| `geometry_token` | Unit scale, focus, sorted evaluated visible MESH parts with names, typed IDs, labels, parents, types, `inspect.js` geometry fingerprints, modifier names, base-mesh mappability and world matrix columns. |
| `section`, `section_token` | For section previews, the normalized section plane (`origin`, `normal`) and `keep` (`negative` or `positive`). Geometry previews have `section: null` and `preview_kind: "geometry"`. |

`camera_token` hashes frame, subframe, resolution, `projection_token`, `section_token`, and the canonical full `state.camera` settings object. `token` hashes the schema, `camera_token`, `geometry_token` and the canonical `state.geometry` summary. These are deterministic non-cryptographic invalidation hashes, not security signatures.

State validation rejects edited state fields before any scene work:

- `preview_kind`, `pickable`, `section` or `section_token` changes return `INVALID_STATE`.
- Editing any `state.camera` field, including `clip_start`, `clip_end`, `location` or `rotation_euler`, changes the canonical camera hash and returns `INVALID_STATE`.
- Editing any `state.geometry` field, including `parts`, `triangles` or `visible_objects`, changes the canonical geometry summary hash and returns `INVALID_STATE`.
- Editing any token or token mismatch returns `INVALID_STATE`.

For geometry states, `pick`, `box` and `selection` require the exact state from `preview`, reconstruct the camera and evaluated scene, and recompute the tokens. A difference returns `STALE_PICK` with `error.details.changed` listing the changed categories (`frame`, `resolution`, `projection`, `section`, `geometry`) and expected/current token values:

- A camera view, target, framing or clipping change rejects with `projection`, even when the history sequence is unchanged.
- A resolution change rejects with `resolution`.
- An active frame or subframe change rejects with `frame` even for static geometry.
- An unsynced native script mesh edit, transform change, modifier result change, topology change, visibility/focus change or unit-scale change rejects with `geometry`.

If camera keys (`view`, `target`, framing, optional `resolution`/`focus`) are supplied to `pick`, `box` or `selection`, they replace the state camera and must be a complete preview camera specification. Omitting all camera keys reuses `state.camera`. Regenerate `preview` and use its new state after any camera, frame, resolution or geometry change.

Section previews are never pickable. Calls to `pick`, `box` or `selection` with a section state return `SECTION_PICK_UNSUPPORTED` with `error.details` carrying `preview_kind`, `pickable: false` and the bound `section`. A section image is clipped by its plane and cannot share a state with the full geometry used by ray and box picking. To pick kept geometry, request an ordinary preview and account for the section plane outside this script.

State validation checks internal consistency and stale state against the current scene; it does not track which diagnostic frame was most recently displayed within the bare script. `bk picking` adds a per-session guard: every successful `preview` stores the returned `bk-picking-state/2` object as the latest state for that named session under `$BK_HOME/scenes/<session>/picking_state.json`. `pick`, `box`, and `selection` must present that exact state from the same session; a different or older state fails with `STALE_PICK` (exit 5) and `error.details.changed` listing the mismatched categories (for example `projection`, `resolution`, `frame`, `section`, or `geometry`), without invoking the script. A session with no successful preview fails the same way with `preview`. Re-run `bk picking preview` after any rejection, camera change, geometry change, `bk undo`/`bk switch`, or recovered pending request, then pass the new state unchanged. The preview command itself does not advance the history sequence or publish a revision, and `bk picking` output paths are checked before writing.

## Previews

`action: "preview"` inputs:

- `view`, `target`, `ortho_scale` or `lens` + `distance`, optional `resolution` (integer 16 through 8192, default 1024), optional `focus`.
- `passes`: either an ordinary subset of `id`, `depth`, `normal`, `silhouette`, or exactly `["section"]`. Ordinary passes default to `["id", "depth", "normal", "silhouette"]`. Mixing `section` with ordinary passes fails with `INVALID_PARAMS`. Duplicate or unknown names fail with `INVALID_PARAMS`.
- `out_dir`: required when `passes` is non-empty. `prefix` defaults to `picking` and must match `[A-Za-z0-9._-]+`. Each pass writes `<out_dir>/<prefix>-<pass>.png` and returns its actual `path`, `width`, `height` and `bytes`.
- `section`: required for the section pass and forbidden for ordinary previews.

Previews use a CPU software rasterizer on the same evaluated visible geometry and camera projection used by picking. Every image is square `resolution × resolution`, 8-bit RGBA with opaque alpha, saved raw through a temporary Image datablock that is removed afterwards. Pixels sample pixel centres with no anti-aliasing and no colour management. Pass results are keyed under `passes`; the response also contains `camera` and `state`.

| Pass | Encoding and metadata |
| --- | --- |
| `id` | Flat unique RGB colour per visible part, background `#000000` opaque. `legend` maps each colour to `part {id, label, name}`; colours are deterministic in sorted part-name order. |
| `depth` | Gray8 along camera forward depth `dot(point - camera.location, forward)`: nearest visible sample is 255, farthest is 1, background is 0. `depth_range` reports `near_m` and `far_m` for in-frame visible geometry (null values when nothing is visible). |
| `normal` | World-space unit geometric triangle normal encoded `normal * 0.5 + 0.5` into RGB8; background `#000000`. It is the flat evaluated triangle normal from winding, not smooth or custom corner normals. |
| `silhouette` | Binary visibility mask: white `#FFFFFF` for covered pixel centres, black `#000000` background. Reports `visible_pixels` and `coverage` over the full frame. |
| `section` | Clipped kept-side geometry with grayscale normal shading plus a depth-tested cut contour in RGB `(255, 136, 48)`; background `#000000`. |

### Section specification

`section` is either:

- `{"plane": {"origin": [x, y, z], "normal": [x, y, z]}}` in world metres, or
- `{"axis": "x" | "y" | "z", "value": number}` in world metres.

Optional `keep` is `"negative"` (default) or `"positive"`. Signed side is `dot(point - origin, normal)`. `"negative"` keeps `side <= 0`; `"positive"` keeps `side >= 0`. The plane normal is normalized before use and stored with `keep` in the section state and section token, so changing plane or keep changes `section_token` and `token`. The section result reports the normalized `plane`, `keep`, optional `axis`/`value`, `contour_segments`, world-space `contour_length_m`, unique drawn `contour_pixels` and `kept_pixels`. `contour_pixels` counts unique final contour-coloured pixels, not line-sampling draw events. The preview clips triangles but does not cap the cut into a closed solid; contours are triangle-plane segments, not `spatial.section` loops with area and holes.

## One-shot visible picking

`pick` and `box` are one-shot read-only queries over the evaluated visible geometry of ordinary preview states. They never change the scene, object/mesh selection flags, history or files, and they work on modifier-generated geometry. Section states reject them with `SECTION_PICK_UNSUPPORTED`.

### Point picking

`action: "pick"` takes `state` and `point: [x, y]`. Coordinates are continuous top-left-origin pixel coordinates; pixel `(col, row)` has its centre at `(col + 0.5, row + 0.5)`. The point must satisfy `0 <= x < resolution` and `0 <= y < resolution`, otherwise `INVALID_PARAMS`.

The script casts the camera ray through the point, tests actual evaluated triangles two-sided with clip range enforcement, and keeps the nearest hit. Output fields:

- `hit`: boolean. Background hits return `hit: false` with null part/face/point/normal/depth fields and `ok: true`.
- `part`: `{id, label, name, parent, type, evaluated: true, geometry, modifiers, base_mesh_mappable}`.
- `face`: `{polygon, triangle}` indices in the part's evaluated mesh.
- `point_m`, `normal`: world point in metres and unit world geometric normal.
- `depth_m`: camera-forward depth in metres, matching the depth preview definition.
- `ray_distance_m`: distance along the picking ray from the ray origin.
- `state_token`: token of the validated state used for the pick.

### Box picking

`action: "box"` takes `state` and `rect: [x0, y0, x1, y1]` with `x1 > x0` and `y1 > y0`. Rows and columns are selected when their pixel centre lies in the half-open continuous rectangle `[x0, x1) × [y0, y1)`, clipped to the frame. A rectangle selecting no pixel centres returns `INVALID_PARAMS`.

The script rasterizes a depth buffer over that pixel region with the same camera projection and clip planes as preview. Only each pixel's nearest visible triangle contributes. Output:

- `rect` (as supplied), `pixel_rect` (`[col0, row0, col1_exclusive, row1_exclusive]`), and `pixels: {width, height, count}`.
- `visible_pixels` and `coverage` (`visible_pixels / count`, including background pixels in the denominator).
- `parts` in sorted part order, each with `part`, `visible_pixels`, `coverage` and `faces: {count, samples}` where `samples` holds up to 8 sorted evaluated polygon indices visible in the rectangle.

Occlusion is evaluated per pixel, not by part bounding boxes: a hidden part contributes nothing behind a visible front part.

## Exact semantic selection for existing commands

`action: "selection"` is separate from one-shot `pick`/`box`. It accepts `state` from an ordinary preview and exactly one of `point` or `rect`, performs the same fresh-state check and visible pick, then returns existing-command-compatible selectors only if a region selector is proven exact:

```json
{
  "ok": true,
  "action": "selection",
  "kind": "point",
  "selections": [
    {
      "target": "front-block",
      "selection": {"by": "region", "min": [], "max": [], "space": "world"},
      "part": {"id": "front-block", "label": "Front Block", "name": "FrontBlock"},
      "polygons": {"count": 1, "samples": [3]}
    }
  ]
}
```

Each `selections[]` entry can be passed directly to `bk select TARGET --selection JSON` or `scripts/edit.js` (`{"action": "preview", "target": ..., "selection": ...}`). The script does not save or apply a selection itself.

A candidate selector is an axis-aligned world region around the picked/visible base polygons with a `1e-6` m pad. Before returning it, the script evaluates the region on the base mesh exactly as `scripts/edit.js` does and compares the resulting vertex, edge and face sets against the visible base polygons, their vertices and their boundary edges:

- All three sets must match exactly. If the region box would include any extra vertex, edge or face, or miss any expected one, the entire request returns `INEXACT_REGION_SELECTION`. `error.details.parts` lists each failing target with `expected` and `actual` counts, `bounds`, `differences` and `reason`. For example, a point in one triangle of an XZ square split into two triangles has a face bounding box covering the fourth corner, so the region would select 2 faces, 4 vertices and 5 edges instead of 1 face, 3 vertices and 3 edges, and is rejected.
- If any visible picked part's evaluated mesh differs from its base mesh (modifiers such as Array/Subdivision/Boolean, shape keys or deformation), the script rejects the whole request with `UNMAPPABLE_BASE_SELECTION`. `error.details.parts` lists each part's ID, name, label, modifiers and `base_mesh_mappable: false`. One-shot `pick`/`box` still succeed on those parts.
- Targets must obey `edit.js`: a unique non-empty string `bk_id` on the MESH part. Missing/non-string/unresolvable IDs return `INVALID_TARGET_ID`; duplicate IDs return `DUPLICATE_TARGET_ID`.
- Background or empty rectangles return `EMPTY_SELECTION`.
- The region selector is an axis-aligned box, not an arbitrary face set. `selection` rejects approximate ranges and never treats them as exact edits.

## Verification

`tests/picking.sh` requires Baku 0.7.5 (`BK_BA=/path/to/ba` or `ba` on `PATH`), Python 3 and ImageMagick `magick` and drives the script directly through `script.run`. Run:

```sh
BK_BA=/path/to/ba tests/picking.sh
```

CLI state tracking, per-session isolation, stale-state rejection, output-path guards, and structured error mapping are covered in `tests/runtime.rs`.

The test creates an asymmetric occlusion fixture (`FrontBlock` front, left and protruding; `BackPanel` back, wider and taller) in a front orthographic view at 256 px and verifies:

- Ordinary `id`, `depth`, `normal`, `silhouette` passes and separate section previews, exact legend/background/normal/depth pixels and opaque output.
- Point picks hit `FrontBlock` in the overlap and `BackPanel` where the front part does not cover it, in orthographic and perspective cameras, with expected world point, normal and depth. Background and out-of-frame cases are checked.
- Box counts exclude occluded back pixels (the front-only box selects 7,387 pixels and no `BackPanel`; the mixed box reports 3,400 front plus 2,600 back visible pixels).
- Baku's own `camera.project({exact: true, occlusion: true})` independently reports the same projected bounds and pixel counts; a CPU Cycles reference render also runs on the pinned runtime.
- Section state binding: `y = 0` negative and positive keeps produce different `section_token` and `token`, section states are non-pickable (`SECTION_PICK_UNSUPPORTED` for pick, box and selection), mixing section with ordinary passes is `INVALID_PARAMS`, and `contour_pixels` equals the unique orange pixel count in the PNG.
- State integrity: editing `state.camera.clip_start` or `state.geometry.parts` returns `INVALID_STATE`.
- Exact semantic selection: selectors on unmodified cube faces round-trip through `scripts/edit.js` (`4` vertices, `4` edges, `1` face); a point in one triangle of a two-triangle XZ plate hits face 0 in one-shot `pick` but `selection` returns `INEXACT_REGION_SELECTION` with expected 1 face/3 vertices/3 edges and actual 2 faces/4 vertices/5 edges.
- `STALE_PICK` rejects changed camera view/framing at the same sequence, changed resolution, changed scene frame and an unsynced native script mesh edit, with the right `changed` category and unchanged tokens where expected.
- A modifier fixture confirms one-shot `pick`/`box` work on Array-generated geometry while `selection` returns `UNMAPPABLE_BASE_SELECTION`; numeric target IDs are rejected for semantic selection.
- Snapshot diffs show preview/pick/box/selection leave scene datablocks unchanged; temporary image datablocks are removed and repeated preview returns the same token.

Observed on Baku 0.7.5 Linux x64 in the orb: the 256 px asymmetric fixture generated 24 triangles, silhouette 21,974 px (7,387 front, 14,587 back visible), section contour 16 segments / 2.16 m and 168 unique contour pixels. The two-triangle plate test confirms the exact-region rejection. The generated default chair (10 evaluated visible parts, 10,892 triangles) ran four 256 px ordinary passes plus a separate section pass in about 1.2 s total (0.82 s ordinary, 0.40 s section), a point pick in 0.16 s and a box in 0.47 s. Resolutions above 512 were not benchmarked; pass memory and time grow with `resolution²`.

## Limitations

- Only active-scene evaluated visible MESH geometry is supported; curves, surfaces, text, metas, volumes, point clouds, grease pencil and other preview geometry types are excluded. Evaluated visibility follows the inspected depsgraph and `hide_render`, not render-only modifier visibility switches.
- Preview images are un-antialiased software pixel-centre samples. Depth is 8-bit grayscale normalized to the in-frame visible depth range, and normals are flat evaluated geometric normals. Shared triangle-edge ties are not specified.
- Section previews are clipped cutaway views with depth-tested triangle-plane contour segments; they are not filled/capped solid sections or loop/area/perimeter measurements, and they are never pickable. Ordinary and section previews cannot be mixed in one state.
- Semantic selection is a single per-target world AABB region for base-mesh identity geometry only. It supports only selections whose region box matches all selected base vertices, edges and faces exactly; modified/deformed geometry, arbitrary face subsets and multiple targets in one selector are rejected or unsupported, and the script does not persist or apply selections.
- State tokens are deterministic non-cryptographic invalidation keys, not signatures. State validation checks internal state consistency and scene freshness; it does not record the latest diagnostic frame, so callers must pair a state with the diagnostic frame it came from.
- Custom camera clipping or shift beyond `preview.js` framing, animated camera objects/markers, lens distortion, batch multi-state previews and very high resolutions are not supported or not verified. State hashes are computed over canonicalized values with 1e-9 numeric precision.
