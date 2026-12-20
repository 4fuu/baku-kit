# Tangent-space normal baking

`bk bake` with `op: "normal"` runs `scripts/normal.js` to bake a tangent-space normal map from a flat-shaded high-poly source (`source_part`) onto a flat-shaded low-poly target (`part`) with CPU Cycles selected-to-active baking. The same script hosts static self-baked AO as `op: "ao"`; both share static-mesh, transform, shading, target-UV and unexpanded occupancy preflight.

## Usage

```sh
bk bake OUT --params '{
  "op":"normal",
  "part":"low",
  "source_part":"high",
  "target_uv":"BakeUV",
  "resolution":1024,
  "margin_px":0,
  "encoding":"noncolor",
  "green_channel":"pos_y",
  "cage_extrusion":0.1,
  "max_ray_distance":0.1
}'
```

`bk bake OUT` publishes a new package directory containing `freeze/`, `normal.png` and `bake.json` (`bk.bake/1`). `OUT` must not already exist. `--params` accepts JSON, `@FILE` or `-`; `bk bake` supports the same `--branch NAME`, `--revision REV` and `--expect-sequence N` flags as `bk deliver`. The `output` key is forbidden in `bk bake` params because the package determines the output path; the direct `scripts/normal.js` contract accepts the same params plus a required `output` path under the script root.

| Parameter | Rules | Meaning |
| --- | --- | --- |
| `op` | Required, `"normal"` | Operation selector |
| `part` / `source_part` | Distinct unique non-empty string `bk_id` values on active-scene MESH objects | Low-poly target / high-poly source |
| `target_uv` | Existing UV layer name on the target | Destination UV layer |
| `resolution` | Integer `1..4096`, default `1024` | Square output resolution |
| `margin_px` | Integer `0..64`, default `0` | Final dilation margin and minimum target-UV border/island gap |
| `encoding` | Only `"noncolor"` | Raw non-color output |
| `green_channel` | `"pos_y"` (default, OpenGL) or `"neg_y"` (DirectX) | Green-axis convention |
| `cage_extrusion` | Required finite number in `(0,1000]`, metres | Outward cage offset from the target surface |
| `max_ray_distance` | Required finite number in `(0,1000]`, metres | Maximum inward projection distance |
| `projection_engine` | Optional `"bvh"` (default) or `"naive"` | World-space BVH acceleration or linear same-ray oracle |

Unknown keys and out-of-range values are rejected before any scene write. In a `METRIC` scene, positive `scale_length` is metres per Blender unit: both length parameters are converted to world Blender units for ray prediction and baking, while the operator cage is divided by the target's effective world uniform scale. Non-unit uniform object/parent scales are accepted and reported separately from the scene unit factor; zero, unlimited and explicit cage-mesh objects are not supported.

## Validation and output

- Target and source must be static evaluated meshes with flat shading only. Any modifier, shape key, evaluated-topology mismatch, smooth face, sharp edge or custom/split normal on either side is rejected (`UNSUPPORTED_MODIFIER`, `UNSUPPORTED_SHAPE_KEYS`, `UNSUPPORTED_EVALUATED_GEOMETRY`, `UNSUPPORTED_SHADING`). Transforms must be finite, uniform, positive and non-sheared.
- Target faces are checked for degenerate geometry, exact positive-area UV overlaps, UV bounds, margins, empty islands and complete pixel-cell coverage. An unexpanded `margin: 0` CPU Cycles occupancy pass proves target coverage only; normal-bake alpha is not used as occupancy evidence.
- Every strict-interior target pixel center is ray-cast from `point + normal * cage` along `-normal` against the bound source, classifying the nearest hit as a valid front-facing source hit, empty ray or backface hit. Backfaces are not skipped in favour of farther faces. Rays where other active-scene meshes would block the source are reported separately as informational `unselected_neighbor_risk`; neighbors are not selected for the transmission or normal bake and are not used alone to reject.
- A separate constant-emission transmission pass uses the same temporary target/source selection and cage/range; every strict center must actually hit the source and match the predicted valid-hit set (`ACTUAL_HIT_MISMATCH`, `SELECTION_SET_MISMATCH`). After the normal bake, every strict center's pre-save float RGB is compared with the independently predicted tangent-space encoding within `0.0005` (`NORMAL_NUMERIC_MISMATCH`).
- The opaque 8-bit non-color PNG stores the source normal projected onto the target tangent, bitangent and normal in R, G and B respectively. Each component maps from `[-1,1]` to `[0,1]`; `neg_y` reverses the bitangent component before mapping. Strict interior centers keep their checked RGB even when final bake alpha is `<= 0.5`. Other pixels with alpha `<= 0.5` use neutral `(128,128,255,255)`. Before publication the CLI decodes the PNG and compares its pixel checksum with the checked buffer. `bake.json` records the result and the freeze and output digests.
- Target and source selection, render engine/Cycles settings and temporary datablocks are restored. The script never saves the `.blend`, packs images or modifies the target/source meshes.

## Limitations and failures

- Flat-shaded static tangent-space high-to-low normal projection only: no smooth shading, sharp edges, custom/split normals, explicit cage meshes, UV-less tangents, high-to-low AO, base-color projection, thickness, alpha/transparency or GPU baking.
- One target/source pair per bake; neighbor occlusion is reported as risk, not proved as a failure; `naive` is a linear same-ray oracle and both engines use the same nearest-hit and classification semantics.
- Common failures: `INVALID_PARAMS`/`INVALID_OPTION`/`UNSUPPORTED_OPERATION`, `TARGET_*`/`SOURCE_*`/`SOURCE_IS_TARGET`, `EMPTY_MESH`, `UNSUPPORTED_MODIFIER`/`UNSUPPORTED_SHAPE_KEYS`/`UNSUPPORTED_TRANSFORM`/`UNSUPPORTED_SHADING`/`UNSUPPORTED_EVALUATED_GEOMETRY`, `SOURCE_GEOMETRY_DEGENERATE`, UV/geometry failures, `BAKE_FAILED`/`BAKE_COVERAGE_FAILED`, `PROJECTION_EMPTY_RAYS`/`PROJECTION_BACKFACE_HITS`/`PROJECTION_INVALID`, `ACTUAL_HIT_MISMATCH`, `SELECTION_SET_MISMATCH`, `NORMAL_NUMERIC_MISMATCH` and output path failures.
- CPU Cycles is the tested path; GPU baking was not tested. Run `BK_BA=/path/to/ba bash tests/normal.sh` for the direct-script regression suite.
