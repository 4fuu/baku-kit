#!/usr/bin/env bash
# UV seam, unwrap, pack, absolute px/m, overlap and bounds regression tests on Baku 0.7.5.
#
# Uses BK_BA when set, otherwise `ba` on PATH. Needs python3 and jq. Covers:
# base-mesh target resolution by unique string bk_id, explicit/edge-angle/boundary/
# local-region seam selection, unwrap on a new and existing layer (including
# smart_project), fractional pixel-margin packing, independent absolute px/m and
# world-area recomputation, exact double-island overlap versus adjacent touching
# non-overlap, partial overlap, out-of-bounds reporting, degenerate-UV and
# zero-world-area blocking, exact positive-area detection with strict shared
# pixel-center samples, 16K tiny/large/wedge6 overlaps, float32 slivers, same-side
# folds, all-island density including beyond the 64-item cap, metric scenes, shared
# mesh copy-on-write with identity reassignment, save/reopen, pre-write failure
# envelopes with zero scene changes, and post-write throw rollback.
#
# Environment:
#   BK_BA     path to Baku 0.7.5 ba executable
#   UV_KEEP   set to 1 to keep the temporary output directory

set -euo pipefail

ROOT=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
UV="$ROOT/scripts/uv.js"
log() { printf '== %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

[[ -f "$UV" ]] || fail "missing $UV"
if [[ -n "${BK_BA:-}" ]]; then
  BA="$BK_BA"
elif command -v ba >/dev/null 2>&1; then
  BA=$(command -v ba)
else
  fail "Baku 0.7.5 not found: set BK_BA or put ba on PATH (see docs/runtime.md)"
fi
[[ -x "$BA" ]] || fail "Baku executable is not runnable: $BA"
VERSION=$("$BA" --version 2>&1 || true)
[[ "$VERSION" == *"0.7.5"* ]] || fail "Baku 0.7.5 required (see docs/runtime.md); got: $VERSION"
command -v python3 >/dev/null 2>&1 || fail "python3 is required"
command -v jq >/dev/null 2>&1 || fail "jq is required"

WORK=$(mktemp -d "${TMPDIR:-/tmp}/bkuv.XXXXXX")
RT="$WORK/r"
mkdir -p "$RT"
export BAKU_GPU=0

S_AUTHOR="bkuv-author-$$"
S_AUTHOR_REOPEN="bkuv-author-reopen-$$"
S_SELECT="bkuv-select-$$"
S_REPORT="bkuv-report-$$"
S_UNWRAP="bkuv-unwrap-$$"
S_METRIC="bkuv-metric-$$"
S_DENSITY="bkuv-density-$$"
S_SHARED="bkuv-shared-$$"
S_SHARED_REOPEN="bkuv-shared-reopen-$$"
S_VALID="bkuv-valid-$$"
S_ROLL_THROW="bkuv-rollthrow-$$"
S_ROLL_OP="bkuv-rollop-$$"
S_ROLL_CAUGHT="bkuv-rollcaught-$$"
SESSIONS="$S_AUTHOR $S_AUTHOR_REOPEN $S_SELECT $S_REPORT $S_UNWRAP $S_METRIC $S_DENSITY $S_SHARED $S_SHARED_REOPEN $S_VALID $S_ROLL_THROW $S_ROLL_OP $S_ROLL_CAUGHT"

ba() { "$BA" --runtime-dir "$RT" "$@"; }
close_session() { ba --session "$1" session.shutdown >/dev/null 2>&1 || true; }
cleanup() {
  local s
  for s in $SESSIONS; do close_session "$s"; done
  if [[ "${UV_KEEP:-0}" == "1" ]]; then
    printf 'Kept test outputs: %s\n' "$WORK"
  else
    rm -rf "$WORK"
  fi
}
trap cleanup EXIT

reset_session() { ba --session "$1" session.reset --width 320 --height 240 >/dev/null; }
open_existing() {
  reset_session "$1"
  ba --session "$1" session.open --path "$2" >/dev/null
}
save_blend() { ba --session "$1" session.save --path "$2" >/dev/null; }

extract_result_to() {
  local raw="$1" dest="$2"
  if jq -e '(.result | type) == "object"' "$raw" >/dev/null 2>&1; then
    jq '.result' "$raw" > "$dest"
    return 0
  fi
  if jq -e '(.result_file | type) == "string"' "$raw" >/dev/null 2>&1; then
    local rf
    rf=$(jq -r '.result_file' "$raw")
    [[ -f "$rf" ]] || return 1
    cp "$rf" "$dest"
    return 0
  fi
  return 1
}

run_script() {
  local session="$1" script="$2" params="$3" out="$4"
  if ! ba --session "$session" script.run --path "$script" --params "$params" > "$out" 2> "$out.err"; then
    echo "script failed in session $session: $script" >&2
    cat "$out" >&2 || true
    cat "$out.err" >&2 || true
    exit 1
  fi
  if ! jq -e '.truncated == false and (((.result | type) == "object") or ((.result_file | type) == "string"))' "$out" >/dev/null; then
    echo "script returned an invalid or truncated result in session $session" >&2
    head -c 2000 "$out" >&2 || true
    exit 1
  fi
  if ! extract_result_to "$out" "$out.result"; then
    echo "could not read script result in session $session" >&2
    exit 1
  fi
}

run_uv() {
  local session="$1" params="$2" out="$3"
  run_script "$session" "$UV" "$params" "$out"
}

run_probe() {
  local session="$1" out="$2"
  if ! ba --session "$session" script.run --path "$WORK/probe.js" > "$out.raw" 2> "$out.err"; then
    echo "probe failed in session $session" >&2
    cat "$out.raw" >&2 || true
    cat "$out.err" >&2 || true
    exit 1
  fi
  if ! jq -e '.truncated == false and (((.result | type) == "object") or ((.result_file | type) == "string"))' "$out.raw" >/dev/null; then
    echo "probe returned an invalid result in session $session" >&2
    head -c 2000 "$out.raw" >&2 || true
    exit 1
  fi
  if ! extract_result_to "$out.raw" "$out"; then
    echo "could not read probe result in session $session" >&2
    exit 1
  fi
}

run_uv_fail() {
  local session="$1" code="$2" needle="$3" params="$4" out="$5"
  run_script "$session" "$UV" "$params" "$out"
  if ! jq -e --arg code "$code" --arg needle "$needle" '
    .ok == false and .changed == false and
    (.error | type) == "object" and
    .error.code == $code and
    (.error.message | type) == "string" and (.error.message | contains($needle)) and
    (.error.hint | type) == "string" and (.error.hint | length) > 0
  ' "$out.result" >/dev/null; then
    echo "UV failure envelope mismatch for $out (expected $code / $needle)" >&2
    cat "$out.result" >&2 || true
    exit 1
  fi
}

cat > "$WORK/lib.py" <<'PY'
import json
import math
import os


def load(path):
    with open(path) as f:
        return json.load(f)


def near(a, b, tol=1e-4):
    return abs(float(a) - float(b)) <= tol * max(1.0, abs(float(a)), abs(float(b)))


def vnear(a, b, tol=1e-4):
    return len(a) == len(b) and all(near(x, y, tol) for x, y in zip(a, b))


def near_tree(a, b, tol=1e-4):
    if isinstance(a, bool) or isinstance(b, bool):
        return a is b
    if isinstance(a, (int, float)) and isinstance(b, (int, float)):
        return near(a, b, tol)
    if a is None or b is None or isinstance(a, str) or isinstance(b, str):
        return a == b
    if isinstance(a, list) and isinstance(b, list):
        return len(a) == len(b) and all(near_tree(x, y, tol) for x, y in zip(a, b))
    if isinstance(a, dict) and isinstance(b, dict):
        return set(a) == set(b) and all(near_tree(a[k], b[k], tol) for k in a)
    return a == b


def find_object(state, name):
    return next(o for o in state["objects"] if o["name"] == name)


def find_mesh(state, name):
    return next(m for m in state["meshes"] if m["name"] == name)


def mesh_for_object(state, name):
    ob = find_object(state, name)
    assert ob["type"] == "MESH", ob
    return find_mesh(state, ob["data"])


def uv_layer_of(mesh, name):
    return next(layer for layer in mesh["uv"] if layer["name"] == name)


def world_scale(state):
    unit = state["unit"]
    if unit["system"] == "METRIC" and isinstance(unit["scale_length"], (int, float)) and unit["scale_length"] > 0:
        return float(unit["scale_length"])
    return 1.0


def mesh_triangle_metrics(state, object_name, uv_layer_name):
    """Recompute world area, UV area and px/m directly from the probe snapshot."""
    ob = find_object(state, object_name)
    mesh = mesh_for_object(state, object_name)
    scale = world_scale(state)
    m = ob["matrix_world"]
    coords = mesh["vertices"]
    loops = mesh["loops"]
    polys = mesh["polygons"]
    uv = uv_layer_of(mesh, uv_layer_name)["data"]

    def wp(vi):
        x, y, z = coords[vi]
        return [
            scale * (m[0] * x + m[1] * y + m[2] * z + m[3]),
            scale * (m[4] * x + m[5] * y + m[6] * z + m[7]),
            scale * (m[8] * x + m[9] * y + m[10] * z + m[11]),
        ]

    world_pts = [wp(i) for i in range(len(coords))]
    world_area = 0.0
    uv_area = 0.0
    for start, total in polys:
        for k in range(1, total - 1):
            l0, l1, l2 = start, start + k, start + k + 1
            v0, v1, v2 = loops[l0], loops[l1], loops[l2]
            p0, p1, p2 = world_pts[v0], world_pts[v1], world_pts[v2]
            e1 = [p1[i] - p0[i] for i in range(3)]
            e2 = [p2[i] - p0[i] for i in range(3)]
            cx = e1[1] * e2[2] - e1[2] * e2[1]
            cy = e1[2] * e2[0] - e1[0] * e2[2]
            cz = e1[0] * e2[1] - e1[1] * e2[0]
            world_area += 0.5 * math.sqrt(cx * cx + cy * cy + cz * cz)
            u0, v0u = uv[l0]
            u1, v1u = uv[l1]
            u2, v2u = uv[l2]
            uv_area += 0.5 * abs((u1 - u0) * (v2u - v0u) - (u2 - u0) * (v1u - v0u))
    return world_area, uv_area


def expected_px_per_m(state, object_name, uv_layer_name, resolution):
    wa, ua = mesh_triangle_metrics(state, object_name, uv_layer_name)
    return resolution * math.sqrt(ua / wa), wa, ua
PY

cat > "$WORK/probe.js" <<'JS'
function scalarProps(id) {
  const out = {};
  if (!id || typeof id.keys !== "function") return out;
  const keys = id.keys().slice().sort();
  for (const key of keys) {
    const value = id[key];
    if (value === null || typeof value === "string" || typeof value === "boolean") out[key] = value;
    else if (typeof value === "number" && Number.isFinite(value)) out[key] = value === 0 ? 0 : value;
    else if (Array.isArray(value) || (value && typeof value.length === "number" && typeof value !== "string")) {
      try { out[key] = Array.from(value); } catch (err) {}
    }
  }
  return out;
}
function matrixArray(ob) {
  const m = ob.matrix_world;
  const out = [];
  for (let r = 0; r < 4; r++) for (let c = 0; c < 4; c++) out.push(m[r][c]);
  return out;
}
function meshData(me) {
  const vertices = [];
  for (let i = 0; i < me.vertices.length; i++) {
    const c = me.vertices[i].co;
    vertices.push([c.x, c.y, c.z]);
  }
  const edges = [];
  for (let i = 0; i < me.edges.length; i++) {
    const e = me.edges[i];
    edges.push([e.vertices[0], e.vertices[1], !!e.use_seam]);
  }
  const loops = [];
  for (let i = 0; i < me.loops.length; i++) loops.push(me.loops[i].vertex_index);
  const polygons = [];
  for (let i = 0; i < me.polygons.length; i++) {
    const p = me.polygons[i];
    polygons.push([p.loop_start, p.loop_total]);
  }
  const uv = [];
  for (let li = 0; li < me.uv_layers.length; li++) {
    const layer = me.uv_layers[li];
    const data = [];
    for (let i = 0; i < layer.data.length; i++) data.push([layer.data[i].uv.x, layer.data[i].uv.y]);
    uv.push({ name: layer.name, data: data });
  }
  const materials = [];
  for (let i = 0; i < me.materials.length; i++) materials.push(me.materials[i] ? me.materials[i].name : null);
  return {
    name: me.name,
    users: me.users,
    props: scalarProps(me),
    vertices: vertices,
    edges: edges,
    loops: loops,
    polygons: polygons,
    uv: uv,
    active_uv: me.uv_layers.length ? me.uv_layers.active_index : -1,
    materials: materials
  };
}
C.view_layer.update();
const state = {
  unit: {
    system: C.scene.unit_settings ? C.scene.unit_settings.system : null,
    scale_length: C.scene.unit_settings ? C.scene.unit_settings.scale_length : null
  },
  active: C.view_layer.objects.active ? C.view_layer.objects.active.name : null,
  selected: [],
  objects: [],
  meshes: [],
  materials: [],
  collections: []
};
for (const ob of C.scene.objects) {
  let selected = false;
  try { selected = !!ob.select_get(); } catch (err) {}
  if (selected) state.selected.push(ob.name);
  const row = {
    name: ob.name,
    type: ob.type,
    parent: ob.parent ? ob.parent.name : null,
    data: ob.data && typeof ob.data.name === "string" ? ob.data.name : null,
    selected: selected,
    props: scalarProps(ob),
    matrix_world: matrixArray(ob)
  };
  if (ob.type === "MESH") {
    const c = ob.location, r = ob.rotation_euler, s = ob.scale;
    row.location = [c[0], c[1], c[2]];
    row.rotation_euler = [r[0], r[1], r[2]];
    row.scale = [s[0], s[1], s[2]];
  }
  state.objects.push(row);
}
state.objects.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
state.selected.sort();
for (const me of D.meshes) state.meshes.push(meshData(me));
state.meshes.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
for (const mat of D.materials) state.materials.push({ name: mat.name, props: scalarProps(mat) });
state.materials.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
for (const coll of D.collections) {
  const names = [];
  for (const ob of coll.objects) names.push(ob.name);
  names.sort();
  state.collections.push({ name: coll.name, props: scalarProps(coll), objects: names });
}
state.collections.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
return state;
JS

cat > "$WORK/fixture_author.js" <<'JS'
function boxMesh(name, min, max) {
  const v = [
    [min[0], min[1], min[2]], [max[0], min[1], min[2]], [max[0], max[1], min[2]], [min[0], max[1], min[2]],
    [min[0], min[1], max[2]], [max[0], min[1], max[2]], [max[0], max[1], max[2]], [min[0], max[1], max[2]]
  ];
  const f = [[0, 3, 2, 1], [4, 5, 6, 7], [0, 1, 5, 4], [1, 2, 6, 5], [2, 3, 7, 6], [3, 0, 4, 7]];
  const me = D.meshes.new(name);
  me.from_pydata(v, [], f);
  me.update();
  return me;
}
const me = boxMesh("AuthorMesh", [-0.5, -0.25, -0.125], [0.5, 0.25, 0.125]);
me["bk_id"] = "fixture/author/mesh";
me["mesh_note"] = "keep-mesh";
const mat = D.materials.new("AuthorMat");
mat.use_nodes = true;
mat["bk_id"] = "fixture/author/mat";
mat["mat_note"] = "keep-mat";
me.materials.append(mat);
const ob = D.objects.new("AuthorPart", me);
C.scene.collection.objects.link(ob);
ob.location = [0.1, -0.2, 0.3];
ob.rotation_euler = [0.1, 0.2, 0.3];
ob.scale = [1.2, 0.8, 1.0];
ob["bk_id"] = "fixture/author";
ob["bk_label"] = "Author Part";
ob["note"] = "keep-obj";
const keepMe = boxMesh("KeepMesh", [-0.1, -0.1, -0.1], [0.1, 0.1, 0.1]);
const keep = D.objects.new("KeepSelected", keepMe);
C.scene.collection.objects.link(keep);
keep.location = [2, 0, 0];
keep["bk_id"] = "fixture/keep-selected";
keep["bk_label"] = "Keep Selected";
for (const other of C.scene.objects) other.select_set(false);
keep.select_set(true);
C.view_layer.objects.active = keep;
C.view_layer.update();
return { ok: true };
JS

cat > "$WORK/fixture_shared.js" <<'JS'
function boxMesh(name, min, max) {
  const v = [
    [min[0], min[1], min[2]], [max[0], min[1], min[2]], [max[0], max[1], min[2]], [min[0], max[1], min[2]],
    [min[0], min[1], max[2]], [max[0], min[1], max[2]], [max[0], max[1], max[2]], [min[0], max[1], max[2]]
  ];
  const f = [[0, 3, 2, 1], [4, 5, 6, 7], [0, 1, 5, 4], [1, 2, 6, 5], [2, 3, 7, 6], [3, 0, 4, 7]];
  const me = D.meshes.new(name);
  me.from_pydata(v, [], f);
  me.update();
  return me;
}
const mat = D.materials.new("SharedMat");
mat.use_nodes = true;
mat["bk_id"] = "fixture/shared/mat";
mat["mat_note"] = "keep-shared-mat";
function addPair(aName, aId, bName, bId, meshName, meshId, ownerId) {
  const me = boxMesh(meshName, [-0.5, -0.5, -0.5], [0.5, 0.5, 0.5]);
  me["bk_id"] = meshId;
  me["bk_object_id"] = ownerId;
  me["shared_note"] = "keep-" + meshName;
  me.materials.append(mat);
  const layer = me.uv_layers.new({ name: "UVMap" });
  for (let fi = 0; fi < 6; fi++) {
    const col = fi % 3, row = Math.floor(fi / 3);
    const u0 = 0.05 + col * 0.3, v0 = 0.05 + row * 0.4;
    const base = fi * 4;
    const corners = [[u0, v0], [u0 + 0.2, v0], [u0 + 0.2, v0 + 0.25], [u0, v0 + 0.25]];
    for (let k = 0; k < 4; k++) {
      layer.data[base + k].uv.x = corners[k][0];
      layer.data[base + k].uv.y = corners[k][1];
    }
  }
  const a = D.objects.new(aName, me);
  C.scene.collection.objects.link(a);
  a.location = [0, 0, 0];
  a["bk_id"] = aId;
  a["bk_label"] = aName;
  a["note"] = "keep-" + aName;
  const b = D.objects.new(bName, me);
  C.scene.collection.objects.link(b);
  b.location = [2, 0, 0];
  b["bk_id"] = bId;
  b["bk_label"] = bName;
  b["note"] = "keep-" + bName;
}
addPair("SharedA", "shared-a", "SharedB", "shared-b", "SharedMesh1", "shared1/mesh", "shared-a");
addPair("SharedC", "shared-c", "SharedD", "shared-d", "SharedMesh2", "shared2/mesh", "shared-c");
for (const other of C.scene.objects) other.select_set(false);
const active = D.objects.get("SharedA");
active.select_set(true);
C.view_layer.objects.active = active;
C.view_layer.update();
return { ok: true };
JS

cat > "$WORK/fixture_reports.js" <<'JS'
function addPart(name, id, mesh) {
  const ob = D.objects.new(name, mesh);
  C.scene.collection.objects.link(ob);
  ob["bk_id"] = id;
  ob["bk_label"] = name;
  return ob;
}
function twoQuadPart(name, id, uvA, uvB) {
  const me = D.meshes.new(name + "Mesh");
  me.from_pydata(
    [
      [0, 0, 0], [1, 0, 0], [1, 1, 0], [0, 1, 0],
      [0, 0, 1], [1, 0, 1], [1, 1, 1], [0, 1, 1]
    ],
    [],
    [[0, 1, 2, 3], [4, 5, 6, 7]]
  );
  me.update();
  const layer = me.uv_layers.new({ name: "UVMap" });
  const corners = [uvA, uvB];
  for (let side = 0; side < 2; side++) {
    for (let k = 0; k < 4; k++) {
      layer.data[side * 4 + k].uv.x = corners[side][k][0];
      layer.data[side * 4 + k].uv.y = corners[side][k][1];
    }
  }
  return addPart(name, id, me);
}
const sq = (x0, y0, x1, y1) => [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
const overlap = twoQuadPart("OverlapPart", "fixture/overlap", sq(0.1, 0.1, 0.6, 0.6), sq(0.1, 0.1, 0.6, 0.6));
twoQuadPart("AdjacentPart", "fixture/adjacent", sq(0.1, 0.1, 0.4, 0.4), sq(0.4, 0.1, 0.7, 0.4));
twoQuadPart("GapPart", "fixture/gap", sq(0.1, 0.1, 0.4, 0.4), sq(0.45, 0.1, 0.75, 0.4));
twoQuadPart("PartialPart", "fixture/partial", sq(0.1, 0.1, 0.4, 0.4), sq(0.25, 0.1, 0.55, 0.4));
const boundsMe = D.meshes.new("BoundsMesh");
boundsMe.from_pydata([[0, 0, 0], [1, 0, 0], [1, 1, 0], [0, 1, 0]], [], [[0, 1, 2, 3]]);
boundsMe.update();
const boundsLayer = boundsMe.uv_layers.new({ name: "UVMap" });
const boundsUv = [[-0.05, -0.02], [0.5, -0.02], [0.5, 0.4], [-0.05, 0.4]];
for (let k = 0; k < 4; k++) {
  boundsLayer.data[k].uv.x = boundsUv[k][0];
  boundsLayer.data[k].uv.y = boundsUv[k][1];
}
addPart("OutOfBoundsPart", "fixture/oob", boundsMe);

function trianglePairPart(name, id, verts, uv) {
  const me = D.meshes.new(name + "Mesh");
  me.from_pydata(verts, [], [[0, 1, 2], [3, 4, 5]]);
  me.update();
  const layer = me.uv_layers.new({ name: "UVMap" });
  for (let i = 0; i < 6; i++) {
    layer.data[i].uv.x = uv[i][0];
    layer.data[i].uv.y = uv[i][1];
  }
  return addPart(name, id, me);
}
trianglePairPart(
  "UvCollapsePart", "fixture/uv-collapse",
  [[0, 0, 0], [1, 0, 0], [0, 1, 0], [0, 0, 1], [1, 0, 1], [0, 1, 1]],
  [[0.1, 0.1], [0.4, 0.1], [0.1, 0.4], [0.7, 0.7], [0.7, 0.7], [0.7, 0.7]]
);
trianglePairPart(
  "WorldCollinearPart", "fixture/world-collinear",
  [[0, 0, 0], [1, 0, 0], [0, 1, 0], [0, 0, 2], [1, 0, 2], [2, 0, 2]],
  [[0.1, 0.1], [0.4, 0.1], [0.1, 0.4], [0.5, 0.5], [0.8, 0.5], [0.5, 0.8]]
);
const pixelStep = 6 / 16384;
trianglePairPart(
  "TinyOverlapPart", "fixture/tiny-overlap",
  [[0, 0, 0], [1, 0, 0], [0, 1, 0], [2, 0, 0], [3, 0, 0], [2, 1, 0]],
  [
    [0.25, 0.25], [0.25 + pixelStep, 0.25], [0.25, 0.25 + pixelStep],
    [0.25, 0.25], [0.25 + pixelStep, 0.25], [0.25, 0.25 + pixelStep]
  ]
);
const sharedEdgeMe = D.meshes.new("SharedEdgeMesh");
sharedEdgeMe.from_pydata(
  [[0, 0, 0], [1, 0, 0], [1, 1, 0], [0, 1, 0]],
  [],
  [[0, 1, 2], [0, 2, 3]]
);
sharedEdgeMe.update();
const sharedEdgeLayer = sharedEdgeMe.uv_layers.new({ name: "UVMap" });
const seA = [0.25, 0.25];
const seB = [0.25 + pixelStep, 0.25];
const seC = [0.25 + pixelStep, 0.25 + pixelStep];
const seD = [0.25, 0.25 + pixelStep];
const sharedEdgeUv = [seA, seB, seC, seA, seC, seD];
for (let i = 0; i < 6; i++) {
  sharedEdgeLayer.data[i].uv.x = sharedEdgeUv[i][0];
  sharedEdgeLayer.data[i].uv.y = sharedEdgeUv[i][1];
}
addPart("SharedEdgePart", "fixture/shared-edge", sharedEdgeMe);
function largeWedgePair(name, id, widthPx) {
  const x = 0.5 - widthPx / 16384;
  trianglePairPart(
    name, id,
    [[0, 0, 0], [1, 0, 0], [0, 1, 0], [2, 0, 0], [3, 0, 0], [2, 1, 0]],
    [
      [0.125, 0.125], [0.5, 0.125], [0.125, 0.5],
      [x, 0.125], [x + 0.375, 0.125], [x, 0.5]
    ]
  );
}
largeWedgePair("LargeWedge6Part", "fixture/large-wedge6", 6);
largeWedgePair("LargeOverlapPart", "fixture/large-overlap", 32);
trianglePairPart(
  "LargeTouchPart", "fixture/large-touch",
  [[0, 0, 0], [1, 0, 0], [0, 1, 0], [2, 0, 0], [3, 0, 0], [2, 1, 0]],
  [
    [0.125, 0.125], [0.5, 0.125], [0.125, 0.5],
    [0.5, 0.125], [0.875, 0.125], [0.5, 0.5]
  ]
);
function floatSliverPair(name, id, k) {
  const c = 0.625 + k / 16384;
  const a = c + 2 ** -24;
  const b = c - 2 ** -24;
  trianglePairPart(
    name, id,
    [[0, 0, 0], [1, 0, 0], [0, 1, 0], [2, 0, 0], [3, 0, 0], [2, 1, 0]],
    [
      [a, 0.125], [a, 0.5], [a - 0.375, 0.125],
      [b, 0.125], [b + 0.25, 0.125], [b, 0.5]
    ]
  );
}
floatSliverPair("FloatSliverNoCenterPart", "fixture/float-sliver-no-center", 0);
floatSliverPair("FloatSliverCenterPart", "fixture/float-sliver-center", 0.5);
const sameSideFoldMe = D.meshes.new("SameSideFoldMesh");
sameSideFoldMe.from_pydata(
  [[0, 0, 0], [1, 0, 0], [0.5, 1, 0], [0.5, -0.5, 0]],
  [],
  [[0, 1, 2], [1, 0, 3]]
);
sameSideFoldMe.update();
const sameSideFoldUv = sameSideFoldMe.uv_layers.new({ name: "UVMap" });
const foldLoopUvs = [
  [0.25, 0.25], [0.5, 0.25], [0.375, 0.5],
  [0.5, 0.25], [0.25, 0.25], [0.375, 0.5]
];
for (let i = 0; i < 6; i++) {
  sameSideFoldUv.data[i].uv.x = foldLoopUvs[i][0];
  sameSideFoldUv.data[i].uv.y = foldLoopUvs[i][1];
}
addPart("SameSideFoldPart", "fixture/same-side-fold", sameSideFoldMe);
const gridMe = D.meshes.new("UnwrapGridMesh");
const gridVerts = [];
const gridFaces = [];
const gridN = 6;
for (let gy = 0; gy <= gridN; gy++) {
  for (let gx = 0; gx <= gridN; gx++) {
    const px = gx / gridN;
    const py = gy / gridN;
    gridVerts.push([px, py, 0.08 * Math.sin(px * 5.1) * Math.cos(py * 3.7)]);
  }
}
for (let gy = 0; gy < gridN; gy++) {
  for (let gx = 0; gx < gridN; gx++) {
    const a = gy * (gridN + 1) + gx;
    gridFaces.push([a, a + 1, a + gridN + 2, a + gridN + 1]);
  }
}
gridMe.from_pydata(gridVerts, [], gridFaces);
gridMe.update();
addPart("UnwrapGridPart", "fixture/unwrap-grid", gridMe);

for (const other of C.scene.objects) other.select_set(false);
overlap.select_set(true);
C.view_layer.objects.active = overlap;
C.view_layer.update();
return { ok: true };
JS

cat > "$WORK/fixture_density.js" <<'JS'
function addPart(name, id, mesh) {
  const ob = D.objects.new(name, mesh);
  C.scene.collection.objects.link(ob);
  ob["bk_id"] = id;
  ob["bk_label"] = name;
  return ob;
}
function assignQuadUv(layer, faceIndex, x, y, side) {
  const corners = [[x, y], [x + side, y], [x + side, y + side], [x, y + side]];
  for (let k = 0; k < 4; k++) {
    layer.data[faceIndex * 4 + k].uv.x = corners[k][0];
    layer.data[faceIndex * 4 + k].uv.y = corners[k][1];
  }
}
const mixMe = D.meshes.new("DensityMixMesh");
mixMe.from_pydata(
  [
    [0, 0, 0], [0.5, 0, 0], [0.5, 0.5, 0], [0, 0.5, 0],
    [1, 0, 0], [1.5, 0, 0], [1.5, 0.5, 0], [1, 0.5, 0]
  ],
  [],
  [[0, 1, 2, 3], [4, 5, 6, 7]]
);
mixMe.update();
const mixLayer = mixMe.uv_layers.new({ name: "UVMap" });
assignQuadUv(mixLayer, 0, 0.25, 0.25, 0.5);
assignQuadUv(mixLayer, 1, 0.75, 0.75, 3 / 8192);
addPart("DensityMixPart", "fixture/density-mix", mixMe);

const truncMe = D.meshes.new("DensityTruncatedMesh");
const truncVerts = [];
const truncFaces = [];
for (let i = 0; i < 65; i++) {
  const col = i % 8;
  const row = Math.floor(i / 8);
  const x = col * 0.15;
  const y = row * 0.15;
  const base = truncVerts.length;
  truncVerts.push([x, y, 0], [x + 0.1, y, 0], [x + 0.1, y + 0.1, 0], [x, y + 0.1, 0]);
  truncFaces.push([base, base + 1, base + 2, base + 3]);
}
truncMe.from_pydata(truncVerts, [], truncFaces);
truncMe.update();
const truncLayer = truncMe.uv_layers.new({ name: "UVMap" });
for (let i = 0; i < 65; i++) {
  if (i < 64) {
    assignQuadUv(truncLayer, i, 0.03 + (i % 8) * 0.11, 0.03 + Math.floor(i / 8) * 0.11, 0.1);
  } else {
    assignQuadUv(truncLayer, i, 0.95, 0.95, 0.1 * 6 / 8192);
  }
}
addPart("DensityTruncatedPart", "fixture/density-truncated", truncMe);
C.view_layer.update();
return { ok: true };
JS

cat > "$WORK/fixture_metric.js" <<'JS'
const me = D.meshes.new("MetricMesh");
me.from_pydata(
  [
    [-50, -50, 0], [50, -50, 0], [50, 50, 0], [-50, 50, 0],
    [-50, -50, 100], [50, -50, 100], [50, 50, 100], [-50, 50, 100]
  ],
  [],
  [[0, 1, 2, 3], [4, 5, 6, 7]]
);
me.update();
const layer = me.uv_layers.new({ name: "UVMap" });
const uv = [
  [0, 0], [0.5, 0], [0.5, 0.5], [0, 0.5],
  [0.5, 0], [1, 0], [1, 0.5], [0.5, 0.5]
];
for (let i = 0; i < 8; i++) {
  layer.data[i].uv.x = uv[i][0];
  layer.data[i].uv.y = uv[i][1];
}
const ob = D.objects.new("MetricPart", me);
C.scene.collection.objects.link(ob);
ob["bk_id"] = "fixture/metric";
ob["bk_label"] = "Metric Part";
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.01;
for (const other of C.scene.objects) other.select_set(false);
ob.select_set(true);
C.view_layer.objects.active = ob;
C.view_layer.update();
return { ok: true };
JS

cat > "$WORK/fixture_validation.js" <<'JS'
function quadMesh(name, withUv) {
  const me = D.meshes.new(name);
  me.from_pydata([[-0.5, -0.5, 0], [0.5, -0.5, 0], [0.5, 0.5, 0], [-0.5, 0.5, 0]], [], [[0, 1, 2, 3]]);
  me.update();
  if (withUv) {
    const layer = me.uv_layers.new({ name: "UVMap" });
    const corners = [[0, 0], [1, 0], [1, 1], [0, 1]];
    for (let k = 0; k < 4; k++) {
      layer.data[k].uv.x = corners[k][0];
      layer.data[k].uv.y = corners[k][1];
    }
  }
  return me;
}
function add(name, id, mesh) {
  const ob = D.objects.new(name, mesh);
  C.scene.collection.objects.link(ob);
  if (id !== undefined) ob["bk_id"] = id;
  return ob;
}
add("ValidationSentinel", "fixture/sentinel", quadMesh("SentinelMesh", true));
add("QuadValid", "fixture/quad", quadMesh("QuadValidMesh", true));
add("NoUVTarget", "fixture/no-uv", quadMesh("NoUVTargetMesh", false));
add("DupA", "fixture/dup", quadMesh("DupMeshA", true));
add("DupB", "fixture/dup", quadMesh("DupMeshB", true));
const numeric = add("NumericId", 7, quadMesh("NumericMesh", true));
const emptyMesh = D.meshes.new("EmptyMesh");
const emptyTarget = add("EmptyMeshTarget", "fixture/empty-mesh", emptyMesh);
const zeroOb = add("ZeroScaleTarget", "fixture/zero-scale", quadMesh("ZeroScaleMesh", true));
zeroOb.scale = [1, 0, 1];
const emptyParent = D.objects.new("EmptyTarget", null);
C.scene.collection.objects.link(emptyParent);
emptyParent["bk_id"] = "fixture/empty-target";
const emptyChild = add("EmptyChild", "fixture/empty-child", quadMesh("EmptyChildMesh", true));
emptyChild.parent = emptyParent;
for (const other of C.scene.objects) other.select_set(false);
const quad = D.objects.get("QuadValid");
quad.select_set(true);
C.view_layer.objects.active = quad;
C.view_layer.update();
return { ok: true };
JS

log "0. Create baseline fixtures"
reset_session "$S_AUTHOR"
run_script "$S_AUTHOR" "$WORK/fixture_author.js" '{}' "$WORK/fixture_author.json"
save_blend "$S_AUTHOR" "$WORK/author.blend"
close_session "$S_AUTHOR"

reset_session "$S_AUTHOR"
run_script "$S_AUTHOR" "$WORK/fixture_shared.js" '{}' "$WORK/fixture_shared.json"
save_blend "$S_AUTHOR" "$WORK/shared.blend"
close_session "$S_AUTHOR"

reset_session "$S_AUTHOR"
run_script "$S_AUTHOR" "$WORK/fixture_reports.js" '{}' "$WORK/fixture_reports.json"
save_blend "$S_AUTHOR" "$WORK/reports.blend"
close_session "$S_AUTHOR"

reset_session "$S_AUTHOR"
run_script "$S_AUTHOR" "$WORK/fixture_metric.js" '{}' "$WORK/fixture_metric.json"
save_blend "$S_AUTHOR" "$WORK/metric.blend"
close_session "$S_AUTHOR"

reset_session "$S_AUTHOR"
run_script "$S_AUTHOR" "$WORK/fixture_density.js" '{}' "$WORK/fixture_density.json"
save_blend "$S_AUTHOR" "$WORK/density.blend"
close_session "$S_AUTHOR"

reset_session "$S_AUTHOR"
run_script "$S_AUTHOR" "$WORK/fixture_validation.js" '{}' "$WORK/fixture_validation.json"
save_blend "$S_AUTHOR" "$WORK/validation.blend"
close_session "$S_AUTHOR"
open_existing "$S_VALID" "$WORK/validation.blend"
run_probe "$S_VALID" "$WORK/valid_before.json"
close_session "$S_VALID"

# ---------------------------------------------------------------------------
# 1. Author seams, unwrap, pack, absolute metrics and save/reopen
# ---------------------------------------------------------------------------
log "1. Author seams, unwrap, pack, absolute metrics and save/reopen"
open_existing "$S_AUTHOR" "$WORK/author.blend"
run_probe "$S_AUTHOR" "$WORK/author_initial.json"
run_uv_fail "$S_AUTHOR" "UV_LAYER_NOT_FOUND" "no UV layer to report" '{"op":"report","part":"fixture/author"}' "$WORK/author_report_nouv.json"
run_probe "$S_AUTHOR" "$WORK/author_after_nouv.json"
run_uv "$S_AUTHOR" '{"op":"seams","part":"fixture/author","selection":{"by":"edge_angle","min_degrees":60}}' "$WORK/author_seams.json"
run_probe "$S_AUTHOR" "$WORK/author_after_seams.json"
run_uv "$S_AUTHOR" '{"op":"seams","part":"fixture/author","selection":{"by":"edge_angle","min_degrees":60}}' "$WORK/author_seams_again.json"
run_probe "$S_AUTHOR" "$WORK/author_after_seams_again.json"
run_uv "$S_AUTHOR" '{"op":"unwrap","part":"fixture/author","resolution":256}' "$WORK/author_unwrap.json"
run_probe "$S_AUTHOR" "$WORK/author_after_unwrap.json"
run_uv "$S_AUTHOR" '{"op":"pack","part":"fixture/author","resolution":256,"margin_px":16}' "$WORK/author_pack.json"
run_probe "$S_AUTHOR" "$WORK/author_after_pack.json"
PACK_PX=$(jq -r '.report.px_per_m' "$WORK/author_pack.json.result")
PACK_MIN=$(jq -r '.report.islands.min_px_per_m' "$WORK/author_pack.json.result")
PASS_PX=$(python3 -c 'import sys; print(min(float(sys.argv[1]), float(sys.argv[2])) * 0.99)' "$PACK_PX" "$PACK_MIN")
FAIL_PX=$(python3 -c 'import sys; print(min(float(sys.argv[1]), float(sys.argv[2])) * 1.01)' "$PACK_PX" "$PACK_MIN")
run_uv "$S_AUTHOR" "$(printf '{"op":"report","part":"fixture/author","resolution":256,"min_margin_px":16,"min_px_per_m":%s}' "$PASS_PX")" "$WORK/author_report_thresh.json"
run_uv "$S_AUTHOR" "$(printf '{"op":"report","part":"fixture/author","resolution":256,"min_margin_px":17,"min_px_per_m":%s}' "$FAIL_PX")" "$WORK/author_report_failthresh.json"
save_blend "$S_AUTHOR" "$WORK/author_done.blend"
close_session "$S_AUTHOR"
open_existing "$S_AUTHOR_REOPEN" "$WORK/author_done.blend"
run_probe "$S_AUTHOR_REOPEN" "$WORK/author_reopen.json"
run_uv "$S_AUTHOR_REOPEN" '{"op":"report","part":"fixture/author","resolution":256}' "$WORK/author_reopen_report.json"
close_session "$S_AUTHOR_REOPEN"

python3 - "$WORK" <<'PY'
import sys
w = sys.argv[1]
sys.path.insert(0, w)
from lib import *

def res(name):
    return load(os.path.join(w, name + ".json.result"))

initial = load(os.path.join(w, "author_initial.json"))
after_nouv = load(os.path.join(w, "author_after_nouv.json"))
assert initial == after_nouv, "read-only report failure modified the scene"
assert initial["selected"] == ["KeepSelected"] and initial["active"] == "KeepSelected", (initial["selected"], initial["active"])

seams = res("author_seams")
assert seams["ok"] is True and seams["changed"] is True and seams["read_only"] is False
assert seams["generator"] == "baku-kit/uv" and seams["schema"] == 1 and seams["operation"] == "seams"
assert seams["params"] == {
    "op": "seams", "part": "fixture/author", "mode": "mark",
    "selection": {"by": "edge_angle", "min_degrees": 60}
}
sd = seams["derived"]
assert sd["selected_count"] == 12 and sd["changed_count"] == 12 and sd["total_edges"] == 12
assert sd["seam_count_before"] == 0 and sd["seam_count_after"] == 12
assert sd["selected_samples"] == list(range(8))
assert sd["mode"] == "mark" and sd["selector"] == {"by": "edge_angle", "min_degrees": 60}
assert seams["report"] is None
assert seams["mesh"]["copied"] is False and seams["mesh"]["users_before"] == 1 and seams["mesh"]["users_after"] == 1

after_seams = load(os.path.join(w, "author_after_seams.json"))
assert after_seams["selected"] == initial["selected"] and after_seams["active"] == initial["active"]
author_mesh0 = mesh_for_object(initial, "AuthorPart")
author_mesh1 = mesh_for_object(after_seams, "AuthorPart")
assert [e[2] for e in author_mesh0["edges"]] == [False] * 12
assert [e[2] for e in author_mesh1["edges"]] == [True] * 12
assert author_mesh1["vertices"] == author_mesh0["vertices"]
assert author_mesh1["loops"] == author_mesh0["loops"] and author_mesh1["polygons"] == author_mesh0["polygons"]
assert author_mesh1["props"] == author_mesh0["props"] and author_mesh1["materials"] == ["AuthorMat"]
assert find_object(after_seams, "AuthorPart")["props"] == find_object(initial, "AuthorPart")["props"]
assert vnear(find_object(after_seams, "AuthorPart")["matrix_world"], find_object(initial, "AuthorPart")["matrix_world"], 1e-6)
assert find_mesh(after_seams, "KeepMesh") == find_mesh(initial, "KeepMesh")
assert find_object(after_seams, "KeepSelected") == find_object(initial, "KeepSelected")

again = res("author_seams_again")
assert again["ok"] is True and again["changed"] is False and again["derived"]["changed_count"] == 0
assert again["derived"]["seam_count_after"] == 12
after_again = load(os.path.join(w, "author_after_seams_again.json"))
assert after_again == after_seams, "already-marked seams changed the scene"

unwrap = res("author_unwrap")
assert unwrap["ok"] is True and unwrap["changed"] is True and unwrap["read_only"] is False
assert unwrap["operation"] == "unwrap"
assert unwrap["params"] == {
    "op": "unwrap", "part": "fixture/author", "uv_layer": None,
    "method": "ANGLE_BASED", "resolution": 256, "margin_px": 0
}
ud = unwrap["derived"]
assert ud["method"] == "ANGLE_BASED" and ud["resolution"] == 256
assert ud["margin_px"] == 0 and ud["margin_uv"] == 0
assert ud["uv_layer"] == "UVMap" and ud["created_layer"] is True and ud["operator"] == "FINISHED"
assert unwrap["mesh"]["copied"] is False and unwrap["mesh"]["users_after"] == 1
after_unwrap = load(os.path.join(w, "author_after_unwrap.json"))
assert after_unwrap["selected"] == initial["selected"] and after_unwrap["active"] == initial["active"]
mesh_unwrap = mesh_for_object(after_unwrap, "AuthorPart")
assert [u["name"] for u in mesh_unwrap["uv"]] == ["UVMap"]
assert len(mesh_unwrap["uv"][0]["data"]) == 24
assert [e[2] for e in mesh_unwrap["edges"]] == [True] * 12
assert mesh_unwrap["vertices"] == author_mesh0["vertices"]
assert mesh_unwrap["loops"] == author_mesh0["loops"] and mesh_unwrap["polygons"] == author_mesh0["polygons"]
assert mesh_unwrap["props"] == author_mesh0["props"] and mesh_unwrap["materials"] == ["AuthorMat"]
assert find_mesh(after_unwrap, "KeepMesh") == find_mesh(initial, "KeepMesh")
assert find_object(after_unwrap, "KeepSelected") == find_object(initial, "KeepSelected")

exp_px, exp_wa, exp_ua = expected_px_per_m(after_unwrap, "AuthorPart", "UVMap", 256)
ur = unwrap["report"]
assert ur["uv_layer"] == "UVMap" and ur["uv_layers"] == ["UVMap"] and ur["resolution"] == 256
assert ur["mesh"]["vertices"] == 8 and ur["mesh"]["edges"] == 12 and ur["mesh"]["faces"] == 6
assert ur["mesh"]["loops"] == 24 and ur["mesh"]["triangles"] == 12
assert near(ur["world_area_m2"], 1.76, 5e-4), ur["world_area_m2"]
assert near(ur["world_area_m2"], exp_wa, 1e-4)
assert near(ur["uv_area"], exp_ua, 1e-4)
assert near(ur["px_per_m"], exp_px, 1e-4), (ur["px_per_m"], exp_px)
assert ur["islands"]["count"] == 6 and ur["islands"]["truncated"] is False
assert len(ur["islands"]["items"]) == 6
for item in ur["islands"]["items"]:
    assert item["faces"] == 1 and item["triangles"] == 2 and item["px_per_m"] > 0
assert sum(i["uv_area"] for i in ur["islands"]["items"]) > 0.7
# Zero-margin ANGLE_BASED unwrap leaves real float32 seam slivers between the six
# cube islands; exact positive-area checks block them without an area threshold.
assert ur["overlap"]["pair_count"] > 0 and ur["overlap"]["face_count"] > 0
assert ur["overlap"]["island_pair_count"] > 0
assert 0 < ur["overlap"]["total_area_uv"] < 1e-6
assert 0 < ur["overlap"]["max_area_uv"] < 1e-6
assert ur["overlap"]["center_hit_pairs"] == 0
assert ur["overlap"]["center_miss_pairs"] == ur["overlap"]["pair_count"]
assert ur["overlap"]["center_is_sampler_guarantee"] is False
assert ur["out_of_bounds"]["face_count"] == 0 and ur["out_of_bounds"]["loop_count"] == 0
assert ur["bounds"]["min"][0] >= -1e-6 and ur["bounds"]["min"][1] >= -1e-6
assert ur["bounds"]["max"][0] <= 1 + 1e-6 and ur["bounds"]["max"][1] <= 1 + 1e-6
assert ur["triangles"] == {
    "total": 12, "degenerate_uv": 0, "degenerate_uv_faces": [],
    "zero_world_area": 0, "zero_world_area_faces": []
}
assert ur["margin"]["border_px"] >= -0.01 and ur["margin"]["min_px"] >= -0.01
assert ur["checks"]["in_bounds"] is True and ur["checks"]["no_overlap"] is False
assert ur["checks"]["margin_ok"] is True and ur["checks"]["density_ok"] is True
assert ur["checks"]["all_ok"] is False

pack = res("author_pack")
assert pack["ok"] is True and pack["changed"] is True and pack["read_only"] is False
assert pack["operation"] == "pack"
assert pack["params"] == {
    "op": "pack", "part": "fixture/author", "uv_layer": None,
    "resolution": 256, "margin_px": 16, "rotate": True, "scale": True
}
pd = pack["derived"]
assert pd == {
    "resolution": 256, "margin_px": 16, "margin_uv": 0.0625,
    "uv_layer": "UVMap", "created_layer": False, "operator": "FINISHED",
    "rotate": True, "scale": True
}, pd
assert pack["mesh"]["copied"] is False
after_pack = load(os.path.join(w, "author_after_pack.json"))
assert after_pack["selected"] == initial["selected"] and after_pack["active"] == initial["active"]
mesh_pack = mesh_for_object(after_pack, "AuthorPart")
assert mesh_pack["uv"][0]["data"] != mesh_unwrap["uv"][0]["data"], "pack did not change UVs"
assert mesh_pack["vertices"] == author_mesh0["vertices"]
assert mesh_pack["edges"] == mesh_unwrap["edges"] and mesh_pack["loops"] == author_mesh0["loops"]
assert mesh_pack["props"] == author_mesh0["props"] and mesh_pack["materials"] == ["AuthorMat"]
assert find_mesh(after_pack, "KeepMesh") == find_mesh(initial, "KeepMesh")

exp_px2, exp_wa2, exp_ua2 = expected_px_per_m(after_pack, "AuthorPart", "UVMap", 256)
pr = pack["report"]
assert near(pr["world_area_m2"], exp_wa2, 1e-4)
assert near(pr["uv_area"], exp_ua2, 1e-4)
assert near(pr["px_per_m"], exp_px2, 1e-4), (pr["px_per_m"], exp_px2)
assert pr["islands"]["count"] == 6
assert pr["overlap"]["pair_count"] == 0 and pr["overlap"]["face_count"] == 0
assert pr["overlap"]["center_hit_pairs"] == 0 and pr["overlap"]["center_miss_pairs"] == 0
assert pr["out_of_bounds"]["face_count"] == 0 and pr["out_of_bounds"]["loop_count"] == 0
assert pr["bounds"]["min"][0] >= 0 and pr["bounds"]["min"][1] >= 0
assert pr["bounds"]["max"][0] <= 1 and pr["bounds"]["max"][1] <= 1
assert abs(pr["margin"]["border_px"] - 16) <= 0.05, pr["margin"]
assert pr["margin"]["island_gap_px"] is not None and pr["margin"]["island_gap_px"] >= 31.0, pr["margin"]
assert near(pr["margin"]["min_px"], min(pr["margin"]["border_px"], pr["margin"]["island_gap_px"]), 1e-5)
assert pr["checks"]["all_ok"] is True

thr = res("author_report_thresh")
assert thr["ok"] is True and thr["read_only"] is True and thr["changed"] is False
assert thr["operation"] == "report" and thr["report"]["checks"]["all_ok"] is True
assert thr["report"]["checks"]["margin_ok"] is True and thr["report"]["checks"]["density_ok"] is True
thr_fail = res("author_report_failthresh")
assert thr_fail["ok"] is True and thr_fail["read_only"] is True and thr_fail["changed"] is False
assert thr_fail["report"]["checks"]["in_bounds"] is True
assert thr_fail["report"]["checks"]["no_overlap"] is True
assert thr_fail["report"]["checks"]["margin_ok"] is False
assert thr_fail["report"]["checks"]["density_ok"] is False
assert thr_fail["report"]["checks"]["all_ok"] is False
assert thr_fail["report"]["checks"]["thresholds"]["min_margin_px"] == 17.0
pack_report = load(os.path.join(w, "author_pack.json.result"))["report"]
expected_fail_px = min(pack_report["px_per_m"], pack_report["islands"]["min_px_per_m"]) * 1.01
assert near(thr_fail["report"]["checks"]["thresholds"]["min_px_per_m"], expected_fail_px, 1e-12)

reopened = load(os.path.join(w, "author_reopen.json"))
assert near_tree(reopened, after_pack, 1e-6), "save/reopen changed the author scene"
assert reopened["selected"] == after_pack["selected"] and reopened["active"] == after_pack["active"]
mesh_re = mesh_for_object(reopened, "AuthorPart")
assert mesh_re["props"]["bk_id"] == "fixture/author/mesh"
assert mesh_re["props"]["mesh_note"] == "keep-mesh"
assert mesh_re["materials"] == ["AuthorMat"]
assert find_object(reopened, "AuthorPart")["props"]["bk_label"] == "Author Part"
assert find_object(reopened, "AuthorPart")["props"]["note"] == "keep-obj"
rr = res("author_reopen_report")
assert rr["ok"] is True and rr["read_only"] is True and rr["changed"] is False
assert rr["operation"] == "report"
assert rr["derived"] == {"uv_layer": "UVMap", "resolution": 256, "min_margin_px": 0, "min_px_per_m": 0}
rrep = rr["report"]
assert near(rrep["px_per_m"], pr["px_per_m"], 1e-5)
assert near(rrep["uv_area"], pr["uv_area"], 1e-5)
assert near(rrep["world_area_m2"], pr["world_area_m2"], 1e-5)
assert rrep["islands"]["count"] == pr["islands"]["count"]
assert near_tree(rrep["margin"], pr["margin"], 1e-5)
assert near_tree(rrep["overlap"], pr["overlap"], 1e-5)
assert near_tree(rrep["out_of_bounds"], pr["out_of_bounds"], 1e-5)
assert near_tree(rrep["checks"], pr["checks"], 1e-5)
print("ok: seams, unwrap, pack, absolute px/m, thresholds, read-only report failure, save/reopen")
PY

# ---------------------------------------------------------------------------
# 2. Seam selector modes, clear and no-op behavior
# ---------------------------------------------------------------------------
log "2. Seam selectors, clear mode and empty selections"
open_existing "$S_SELECT" "$WORK/author.blend"
run_probe "$S_SELECT" "$WORK/sel_initial.json"
run_uv "$S_SELECT" '{"op":"seams","part":"fixture/author","edges":[0,1,2]}' "$WORK/sel_explicit.json"
run_probe "$S_SELECT" "$WORK/sel_after_explicit.json"
run_uv_fail "$S_SELECT" "EMPTY_SELECTION" "matched no edges" '{"op":"seams","part":"fixture/author","selection":{"by":"boundary"}}' "$WORK/sel_boundary_empty.json"
run_probe "$S_SELECT" "$WORK/sel_after_boundary.json"
run_uv "$S_SELECT" '{"op":"seams","part":"fixture/author","selection":{"by":"edge_angle","min_degrees":60}}' "$WORK/sel_angle.json"
run_probe "$S_SELECT" "$WORK/sel_after_angle.json"
run_uv "$S_SELECT" '{"op":"seams","part":"fixture/author","mode":"clear","selection":{"by":"region","min":[-0.5,-0.25,-0.125],"max":[0.5,0.25,0.125],"space":"local"}}' "$WORK/sel_region_clear.json"
run_probe "$S_SELECT" "$WORK/sel_after_clear.json"
run_uv_fail "$S_SELECT" "EMPTY_SELECTION" "matched no edges" '{"op":"seams","part":"fixture/author","selection":{"by":"region","min":[10,10,10],"max":[11,11,11]}}' "$WORK/sel_region_empty.json"
run_uv "$S_SELECT" '{"op":"seams","part":"fixture/author","selection":{"by":"edges","edges":[4,5,6,7]}}' "$WORK/sel_edges_kind.json"
run_probe "$S_SELECT" "$WORK/sel_after_edges_kind.json"
run_uv "$S_SELECT" '{"op":"unwrap","part":"fixture/author","uv_layer":"FirstUV","method":"smart_project","resolution":256,"margin_px":2}' "$WORK/sel_uv_first.json"
run_probe "$S_SELECT" "$WORK/sel_after_uv_first.json"
run_uv "$S_SELECT" '{"op":"seams","part":"fixture/author","selection":{"by":"edge_angle","min_degrees":60}}' "$WORK/sel_all_seams.json"
run_uv "$S_SELECT" '{"op":"unwrap","part":"fixture/author","uv_layer":"SecondUV","method":"ANGLE_BASED","resolution":256,"margin_px":2}' "$WORK/sel_uv_second.json"
run_probe "$S_SELECT" "$WORK/sel_after_uv_second.json"
run_uv "$S_SELECT" '{"op":"report","part":"fixture/author","uv_layer":"FirstUV","resolution":256}' "$WORK/sel_report_first.json"
run_probe "$S_SELECT" "$WORK/sel_after_report_first.json"
close_session "$S_SELECT"

python3 - "$WORK" <<'PY'
import sys
w = sys.argv[1]
sys.path.insert(0, w)
from lib import *

def res(name):
    return load(os.path.join(w, name + ".json.result"))

def seams_of(state):
    return [e[2] for e in mesh_for_object(state, "AuthorPart")["edges"]]

initial = load(os.path.join(w, "sel_initial.json"))
assert seams_of(initial) == [False] * 12
assert initial["selected"] == ["KeepSelected"] and initial["active"] == "KeepSelected"

explicit = res("sel_explicit")
assert explicit["ok"] is True and explicit["changed"] is True
assert explicit["params"] == {"op": "seams", "part": "fixture/author", "mode": "mark", "edges": [0, 1, 2]}
ed = explicit["derived"]
assert ed["selector"] == {"by": "edges", "count": 3}
assert ed["selected_count"] == 3 and ed["selected_samples"] == [0, 1, 2]
assert ed["changed_count"] == 3 and ed["seam_count_before"] == 0 and ed["seam_count_after"] == 3
assert explicit["report"] is None
after_explicit = load(os.path.join(w, "sel_after_explicit.json"))
assert seams_of(after_explicit) == [True, True, True] + [False] * 9
assert after_explicit["selected"] == initial["selected"] and after_explicit["active"] == initial["active"]

after_boundary = load(os.path.join(w, "sel_after_boundary.json"))
assert after_boundary == after_explicit, "empty boundary seam selection modified the scene"

angle = res("sel_angle")
assert angle["ok"] is True and angle["changed"] is True
ad = angle["derived"]
assert ad["selector"] == {"by": "edge_angle", "min_degrees": 60}
assert ad["selected_count"] == 12 and ad["selected_samples"] == list(range(8))
assert ad["changed_count"] == 9 and ad["seam_count_before"] == 3 and ad["seam_count_after"] == 12
after_angle = load(os.path.join(w, "sel_after_angle.json"))
assert seams_of(after_angle) == [True] * 12

clear = res("sel_region_clear")
assert clear["ok"] is True and clear["changed"] is True
cd = clear["derived"]
assert cd["mode"] == "clear"
assert cd["selector"] == {"by": "region", "min": [-0.5, -0.25, -0.125], "max": [0.5, 0.25, 0.125], "space": "local"}
assert cd["selected_count"] == 12 and cd["changed_count"] == 12
assert cd["seam_count_before"] == 12 and cd["seam_count_after"] == 0
after_clear = load(os.path.join(w, "sel_after_clear.json"))
assert seams_of(after_clear) == [False] * 12

edges_kind = res("sel_edges_kind")
assert edges_kind["ok"] is True and edges_kind["changed"] is True
kd = edges_kind["derived"]
assert kd["selector"] == {"by": "edges", "count": 4}
assert kd["selected_count"] == 4 and kd["selected_samples"] == [4, 5, 6, 7]
assert kd["changed_count"] == 4 and kd["seam_count_after"] == 4
after_kind = load(os.path.join(w, "sel_after_edges_kind.json"))
assert seams_of(after_kind) == [False] * 4 + [True] * 4 + [False] * 4
assert after_kind["selected"] == initial["selected"] and after_kind["active"] == initial["active"]
assert find_mesh(after_kind, "KeepMesh") == find_mesh(initial, "KeepMesh")

first = res("sel_uv_first")
assert first["ok"] is True and first["changed"] is True and first["operation"] == "unwrap"
assert first["params"] == {
    "op": "unwrap", "part": "fixture/author", "uv_layer": "FirstUV",
    "method": "smart_project", "resolution": 256, "margin_px": 2,
    "angle_limit_deg": 66
}
fd = first["derived"]
assert fd["uv_layer"] == "FirstUV" and fd["created_layer"] is True
assert fd["method"] == "smart_project" and fd["angle_limit_deg"] == 66
assert first["report"]["uv_layer"] == "FirstUV"
assert first["report"]["uv_layers"] == ["FirstUV"]
after_first = load(os.path.join(w, "sel_after_uv_first.json"))
mesh_first = mesh_for_object(after_first, "AuthorPart")
assert [u["name"] for u in mesh_first["uv"]] == ["FirstUV"]
assert mesh_first["active_uv"] == 0
first_uv = mesh_first["uv"][0]["data"]
assert len(first_uv) == 24
assert after_first["selected"] == initial["selected"] and after_first["active"] == initial["active"]

second = res("sel_uv_second")
assert second["ok"] is True and second["changed"] is True and second["operation"] == "unwrap"
assert second["params"] == {
    "op": "unwrap", "part": "fixture/author", "uv_layer": "SecondUV",
    "method": "ANGLE_BASED", "resolution": 256, "margin_px": 2
}
sd2 = second["derived"]
assert sd2["uv_layer"] == "SecondUV" and sd2["created_layer"] is True
assert sd2["method"] == "ANGLE_BASED"
assert second["report"]["uv_layer"] == "SecondUV"
assert second["report"]["uv_layers"] == ["FirstUV", "SecondUV"]
after_second = load(os.path.join(w, "sel_after_uv_second.json"))
mesh_second = mesh_for_object(after_second, "AuthorPart")
assert [u["name"] for u in mesh_second["uv"]] == ["FirstUV", "SecondUV"]
assert mesh_second["active_uv"] == 1
assert mesh_second["uv"][0]["data"] == first_uv, "second unwrap changed the first UV layer"
assert mesh_second["uv"][1]["data"] != first_uv, "second UV layer unexpectedly equals the first"
assert after_second["selected"] == initial["selected"] and after_second["active"] == initial["active"]

report_first = res("sel_report_first")
assert report_first["ok"] is True and report_first["read_only"] is True and report_first["changed"] is False
assert report_first["report"]["uv_layer"] == "FirstUV"
assert report_first["report"]["uv_layers"] == ["FirstUV", "SecondUV"]
assert near(report_first["report"]["px_per_m"], first["report"]["px_per_m"], 1e-5)
assert near(report_first["report"]["uv_area"], first["report"]["uv_area"], 1e-5)
assert near_tree(report_first["report"]["margin"], first["report"]["margin"], 1e-5)
assert near_tree(report_first["report"]["overlap"], first["report"]["overlap"], 1e-5)
after_report = load(os.path.join(w, "sel_after_report_first.json"))
assert after_report == after_second, "explicit-layer report changed active layer or scene state"
print("ok: explicit, boundary, edge-angle, local-region and edges-selector seam operations plus named UV layers")
PY

# ---------------------------------------------------------------------------
# 3. Overlap, adjacency, gap, partial overlap, out-of-bounds and read-only report
# ---------------------------------------------------------------------------
log "3. UV report controls: overlap, adjacent touch, gap, partial and out-of-bounds"
open_existing "$S_REPORT" "$WORK/reports.blend"
run_probe "$S_REPORT" "$WORK/rep_initial.json"
run_uv "$S_REPORT" '{"op":"report","part":"fixture/overlap","resolution":200}' "$WORK/rep_overlap.json"
run_uv "$S_REPORT" '{"op":"report","part":"fixture/adjacent","resolution":200}' "$WORK/rep_adjacent.json"
run_uv "$S_REPORT" '{"op":"report","part":"fixture/gap","resolution":200}' "$WORK/rep_gap.json"
run_uv "$S_REPORT" '{"op":"report","part":"fixture/gap","resolution":200,"min_margin_px":10}' "$WORK/rep_gap_pass.json"
run_uv "$S_REPORT" '{"op":"report","part":"fixture/gap","resolution":200,"min_margin_px":11}' "$WORK/rep_gap_fail.json"
run_uv "$S_REPORT" '{"op":"report","part":"fixture/partial","resolution":100}' "$WORK/rep_partial.json"
run_uv "$S_REPORT" '{"op":"report","part":"fixture/oob","resolution":200}' "$WORK/rep_oob.json"
run_uv "$S_REPORT" '{"op":"report","part":"fixture/uv-collapse","resolution":1024}' "$WORK/rep_uv_collapse.json"
run_uv "$S_REPORT" '{"op":"report","part":"fixture/world-collinear","resolution":1024}' "$WORK/rep_world_collinear.json"
run_uv "$S_REPORT" '{"op":"report","part":"fixture/tiny-overlap","resolution":16384}' "$WORK/rep_tiny_overlap.json"
run_uv "$S_REPORT" '{"op":"report","part":"fixture/shared-edge","resolution":16384}' "$WORK/rep_shared_edge.json"
run_uv "$S_REPORT" '{"op":"report","part":"fixture/large-wedge6","resolution":16384}' "$WORK/rep_large_wedge6.json"
run_uv "$S_REPORT" '{"op":"report","part":"fixture/large-overlap","resolution":16384}' "$WORK/rep_large_overlap.json"
run_uv "$S_REPORT" '{"op":"report","part":"fixture/large-touch","resolution":16384}' "$WORK/rep_large_touch.json"
run_uv "$S_REPORT" '{"op":"report","part":"fixture/float-sliver-no-center","resolution":16384}' "$WORK/rep_sliver_no_center.json"
run_uv "$S_REPORT" '{"op":"report","part":"fixture/float-sliver-center","resolution":16384}' "$WORK/rep_sliver_center.json"
run_uv "$S_REPORT" '{"op":"report","part":"fixture/same-side-fold","resolution":16384}' "$WORK/rep_same_side_fold.json"
run_probe "$S_REPORT" "$WORK/rep_after.json"
close_session "$S_REPORT"
open_existing "$S_UNWRAP" "$WORK/reports.blend"
run_uv "$S_UNWRAP" '{"op":"unwrap","part":"fixture/unwrap-grid","resolution":16384,"margin_px":32}' "$WORK/rep_unwrap_real.json"
run_uv "$S_UNWRAP" '{"op":"pack","part":"fixture/unwrap-grid","resolution":16384,"margin_px":32,"rotate":true,"scale":true}' "$WORK/rep_unwrap_real_pack.json"
close_session "$S_UNWRAP"

python3 - "$WORK" <<'PY'
import sys
w = sys.argv[1]
sys.path.insert(0, w)
from lib import *

def res(name):
    return load(os.path.join(w, name + ".json.result"))

initial = load(os.path.join(w, "rep_initial.json"))
after = load(os.path.join(w, "rep_after.json"))
assert after == initial, "read-only UV reports modified the scene"

def report_of(name):
    r = res(name)
    assert r["ok"] is True and r["read_only"] is True and r["changed"] is False, (name, r.get("error"))
    assert r["operation"] == "report" and r["generator"] == "baku-kit/uv" and r["schema"] == 1
    assert r["report"] is not None
    return r

ov = report_of("rep_overlap")
assert ov["derived"] == {"uv_layer": "UVMap", "resolution": 200, "min_margin_px": 0, "min_px_per_m": 0}
assert ov["params"] == {"op": "report", "part": "fixture/overlap", "uv_layer": None, "resolution": 200, "min_margin_px": 0, "min_px_per_m": 0}
o = ov["report"]
assert near(o["world_area_m2"], 2.0, 1e-4)
assert near(o["uv_area"], 0.5, 1e-4)
assert near(o["px_per_m"], 100.0, 1e-4), o["px_per_m"]
assert o["islands"]["count"] == 2
assert o["overlap"]["pair_count"] == 2
assert o["overlap"]["face_count"] == 2
assert o["overlap"]["island_pair_count"] == 1
assert near(o["overlap"]["total_area_uv"], 0.25, 1e-4)
assert near(o["overlap"]["total_area_px"], 10000.0, 1e-4)
assert near(o["overlap"]["max_area_uv"], 0.125, 1e-4)
assert len(o["overlap"]["samples"]) == 2
for sample in o["overlap"]["samples"]:
    assert sample["island_a"] != sample["island_b"]
    assert sample["triangle_a"] != sample["triangle_b"]
    assert near(sample["area_uv"] * 40000.0, sample["area_px"], 1e-4)
assert o["bounds"]["min"][0] >= 0.099 and o["bounds"]["min"][1] >= 0.099
assert o["bounds"]["max"][0] <= 0.601 and o["bounds"]["max"][1] <= 0.601
assert near(o["margin"]["border_px"], 20.0, 1e-4)
assert o["margin"]["island_gap_px"] == 0 and o["margin"]["min_px"] == 0
assert o["out_of_bounds"]["face_count"] == 0 and o["out_of_bounds"]["loop_count"] == 0
assert o["checks"]["in_bounds"] is True and o["checks"]["no_overlap"] is False
assert o["checks"]["margin_ok"] is True and o["checks"]["density_ok"] is True
assert o["checks"]["no_degenerate_uv"] is True and o["checks"]["no_zero_world_area"] is True
assert o["checks"]["all_ok"] is False

adj = report_of("rep_adjacent")
a = adj["report"]
assert near(a["world_area_m2"], 2.0, 1e-4) and near(a["uv_area"], 0.18, 1e-4)
assert near(a["px_per_m"], 60.0, 1e-4), a["px_per_m"]
assert a["islands"]["count"] == 2
assert a["overlap"]["pair_count"] == 0 and a["overlap"]["face_count"] == 0
assert a["overlap"]["island_pair_count"] == 0 and a["overlap"]["total_area_uv"] == 0
assert near(a["margin"]["border_px"], 20.0, 1e-4)
assert a["margin"]["island_gap_px"] == 0 and a["margin"]["min_px"] == 0
assert a["margin"]["island_gap_pair"] == [0, 1]
assert a["checks"]["in_bounds"] is True and a["checks"]["no_overlap"] is True
assert a["checks"]["all_ok"] is True

gap = report_of("rep_gap")
g = gap["report"]
assert near(g["uv_area"], 0.18, 1e-4) and near(g["px_per_m"], 60.0, 1e-4)
assert g["islands"]["count"] == 2 and g["overlap"]["pair_count"] == 0
assert near(g["margin"]["border_px"], 20.0, 1e-4)
assert near(g["margin"]["island_gap_px"], 10.0, 1e-4), g["margin"]
assert near(g["margin"]["min_px"], 10.0, 1e-4)
assert g["margin"]["island_gap_pair"] == [0, 1]

gp = report_of("rep_gap_pass")["report"]
assert gp["checks"]["thresholds"] == {"min_margin_px": 10.0, "min_px_per_m": 0.0}
assert gp["checks"]["margin_ok"] is True and gp["checks"]["all_ok"] is True
gf = report_of("rep_gap_fail")
assert gf["derived"]["min_margin_px"] == 11
assert gf["report"]["checks"]["thresholds"] == {"min_margin_px": 11.0, "min_px_per_m": 0.0}
assert gf["report"]["checks"]["in_bounds"] is True and gf["report"]["checks"]["no_overlap"] is True
assert gf["report"]["checks"]["margin_ok"] is False and gf["report"]["checks"]["all_ok"] is False

partial = report_of("rep_partial")["report"]
assert near(partial["world_area_m2"], 2.0, 1e-4)
assert near(partial["uv_area"], 0.18, 1e-4)
assert near(partial["px_per_m"], 30.0, 1e-4)
assert partial["islands"]["count"] == 2
assert partial["overlap"]["face_count"] == 2
assert partial["overlap"]["island_pair_count"] == 1
assert partial["overlap"]["pair_count"] >= 1
assert near(partial["overlap"]["total_area_uv"], 0.045, 2e-3), partial["overlap"]
assert near(partial["overlap"]["total_area_px"], 450.0, 2e-3)
assert partial["overlap"]["max_area_uv"] > 0
assert partial["checks"]["no_overlap"] is False and partial["checks"]["all_ok"] is False
assert partial["out_of_bounds"]["face_count"] == 0

oob = report_of("rep_oob")["report"]
assert near(oob["world_area_m2"], 1.0, 1e-4)
assert near(oob["uv_area"], 0.231, 1e-4)
assert near(oob["px_per_m"], 200.0 * math.sqrt(0.231), 1e-4)
assert oob["islands"]["count"] == 1
assert oob["overlap"]["pair_count"] == 0
assert oob["margin"]["island_gap_px"] is None and oob["margin"]["island_gap_pair"] is None
assert near(oob["margin"]["border_px"], -10.0, 1e-4)
assert near(oob["margin"]["min_px"], -10.0, 1e-4)
assert near(oob["bounds"]["min"][0], -0.05, 1e-4) and near(oob["bounds"]["min"][1], -0.02, 1e-4)
assert near(oob["bounds"]["max"][0], 0.5, 1e-4) and near(oob["bounds"]["max"][1], 0.4, 1e-4)
assert oob["out_of_bounds"]["face_count"] == 1
assert oob["out_of_bounds"]["loop_count"] == 3
assert near(oob["out_of_bounds"]["max_overflow_px"], 10.0, 1e-4)
assert len(oob["out_of_bounds"]["samples"]) == 3
assert oob["out_of_bounds"]["tolerance_uv"] == 1e-6
assert oob["checks"]["in_bounds"] is False and oob["checks"]["no_overlap"] is True
assert oob["checks"]["margin_ok"] is False and oob["checks"]["density_ok"] is True
assert oob["checks"]["all_ok"] is False

collapse = report_of("rep_uv_collapse")["report"]
assert collapse["triangles"]["total"] == 2
assert collapse["triangles"]["degenerate_uv"] == 1
assert collapse["triangles"]["degenerate_uv_faces"] == [1]
assert collapse["triangles"]["zero_world_area"] == 0
assert collapse["triangles"]["zero_world_area_faces"] == []
assert collapse["islands"]["count"] == 2
assert collapse["islands"]["items"][1]["uv_area"] == 0
assert collapse["islands"]["items"][1]["px_per_m"] == 0
assert collapse["islands"]["min_px_per_m"] == 0
assert collapse["overlap"]["pair_count"] == 0
assert collapse["checks"]["in_bounds"] is True and collapse["checks"]["no_overlap"] is True
assert collapse["checks"]["no_degenerate_uv"] is False
assert collapse["checks"]["no_zero_world_area"] is True
assert collapse["checks"]["margin_ok"] is True and collapse["checks"]["density_ok"] is True
assert collapse["checks"]["all_ok"] is False

collinear = report_of("rep_world_collinear")["report"]
assert collinear["triangles"]["total"] == 2
assert collinear["triangles"]["zero_world_area"] == 1
assert collinear["triangles"]["zero_world_area_faces"] == [1]
assert collinear["triangles"]["degenerate_uv"] == 0
assert collinear["triangles"]["degenerate_uv_faces"] == []
assert near(collinear["world_area_m2"], 0.5, 1e-4)
assert near(collinear["uv_area"], 0.09, 1e-4)
assert collinear["islands"]["count"] == 2
assert collinear["islands"]["items"][1]["world_area_m2"] == 0
assert collinear["islands"]["items"][1]["px_per_m"] == 0
assert collinear["islands"]["min_px_per_m"] == 0
assert collinear["overlap"]["pair_count"] == 0
assert collinear["checks"]["no_degenerate_uv"] is True
assert collinear["checks"]["no_zero_world_area"] is False
assert collinear["checks"]["all_ok"] is False

tiny = report_of("rep_tiny_overlap")["report"]
assert tiny["resolution"] == 16384
R16 = 16384
small_area_uv = 0.5 * (6.0 / R16) ** 2
assert near(tiny["world_area_m2"], 1.0, 1e-4)
assert near(tiny["uv_area"], 2.0 * small_area_uv, 1e-4), (tiny["uv_area"], 2.0 * small_area_uv)
assert near(tiny["px_per_m"], 6.0, 1e-4), tiny["px_per_m"]
assert tiny["islands"]["count"] == 2
assert tiny["overlap"]["pair_count"] == 1
assert tiny["overlap"]["face_count"] == 2
assert tiny["overlap"]["island_pair_count"] == 1
assert near(tiny["overlap"]["total_area_uv"], small_area_uv, 1e-4)
assert near(tiny["overlap"]["total_area_px"], 18.0, 1e-4), tiny["overlap"]
assert near(tiny["overlap"]["max_area_uv"], small_area_uv, 1e-4)
assert tiny["overlap"]["center_hit_pairs"] == 1
assert tiny["overlap"]["center_miss_pairs"] == 0
assert tiny["overlap"]["center_is_sampler_guarantee"] is False
assert "tolerance_area_uv" not in tiny["overlap"]
assert "relative_tolerance" not in tiny["overlap"]
assert len(tiny["overlap"]["samples"]) == 1
assert near(tiny["overlap"]["samples"][0]["area_px"], 18.0, 1e-4)
assert tiny["overlap"]["samples"][0]["center_hit"] is True
assert len(tiny["overlap"]["samples"][0]["center_pixel"]) == 2
assert near(tiny["overlap"]["samples"][0]["center_uv"][0] * R16 - 0.5,
            tiny["overlap"]["samples"][0]["center_pixel"][0], 1e-12)
assert near(tiny["overlap"]["samples"][0]["center_uv"][1] * R16 - 0.5,
            tiny["overlap"]["samples"][0]["center_pixel"][1], 1e-12)
assert tiny["out_of_bounds"]["face_count"] == 0
assert tiny["triangles"]["degenerate_uv"] == 0 and tiny["triangles"]["zero_world_area"] == 0
assert tiny["checks"]["in_bounds"] is True
assert tiny["checks"]["no_overlap"] is False
assert tiny["checks"]["no_degenerate_uv"] is True and tiny["checks"]["no_zero_world_area"] is True
assert tiny["checks"]["all_ok"] is False

shared_control = report_of("rep_shared_edge")["report"]
assert shared_control["resolution"] == 16384
assert shared_control["islands"]["count"] == 1
assert shared_control["islands"]["truncated"] is False
assert near(shared_control["world_area_m2"], 1.0, 1e-4)
assert near(shared_control["uv_area"], 2.0 * small_area_uv, 1e-4)
assert near(shared_control["px_per_m"], 6.0, 1e-4)
assert shared_control["overlap"]["pair_count"] == 0
assert shared_control["overlap"]["face_count"] == 0
assert shared_control["overlap"]["island_pair_count"] == 0
assert shared_control["overlap"]["total_area_uv"] == 0
assert shared_control["overlap"]["total_area_px"] == 0
assert shared_control["overlap"]["samples"] == []
assert shared_control["triangles"]["degenerate_uv"] == 0
assert shared_control["triangles"]["zero_world_area"] == 0
assert shared_control["checks"]["in_bounds"] is True
assert shared_control["checks"]["no_overlap"] is True
assert shared_control["checks"]["no_degenerate_uv"] is True
assert shared_control["checks"]["no_zero_world_area"] is True
assert shared_control["checks"]["all_ok"] is True

large = report_of("rep_large_overlap")["report"]
assert large["resolution"] == 16384
assert large["islands"]["count"] == 2
assert large["overlap"]["pair_count"] == 1
assert large["overlap"]["face_count"] == 2
assert large["overlap"]["island_pair_count"] == 1
assert near(large["overlap"]["total_area_uv"], 512.0 / (R16 ** 2), 1e-4), large["overlap"]
assert near(large["overlap"]["total_area_px"], 512.0, 1e-4), large["overlap"]
assert near(large["overlap"]["max_area_uv"], 512.0 / (R16 ** 2), 1e-4)
assert large["overlap"]["center_hit_pairs"] == 1
assert large["overlap"]["center_miss_pairs"] == 0
assert large["overlap"]["center_is_sampler_guarantee"] is False
assert len(large["overlap"]["samples"]) == 1
assert near(large["overlap"]["samples"][0]["area_px"], 512.0, 1e-4)
assert large["overlap"]["samples"][0]["center_hit"] is True
assert large["checks"]["in_bounds"] is True
assert large["checks"]["no_overlap"] is False
assert large["checks"]["all_ok"] is False

wedge6 = report_of("rep_large_wedge6")["report"]
assert wedge6["resolution"] == 16384
assert wedge6["islands"]["count"] == 2
assert wedge6["overlap"]["pair_count"] == 1
assert wedge6["overlap"]["face_count"] == 2
assert wedge6["overlap"]["island_pair_count"] == 1
assert near(wedge6["overlap"]["total_area_uv"], 18.0 / (R16 ** 2), 1e-4), wedge6["overlap"]
assert near(wedge6["overlap"]["total_area_px"], 18.0, 1e-4), wedge6["overlap"]
assert near(wedge6["overlap"]["max_area_uv"], 18.0 / (R16 ** 2), 1e-4)
assert wedge6["overlap"]["center_hit_pairs"] == 1
assert wedge6["overlap"]["center_miss_pairs"] == 0
assert wedge6["overlap"]["center_is_sampler_guarantee"] is False
assert len(wedge6["overlap"]["samples"]) == 1
ws = wedge6["overlap"]["samples"][0]
assert near(ws["area_px"], 18.0, 1e-4)
assert ws["center_hit"] is True
assert ws["center_pixel"] == [8186, 2048], ws
assert near(ws["center_uv"][0], 8186.5 / 16384.0, 1e-9)
assert near(ws["center_uv"][1], 2048.5 / 16384.0, 1e-9)
assert wedge6["checks"]["in_bounds"] is True
assert wedge6["checks"]["no_overlap"] is False
assert wedge6["checks"]["all_ok"] is False

touch = report_of("rep_large_touch")["report"]
assert touch["resolution"] == 16384
assert touch["islands"]["count"] == 2
assert touch["overlap"]["pair_count"] == 0
assert touch["overlap"]["face_count"] == 0
assert touch["overlap"]["island_pair_count"] == 0
assert touch["overlap"]["total_area_uv"] == 0 and touch["overlap"]["total_area_px"] == 0
assert touch["overlap"]["center_hit_pairs"] == 0
assert touch["overlap"]["center_miss_pairs"] == 0
assert touch["overlap"]["center_is_sampler_guarantee"] is False
assert touch["checks"]["in_bounds"] is True
assert touch["checks"]["no_overlap"] is True
assert touch["checks"]["all_ok"] is True

sliver_no = report_of("rep_sliver_no_center")["report"]
assert sliver_no["resolution"] == 16384
assert sliver_no["overlap"]["pair_count"] == 1
assert sliver_no["overlap"]["face_count"] == 2
assert sliver_no["overlap"]["island_pair_count"] == 1
assert 0.0 < sliver_no["overlap"]["total_area_px"] < 12.01
assert sliver_no["overlap"]["center_hit_pairs"] == 0
assert sliver_no["overlap"]["center_miss_pairs"] == 1
assert sliver_no["overlap"]["center_is_sampler_guarantee"] is False
assert len(sliver_no["overlap"]["samples"]) == 1
sns = sliver_no["overlap"]["samples"][0]
assert sns["center_hit"] is False
assert sns["center_pixel"] is None and sns["center_uv"] is None
assert sliver_no["checks"]["in_bounds"] is True
assert sliver_no["checks"]["no_overlap"] is False
assert sliver_no["checks"]["all_ok"] is False

sliver_yes = report_of("rep_sliver_center")["report"]
assert sliver_yes["resolution"] == 16384
assert sliver_yes["overlap"]["pair_count"] == 1
assert sliver_yes["overlap"]["face_count"] == 2
assert 0.0 < sliver_yes["overlap"]["total_area_px"] < 12.01
assert sliver_yes["overlap"]["center_hit_pairs"] == 1
assert sliver_yes["overlap"]["center_miss_pairs"] == 0
assert sliver_yes["overlap"]["center_is_sampler_guarantee"] is False
assert len(sliver_yes["overlap"]["samples"]) == 1
sys_ = sliver_yes["overlap"]["samples"][0]
assert sys_["center_hit"] is True
assert sys_["center_pixel"] == [10240, 2048], sys_
assert sys_["center_uv"] is not None
assert sliver_yes["checks"]["no_overlap"] is False
assert sliver_yes["checks"]["all_ok"] is False

fold = report_of("rep_same_side_fold")["report"]
assert fold["resolution"] == 16384
assert fold["islands"]["count"] == 1
assert fold["overlap"]["pair_count"] == 1
assert fold["overlap"]["face_count"] == 2
assert fold["overlap"]["island_pair_count"] == 1
assert near(fold["overlap"]["total_area_uv"], 0.03125, 1e-4), fold["overlap"]
assert near(fold["overlap"]["total_area_px"], 0.03125 * (R16 ** 2), 1e-4)
assert fold["overlap"]["center_hit_pairs"] == 1
assert fold["overlap"]["center_miss_pairs"] == 0
assert len(fold["overlap"]["samples"]) == 1
assert fold["overlap"]["samples"][0]["center_hit"] is True
assert fold["checks"]["no_overlap"] is False
assert fold["checks"]["all_ok"] is False

unwrap_real = res("rep_unwrap_real")
assert unwrap_real["ok"] is True and unwrap_real["operation"] == "unwrap"
assert unwrap_real["report"]["resolution"] == 16384
assert unwrap_real["report"]["islands"]["count"] == 1
assert unwrap_real["report"]["uv_area"] > 0
assert unwrap_real["report"]["overlap"]["pair_count"] == 0
assert unwrap_real["report"]["overlap"]["total_area_uv"] == 0
assert unwrap_real["report"]["overlap"]["center_hit_pairs"] == 0
assert unwrap_real["report"]["overlap"]["center_miss_pairs"] == 0
assert unwrap_real["report"]["out_of_bounds"]["face_count"] == 0
assert unwrap_real["report"]["checks"]["no_overlap"] is True
assert unwrap_real["report"]["checks"]["all_ok"] is True

unwrap_pack = res("rep_unwrap_real_pack")
assert unwrap_pack["ok"] is True and unwrap_pack["operation"] == "pack"
assert unwrap_pack["report"]["resolution"] == 16384
assert unwrap_pack["report"]["islands"]["count"] == 1
assert unwrap_pack["report"]["uv_area"] > 0
assert unwrap_pack["report"]["overlap"]["pair_count"] == 0
assert unwrap_pack["report"]["overlap"]["total_area_uv"] == 0
assert unwrap_pack["report"]["overlap"]["center_hit_pairs"] == 0
assert unwrap_pack["report"]["overlap"]["center_miss_pairs"] == 0
assert unwrap_pack["report"]["out_of_bounds"]["face_count"] == 0
assert unwrap_pack["report"]["checks"]["no_overlap"] is True
assert unwrap_pack["report"]["checks"]["all_ok"] is True
print("ok: exact overlap, adjacent touch, measured gap, partial overlap, out-of-bounds, degenerate blocking, 16K tiny/large/wedge6 overlap, strict center rows, float slivers, same-side fold and real unwrap controls")
PY

# ---------------------------------------------------------------------------
# 4. Metric scene conversion and absolute px/m scaling
# ---------------------------------------------------------------------------
log "4. Metric scene world area and absolute px/m at two resolutions"
open_existing "$S_METRIC" "$WORK/metric.blend"
run_probe "$S_METRIC" "$WORK/metric_initial.json"
run_uv "$S_METRIC" '{"op":"report","part":"fixture/metric","resolution":512}' "$WORK/metric_512.json"
run_uv "$S_METRIC" '{"op":"report","part":"fixture/metric","resolution":1024}' "$WORK/metric_1024.json"
METRIC_PX=$(jq -r '.report.px_per_m' "$WORK/metric_512.json.result")
METRIC_PASS=$(python3 -c 'import sys; print(float(sys.argv[1]) * 0.99)' "$METRIC_PX")
METRIC_FAIL=$(python3 -c 'import sys; print(float(sys.argv[1]) * 1.01)' "$METRIC_PX")
run_uv "$S_METRIC" "$(printf '{"op":"report","part":"fixture/metric","resolution":512,"min_margin_px":0,"min_px_per_m":%s}' "$METRIC_PASS")" "$WORK/metric_pass.json"
run_uv "$S_METRIC" "$(printf '{"op":"report","part":"fixture/metric","resolution":512,"min_margin_px":1,"min_px_per_m":%s}' "$METRIC_FAIL")" "$WORK/metric_fail.json"
run_probe "$S_METRIC" "$WORK/metric_after.json"
close_session "$S_METRIC"
open_existing "$S_DENSITY" "$WORK/density.blend"
run_probe "$S_DENSITY" "$WORK/density_before.json"
run_uv "$S_DENSITY" '{"op":"report","part":"fixture/density-mix","resolution":8192}' "$WORK/density_mix.json"
run_uv "$S_DENSITY" '{"op":"report","part":"fixture/density-mix","resolution":8192,"min_px_per_m":1000}' "$WORK/density_mix_1000.json"
run_uv "$S_DENSITY" '{"op":"report","part":"fixture/density-truncated","resolution":8192}' "$WORK/density_trunc.json"
run_uv "$S_DENSITY" '{"op":"report","part":"fixture/density-truncated","resolution":8192,"min_px_per_m":1000}' "$WORK/density_trunc_1000.json"
run_probe "$S_DENSITY" "$WORK/density_after.json"
close_session "$S_DENSITY"

python3 - "$WORK" <<'PY'
import sys
w = sys.argv[1]
sys.path.insert(0, w)
from lib import *

def res(name):
    return load(os.path.join(w, name + ".json.result"))

initial = load(os.path.join(w, "metric_initial.json"))
assert initial["unit"]["system"] == "METRIC" and near(initial["unit"]["scale_length"], 0.01, 1e-9)
assert load(os.path.join(w, "metric_after.json")) == initial, "metric reports modified the scene"

r512 = res("metric_512")["report"]
assert near(r512["world_area_m2"], 2.0, 1e-4), r512["world_area_m2"]
assert near(r512["uv_area"], 0.5, 1e-4)
assert near(r512["px_per_m"], 256.0, 1e-4), r512["px_per_m"]
assert r512["islands"]["count"] == 2
assert r512["overlap"]["pair_count"] == 0
assert r512["out_of_bounds"]["face_count"] == 0
assert near(r512["bounds"]["min"][0], 0.0, 1e-5) and near(r512["bounds"]["min"][1], 0.0, 1e-5)
assert near(r512["bounds"]["max"][0], 1.0, 1e-5) and near(r512["bounds"]["max"][1], 0.5, 1e-5)
assert near(r512["margin"]["border_px"], 0.0, 1e-3)
assert r512["margin"]["min_px"] >= -1e-3
assert r512["checks"]["all_ok"] is True

r1024 = res("metric_1024")["report"]
assert near(r1024["world_area_m2"], r512["world_area_m2"], 1e-6)
assert near(r1024["uv_area"], r512["uv_area"], 1e-6)
assert near(r1024["px_per_m"], r512["px_per_m"] * 2.0, 1e-4), (r1024["px_per_m"], r512["px_per_m"])
assert near(r1024["px_per_m"], 512.0, 1e-4)
assert near(r1024["margin"]["border_px"], 0.0, 1e-3)

p = res("metric_pass")
assert p["ok"] is True and p["read_only"] is True and p["report"]["checks"]["all_ok"] is True
f = res("metric_fail")
assert f["ok"] is True and f["read_only"] is True
assert f["report"]["checks"]["margin_ok"] is False
assert f["report"]["checks"]["density_ok"] is False
assert f["report"]["checks"]["in_bounds"] is True and f["report"]["checks"]["no_overlap"] is True
assert f["report"]["checks"]["all_ok"] is False

d_before = load(os.path.join(w, "density_before.json"))
d_after = load(os.path.join(w, "density_after.json"))
assert d_before == d_after, "density reports modified the scene"
mix = res("density_mix")["report"]
expected_mix_px = math.sqrt((8192.0 ** 2 + 6.0 ** 2) / 2.0)
assert near(mix["world_area_m2"], 0.5, 1e-6)
assert near(mix["uv_area"], 0.25 + (3.0 / 8192.0) ** 2, 1e-6)
assert near(mix["px_per_m"], expected_mix_px, 1e-6), (mix["px_per_m"], expected_mix_px)
assert near(expected_mix_px, 5792.62, 1e-2)
assert mix["islands"]["count"] == 2 and mix["islands"]["truncated"] is False
assert len(mix["islands"]["items"]) == 2
assert near(mix["islands"]["items"][0]["px_per_m"], 8192.0, 1e-4)
assert near(mix["islands"]["items"][1]["px_per_m"], 6.0, 1e-4)
assert near(mix["islands"]["min_px_per_m"], 6.0, 1e-4)
assert near(mix["islands"]["max_px_per_m"], 8192.0, 1e-4)
assert mix["checks"]["density_rms_ok"] is True
assert mix["checks"]["density_min_island_ok"] is True
assert mix["checks"]["density_ok"] is True and mix["checks"]["all_ok"] is True

mix_1000 = res("density_mix_1000")
assert mix_1000["ok"] is True and mix_1000["read_only"] is True and mix_1000["changed"] is False
m = mix_1000["report"]
assert near(m["px_per_m"], expected_mix_px, 1e-6)
assert near(m["islands"]["min_px_per_m"], 6.0, 1e-4)
assert m["checks"]["thresholds"] == {"min_margin_px": 0.0, "min_px_per_m": 1000.0}
assert m["checks"]["in_bounds"] is True and m["checks"]["no_overlap"] is True
assert m["checks"]["no_degenerate_uv"] is True and m["checks"]["no_zero_world_area"] is True
assert m["checks"]["density_rms_ok"] is True
assert m["checks"]["density_min_island_ok"] is False
assert m["checks"]["density_ok"] is False
assert m["checks"]["all_ok"] is False

trunc = res("density_trunc")["report"]
expected_trunc_px = math.sqrt((64.0 * 8192.0 ** 2 + 6.0 ** 2) / 65.0)
assert trunc["islands"]["count"] == 65
assert trunc["islands"]["truncated"] is True
assert len(trunc["islands"]["items"]) == 64
assert all(item["px_per_m"] > 8000.0 for item in trunc["islands"]["items"])
assert near(trunc["islands"]["min_px_per_m"], 6.0, 5e-3), trunc["islands"]["min_px_per_m"]
assert trunc["islands"]["min_px_per_m"] < 10.0
assert near(trunc["islands"]["max_px_per_m"], 8192.0, 5e-3)
assert near(trunc["px_per_m"], expected_trunc_px, 5e-4), (trunc["px_per_m"], expected_trunc_px)
assert trunc["overlap"]["pair_count"] == 0
assert trunc["checks"]["in_bounds"] is True and trunc["checks"]["no_overlap"] is True
assert trunc["checks"]["no_degenerate_uv"] is True and trunc["checks"]["no_zero_world_area"] is True
assert trunc["checks"]["density_rms_ok"] is True
assert trunc["checks"]["density_min_island_ok"] is True
assert trunc["checks"]["density_ok"] is True and trunc["checks"]["all_ok"] is True

trunc_1000 = res("density_trunc_1000")["report"]
assert trunc_1000["islands"]["count"] == 65 and trunc_1000["islands"]["truncated"] is True
assert trunc_1000["islands"]["min_px_per_m"] < 10.0
assert near(trunc_1000["px_per_m"], expected_trunc_px, 5e-4)
assert trunc_1000["checks"]["thresholds"]["min_px_per_m"] == 1000.0
assert trunc_1000["checks"]["density_rms_ok"] is True
assert trunc_1000["checks"]["density_min_island_ok"] is False
assert trunc_1000["checks"]["density_ok"] is False
assert trunc_1000["checks"]["all_ok"] is False
print("ok: metric scale conversion, absolute px/m, 8192/6 all-island density and truncated-island checks")
PY

# ---------------------------------------------------------------------------
# 5. Shared mesh copy-on-write, identity and save/reopen
# ---------------------------------------------------------------------------
log "5. Shared mesh copy-on-write, identity reassignment and save/reopen"
open_existing "$S_SHARED" "$WORK/shared.blend"
run_probe "$S_SHARED" "$WORK/shared_before.json"
run_uv "$S_SHARED" '{"op":"unwrap","part":"shared-a","method":"smart_project","resolution":256,"margin_px":4}' "$WORK/shared_unwrap.json"
run_probe "$S_SHARED" "$WORK/shared_after_unwrap.json"
run_uv "$S_SHARED" '{"op":"pack","part":"shared-a","resolution":256,"margin_px":16}' "$WORK/shared_pack.json"
run_probe "$S_SHARED" "$WORK/shared_after_pack.json"
run_uv "$S_SHARED" '{"op":"seams","part":"shared-d","edges":[0,1,2,3]}' "$WORK/shared_seams_d.json"
run_probe "$S_SHARED" "$WORK/shared_after_seams_d.json"
save_blend "$S_SHARED" "$WORK/shared_done.blend"
close_session "$S_SHARED"
open_existing "$S_SHARED_REOPEN" "$WORK/shared_done.blend"
run_probe "$S_SHARED_REOPEN" "$WORK/shared_reopen.json"
run_uv "$S_SHARED_REOPEN" '{"op":"report","part":"shared-a","resolution":256}' "$WORK/shared_reopen_report_a.json"
run_uv "$S_SHARED_REOPEN" '{"op":"report","part":"shared-d","resolution":1024}' "$WORK/shared_reopen_report_d.json"
close_session "$S_SHARED_REOPEN"

python3 - "$WORK" <<'PY'
import sys
w = sys.argv[1]
sys.path.insert(0, w)
from lib import *

def res(name):
    return load(os.path.join(w, name + ".json.result"))

def geom(mesh):
    return (
        mesh["vertices"],
        [[e[0], e[1]] for e in mesh["edges"]],
        mesh["loops"],
        mesh["polygons"],
        mesh["materials"],
    )

def uv_data(mesh):
    return [(layer["name"], layer["data"]) for layer in mesh["uv"]]

def seam_flags(mesh):
    return [e[2] for e in mesh["edges"]]

def check_unique_ids(state):
    ids = []
    for ob in state["objects"]:
        value = ob["props"].get("bk_id")
        if isinstance(value, str) and value:
            ids.append(("object", ob["name"], value))
    for me in state["meshes"]:
        value = me["props"].get("bk_id")
        if isinstance(value, str) and value:
            ids.append(("mesh", me["name"], value))
    for mat in state["materials"]:
        value = mat["props"].get("bk_id")
        if isinstance(value, str) and value:
            ids.append(("material", mat["name"], value))
    values = [entry[2] for entry in ids]
    assert len(values) == len(set(values)), [entry for entry in ids if values.count(entry[2]) > 1]

before = load(os.path.join(w, "shared_before.json"))
check_unique_ids(before)
base_mesh1 = mesh_for_object(before, "SharedA")
base_mesh2 = mesh_for_object(before, "SharedC")
assert base_mesh1["users"] == 2 and base_mesh2["users"] == 2
assert mesh_for_object(before, "SharedB")["name"] == "SharedMesh1"
assert mesh_for_object(before, "SharedD")["name"] == "SharedMesh2"
assert base_mesh1["props"] == {
    "bk_id": "shared1/mesh", "bk_object_id": "shared-a", "shared_note": "keep-SharedMesh1"
}
assert base_mesh2["props"] == {
    "bk_id": "shared2/mesh", "bk_object_id": "shared-c", "shared_note": "keep-SharedMesh2"
}
assert seam_flags(base_mesh1) == [False] * 12
assert seam_flags(base_mesh2) == [False] * 12
assert before["selected"] == ["SharedA"] and before["active"] == "SharedA"
base_uv1 = uv_data(base_mesh1)
base_uv2 = uv_data(base_mesh2)

unwrap = res("shared_unwrap")
assert unwrap["ok"] is True and unwrap["changed"] is True and unwrap["operation"] == "unwrap"
assert unwrap["params"] == {
    "op": "unwrap", "part": "shared-a", "uv_layer": None,
    "method": "smart_project", "resolution": 256, "margin_px": 4,
    "angle_limit_deg": 66
}
ud = unwrap["derived"]
assert ud == {
    "method": "smart_project", "resolution": 256, "margin_px": 4,
    "margin_uv": 0.015625, "uv_layer": "UVMap", "created_layer": False,
    "angle_limit_deg": 66, "operator": "FINISHED"
}, ud
um = unwrap["mesh"]
assert um["copied"] is True and um["shared_before"] is True
assert um["users_before"] == 2 and um["users_after"] == 1
assert um["shared_users_before"] == ["SharedB"]
assert um["mesh_name_before"] == "SharedMesh1" and um["mesh_name_after"] != "SharedMesh1"
assert um["mesh_id_before"] == "shared1/mesh" and um["mesh_id_after"] == "shared1/mesh"

after_unwrap = load(os.path.join(w, "shared_after_unwrap.json"))
check_unique_ids(after_unwrap)
assert after_unwrap["selected"] == before["selected"] and after_unwrap["active"] == before["active"]
a_unwrap = mesh_for_object(after_unwrap, "SharedA")
b_unwrap = mesh_for_object(after_unwrap, "SharedB")
assert a_unwrap["name"] == um["mesh_name_after"] and b_unwrap["name"] == "SharedMesh1"
assert a_unwrap["users"] == 1 and b_unwrap["users"] == 1
assert a_unwrap["props"] == {
    "bk_id": "shared1/mesh", "bk_object_id": "shared-a", "shared_note": "keep-SharedMesh1"
}
assert b_unwrap["props"] == {
    "bk_id": "shared-b/mesh", "bk_object_id": "shared-b", "shared_note": "keep-SharedMesh1"
}
assert uv_data(b_unwrap) == base_uv1, "non-target shared user UV data changed"
assert uv_data(a_unwrap) != base_uv1, "target UV data did not change"
assert geom(a_unwrap)[:4] == geom(base_mesh1)[:4]
assert geom(b_unwrap)[:4] == geom(base_mesh1)[:4]
assert a_unwrap["materials"] == ["SharedMat"] and b_unwrap["materials"] == ["SharedMat"]
assert seam_flags(a_unwrap) == [False] * 12 and seam_flags(b_unwrap) == [False] * 12
for name in ("SharedA", "SharedB", "SharedC", "SharedD"):
    assert find_object(after_unwrap, name)["props"] == find_object(before, name)["props"]
    assert vnear(find_object(after_unwrap, name)["matrix_world"], find_object(before, name)["matrix_world"], 1e-6)
assert mesh_for_object(after_unwrap, "SharedC") == base_mesh2
assert mesh_for_object(after_unwrap, "SharedD")["name"] == "SharedMesh2"

pack = res("shared_pack")
assert pack["ok"] is True and pack["changed"] is True and pack["operation"] == "pack"
assert pack["params"] == {
    "op": "pack", "part": "shared-a", "uv_layer": None,
    "resolution": 256, "margin_px": 16, "rotate": True, "scale": True
}
assert pack["derived"] == {
    "resolution": 256, "margin_px": 16, "margin_uv": 0.0625,
    "uv_layer": "UVMap", "created_layer": False, "operator": "FINISHED",
    "rotate": True, "scale": True
}
pm = pack["mesh"]
assert pm["copied"] is False and pm["shared_before"] is False
assert pm["users_before"] == 1 and pm["users_after"] == 1
after_pack = load(os.path.join(w, "shared_after_pack.json"))
check_unique_ids(after_pack)
assert after_pack["selected"] == before["selected"] and after_pack["active"] == before["active"]
a_pack = mesh_for_object(after_pack, "SharedA")
b_pack = mesh_for_object(after_pack, "SharedB")
assert a_pack["name"] == a_unwrap["name"] and b_pack["name"] == "SharedMesh1"
assert uv_data(a_pack) != uv_data(a_unwrap), "pack did not change the target UVs"
assert uv_data(b_pack) == base_uv1
assert geom(a_pack)[:4] == geom(base_mesh1)[:4]
assert a_pack["props"] == a_unwrap["props"] and b_pack["props"] == b_unwrap["props"]
assert mesh_for_object(after_pack, "SharedC") == base_mesh2
assert mesh_for_object(after_pack, "SharedD")["name"] == "SharedMesh2"
pr = pack["report"]
assert pr["uv_layer"] == "UVMap" and pr["islands"]["count"] >= 1
assert pr["overlap"]["pair_count"] == 0 and pr["out_of_bounds"]["face_count"] == 0
assert abs(pr["margin"]["border_px"] - 16) <= 0.05, pr["margin"]
assert pr["checks"]["all_ok"] is True

seams_d = res("shared_seams_d")
assert seams_d["ok"] is True and seams_d["changed"] is True and seams_d["operation"] == "seams"
assert seams_d["params"] == {
    "op": "seams", "part": "shared-d", "mode": "mark", "edges": [0, 1, 2, 3]
}
sd = seams_d["derived"]
assert sd["selector"] == {"by": "edges", "count": 4}
assert sd["selected_count"] == 4 and sd["selected_samples"] == [0, 1, 2, 3]
assert sd["changed_count"] == 4 and sd["seam_count_before"] == 0 and sd["seam_count_after"] == 4
assert sd["total_edges"] == 12
assert seams_d["report"] is not None and seams_d["report"]["uv_layer"] == "UVMap"
assert seams_d["report"]["resolution"] == 1024
assert seams_d["report"]["checks"]["in_bounds"] is True
sm = seams_d["mesh"]
assert sm["copied"] is True and sm["shared_before"] is True
assert sm["users_before"] == 2 and sm["users_after"] == 1
assert sm["shared_users_before"] == ["SharedC"]
assert sm["mesh_name_before"] == "SharedMesh2" and sm["mesh_name_after"] != "SharedMesh2"
assert sm["mesh_id_before"] == "shared2/mesh" and sm["mesh_id_after"] == "shared-d/mesh"
after_seams = load(os.path.join(w, "shared_after_seams_d.json"))
check_unique_ids(after_seams)
assert after_seams["selected"] == before["selected"] and after_seams["active"] == before["active"]
c_after = mesh_for_object(after_seams, "SharedC")
d_after = mesh_for_object(after_seams, "SharedD")
assert c_after["name"] == "SharedMesh2" and d_after["name"] == sm["mesh_name_after"]
assert c_after["users"] == 1 and d_after["users"] == 1
assert c_after["props"] == {
    "bk_id": "shared2/mesh", "bk_object_id": "shared-c", "shared_note": "keep-SharedMesh2"
}
assert d_after["props"] == {
    "bk_id": "shared-d/mesh", "bk_object_id": "shared-d", "shared_note": "keep-SharedMesh2"
}
assert seam_flags(c_after) == [False] * 12, "non-target shared seam flags changed"
assert seam_flags(d_after) == [True] * 4 + [False] * 8
assert uv_data(c_after) == base_uv2 and uv_data(d_after) == base_uv2
assert geom(c_after)[:4] == geom(base_mesh2)[:4] and geom(d_after)[:4] == geom(base_mesh2)[:4]
assert c_after["materials"] == ["SharedMat"] and d_after["materials"] == ["SharedMat"]
assert mesh_for_object(after_seams, "SharedA") == a_pack
assert mesh_for_object(after_seams, "SharedB") == b_pack

reopened = load(os.path.join(w, "shared_reopen.json"))
check_unique_ids(reopened)
assert near_tree(reopened, after_seams, 1e-6), "save/reopen changed shared fixture state"
assert reopened["selected"] == after_seams["selected"] and reopened["active"] == after_seams["active"]
assert mesh_for_object(reopened, "SharedA")["props"] == a_pack["props"]
assert mesh_for_object(reopened, "SharedB")["props"] == b_pack["props"]
assert mesh_for_object(reopened, "SharedC")["props"] == c_after["props"]
assert mesh_for_object(reopened, "SharedD")["props"] == d_after["props"]
assert uv_data(mesh_for_object(reopened, "SharedA")) == uv_data(a_pack)
assert uv_data(mesh_for_object(reopened, "SharedB")) == base_uv1
assert seam_flags(mesh_for_object(reopened, "SharedD")) == [True] * 4 + [False] * 8
assert seam_flags(mesh_for_object(reopened, "SharedC")) == [False] * 12
ra = res("shared_reopen_report_a")
assert ra["ok"] is True and ra["read_only"] is True and ra["changed"] is False
assert near(ra["report"]["px_per_m"], pr["px_per_m"], 1e-5)
assert near(ra["report"]["uv_area"], pr["uv_area"], 1e-5)
assert near(ra["report"]["margin"]["border_px"], pr["margin"]["border_px"], 1e-4)
assert ra["report"]["checks"]["all_ok"] is True
rd = res("shared_reopen_report_d")
assert rd["ok"] is True and rd["report"]["uv_layer"] == "UVMap"
assert rd["report"]["islands"]["count"] == 6
assert rd["report"]["overlap"]["pair_count"] == 0
assert rd["report"]["checks"]["in_bounds"] is True
print("ok: shared mesh copy-on-write, owner/non-owner identity, other user preserved, save/reopen")
PY

# ---------------------------------------------------------------------------
# 6. Pre-write validation failures leave the scene untouched
# ---------------------------------------------------------------------------
log "6. Pre-write validation failures with structured envelopes and zero residue"
open_existing "$S_VALID" "$WORK/validation.blend"
run_probe "$S_VALID" "$WORK/val_before.json"
CASE=0
while IFS='|' read -r code needle params; do
  [[ -z "$code" ]] && continue
  CASE=$((CASE + 1))
  run_uv_fail "$S_VALID" "$code" "$needle" "$params" "$WORK/val_case_${CASE}.json"
done <<'CASES'
INVALID_PARAMS|op is required|{}
INVALID_OPTION|op must be a string|{"op":7,"part":"fixture/quad"}
UNSUPPORTED_OPERATION|unsupported op 'warp'|{"op":"warp","part":"fixture/quad"}
UNSUPPORTED_OPERATION|unsupported op ''|{"op":"","part":"fixture/quad"}
INVALID_PARAMS|unknown parameter 'extra'|{"op":"report","part":"fixture/quad","extra":1}
INVALID_TARGET|part must be a nonempty string bk_id|{"op":"report"}
INVALID_TARGET|part must be a nonempty string bk_id|{"op":"report","part":""}
INVALID_TARGET|part must be a nonempty string bk_id|{"op":"report","part":7}
TARGET_NOT_FOUND|did not match any scene part|{"op":"report","part":"fixture/missing"}
TARGET_NOT_FOUND|did not match any scene part|{"op":"report","part":"7"}
DUPLICATE_TARGET_ID|matches 2 parts|{"op":"report","part":"fixture/dup"}
TARGET_NOT_MESH|names EMPTY|{"op":"report","part":"fixture/empty-target"}
INVALID_TARGET|singular or has zero scale|{"op":"report","part":"fixture/zero-scale"}
EMPTY_MESH|has no faces or loops|{"op":"report","part":"fixture/empty-mesh"}
EMPTY_MESH|has no faces or loops|{"op":"unwrap","part":"fixture/empty-mesh"}
UV_LAYER_NOT_FOUND|no UV layer to report|{"op":"report","part":"fixture/no-uv"}
UV_LAYER_NOT_FOUND|no UV layer to pack|{"op":"pack","part":"fixture/no-uv"}
UV_LAYER_NOT_FOUND|has no UV layer 'Missing'|{"op":"report","part":"fixture/quad","uv_layer":"Missing"}
UV_LAYER_NOT_FOUND|has no UV layer 'Missing'|{"op":"pack","part":"fixture/quad","uv_layer":"Missing"}
INVALID_OPTION|uv_layer must be a nonempty string|{"op":"report","part":"fixture/quad","uv_layer":""}
INVALID_OPTION|uv_layer must be a nonempty string|{"op":"unwrap","part":"fixture/quad","uv_layer":5}
INVALID_OPTION|at most 63 characters|{"op":"unwrap","part":"fixture/quad","uv_layer":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}
INVALID_OPTION|resolution must be an integer|{"op":"report","part":"fixture/quad","resolution":0}
INVALID_OPTION|resolution must be an integer|{"op":"report","part":"fixture/quad","resolution":20000}
INVALID_OPTION|resolution must be an integer|{"op":"report","part":"fixture/quad","resolution":256.5}
INVALID_OPTION|min_margin_px must be a non-negative|{"op":"report","part":"fixture/quad","min_margin_px":-1}
INVALID_OPTION|min_px_per_m must be a non-negative|{"op":"report","part":"fixture/quad","min_px_per_m":"x"}
INVALID_OPTION|margin_px must be a finite number from 0 to resolution/2|{"op":"pack","part":"fixture/quad","resolution":256,"margin_px":200}
INVALID_OPTION|margin_px must be a finite number from 0 to resolution/2|{"op":"unwrap","part":"fixture/quad","margin_px":-1}
INVALID_OPTION|rotate must be a boolean|{"op":"pack","part":"fixture/quad","rotate":"yes"}
INVALID_OPTION|scale must be a boolean|{"op":"pack","part":"fixture/quad","scale":1}
INVALID_OPTION|method must be one of|{"op":"unwrap","part":"fixture/quad","method":"NOPE"}
INVALID_OPTION|angle_limit_deg is only valid|{"op":"unwrap","part":"fixture/quad","method":"ANGLE_BASED","angle_limit_deg":45}
INVALID_OPTION|angle_limit_deg must be a finite number in (0, 89]|{"op":"unwrap","part":"fixture/quad","method":"smart_project","angle_limit_deg":90}
INVALID_PARAMS|seams requires edges or selection|{"op":"seams","part":"fixture/quad"}
INVALID_PARAMS|not both|{"op":"seams","part":"fixture/quad","edges":[0],"selection":{"by":"boundary"}}
INVALID_OPTION|mode must be 'mark' or 'clear'|{"op":"seams","part":"fixture/quad","edges":[0],"mode":"toggle"}
INVALID_OPTION|edges must be an array|{"op":"seams","part":"fixture/quad","edges":"x"}
INVALID_OPTION|edges[0] must be a non-negative integer|{"op":"seams","part":"fixture/quad","edges":[-1]}
INVALID_OPTION|edges[0] must be a non-negative integer|{"op":"seams","part":"fixture/quad","edges":[1.5]}
INVALID_OPTION|edge index 999 is out of range|{"op":"seams","part":"fixture/quad","edges":[999]}
INVALID_SELECTION|selection must be an object|{"op":"seams","part":"fixture/quad","selection":5}
INVALID_SELECTION|unknown seam selection kind|{"op":"seams","part":"fixture/quad","selection":{"by":"warp"}}
INVALID_SELECTION|unknown selection parameter 'extra'|{"op":"seams","part":"fixture/quad","selection":{"by":"boundary","extra":1}}
INVALID_SELECTION|selection.edges[0] must be a non-negative integer|{"op":"seams","part":"fixture/quad","selection":{"by":"edges","edges":[-1]}}
INVALID_SELECTION|min_degrees must be a finite number in (0, 180]|{"op":"seams","part":"fixture/quad","selection":{"by":"edge_angle","min_degrees":0}}
INVALID_SELECTION|selection.min exceeds selection.max|{"op":"seams","part":"fixture/quad","selection":{"by":"region","min":[1,0,0],"max":[0,1,1]}}
INVALID_SELECTION|space must be 'world' or 'local'|{"op":"seams","part":"fixture/quad","selection":{"by":"region","min":[0,0,0],"max":[1,1,1],"space":"camera"}}
EMPTY_SELECTION|matched no edges|{"op":"seams","part":"fixture/quad","selection":{"by":"edge_angle","min_degrees":10}}
EMPTY_SELECTION|matched no edges|{"op":"seams","part":"fixture/quad","edges":[]}
CASES
run_probe "$S_VALID" "$WORK/val_after.json"
close_session "$S_VALID"

python3 - "$WORK" "$CASE" <<'PY'
import sys
w = sys.argv[1]
count = int(sys.argv[2])
sys.path.insert(0, w)
from lib import *

assert count == 50, count
before = load(os.path.join(w, "val_before.json"))
after = load(os.path.join(w, "val_after.json"))
assert before == after, "pre-write failure modified the scene or selection state"
zero = None
for i in range(1, count + 1):
    r = load(os.path.join(w, "val_case_%d.json.result" % i))
    assert r["ok"] is False and r["changed"] is False, (i, r)
    assert isinstance(r["error"]["code"], str) and r["error"]["code"]
    assert isinstance(r["error"]["message"], str) and r["error"]["message"]
    assert isinstance(r["error"]["hint"], str) and r["error"]["hint"]
    if "zero scale" in r["error"]["message"]:
        zero = r
assert zero is not None, "zero-scale target case was not observed"
assert zero["error"]["code"] == "INVALID_TARGET"
assert zero["error"]["details"]["zero_scale_axes"] == ["Y"], zero
assert zero["error"]["details"]["singular"] is True
print("ok: %d pre-write validation failures returned ok:false changed:false with zero scene changes" % count)
PY

# ---------------------------------------------------------------------------
# 7. Post-write failures throw and roll back
# ---------------------------------------------------------------------------
log "7. Post-write failures throw and roll back the full scene"
python3 - "$UV" "$WORK" <<'PY'
import sys
src = open(sys.argv[1]).read()
marker = "return bkRunUv(params);"
idx = src.rfind(marker)
assert idx > 0, "uv.js marker missing"
base = src[:idx]
w = sys.argv[2]
forced = base + '''
const pre = bkPreflightUv(params);
if (!pre.ok) return pre;
const committed = bkCommitUvPlan(pre.plan);
throw new Error("forced post-write failure after " + committed.operation + " changed=" + committed.changed);
'''
open(w + "/forced_throw.js", "w").write(forced)

bad_common = '''
const pre = bkPreflightUv(params);
if (!pre.ok) return pre;
const bad = pre.plan;
const copied = {};
for (const key of Object.keys(bad.params)) copied[key] = bad.params[key];
copied.method = "NOPE";
bad.params = copied;
'''
uncaught = base + bad_common + '''
return bkCommitUvPlan(bad);
'''
open(w + "/bad_operator.js", "w").write(uncaught)
caught = base + bad_common + '''
let thrown = null;
try { bkCommitUvPlan(bad); } catch (err) { thrown = { code: err.bkCode, message: err.bkMessage, hint: err.bkHint }; }
return { ok: true, thrown: thrown, meshBefore: pre.plan.meshBefore.meshName };
'''
open(w + "/caught_operator.js", "w").write(caught)
PY

ROLL_PARAMS='{"op":"unwrap","part":"shared-a","method":"smart_project","resolution":256,"margin_px":4}'
cp "$WORK/shared.blend" "$WORK/roll_throw.blend"
open_existing "$S_ROLL_THROW" "$WORK/roll_throw.blend"
run_probe "$S_ROLL_THROW" "$WORK/roll_throw_before.json"
if ba --session "$S_ROLL_THROW" script.run --path "$WORK/forced_throw.js" --params "$ROLL_PARAMS" > "$WORK/roll_throw.json" 2>&1; then
  fail "forced post-write throw unexpectedly succeeded"
fi
run_probe "$S_ROLL_THROW" "$WORK/roll_throw_after.json"
close_session "$S_ROLL_THROW"

cp "$WORK/shared.blend" "$WORK/roll_op.blend"
open_existing "$S_ROLL_OP" "$WORK/roll_op.blend"
run_probe "$S_ROLL_OP" "$WORK/roll_op_before.json"
if ba --session "$S_ROLL_OP" script.run --path "$WORK/bad_operator.js" --params "$ROLL_PARAMS" > "$WORK/roll_op.json" 2>&1; then
  fail "uncaught commit operator failure unexpectedly succeeded"
fi
run_probe "$S_ROLL_OP" "$WORK/roll_op_after.json"
close_session "$S_ROLL_OP"

cp "$WORK/shared.blend" "$WORK/roll_caught.blend"
open_existing "$S_ROLL_CAUGHT" "$WORK/roll_caught.blend"
run_probe "$S_ROLL_CAUGHT" "$WORK/roll_caught_before.json"
run_script "$S_ROLL_CAUGHT" "$WORK/caught_operator.js" "$ROLL_PARAMS" "$WORK/roll_caught.json"
run_probe "$S_ROLL_CAUGHT" "$WORK/roll_caught_after.json"
close_session "$S_ROLL_CAUGHT"

python3 - "$WORK" <<'PY'
import sys
w = sys.argv[1]
sys.path.insert(0, w)
from lib import *

def res(name):
    return load(os.path.join(w, name + ".json.result"))

for raw_name, before_name, after_name, label in (
    ("roll_throw.json", "roll_throw_before.json", "roll_throw_after.json", "forced post-write throw"),
    ("roll_op.json", "roll_op_before.json", "roll_op_after.json", "uncaught commit operator failure"),
):
    raw = load(os.path.join(w, raw_name))
    assert raw.get("ok") is False and raw["error"]["code"] == "SCRIPT_ERROR", (label, raw)
    assert raw["error"]["details"]["rolled_back"] is True, (label, raw)
    before = load(os.path.join(w, before_name))
    after = load(os.path.join(w, after_name))
    assert before == after, label + " was not rolled back"
    assert before["selected"] == ["SharedA"] and before["active"] == "SharedA"

caught = res("roll_caught")
assert caught["ok"] is True and caught["meshBefore"] == "SharedMesh1"
assert caught["thrown"] is not None
assert caught["thrown"]["code"] == "OPERATOR_FAILED", caught
assert "uv unwrap operator failed" in caught["thrown"]["message"], caught
assert caught["thrown"]["hint"], caught
after_caught = load(os.path.join(w, "roll_caught_after.json"))
assert after_caught["selected"] == ["SharedA"] and after_caught["active"] == "SharedA"
assert mesh_for_object(after_caught, "SharedA")["name"] != "SharedMesh1"
assert mesh_for_object(after_caught, "SharedB")["name"] == "SharedMesh1"
print("ok: forced throw and uncaught commit failures roll back atomically; commit throws after starting writes")
PY

log "all UV checks passed"
