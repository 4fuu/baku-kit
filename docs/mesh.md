# Mesh selection and editing

Phase 2 extends the stateless `scripts/edit.js` contract used by `bk select` and `bk edit`. This page documents the first review sample only; the remaining Phase 2 selectors and edits stay gated until the sample interface is reviewed. The sample lives in `scripts/edit.js`, and `tests/mesh.sh` runs it directly against Baku 0.7.5.

## Conventions kept from Phase 1

- Targets are unique non-empty string `bk_id` values on `MESH` parts. Numeric IDs and duplicate IDs remain rejected.
- Coordinates, bounds, thickness, depth and distances are metres. A `METRIC` scene multiplies mesh values by `scale_length` for world results and divides requested world lengths before applying local mesh operations.
- Selection descriptors keep the existing `{by:"...", ...}` shape and are normalized in the response. `{by:"part"}` remains the implicit selection when omitted.
- Successful responses keep `{ok, action, read_only, changed, target, selection, summary, samples, result?}`. `summary` describes the pre-edit selection; `result.after` reports post-edit geometry. Vertex samples stay capped at 8.
- Rejected inputs and previews return `{ok:false, changed:false, error:{code,message,hint}}` and must not change geometry, selection flags or history.

## Review sample: `material` selection

```json
{"by":"material","material":"Copper"}
```

`material` accepts either a non-empty material slot name or a zero-based non-negative integer slot index. Faces match when their polygon `material_index` points at that slot. Matching faces contribute all of their vertices and edges; connected neighbours outside those faces are not included, including for multi-face selections. Empty slots do not match.

| Input | Result |
| --- | --- |
| `{"by":"material","material":"Copper"}` | Matches slots whose material name is `Copper` |
| `{"by":"material","material":1}` | Matches polygon material slot index `1` when the slot is non-empty |
| `{"by":"material"}` or empty string/negative/fractional slot | `INVALID_SELECTION` |
| Unknown field or extra key | `INVALID_PARAMS` |
| Missing material name or empty/out-of-range slot | `EMPTY_SELECTION` with a material-specific hint |

A preview does not mutate the scene or the object's selection flags.

## Review sample: `inset`

```json
{
  "action": "inset",
  "target": "enclosure/bracket",
  "selection": {"by":"material","material":"Copper"},
  "thickness": 0.06,
  "depth": -0.04
}
```

| Option | Requirement | Default | Meaning |
| --- | --- | --- | --- |
| `selection` | Optional face-producing selector | `{by:"part"}` | Faces to inset, with their vertices and edges resolved by the existing selectors |
| `thickness` | Finite number `> 0`, metres | Required | Inset width from the selected face boundary |
| `depth` | Finite number, metres | `0` | Offset along the face normal; negative recesses |
| `individual` | Boolean | `false` | `false` insets the selected region as one; `true` insets each face separately |

The target needs a uniform, unsheared world transform so both world-metre options convert exactly to local mesh units. Non-uniform or sheared object/parent transforms fail with `UNSUPPORTED_INSET_TRANSFORM`; a singular transform fails with `INVALID_TARGET`. Vertex-only selections fail with `SELECTION_NOT_APPLICABLE`.

The response adds `result.thickness`, `result.depth`, `result.individual`, `result.selected_faces` and `result.after` with `vertices`, `edges`, `faces` and world-metre `bounds`. Baku's native `mesh.bmesh_ops` inset operation updates the existing mesh, preserving material assignments and material slots. Object selection flags are restored after the edit.

## Measured asymmetric fixture

`tests/mesh.sh` builds an asymmetric stepped L-bracket with a 6-vertex footprint in both the bottom and top rings (12 vertices, 18 edges, 8 faces). Material slot `Steel` covers seven faces; slot `Copper` covers only the top face. The scene is metric at `scale_length: 0.01`, and the bracket has a uniform `0.5` object scale, a 90-degree Z rotation and a translation, so every world coordinate and length exercises metric and transform conversion. The part ID is `enclosure/bracket`.

The top ring in object-local centimetres starts at `(0,0)` with footprint points `(80,0)`, `(80,28)`, `(35,28)`, `(35,50)` and `(0,50)`. After the 90-degree rotation and scale, its world top plane is `z = 0.25` m, with bounds `min [0.05, -0.2, 0.25]`, `max [0.3, 0.2, 0.25]`.

### Request: material selection preview

```json
{
  "action": "preview",
  "target": "enclosure/bracket",
  "selection": {"by": "material", "material": "Copper"}
}
```

Measured response (numbers rounded to six decimals here; tests assert tolerances):

```json
{
  "ok": true,
  "action": "preview",
  "read_only": true,
  "changed": false,
  "target": {
    "id": "enclosure/bracket",
    "label": "AsymmetricBracket",
    "name": "AsymmetricBracket",
    "type": "MESH"
  },
  "selection": {"by": "material", "material": "Copper"},
  "summary": {
    "vertices": {"selected": 6, "total": 12},
    "edges": {"selected": 6, "total": 18},
    "faces": {"selected": 1, "total": 8},
    "bounds": {
      "min": [0.05, -0.2, 0.25],
      "max": [0.3, 0.2, 0.25]
    },
    "location": [0.17, -0.008333, 0.25],
    "scale": 0.01
  },
  "samples": {
    "vertices": [
      {"index": 6, "location": [0.3, -0.2, 0.25]},
      {"index": 7, "location": [0.3, 0.2, 0.25]},
      {"index": 8, "location": [0.16, 0.2, 0.25]},
      {"index": 9, "location": [0.16, -0.025, 0.25]},
      {"index": 10, "location": [0.05, -0.025, 0.25]},
      {"index": 11, "location": [0.05, -0.2, 0.25]}
    ]
  }
}
```

Slot index `1` returns the same summary and samples with `"selection":{"by":"material","material":1}`. Slot `0` and name `"Steel"` select 7 faces, 12 vertices and 18 edges.

### Request: inset the selected Copper face

```json
{
  "action": "inset",
  "target": "enclosure/bracket",
  "selection": {"by": "material", "material": "Copper"},
  "thickness": 0.06,
  "depth": -0.04
}
```

The measured response repeats the preview's `target`, `selection`, `summary`, `samples` and envelope with `"action":"inset"`, `"read_only":false`, `"changed":true`. Its `result` is:

```json
{
  "result": {
    "thickness": 0.06,
    "depth": -0.04,
    "individual": false,
    "selected_faces": 1,
    "after": {
      "vertices": 18,
      "edges": 30,
      "faces": 14,
      "bounds": {
        "min": [0.05, -0.2, 0.1],
        "max": [0.3, 0.2, 0.25]
      }
    }
  }
}
```

## Verification evidence

Run from the repository root with Baku 0.7.5 on `PATH` or `BK_BA` set as described in [runtime.md](runtime.md):

```sh
bash tests/mesh.sh
bash tests/edit.sh
```

`tests/mesh.sh` verified through direct Baku `script.run` execution, not parameter acceptance alone:

- Material preview by name and by slot matched 1 face / 6 vertices / 6 edges for `Copper`, and 7 faces / 12 vertices / 18 edges for `Steel`, with world bounds and centroids in metres.
- Rejected previews, invalid inset options, a non-face selection, and a non-uniformly scaled target returned structured errors; snapshot diff and object selection state were unchanged.
- Inset changed topology from 12 vertices / 18 edges / 8 faces to 18 / 30 / 14 and kept the outer world bounds; a region preview around `z = 0.21` selected one inner face with world bounds `min [0.11, -0.14, 0.21]`, `max [0.24, 0.14, 0.21]`, proving a 0.04 m recess and 0.06 m world inset on the metric fixture.
- After inset, `Copper` selected 7 faces (the inner top plus six border faces) and `Steel` remained 7 faces with corrected total counts of 14. Baku inspection reported no suspect normals, degenerate faces or non-manifold edges.
- Saving to a `.blend`, shutting down the session, reopening in another session and repeating the `Copper` preview returned the same summary and selection.

## Deferred until review

The rest of the Phase 2 mesh work is intentionally not included in this first sample: boundary, curvature, length and area selection, combined/inverted/saved selections, bridge, bend, twist, taper, lattice deformation, conform-to-surface, edge-loop editing, local subdivide, smooth, weld, remesh and sculpt.

Rust CLI wiring is owned separately and is unchanged in this branch. `src/modeling.rs` still limits the `bk edit` action parser to the Phase 1 actions, so `bk edit inset ...` will be rejected by the CLI parser until that owner adds `inset` to the action allowlist. `bk select` already forwards selection JSON to `scripts/edit.js`, so the material selector becomes available through the existing CLI path after rebuilding; this branch verified both features directly against Baku 0.7.5 to keep ownership boundaries intact.
