# Picking and preview passes

`scripts/picking.js` is the Phase 2 first sample for ID, depth, normal, silhouette and section previews plus visible point and box picking. It is one Psychoscript program for `ba script.run --params JSON` on the pinned Baku 0.7.5 runtime. Rust commands and the viewer are not changed; callers invoke this script, store the returned state object and pass preview paths to the user or viewer. The script is read-only for the scene, selection flags and history. It only writes the requested preview PNGs.

```sh
ba --session demo script scripts/picking.js --root "$WORK" --params '{
  "action": "preview",
  "view": "front",
  "target": [0.04, 0, 0.22],
  "ortho_scale": 0.8,
  "resolution": 256,
  "out_dir": "/abs/work/out",
  "passes": ["id", "depth", "normal", "silhouette", "section"],
  "section": {"axis": "z", "value": 0.22}
}'
```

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

The script deliberately reuses [preview.js](../scripts/preview.js) and [inspect.js](../scripts/inspect.js):

- Physical values and returned coordinates are metres, Z is up and the front view looks toward +Y from -Y.
- `view` is one of `front`, `back`, `left`, `right`, `top`, `bottom`, `isometric`.
- `target` is `[x, y, z]` metres. `ortho_scale` is the square frame width in metres. Perspective uses `lens` in millimetres plus `distance` in metres, with sensor width 36 mm, horizontal fit, shift 0 and square output.
- The camera basis, orthographic camera distance `max(2, 10 * ortho_scale)`, frame span `distance * 36 / lens`, clip range `clip_start = max(0.001, distance * 0.001)` and `clip_end = distance * 100 + 1000` match `preview.js`. `distance` in returned camera settings is the camera-to-target distance in metres for both modes.
- Scene METRIC `scale_length` converts translated world positions, matrices and geometry to metres exactly as `inspect.js` does. `matrix` and the 16-hex `geometry` fingerprint use the same evaluated-mesh conventions as `inspect.js`.
- Parts are evaluated visible `MESH` objects in the active scene sorted by object name. `id` comes from `bk_id`, `label` from `bk_label` (falling back to the object name), and `parent` is the parent `bk_id`. `focus` uses strict `bk_id` equality for strings and numbers, like `preview.js`.
- `hide_render` objects are excluded. Non-mesh geometry types supported by `preview.js` (curves, surfaces, text, metas, volumes, point clouds, grease pencil) are out of scope for this first sample.

## State binding and stale picks

`action: "preview"` returns:

```json
{
  "schema": "bk-picking-state/1",
  "token": "16 lowercase hex characters",
  "frame": 1,
  "subframe": 0,
  "resolution": 256,
  "projection_token": "...",
  "geometry_token": "...",
  "camera_token": "...",
  "camera": { "view": "...", "target": [...], "mode": "...", "...": "preview settings" },
  "geometry": {
    "unit_scale_length": 1,
    "focus": null,
    "parts": 2,
    "triangles": 24,
    "visible_objects": ["BackPanel", "FrontBlock"]
  }
}
```

The token binds all of the following at preview time:

| Field | Bound values |
| --- | --- |
| `frame`, `subframe` | Actual active-scene frame `frame_current` and `frame_subframe` used to evaluate the scene. |
| `resolution` | Preview square pixel resolution. |
| `projection_token` | View, target, mode, orthographic scale or lens/distance, sensor width, shift, derived clip start/end, frame span, camera location and Euler rotation. |
| `geometry_token` | Unit scale, focus, sorted evaluated visible MESH parts with names, typed IDs, labels, parents, types, `inspect.js` geometry fingerprints, modifier names, base-mesh mappability and world matrix columns. |

`camera_token` combines frame/subframe, resolution and `projection_token`; `token` combines schema, `camera_token` and `geometry_token`. These are deterministic non-cryptographic hashes for invalidation, not security signatures.

`pick`, `box` and `selection` require the exact `state` object from `preview`. Before mapping any point or rectangle the script rebuilds the camera, evaluates the current scene and recomputes the tokens. Any difference returns `STALE_PICK` with `error.details.changed` listing the changed categories (`frame`, `resolution`, `projection`, `geometry`) and the expected/current tokens:

- Changing camera view, target, framing or clipping without changing geometry rejects with `projection`, even when the history sequence is unchanged. This includes the same sequence after an unsynced camera change because the state does not trust history alone.
- Changing resolution alone rejects with `resolution`.
- Advancing the scene frame rejects with `frame` even for static geometry.
- An unsynced native script mesh edit, transform change, modifier result change, topology change, visibility/focus change or unit-scale change rejects with `geometry`.

If a caller supplies camera parameters (`view`, `target`, framing, optional `resolution`/`focus`) to `pick`, `box` or `selection`, they replace the state camera and must be a complete preview camera specification. Omitting all camera keys reuses `state.camera`. Regenerate `preview` and use its new state after any camera, frame, resolution or geometry change.

Malformed, edited or mismatched state objects return `INVALID_STATE` before scene work.

## Previews

`action: "preview"` inputs:

- `view`, `target`, `ortho_scale` or `lens` + `distance`, optional `resolution` (integer 16 through 8192, default 1024), optional `focus`.
- `passes`: subset of `id`, `depth`, `normal`, `silhouette`, `section`. Default is `["id", "depth", "normal", "silhouette"]`. Duplicate or unknown names fail with `INVALID_PARAMS`.
- `out_dir`: required when `passes` is non-empty. `prefix` defaults to `picking` and must match `[A-Za-z0-9._-]+`. Each pass writes `<out_dir>/<prefix>-<pass>.png` and returns its actual `path`, `width`, `height` and `bytes`.
- `section`: required for the section pass, forbidden otherwise.

Previews use a CPU software rasterizer on the same evaluated visible geometry and camera projection used by picking. Every image is square `resolution × resolution`, 8-bit RGBA with opaque alpha, saved raw through a temporary Image datablock that is removed afterwards. Pixels sample pixel centres with no anti-aliasing and no colour management. Pass results are keyed under `passes`; the response also contains `camera` (preview.js-compatible settings) and `state`.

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

Optional `keep` is `"negative"` (default) or `"positive"`. Signed side is `dot(point - origin, normal)`. `"negative"` keeps `side <= 0`; `"positive"` keeps `side >= 0`. The plane normal is normalized before use. The section result reports the normalized `plane`, `keep`, optional `axis`/`value`, `contour_segments`, world-space `contour_length_m`, drawn `contour_pixels` and `kept_pixels`. The preview clips triangles but does not cap the cut into a closed solid; contours are triangle-plane segments, not `spatial.section` loops with area and holes.

## One-shot visible picking

`pick` and `box` are one-shot read-only queries over the evaluated visible geometry. They never change the scene, object/mesh selection flags, history or files, and they still work on modifier-generated geometry.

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

## Semantic selection for existing commands

`action: "selection"` is separate from one-shot `pick`/`box`. It accepts `state` and exactly one of `point` or `rect`, performs the same fresh-state check and visible pick, then returns existing-command-compatible selectors:

```json
{
  "ok": true,
  "action": "selection",
  "kind": "point",
  "selections": [
    {
      "target": "front-block",
      "selection": {"by": "region", "min": [...], "max": [...], "space": "world"},
      "part": {"id": "front-block", "label": "Front Block", "name": "FrontBlock"},
      "polygons": {"count": 1, "samples": [3]}
    }
  ]
}
```

Each `selections[]` entry can be passed directly to `bk select TARGET --selection JSON` or `scripts/edit.js` (`{"action": "preview", "target": ..., "selection": ...}`). `selection` is the world-space axis-aligned region bounding the visible base-mesh polygons with a `1e-6` m pad, so it selects the picked face's vertices, edges and face on unmodified meshes. `selections` is sorted by target ID. The script does not save or apply a selection itself.

Semantic selection is deliberately narrower than one-shot picking:

- If any visible picked part's evaluated mesh differs from its base mesh (modifiers such as Array/Subdivision/Boolean, shape keys or deformation), the script rejects the whole request with `UNMAPPABLE_BASE_SELECTION`. `error.details.parts` lists each part's ID, name, label, modifiers and `base_mesh_mappable: false`. One-shot `pick`/`box` still succeed on those parts. Apply/remove modifiers or edit the base mesh before creating a saved semantic selection.
- Targets must obey `edit.js`: a unique non-empty string `bk_id` on the MESH part. Missing/non-string/unresolvable IDs return `INVALID_TARGET_ID`; duplicate IDs return `DUPLICATE_TARGET_ID`.
- Background or empty rectangles return `EMPTY_SELECTION`.
- The region selector is an axis-aligned box around visible base polygons, not an arbitrary face set; another vertex of the same part inside that box could be included. Supporting exact visible face subsets needs a future selector/command outside this first sample.

## Verification

`tests/picking.sh` requires Baku 0.7.5 (`BK_BA=/path/to/ba` or `ba` on `PATH`), Python 3 and ImageMagick `magick`. Run:

```sh
BK_BA=/path/to/ba tests/picking.sh
```

The test creates an asymmetric occlusion fixture: `FrontBlock` (front, left, protruding) overlaps `BackPanel` (back, wider and taller) in the front orthographic view at 256 px. It verifies:

- All five passes, exact legend/background/normal/depth/section pixel values and expected opaque output.
- Point picks hit `FrontBlock` in the overlap and `BackPanel` where the front part does not cover it, in orthographic and perspective cameras, with expected world point, normal and depth. Background and out-of-frame cases are checked.
- Box counts exclude occluded back pixels (for example the front-only box selects 7,387 pixels and no `BackPanel`), and a mixed box reports 3,400 front plus 2,600 back visible pixels.
- Baku's own `camera.project({exact: true, occlusion: true})` independently reports the same projected bounds and pixel counts; a CPU Cycles reference render also runs on the pinned runtime.
- `selection` output round-trips through `scripts/edit.js` (`4` vertices, `4` edges, `1` face for the picked cube face), and selected box/point targets are consistent with occlusion.
- `STALE_PICK` rejects changed camera view/framing at the same sequence, changed resolution, changed scene frame and an unsynced native script mesh edit, with the right `changed` category and unchanged tokens where expected.
- A modifier fixture confirms one-shot `pick`/`box` work on Array-generated geometry while `selection` returns `UNMAPPABLE_BASE_SELECTION`; numeric target IDs are rejected for semantic selection.
- Snapshot diffs show preview/pick/box/selection leave scene datablocks unchanged; temporary image datablocks are removed and repeated preview returns the same token.

Observed on Baku 0.7.5 Linux x64 in the orb: the 256 px asymmetric fixture generated 24 triangles, silhouette 21,974 px (7,387 front, 14,587 back visible), section contour 16 segments / 2.16 m, and the generated default chair (10 evaluated visible parts, 10,892 triangles) ran five 256 px passes in about 1.1 s, a point pick in 0.16 s and a box in 0.47 s. Resolutions above 512 were not benchmarked; pass memory and time grow with `resolution²`.

## Gaps for review and extension

- Scope is active-scene visible MESH only; curves/surfaces/text/metas/volumes/point clouds and other preview geometry types are excluded. Evaluated visibility follows the inspected depsgraph and `hide_render`, not render-only modifier visibility switches.
- Preview images are un-antialiased software pixel-centre samples. Depth is 8-bit grayscale normalized to the in-frame visible depth range, and normals are flat evaluated geometric normals. Shared triangle-edge ties are not specified.
- Section views clip geometry and draw triangle-plane contour segments; they are not filled/capped solid sections or loop/area/perimeter measurements.
- Semantic selection is a per-target world AABB region for base-mesh identity geometry. Exact visible face sets across modifiers, multiple targets in one selector, and saving/applying selection are deferred to the Rust/viewer side.
- Custom camera clipping/shift beyond `preview.js` framing, animated camera objects/markers, lens distortion, batch multi-state previews and persistence of selection state are not implemented yet. State hashes are deterministic invalidation keys, not cryptographic authentication.
- No Rust CLI command or Viewer integration is included; consumers call `scripts/picking.js`, retain `state`, and wire pass paths and selection results into their own UI/history.
