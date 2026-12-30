# Skinning (`bk skin`)

`bk skin` implements Phase 4D skinning in `scripts/skin.js` for Baku 0.7.5
(Psychoscript, no Python). It generates, mirrors, transfers, audits and corrects skin
weights on meshes driven by a Blender armature.

## Command and response envelope

```bash
bk skin ACTION [OPTIONS]
```

`OPTIONS` is a JSON object, `@FILE`, or `-` for stdin. `params.action` is set by the Rust
dispatcher, so passing `action` inside `OPTIONS` fails with `INVALID_ARGUMENT`.

Read-only actions `inspect` and `audit` run in an isolated session copy and their report
fields appear directly under `.data` (`ok`, `part`, `scenarios`, ...). Mutating actions
run in `Scene::edit` and return their script report under `.data.result`.

Expected validation failures return
`{ ok: false, changed: false, error: { code, message, hint } }` before any scene write.
`bk` exits with code 2, surfaces `error.code`, and leaves the history sequence unchanged.
Unexpected errors after writes are thrown so Baku rolls the transaction back.

Target resolution for `part` (or alias `mesh`), `source` and `target` accepts an exact
object name or a `bk_id`. If the parameter is omitted and the scene has exactly one
matching MESH object, that object is used and its name is returned. Multiple matches
return `AMBIGUOUS_TARGET`; no match returns `TARGET_NOT_FOUND`.

Armature resolution for `rig` accepts an exact name or `bk_id`. If omitted, an armature
is inferred from the mesh's `ARMATURE` modifier, then from the unique scene armature.
Multiple armatures without an explicit `rig` return `AMBIGUOUS_TARGET`.

## Shared model and measured Baku 0.7.5 behavior

- Weights are stored in Blender vertex groups whose names equal bone names.
- Blender 5.3's `ARMATURE` modifier normalizes bone weights per vertex: for a vertex with
  valid bone weights `w_g` and `S = sum(w_g) > 0`, deformation is
  `p' = sum (w_g / S) * J_g * p`, not the raw sum. Vertices with no valid bone weights
  remain at rest. This was measured directly in Baku 0.7.5; the audit LBS oracle uses the
  same normalized formula.
- The armature modifier's `use_deform_preserve_volume` is `false` on the synthetic
  fixture, so deformation is linear blend skinning. If a rig uses dual-quaternion skinning
  (`true`), `audit` reports LBS mismatches because its independent prediction is linear.
- `vg.add({ index: [vi], weight: w, type: "REPLACE" })` sets an absolute weight; weight 0
  is applied with `vg.remove([vi])` so no zero-weight group membership remains.
- Vertex group reads use the native `mesh.vertices[vi].groups` RNA collection
  (`g.group` is the vertex group index, `g.weight` the weight). All write actions rebuild
  or update groups to avoid stale weights.
- `method: "auto"` calls `bpy.ops.object.parent_set({ type: "ARMATURE_AUTO" })`, which
  works headlessly in Baku 0.7.5. It can leave genuinely disconnected patches unbound
  (for example the facial quads in `SynthBody`), so `segment` is the deterministic default.

## Actions

### `generate`

Parameters:

| Name | Type | Default | Meaning |
| --- | --- | --- | --- |
| `part` / `mesh` | string | unique mesh | Target mesh |
| `rig` | string | inferred | Armature |
| `method` | `"segment"` or `"auto"` | `"segment"` | Weighting method |
| `max_influences` | int >= 1 | `4` | Maximum non-zero weights per vertex |
| `bone_filter` | string[] | all deform bones except `root` | Restrict candidate bones |
| `falloff_power` | number > 0 | `4.0` | Inverse power exponent |
| `radius` | number > 0 | none | Optional Gaussian distance window (meters) |
| `eps` | number > 0 | `0.005` | Distance epsilon (meters) |
| `side_margin` | number >= 0 | `0.02` | Rest world X half-width of the central band (meters) |

`segment` algorithm (armature space; equivalent to world space under rigid transforms):

1. Candidate bones are `bone_filter` if supplied, otherwise every bone with
   `use_deform !== false` except `root`.
2. For each vertex, determine its side from rest world X: `x > side_margin` is side `L`,
   `x < -side_margin` is side `R`, otherwise the central band. For side `L`, candidate
   bones ending in `.R` are removed before weighting; for side `R`, candidate bones ending
   in `.L` are removed. This is a hard same-side constraint: every vertex outside the
   central band receives exactly zero weight from opposite-suffix bones, so generated
   weights are mirror-symmetric with no cross-side leakage. Center bones without a
   `.L`/`.R` suffix remain available everywhere, so no vertex becomes unbound on the
   fixture or symmetric test meshes. This generator guarantee is independent of the
   `audit` threshold `cross_side_threshold = 0.15`, which is only an anomaly detector.
3. Transform the mesh base vertex into armature space. For each remaining candidate bone
   segment `[head_local, tail_local]`, compute the closest-point distance `d_b`.
4. Raw weight `r_b = (d_b + eps)^(-falloff_power)`. When `radius` is given, multiply by
   `exp(-(d_b / radius)^2)`.
5. Keep the largest `max_influences` raw weights (ties broken by bone name), normalize
   them so their sum is 1, and write one vertex group per used bone.
6. Remove existing vertex groups first, then create only the used groups. Reuse the first
   `ARMATURE` modifier (setting its object to `rig`) or create one named `Armature`; parent
   the mesh to `rig` with `matrix_parent_inverse` preserving its world transform.

`auto` runs `ARMATURE_AUTO`, filters non-listed groups when `bone_filter` is supplied,
applies the same opposite-side suffix filter outside `side_margin`, keeps the top
`max_influences` weights, normalizes them, and rewrites clean groups. It also ensures the
`ARMATURE` modifier and parent link.

Returns:

```json
{
  "ok": true, "changed": true, "action": "generate",
  "part": "SynthBody", "rig": "SynthRig", "method": "segment",
  "vertices": 500, "groups_created": ["hips", "..."], "max_influences": 4,
  "side_margin": 0.02,
  "min_weight_sum": 0.9999999, "max_weight_sum": 1.0000001,
  "zero_weight_vertices": [],
  "modifier": {"modifier": "Armature", "created": false},
  "parented": false, "sample_weights": [{"index": 0, "groups": {"...": 1.0}}]
}
```

Measured on `SynthBody`: 500 vertices, 19 groups (all bones except `root`), weight sums
within `2e-7` of 1, zero unbound vertices, maximum opposite-side `.L`/`.R` weight for all
vertices with `|X| > 0.02` is exactly `0`, generated left/right mirror error is below
`1e-5`, and a vertex at the middle of `upper_arm.L` gets dominant `upper_arm.L` weight
above `0.99` with `upper_arm.R` below `0.05`.

### `mirror`

Parameters:

| Name | Type | Default | Meaning |
| --- | --- | --- | --- |
| `part` / `mesh` | string | unique mesh | Target mesh |
| `rig` | string | inferred | Armature (optional, used for reporting) |
| `axis` | `"X"`, `"Y"`, `"Z"` | `"X"` | Mirror normal axis |
| `plane_origin` | number | `0.0` | Plane coordinate along `axis` |
| `direction` | `"left_to_right"` or `"right_to_left"` | `"left_to_right"` | Positive side to negative side, or reverse |
| `tolerance` | number >= 0 | `1e-3` | Maximum mirror match distance in object local units |
| `strict` | bool | `false` | Fail before writing on unmatched vertices or many-to-one target collisions |
| `normalize` | bool | `true` | Accepted for compatibility; target weights are always normalized to sum 1 |

Mirroring operates in the mesh object's local coordinates. For each source-side vertex
`v` (coordinate along `axis` strictly on the source side of `plane_origin`), the mirrored
point reflects that coordinate across `plane_origin`, then the nearest target-side vertex
is searched. If its distance exceeds `tolerance`, the source vertex is recorded in
`unmatched_vertices` and not written. Bone groups map by exact suffix swap:
`.L -> .R`, `.R -> .L`, all other names map to themselves.

Weights are aggregated per target vertex before writing, never written independently per
source. All source vertices that map to the same target have their mapped weights summed
by group name, then the target's non-zero weights are normalized to sum exactly 1. A
multi-source target therefore gets a normalized blend (for example `hand.R=0.5` and
`forearm.R=0.5`), never a weight sum of 2. Every successful mirror guarantees that each
non-empty target vertex has weight sum 1 within `1e-5`.

With `strict: true`, any many-to-one mapping (multiple source vertices matched to the
same target vertex) is rejected before writing with error code `MIRROR_AMBIGUOUS`; the
scene, weights and history sequence stay unchanged. With `strict: false` (default),
collisions are allowed and resolved by the per-target aggregation above. `collision_count`
and `collisions` report every affected target and its source indices.

Returns:

```json
{
  "ok": true, "changed": true, "action": "mirror",
  "part": "SynthBody", "rig": "SynthRig", "axis": "X", "plane_origin": 0.0,
  "direction": "left_to_right",
  "mirrored_vertices": 239, "matched_vertices": 239,
  "unmatched_vertices": [{"index": 0, "position": [0.1, 0.2, 0.3],
                          "nearest_distance": 0.02, "mirror": [-0.1, 0.2, 0.3]}],
  "unmatched_count": 0, "collision_count": 0, "collisions": [],
  "max_mirror_distance": 9.18e-18, "normalized": true, "normalize_requested": true
}
```

On the 500-vertex symmetric fixture, 239 positive-X vertices matched 239 negative-X
vertices with `max_mirror_distance < 1e-17`; copied weights match mapped source weights
within `1e-5`, all non-empty sums are 1, and there are zero collisions. On a 3-vertex
multi-to-one mesh (`[[1,0,0],[1.0005,0,0],[-1,0,0]]`), `strict: true` returns
`MIRROR_AMBIGUOUS` with unchanged history and weights, while `strict: false` writes one
target with two normalized groups (0.5/0.5) and sum 1.

### `transfer`

Parameters:

| Name | Type | Default | Meaning |
| --- | --- | --- | --- |
| `source` | string | required | Source mesh name or `bk_id` |
| `target` | string | required | Target mesh name or `bk_id` |
| `rig` | string | inferred | Armature |
| `method` | `"nearest_vertex"` or `"nearest_surface"` | `"nearest_vertex"` | Transfer mapping |
| `max_influences` | int >= 1 | `4` | Keep top N source weights per target vertex |
| `normalize` | bool | `true` | Normalize transferred weights |
| `max_distance` | number >= 0 | unlimited | Reject target vertices farther than this (meters) |

Source weights are computed in world space from base vertex positions. Only source groups
whose names exist as bones in `rig` are transferred; other groups are listed in
`skipped_source_groups`. `nearest_vertex` matches each target vertex to the nearest
source vertex. `nearest_surface` triangulates source polygons, finds the closest point on
each triangle, and interpolates source weights by barycentric coordinates before keeping
the top N and normalizing. Target rows beyond `max_distance` receive no weights and are
listed in `unbound_after_transfer`.

The target mesh's existing vertex groups are removed and replaced by the used transferred
bone groups, and an `ARMATURE` modifier pointing to `rig` is reused or created.

Returns:

```json
{
  "ok": true, "changed": true, "action": "transfer",
  "source": "SynthBody", "target": "BodyShell", "rig": "SynthRig",
  "method": "nearest_vertex", "transferred_vertices": 500, "vertices": 500,
  "groups": ["hips", "..."], "skipped_source_groups": [],
  "unbound_after_transfer": [], "max_distance": 0.03947,
  "max_influences": 4, "min_weight_sum": 1.0, "max_weight_sum": 1.0,
  "modifier": {"modifier": "Armature", "created": true}
}
```

Measured on a 4% inflated 500-vertex shell: 500/500 vertices transferred, maximum
nearest-source distance `0.0395 m`, weight sums within `1e-7` of 1, and an independent
Python LBS check under the 80 degree elbow bend matches Blender within `1e-4 m`
(observed max error below `1e-6 m`).

### `audit` (read-only)

Parameters:

| Name | Type | Default | Meaning |
| --- | --- | --- | --- |
| `part` / `mesh` | string | unique mesh | Mesh to audit |
| `rig` | string | inferred | Armature |
| `poses` | array | built-in `elbow_bend` + `squat` | Explicit poses: `{name, bones: {bone: {rotate_euler_deg: [x,y,z]}}}` |
| `pose` | string | none | Single built-in preset name |
| `scenarios` | array | none | Built-in names and/or explicit pose objects |
| `unbound_threshold` | number | `0.05` | Bound weight sum below this marks an unbound vertex |
| `sum_tolerance` | number | `0.05` | Allowed deviation of total weight sum from 1 |
| `max_lbs_error` | number | `0.002` | LBS prediction error threshold (meters) |
| `cross_side_threshold` | number | `0.15` | Opposite-side weight limit |
| `side_margin` | number | `0.02` | Central band half-width on rest world X (meters) |
| `fold_factor` | number | `2.0` | Multiplier on predicted blend spread |
| `fold_epsilon` | number | `0.05` | Absolute fold slack (meters) |
| `distant_bone_ratio` | number | `6.0` | Distance ratio to nearest bone segment |
| `distant_bone_min_distance` | number | `0.2` | Absolute minimum distance (meters) |
| `distant_weight_threshold` | number | `0.1` | Minimum normalized weight for distant check |
| `max_influences` | int >= 1 | none | When supplied, report vertices exceeding this influence count |

Built-in poses use local XYZ Euler rotations in degrees:

- `elbow_bend`: `forearm.L` and `forearm.R` rotate `[80, 0, 0]` (hand moves upward; 80
  degree elbow flexion measured on the fixture).
- `squat`: `thigh.L/R` rotate `[-65, 0, 0]` (hip flexion, knee moves forward along -Y) and
  `shin.L/R` rotate `[85, 0, 0]` (knee flexion; knee-to-ankle angle 85 degrees).

Preset poses only apply to bones that exist; explicit `poses` entries with an unknown bone
fail with `INVALID_SKIN`. All other pose bones are temporarily zeroed for each scenario,
then the saved pose channels are restored before returning.

Quantitative issue rules. Every issue contains `index`, `kind`, `metric`, `value`,
`threshold`, `position` (rest world), `pose_position` (evaluated world), `groups`, and
optional `detail`:

1. `unbound_vertex`: bound weight sum
   `S_b = sum_{g in rig bones} w_g < unbound_threshold (0.05)`. Also listed in
   `unbound_vertices` with total `weight_sum`, `bound_weight_sum`, and `orphan_groups`.
   Non-bone "orphan" groups contribute 0 to `S_b` because the armature cannot drive them.
2. `unnormalized_weights`: for a non-unbound vertex, `|S_total - 1| > sum_tolerance
   (0.05)`, where `S_total` sums all vertex group weights. Listed in
   `unnormalized_vertices` as well.
3. `orphan_group`: any positive weight in a group name that is not a rig bone
   (`metric: "orphan_weight"`, threshold `0`).
4. `lbs_mismatch` (criterion A): independent linear blend skinning prediction.
   Let `R_b = bone.matrix_local` (rest, armature space), `P_b` = evaluated pose matrix
   (`rig.evaluated_get(dg).pose.bones.get(b).matrix`, armature space),
   `J_b = P_b * inverse(R_b)`. The rest point includes current shape key values:
   `p_rest_local = basis + sum_k value_k * (key_k - basis)`, then
   `p_rest_arm = inverse(rig_world) * mesh_world * p_rest_local`.
   With `S_b > 0`, `p_lbs_arm = sum (w_g / S_b) * J_g * p_rest_arm`; with `S_b = 0`,
   `p_lbs_arm = p_rest_arm` (Blender leaves unbound vertices at rest). Compare
   `|rig_world * p_lbs_arm - p_eval_world|` with `max_lbs_error` (0.002 m).
   `metric: "lbs_error"`. Healthy fixture observed max error `1.8e-7 m`.
5. `cross_side_influence` (criterion B): rest world `x > side_margin` is side L,
   `x < -side_margin` is side R, central vertices are exempt. Sum weights of influencing
   groups ending in the opposite suffix (`.R` for L, `.L` for R), excluding face bones
   (from `scene["bk_face_bones"]` or `eye.*`). Flag when the sum exceeds
   `cross_side_threshold` (0.15), `metric: "opposite_side_weight"`.
   This catches an elbow vertex given weight to the opposite forearm.
6. `displacement_fold` (criterion C): let `dom` be the bone with largest weight. Using
   evaluated pose position `v_pose_arm = inverse(rig_world) * p_eval_world`:
   `actual = |inverse(P_dom) * v_pose_arm - inverse(R_dom) * p_rest_arm|`,
   `expected = sum_{g != dom} (w_g / S_b) * |J_g * p_rest_arm - J_dom * p_rest_arm|`.
   Flag when `actual > expected * fold_factor + fold_epsilon` (2.0, 0.05 m),
   `metric: "relative_displacement"`. Under exact normalized linear LBS the triangle
   inequality guarantees `actual <= expected`, so this fires when evaluated deformation
   departs from LBS (for example missing armature modifier, dual-quaternion preserve
   volume, or broken binding). Tests confirm it fires after removing the modifier.
7. `distant_influence` (additional independent criterion): using rest bone segment
   distances, `d_b` is the distance from the vertex to influencing bone `b`, and `d_min`
   is the distance to the nearest rig bone segment. For each influencing group with
   normalized weight `>= distant_weight_threshold (0.1)`, flag when
   `d_b > distant_bone_min_distance (0.2 m)` and `d_b / max(d_min, 0.02) >
   distant_bone_ratio (6.0)`. `metric: "rest_bone_distance_ratio"`. This catches a vertex
   bound to a far bone such as an elbow vertex bound 0.9 to `foot.L`; because the vertex
   then follows that far bone rigidly, the relative-to-dominant fold check alone cannot
   see the error. Healthy generated weights produce no flags.

`audit` also reports per scenario `unbound_count`, `unbound_vertices`,
`bad_influence_count`, `bad_influences`, `unnormalized_count`, `unnormalized_vertices`,
`max_weight_sum`, `min_weight_sum`, `max_influences_per_vertex`,
`exceeds_influence_limit` (when `max_influences` is passed), `max_lbs_error`, and
`applied_bones`.

Healthy `segment` weights on `SynthBody` and `BodyShell` produce
`unbound_count == 0`, `bad_influence_count == 0`, `unnormalized_count == 0`, and no
`exceeds_influence_limit` entries under both `elbow_bend` and `squat`. Controlled
injections of 5 cleared vertices, 4 opposite-side vertices, 1 sum-1.7 vertex, 1
`foot.L` elbow vertex and 1 six-influence vertex are each reported with exact indices on
both poses.

### `set_weights`

Parameters:

| Name | Type | Default | Meaning |
| --- | --- | --- | --- |
| `part` / `mesh` | string | unique mesh | Target mesh |
| `assignments` | array | none | Items `{vertex, group | bone, weight}`; `index` accepted for `vertex` |
| `group` | string | none | Batch form group name |
| `indices` | int[] | none | Batch form vertex indices |
| `weights` | number or number[] | none | Batch scalar or equal-length array |
| `clear` | bool | `false` | Clear all groups on each touched vertex before writing (alias `replace_all`) |
| `allow_orphan_group` | bool | `false` | Create missing group names (alias `create_groups`) |

All assignments are validated before any write: vertex index must be an integer in range,
weight must be finite and `>= 0` (negative, NaN, null and Infinity fail), and a missing
group fails unless `allow_orphan_group` or `create_groups` is true. Weight 0 removes the
vertex from that group. Allowing total weight sums other than 1 is intentional so
`normalize` and `audit` can be tested and repair them.

Returns per touched vertex statistics: `assignments_applied`, `vertices_updated`,
`updated_vertices`, `groups_created`, `min_weight_sum`, `max_weight_sum`,
`mean_weight_sum`, `zero_weight_vertices`.

### `normalize`

Parameters:

| Name | Type | Default | Meaning |
| --- | --- | --- | --- |
| `part` / `mesh` | string | unique mesh | Target mesh |
| `max_influences` | int >= 1 | none | Also truncate to top N weights before normalizing |
| `group_filter` | string[] | all groups | Only normalize these existing groups |
| `skip_zero` | bool | `true` | Leave zero-sum vertices unchanged and report them |

For each vertex whose total weight sum exceeds `1e-12`, keep the top `max_influences`
entries when requested, remove dropped entries, and replace each kept weight with
`w / sum(kept)`. Zero-sum vertices are never divided by zero. With `skip_zero: false`,
the action fails with `INVALID_SKIN` before writing if any zero-sum vertex exists.

Returns `before` and `after` `{min_weight_sum, max_weight_sum, mean_weight_sum,
max_influences_seen}`, top-level `min_weight_sum`, `max_weight_sum`,
`mean_weight_sum`, `zero_weight_vertices`, `vertices_updated`, `max_influences`.

### `limit`

Parameters:

| Name | Type | Default | Meaning |
| --- | --- | --- | --- |
| `part` / `mesh` | string | unique mesh | Target mesh |
| `max_influences` | int >= 1 | `4` | Per-vertex non-zero influence limit |
| `normalize` | bool | `true` | Renormalize after keeping top N |
| `enforce` | bool | `true` | `false` only inspects and reports violations |

With `enforce: true`, each vertex keeps only its largest `max_influences` non-zero
groups, dropped weights are removed, and when `normalize` is true the kept weights are
rescaled to sum 1. Zero-weight vertices stay zero and are listed in
`zero_weight_vertices`; no NaN is produced.

Returns `before` and `after` `{max_influences_seen, vertices_exceeding, min_weight_sum,
max_weight_sum, mean_weight_sum}`, `violations` (pre-fix entries with `index`,
`influences`, `limit`, `weight_sum`, `groups`), `vertices_modified`, and
`zero_weight_vertices`. With `enforce: false` the action returns `changed: false` and does
not modify weights; note the Rust command dispatch still treats `limit` as a write
command, so a history revision is recorded with `changed: false`.

### `inspect` (read-only)

Parameters:

| Name | Type | Default | Meaning |
| --- | --- | --- | --- |
| `part` / `mesh` | string | unique mesh | Target mesh |
| `rig` | string | inferred | Armature for group-to-bone mapping |
| `indices` | int[] | none | Query only these vertex indices |
| `full_limit` | int | `2000` | Include all per-vertex weights when vertex count is at most this |

Returns `vertex_count`, `vertex_groups` (`[{name, bone, nonzero_vertices}]`, alias
`groups`), `weights` (`[{index, weight_sum, groups: {name: weight}}]`; full array unless
`vertex_count > full_limit` without `indices`, in which case first 20 entries plus
`truncated: true`), `weight_sum` `{min, max, mean}`, `unbound_vertices`
(`weight_sum < 1e-4`), `unnormalized_vertices` (`|weight_sum - 1| > 0.01`),
`max_influences_per_vertex`, and `influences_histogram`.

## Error codes

| Code | Meaning |
| --- | --- |
| `INVALID_SKIN` | Invalid parameter value, missing required parameter, unknown bone in explicit pose or `bone_filter`, negative/non-finite weight, out-of-range vertex index, missing group, zero-weight vertex with `skip_zero: false`, or unknown transfer method |
| `AMBIGUOUS_TARGET` | Multiple armatures or meshes match an omitted or given target parameter |
| `TARGET_NOT_FOUND` | No armature or mesh matches the requested name or `bk_id` |
| `MIRROR_AMBIGUOUS` | `mirror` with `strict: true` found multiple source vertices mapping to one target vertex |
| `NOT_IMPLEMENTED` | Unknown `bk skin` action name |
| `INVALID_ARGUMENT` | Rust-level CLI option parsing failure, such as passing `action` inside `OPTIONS` |

## Known limitations and boundaries

- `mirror` works in mesh object local coordinates and only swaps exact uppercase `.L` and
  `.R` suffixes. Non-symmetric meshes require a larger `tolerance`; `strict: true` fails
  before writing if any source-side vertex lacks a counterpart. Mirroring central bones
  copies their weights from each source vertex to its matched target vertex.
- `generate method: "segment"` is purely geometric. It ignores bone envelopes, custom
  constraints and topology, and includes short deform bones such as eyes when they are
  among the nearest segments. Use `bone_filter` to restrict candidates.
- `generate method: "auto"` depends on Blender's heat weighting and may leave
  disconnected or interior patches unbound (the fixture's facial quads are one example).
  It still enforces `max_influences` and normalization; use `segment`, `set_weights`, and
  `normalize` when deterministic full coverage is needed.
- `transfer nearest_surface` is a brute-force point-triangle search (O(target vertices
  times source triangles)) and spans polygons by fan triangulation. `nearest_vertex` is
  O(source vertices times target vertices) and adequate for the fixture sizes.
- `audit` LBS prediction assumes linear blend skinning and includes current shape key
  values. If an armature modifier uses preserve volume, or another deformer runs after
  the armature, `lbs_mismatch` and possibly `displacement_fold` will be reported; reduce
  `max_lbs_error` assumptions or audit only linear rigs.
- `audit` built-in pose rotations use local XYZ Euler axes measured on the synthetic
  biped. Rigs with different bone rolls or axis conventions should pass explicit
  `poses` with the appropriate per-bone Euler angles.
- `displacement_fold` is mathematically bounded by the triangle inequality for exact
  normalized LBS. It is a safeguard for non-LBS deformation; far-bone wrong binding is
  detected by `distant_influence` and opposite-side binding by `cross_side_influence`.
- Read-only `inspect` and `audit` run in an isolated session copy (coordinator update
  `71fdc45`), so they do not modify or dirty the live scene or its history. They still do
  not write files, call `bpy.ops`, or call `ba.*`.
- `generate`'s same-side constraint applies to bone names ending in `.L` or `.R`;
  vertices inside the central band `|X| <= side_margin` may still receive both sides, and
  bones without a side suffix are always eligible. The coordinator-owned
  `tests/character_glb.py` should exercise the implemented `generate` action; this test
  suite covers the full 4D contract including the strict cross-side zero assertion.

## Verification

```bash
. ~/.cargo/env
export PATH=/tmp/baku-0.7.5-linux-x64/bin:/usr/bin:$PATH
export BK=$PWD/target/debug/bk BK_BA=/usr/local/bin/ba BAKU_GPU=0 PYTHONDONTWRITEBYTECODE=1
cargo build --locked
python3 tests/skinning.py
```

`tests/skinning.py` runs the full generate, mirror, transfer, audit, injection, repair,
normalize, limit, GLB binary influence check, negative CLI input checks and checker
self-tests against real Baku 0.7.5 sessions. It completes in roughly 31 seconds on a
2-core orb and closes every named session in a `finally` block.
