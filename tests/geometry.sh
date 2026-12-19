#!/usr/bin/env bash
# Geometry generator regression tests against Baku 0.7.5.
#
# Uses BK_BA when set, otherwise `ba` on PATH. See docs/runtime.md for the
# pinned runtime install. Tests cover the revolve prototype: geometry and
# winding, dimensions in metres, normals/manifold checks, validation and
# collision failures with no scene residue, metric scaling, stable IDs across
# sizes and sessions, edit.js integration, and save/reopen.
#
# Environment:
#   BK_BA          path to the ba 0.7.5 executable
#   GEOMETRY_KEEP  set to 1 to keep the temporary output directory

set -euo pipefail

ROOT=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
GEOMETRY="$ROOT/scripts/geometry.js"
INSPECT="$ROOT/scripts/inspect.js"
EDIT="$ROOT/scripts/edit.js"
log() { printf '== %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

[[ -f "$GEOMETRY" ]] || fail "missing $GEOMETRY"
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

WORK=$(mktemp -d "${TMPDIR:-/tmp}/baku-geometry-test.XXXXXX")
RT="$WORK/runtime"
mkdir -p "$RT"
S_MAIN="bkgeom-main-$$"
S_REOPEN="bkgeom-reopen-$$"
SESSIONS="$S_MAIN $S_REOPEN"
cleanup() {
  local s
  for s in $SESSIONS; do
    "$BA" --runtime-dir "$RT" --session "$s" session.shutdown >/dev/null 2>&1 || true
  done
  if [[ "${GEOMETRY_KEEP:-0}" == "1" ]]; then
    printf 'Kept test outputs: %s\n' "$WORK"
  else
    rm -rf "$WORK"
  fi
}
trap cleanup EXIT

cat > "$WORK/scene.js" <<'JS'
C.view_layer.update();
const unitSettings = C.scene.unit_settings;
let worldScale = 1;
if (
  unitSettings !== null &&
  unitSettings !== undefined &&
  unitSettings.system === "METRIC" &&
  Number.isFinite(unitSettings.scale_length) &&
  unitSettings.scale_length > 0
) {
  worldScale = unitSettings.scale_length;
}
function items(coll) { const a = []; for (const x of coll.values()) a.push(x); return a; }
function byName(coll) {
  return items(coll).sort((a, b) => String(a.name) < String(b.name) ? -1 : (String(a.name) > String(b.name) ? 1 : 0));
}
function props(id) {
  const out = {};
  if (!id || typeof id.keys !== "function") return out;
  for (const key of id.keys()) {
    const v = id[key];
    if (v === null || typeof v === "number" || typeof v === "string" || typeof v === "boolean") out[key] = v;
    else if (Array.isArray(v)) out[key] = Array.from(v);
  }
  return out;
}
function mat16(m) {
  const o = [];
  for (let r = 0; r < 4; r++) for (let c = 0; c < 4; c++) o.push(m[r][c]);
  return o;
}
function meshInfo(ob) {
  const me = ob.data;
  const nv = me.vertices.length;
  const nf = me.polygons.length;
  const nl = me.loops.length;
  const co = new Float32Array(nv * 3);
  if (nv > 0) me.vertices.foreach_get("co", co);
  const loopVert = new Int32Array(nl);
  if (nl > 0) me.loops.foreach_get("vertex_index", loopVert);
  const polyStart = new Int32Array(nf);
  if (nf > 0) me.polygons.foreach_get("loop_start", polyStart);
  const polyTotal = new Int32Array(nf);
  if (nf > 0) me.polygons.foreach_get("loop_total", polyTotal);
  const mw = ob.matrix_world;
  const worldOf = (x, y, z) => [
    worldScale * (mw[0][0] * x + mw[0][1] * y + mw[0][2] * z + mw[0][3]),
    worldScale * (mw[1][0] * x + mw[1][1] * y + mw[1][2] * z + mw[1][3]),
    worldScale * (mw[2][0] * x + mw[2][1] * y + mw[2][2] * z + mw[2][3]),
  ];
  const localMin = [Infinity, Infinity, Infinity];
  const localMax = [-Infinity, -Infinity, -Infinity];
  const worldMin = [Infinity, Infinity, Infinity];
  const worldMax = [-Infinity, -Infinity, -Infinity];
  let finite = true;
  for (let i = 0; i < nv; i++) {
    const x = co[3 * i], y = co[3 * i + 1], z = co[3 * i + 2];
    if (!Number.isFinite(x) || !Number.isFinite(y) || !Number.isFinite(z)) finite = false;
    const local = [x, y, z];
    const world = worldOf(x, y, z);
    for (let a = 0; a < 3; a++) {
      if (!Number.isFinite(world[a])) finite = false;
      if (local[a] < localMin[a]) localMin[a] = local[a];
      if (local[a] > localMax[a]) localMax[a] = local[a];
      if (world[a] < worldMin[a]) worldMin[a] = world[a];
      if (world[a] > worldMax[a]) worldMax[a] = world[a];
    }
  }
  const edgeMap = new Map();
  let triangles = 0;
  let volume6 = 0;
  const addTriangle = (a, b, c) => {
    const ax = co[3 * a], ay = co[3 * a + 1], az = co[3 * a + 2];
    const bx = co[3 * b], by = co[3 * b + 1], bz = co[3 * b + 2];
    const cx = co[3 * c], cy = co[3 * c + 1], cz = co[3 * c + 2];
    volume6 += ax * (by * cz - bz * cy) + ay * (bz * cx - bx * cz) + az * (bx * cy - by * cx);
  };
  for (let fi = 0; fi < nf; fi++) {
    const start = polyStart[fi];
    const total = polyTotal[fi];
    if (total < 3 || start < 0 || start + total > nl) { finite = false; continue; }
    triangles += total - 2;
    const vs = [];
    for (let k = 0; k < total; k++) vs.push(loopVert[start + k]);
    for (let k = 1; k < total - 1; k++) addTriangle(vs[0], vs[k], vs[k + 1]);
    for (let k = 0; k < total; k++) {
      const a = vs[k], b = vs[(k + 1) % total];
      if (a === b) { finite = false; continue; }
      const key = a < b ? a + "," + b : b + "," + a;
      let rec = edgeMap.get(key);
      if (!rec) { rec = { count: 0, dir: 0 }; edgeMap.set(key, rec); }
      rec.count++;
      rec.dir += (a < b) ? 1 : -1;
    }
  }
  let badEdges = 0;
  for (const rec of edgeMap.values()) {
    if (rec.count !== 2 || rec.dir !== 0) badEdges++;
  }
  const makeBounds = (min, max) => ({
    min: [min[0], min[1], min[2]],
    max: [max[0], max[1], max[2]],
    size: [max[0] - min[0], max[1] - min[1], max[2] - min[2]],
  });
  return {
    object: ob.name,
    vertices: nv,
    polygons: nf,
    triangles: triangles,
    edges: edgeMap.size,
    badEdges: badEdges,
    finite: finite,
    signedVolume: volume6 / 6,
    localBounds: nv > 0 ? makeBounds(localMin, localMax) : null,
    worldBounds: nv > 0 ? makeBounds(worldMin, worldMax) : null,
    materialSlots: items(me.materials).map((m) => m ? m.name : null),
  };
}
const objects = byName(D.objects).map((ob) => ({
  name: ob.name,
  type: ob.type,
  parent: ob.parent ? ob.parent.name : null,
  props: props(ob),
  matrix: mat16(ob.matrix_world),
  location: Array.from(ob.location),
  scale: Array.from(ob.scale),
  rotation: Array.from(ob.rotation_euler),
  meshProps: ob.type === "MESH" ? props(ob.data) : null,
}));
const meshes = byName(D.objects).filter((ob) => ob.type === "MESH").map(meshInfo);
const collections = byName(D.collections).map((c) => ({
  name: c.name,
  props: props(c),
  objects: items(c.objects).map((o) => o.name).sort(),
}));
const ids = [];
for (const pair of [["object", D.objects], ["mesh", D.meshes], ["material", D.materials], ["collection", D.collections]]) {
  for (const item of pair[1].values()) {
    const p = props(item);
    if (p.bk_id) ids.push(pair[0] + ":" + item.name + ":" + p.bk_id);
  }
}
ids.sort();
return {
  unit: { system: unitSettings.system, scale_length: unitSettings.scale_length },
  objects: objects,
  meshes: meshes,
  collections: collections,
  ids: ids,
  counts: {
    objects: D.objects.length,
    meshes: D.meshes.length,
    materials: D.materials.length,
    collections: D.collections.length,
  },
};
JS

cat > "$WORK/cube.js" <<'JS'
const me = D.meshes.new(params.name + "Mesh");
me.from_pydata(
  [[-0.1,-0.1,-0.1],[0.1,-0.1,-0.1],[0.1,0.1,-0.1],[-0.1,0.1,-0.1],[-0.1,-0.1,0.1],[0.1,-0.1,0.1],[0.1,0.1,0.1],[-0.1,0.1,0.1]],
  [],
  [[0,1,2,3],[4,7,6,5],[0,4,5,1],[1,5,6,2],[2,6,7,3],[3,7,4,0]]
);
me.update();
if (params.mesh_bk_id) me["bk_id"] = params.mesh_bk_id;
const ob = D.objects.new(params.name, me);
C.scene.collection.objects.link(ob);
if (params.location) ob.location = params.location;
if (params.owner) ob["owner"] = params.owner;
if (params.bk_id) ob["bk_id"] = params.bk_id;
return { name: ob.name };
JS

reset() {
  "$BA" --runtime-dir "$RT" --session "$1" session.reset --width 320 --height 240 >/dev/null
}
run_script() {
  local session="$1" script="$2" params="$3" out="$4"
  if ! "$BA" --runtime-dir "$RT" --session "$session" script.run --path "$script" --params "$params" > "$out" 2> "$out.err"; then
    echo "script.run failed: $script" >&2
    cat "$out" >&2 || true
    cat "$out.err" >&2 || true
    exit 1
  fi
  if ! jq -e '.truncated == false and (.result | type == "object")' "$out" >/dev/null; then
    echo "script.run returned an invalid or truncated result: $script" >&2
    head -c 2000 "$out" >&2 || true
    exit 1
  fi
  jq '.result' "$out" > "$out.res"
}
run_geometry() { run_script "$1" "$GEOMETRY" "$2" "$3"; }
probe() { run_script "$1" "$WORK/scene.js" '{}' "$2"; }
add_cube() { run_script "$1" "$WORK/cube.js" "$2" "$3"; }
set_metric_cm() {
  "$BA" --runtime-dir "$RT" --session "$1" script.run \
    --code 'C.scene.unit_settings.system = "METRIC"; C.scene.unit_settings.scale_length = 0.01; return true;' > /dev/null
}

log "Baku: $("$BA" --version)"

# 1. Axis-to-axis vessel: geometry, dimensions, normals, metadata, editing, collisions.
log "1. Axis-to-axis vessel: geometry, normals, metadata, editability, collisions"
reset "$S_MAIN"
add_cube "$S_MAIN" '{"name":"Geometry_Sentinel","location":[1.25,-0.8,0.35],"owner":"keep"}' "$WORK/t1_cube_before.json"
VASE_PROFILE='[[0,0],[0.055,0],[0.06,0.012],[0.08,0.10],[0.07,0.19],[0.048,0.245],[0.052,0.27],[0,0.27]]'
T1_VASE=$(printf '{"op":"revolve","part":"vase","label":"Sample Vessel","profile":%s}' "$VASE_PROFILE")
probe "$S_MAIN" "$WORK/t1_before.json"
run_geometry "$S_MAIN" "$T1_VASE" "$WORK/t1_build.json"
probe "$S_MAIN" "$WORK/t1_state.json"
run_script "$S_MAIN" "$INSPECT" '{}' "$WORK/t1_inspect.json"
run_script "$S_MAIN" "$EDIT" '{"action":"preview","target":"baku-kit/geometry/v1/object/vase"}' "$WORK/t1_preview.json"
run_script "$S_MAIN" "$EDIT" '{"action":"transform","target":"baku-kit/geometry/v1/object/vase","translate":[0.1,-0.05,0.02]}' "$WORK/t1_move.json"
probe "$S_MAIN" "$WORK/t1_moved.json"
run_geometry "$S_MAIN" "$T1_VASE" "$WORK/t1_collide.json"
probe "$S_MAIN" "$WORK/t1_after_collide.json"

reset "$S_MAIN"
add_cube "$S_MAIN" '{"name":"BK_Geometry_vase","location":[-2,0,0],"owner":"foreign","bk_id":"baku-kit/geometry/v1/root/vase","mesh_bk_id":"baku-kit/geometry/v1/mesh/vase"}' "$WORK/t1_foreign_cube.json"
probe "$S_MAIN" "$WORK/t1_foreign_before.json"
run_geometry "$S_MAIN" "$T1_VASE" "$WORK/t1_foreign_collide.json"
probe "$S_MAIN" "$WORK/t1_foreign_after.json"

python3 - "$WORK" <<'PY'
import json, os, sys
w = sys.argv[1]
def load(n):
    with open(os.path.join(w, n)) as f: return json.load(f)
def res(n):
    d = load(n); assert "result" in d, (n, d); return d["result"]
def near(a, b, tol=1e-5):
    return abs(float(a) - float(b)) <= tol
def vnear(a, b, tol=1e-5):
    return len(a) == len(b) and all(near(x, y, tol) for x, y in zip(a, b))
def boundsNear(a, b, tol=5e-4):
    ok = vnear(a["min"], b["min"], tol) and vnear(a["max"], b["max"], tol)
    if "size" in a and "size" in b:
        ok = ok and vnear(a["size"], b["size"], tol)
    return ok
def obj(d, name):
    return next(o for o in d["objects"] if o["name"] == name)
def mesh(d, name):
    return next(m for m in d["meshes"] if m["object"] == name)

b = res("t1_build.json")
assert b["ok"] is True and b["changed"] is True and b["generator"] == "baku-kit/geometry" and b["schema"] == 1
assert b["operation"] == "revolve" and b["units"] == "meters"
assert b["axes"] == {"up": "Z", "width": "X", "front": "-Y"}
assert b["params"]["op"] == "revolve" and b["params"]["part"] == "vase" and b["params"]["label"] == "Sample Vessel"
assert b["params"]["closed"] is False and b["params"]["segments"] == 64 and b["params"]["location"] == [0, 0, 0]
assert len(b["params"]["profile"]) == 8
assert b["counts"] == {"objects": 2, "meshes": 1, "materials": 0}
assert b["collection"] == "BK_Geometry_vase" and b["roots"] == ["BK_Geometry_vase_Root"]
assert [o["name"] for o in b["objects"]] == ["BK_Geometry_vase_Root", "BK_Geometry_vase"]
assert [o["bk_id"] for o in b["objects"]] == ["baku-kit/geometry/v1/root/vase", "baku-kit/geometry/v1/object/vase"]
d = b["derived"]
assert boundsNear(d["bounds"], {"min": [-0.08, -0.08, 0], "max": [0.08, 0.08, 0.27], "size": [0.16, 0.16, 0.27]}, 5e-4), d["bounds"]
assert vnear(d["dimensions"], [0.16, 0.16, 0.27], 5e-4)
assert near(d["max_radius"], 0.08) and near(d["height"], 0.27)
assert d["profile_points"] == 8 and d["profile_closed"] is False and d["segments"] == 64
assert d["vertices"] == 386 and d["faces"] == 448 and d["triangles"] == 768, d

before, state = res("t1_before.json"), res("t1_state.json")
assert state["unit"] == before["unit"]
assert obj(state, "Geometry_Sentinel") == obj(before, "Geometry_Sentinel")
assert mesh(state, "Geometry_Sentinel") == mesh(before, "Geometry_Sentinel")
assert state["counts"] == {"objects": 3, "meshes": 2, "materials": 0, "collections": 1}
expected_ids = sorted([
    "object:BK_Geometry_vase:baku-kit/geometry/v1/object/vase",
    "object:BK_Geometry_vase_Root:baku-kit/geometry/v1/root/vase",
    "mesh:BK_Geometry_vase_Mesh:baku-kit/geometry/v1/mesh/vase",
    "collection:BK_Geometry_vase:baku-kit/geometry/v1/collection/vase",
])
assert state["ids"] == expected_ids, state["ids"]
root, part = obj(state, "BK_Geometry_vase_Root"), obj(state, "BK_Geometry_vase")
assert root["type"] == "EMPTY" and root["parent"] is None
assert part["type"] == "MESH" and part["parent"] == "BK_Geometry_vase_Root"
assert part["props"] == {
    "bk_id": "baku-kit/geometry/v1/object/vase",
    "bk_label": "Sample Vessel",
    "bk_role": "geometry.revolve",
    "bk_part": "vase",
    "bk_operation": "revolve",
}
assert root["props"]["bk_generator"] == "baku-kit/geometry" and root["props"]["bk_schema"] == 1
assert root["props"]["bk_units"] == "meters" and root["props"]["bk_kind"] == "geometry"
assert (root["props"]["bk_up_axis"], root["props"]["bk_width_axis"], root["props"]["bk_front_axis"]) == ("Z", "X", "-Y")
assert root["props"]["bk_operation"] == "revolve" and root["props"]["bk_part"] == "vase"
assert root["props"]["bk_param_op"] == "revolve" and root["props"]["bk_param_part"] == "vase"
assert root["props"]["bk_param_segments"] == 64 and root["props"]["bk_param_closed"] is False
assert json.loads(root["props"]["bk_params"]) == b["params"]
assert part["meshProps"] == {
    "bk_id": "baku-kit/geometry/v1/mesh/vase",
    "bk_label": "Sample Vessel Mesh",
    "bk_object_id": "baku-kit/geometry/v1/object/vase",
}
colls = {c["name"]: c for c in state["collections"]}
assert set(colls) == {"BK_Geometry_vase"}
assert colls["BK_Geometry_vase"]["objects"] == ["BK_Geometry_vase", "BK_Geometry_vase_Root"]
assert colls["BK_Geometry_vase"]["props"] == {
    "bk_id": "baku-kit/geometry/v1/collection/vase",
    "bk_label": "Sample Vessel Collection",
    "bk_part": "vase",
}
vm = mesh(state, "BK_Geometry_vase")
assert vm["vertices"] == 386 and vm["polygons"] == 448 and vm["triangles"] == 768 and vm["edges"] == 832
assert vm["badEdges"] == 0 and vm["finite"] is True and vm["signedVolume"] > 0.003
assert 0.003 < vm["signedVolume"] < 0.005, vm["signedVolume"]
assert vm["materialSlots"] == []
assert boundsNear(vm["localBounds"], d["bounds"], 5e-4)

insp = res("t1_inspect.json")
assert insp["complete"] is True and insp["duplicate_ids"] == []
parts = {p["name"]: p for p in insp["parts"]}
assert set(parts) == {"BK_Geometry_vase", "BK_Geometry_vase_Root", "Geometry_Sentinel"}
vp = parts["BK_Geometry_vase"]
assert vp["id"] == "baku-kit/geometry/v1/object/vase" and vp["label"] == "Sample Vessel"
assert vp["parent"] == "baku-kit/geometry/v1/root/vase" and vp["evaluated"] is True
assert vp["triangles"] == 768 and boundsNear(vp["bounds"], d["bounds"], 5e-4)
for key in ("suspect_normals", "degenerate_faces", "non_manifold_edges"):
    assert vp["issues"][key]["count"] == 0, (key, vp["issues"][key])

prev = res("t1_preview.json")
assert prev["ok"] is True and prev["action"] == "preview" and prev["read_only"] is True and prev["changed"] is False
assert prev["target"] == {"id": "baku-kit/geometry/v1/object/vase", "label": "Sample Vessel", "name": "BK_Geometry_vase", "type": "MESH"}
assert prev["summary"]["vertices"] == {"selected": 386, "total": 386}
assert prev["summary"]["edges"] == {"selected": 832, "total": 832}
assert prev["summary"]["faces"] == {"selected": 448, "total": 448}
assert boundsNear(prev["summary"]["bounds"], d["bounds"], 5e-4)

move = res("t1_move.json")
assert move["ok"] is True and move["action"] == "transform" and move["changed"] is True
assert move["target"]["id"] == "baku-kit/geometry/v1/object/vase"
assert move["result"]["scope"] == "object" and move["result"]["moved_vertices"] == 386
moved = res("t1_moved.json")
mp = obj(moved, "BK_Geometry_vase")
mvm = mesh(moved, "BK_Geometry_vase")
assert mp["props"]["bk_id"] == "baku-kit/geometry/v1/object/vase"
assert vnear(mp["location"], [0.1, -0.05, 0.02], 1e-5)
assert mvm["vertices"] == vm["vertices"] and mvm["polygons"] == vm["polygons"] and mvm["edges"] == vm["edges"]
assert boundsNear(mvm["localBounds"], vm["localBounds"], 1e-6)
shifted = {
    "min": [vm["worldBounds"]["min"][i] + [0.1, -0.05, 0.02][i] for i in range(3)],
    "max": [vm["worldBounds"]["max"][i] + [0.1, -0.05, 0.02][i] for i in range(3)],
    "size": vm["worldBounds"]["size"],
}
assert boundsNear(mvm["worldBounds"], shifted, 5e-4)
assert obj(moved, "BK_Geometry_vase_Root") == root

collide = res("t1_collide.json")
assert collide["ok"] is False and collide["changed"] is False
assert collide["error"]["code"] == "COLLISION"
assert "refusing collision with existing Blender data" in collide["error"]["message"]
assert "BK_Geometry_vase" in collide["error"]["message"]
assert collide["error"]["hint"]
assert len(collide["error"]["details"]["problems"]) >= 1
assert res("t1_after_collide.json") == moved, "collision failure modified the scene"

foreign = res("t1_foreign_collide.json")
assert foreign["ok"] is False and foreign["changed"] is False and foreign["error"]["code"] == "COLLISION"
msg = foreign["error"]["message"]
assert "object 'BK_Geometry_vase'" in msg
assert "bk_id 'baku-kit/geometry/v1/root/vase'" in msg
assert "bk_id 'baku-kit/geometry/v1/mesh/vase'" in msg
assert res("t1_foreign_after.json") == res("t1_foreign_before.json"), "foreign collision failure modified the scene"
print("ok: vessel geometry, normals, metadata, edit.js preview/transform, collisions")
PY

# 2. Closed ring, hollow vessel, reversed-profile auto-orientation.
log "2. Closed ring, hollow vessel, reversed-profile auto-orientation"
reset "$S_MAIN"
RING='[[0.06,0.06],[0.09,0.06],[0.09,0.04],[0.06,0.04]]'
T2_RING=$(printf '{"op":"revolve","part":"ring","profile":%s,"closed":true,"segments":32}' "$RING")
run_geometry "$S_MAIN" "$T2_RING" "$WORK/t2_ring.json"
probe "$S_MAIN" "$WORK/t2_ring_scene.json"
run_script "$S_MAIN" "$INSPECT" '{}' "$WORK/t2_ring_inspect.json"

reset "$S_MAIN"
HOLLOW='[[0,0],[0.06,0],[0.09,0.15],[0.08,0.28],[0.073,0.28],[0.082,0.15],[0,0.012]]'
T2_HOLLOW=$(printf '{"op":"revolve","part":"hollow","profile":%s,"segments":48}' "$HOLLOW")
run_geometry "$S_MAIN" "$T2_HOLLOW" "$WORK/t2_hollow.json"
probe "$S_MAIN" "$WORK/t2_hollow_scene.json"
run_script "$S_MAIN" "$INSPECT" '{}' "$WORK/t2_hollow_inspect.json"

reset "$S_MAIN"
CYL_CCW='[[0,0],[0.05,0],[0.05,0.2],[0,0.2]]'
CYL_CW='[[0,0.2],[0.05,0.2],[0.05,0],[0,0]]'
T2_CYL_A=$(printf '{"op":"revolve","part":"cyl_a","profile":%s,"segments":24}' "$CYL_CCW")
T2_CYL_B=$(printf '{"op":"revolve","part":"cyl_b","profile":%s,"segments":24}' "$CYL_CW")
run_geometry "$S_MAIN" "$T2_CYL_A" "$WORK/t2_cyl_a.json"
run_geometry "$S_MAIN" "$T2_CYL_B" "$WORK/t2_cyl_b.json"
probe "$S_MAIN" "$WORK/t2_cyl_scene.json"
run_script "$S_MAIN" "$INSPECT" '{}' "$WORK/t2_cyl_inspect.json"

python3 - "$WORK" <<'PY'
import json, math, os, sys
w = sys.argv[1]
def load(n):
    with open(os.path.join(w, n)) as f: return json.load(f)
def res(n):
    d = load(n); assert "result" in d, (n, d); return d["result"]
def near(a, b, tol=1e-5):
    return abs(float(a) - float(b)) <= tol
def vnear(a, b, tol=1e-5):
    return len(a) == len(b) and all(near(x, y, tol) for x, y in zip(a, b))
def boundsNear(a, b, tol=5e-4):
    ok = vnear(a["min"], b["min"], tol) and vnear(a["max"], b["max"], tol)
    if "size" in a and "size" in b:
        ok = ok and vnear(a["size"], b["size"], tol)
    return ok
def mesh(d, name):
    return next(m for m in d["meshes"] if m["object"] == name)
def issuesZero(part):
    for key in ("suspect_normals", "degenerate_faces", "non_manifold_edges"):
        assert part["issues"][key]["count"] == 0, (part["name"], key, part["issues"][key])

ring = res("t2_ring.json")
assert ring["ok"] is True and ring["params"]["closed"] is True and ring["params"]["segments"] == 32
assert ring["params"]["profile"] == [[0.06,0.04],[0.09,0.04],[0.09,0.06],[0.06,0.06]], "clockwise input was not normalized"
rd = ring["derived"]
assert boundsNear(rd["bounds"], {"min": [-0.09,-0.09,0.04], "max": [0.09,0.09,0.06], "size": [0.18,0.18,0.02]}, 5e-4)
assert rd["vertices"] == 128 and rd["faces"] == 128 and rd["triangles"] == 256
assert near(rd["max_radius"], 0.09) and near(rd["height"], 0.02)
rm = mesh(res("t2_ring_scene.json"), "BK_Geometry_ring")
assert rm["vertices"] == 128 and rm["polygons"] == 128 and rm["triangles"] == 256 and rm["edges"] == 256
assert rm["badEdges"] == 0 and rm["finite"] is True
expected_ring = (32 / 2) * math.sin(2 * math.pi / 32) * (0.09**2 - 0.06**2) * 0.02
assert abs(rm["signedVolume"] - expected_ring) <= 1e-6 * expected_ring, (rm["signedVolume"], expected_ring)
ring_parts = {p["name"]: p for p in res("t2_ring_inspect.json")["parts"]}
issuesZero(ring_parts["BK_Geometry_ring"])

hollow = res("t2_hollow.json")
assert hollow["ok"] is True and hollow["params"]["closed"] is False
hd = hollow["derived"]
assert boundsNear(hd["bounds"], {"min": [-0.09,-0.09,0], "max": [0.09,0.09,0.28], "size": [0.18,0.18,0.28]}, 5e-4)
assert hd["vertices"] == 242 and hd["faces"] == 288 and hd["triangles"] == 480, hd
hm = mesh(res("t2_hollow_scene.json"), "BK_Geometry_hollow")
assert hm["badEdges"] == 0 and hm["finite"] is True and hm["signedVolume"] > 0
hollow_parts = {p["name"]: p for p in res("t2_hollow_inspect.json")["parts"]}
issuesZero(hollow_parts["BK_Geometry_hollow"])

a, b = res("t2_cyl_a.json"), res("t2_cyl_b.json")
assert a["ok"] is True and b["ok"] is True
assert a["params"]["profile"] == [[0,0],[0.05,0],[0.05,0.2],[0,0.2]]
assert b["params"]["profile"] == [[0,0],[0.05,0],[0.05,0.2],[0,0.2]]
assert a["params"]["part"] == "cyl_a" and b["params"]["part"] == "cyl_b"
assert a["params"]["label"] == "cyl_a" and b["params"]["label"] == "cyl_b"
scene = res("t2_cyl_scene.json")
assert scene["counts"] == {"objects": 4, "meshes": 2, "materials": 0, "collections": 2}
ma, mb = mesh(scene, "BK_Geometry_cyl_a"), mesh(scene, "BK_Geometry_cyl_b")
for m in (ma, mb):
    assert m["vertices"] == 50 and m["polygons"] == 72 and m["triangles"] == 96 and m["edges"] == 120
    assert m["badEdges"] == 0 and m["finite"] is True
    expected_cyl = (24 / 2) * math.sin(2 * math.pi / 24) * 0.05**2 * 0.2
    assert abs(m["signedVolume"] - expected_cyl) <= 1e-6 * expected_cyl, (m["name"], m["signedVolume"], expected_cyl)
    assert boundsNear(m["localBounds"], {"min": [-0.05,-0.05,0], "max": [0.05,0.05,0.2], "size": [0.1,0.1,0.2]}, 5e-4)
assert ma["signedVolume"] == mb["signedVolume"]
insp = res("t2_cyl_inspect.json")
assert insp["complete"] is True and insp["duplicate_ids"] == []
cp = {p["name"]: p for p in insp["parts"]}
assert cp["BK_Geometry_cyl_a"]["geometry"] == cp["BK_Geometry_cyl_b"]["geometry"], "reversed profile changed mesh geometry"
assert cp["BK_Geometry_cyl_a"]["id"] == "baku-kit/geometry/v1/object/cyl_a"
assert cp["BK_Geometry_cyl_b"]["id"] == "baku-kit/geometry/v1/object/cyl_b"
issuesZero(cp["BK_Geometry_cyl_a"])
issuesZero(cp["BK_Geometry_cyl_b"])
print("ok: closed ring, hollow vessel, reversed-profile auto-orientation and volumes")
PY

# 3. Invalid parameters return structured errors with no scene residue.
log "3. Validation failures leave the scene untouched"
reset "$S_MAIN"
add_cube "$S_MAIN" '{"name":"Validation_Sentinel","location":[1.5,0.25,0.1],"owner":"keep"}' "$WORK/t3_cube.json"
probe "$S_MAIN" "$WORK/t3_before.json"
CASE=0
while IFS='|' read -r code want params; do
  [[ -z "$code" ]] && continue
  CASE=$((CASE + 1))
  out="$WORK/t3_case_${CASE}.json"
  run_geometry "$S_MAIN" "$params" "$out"
  if ! jq -e --arg code "$code" --arg want "$want" '
    .ok == false and .changed == false and
    .error.code == $code and
    (.error.message | type == "string") and (.error.message | contains($want)) and
    (.error.hint | type == "string") and (.error.hint | length > 0)
  ' "$out.res" >/dev/null; then
    echo "FAIL: validation case $CASE expected $code / $want" >&2
    cat "$out.res" >&2
    exit 1
  fi
done <<'CASES'
INVALID_PARAMS|op is required|{}
INVALID_OPTION|op must be a string|{"op":7,"part":"x","profile":[[0,0],[0.05,0],[0,0.1]]}
INVALID_PARAMS|unknown parameter 'extra'|{"op":"revolve","part":"x","profile":[[0,0],[0.05,0],[0,0.1]],"extra":1}
UNSUPPORTED_OPERATION|unsupported op 'sweep'|{"op":"sweep","part":"x","profile":[[0,0],[0.05,0],[0,0.1]]}
INVALID_PARAMS|part is required|{"op":"revolve","profile":[[0,0],[0.05,0],[0,0.1]]}
INVALID_OPTION|part must match|{"op":"revolve","part":"bad part","profile":[[0,0],[0.05,0],[0,0.1]]}
INVALID_OPTION|label must be 1 to 120|{"op":"revolve","part":"x","label":"","profile":[[0,0],[0.05,0],[0,0.1]]}
INVALID_OPTION|label must be a string|{"op":"revolve","part":"x","label":5,"profile":[[0,0],[0.05,0],[0,0.1]]}
INVALID_OPTION|closed must be a boolean|{"op":"revolve","part":"x","closed":"yes","profile":[[0,0],[0.05,0],[0,0.1]]}
INVALID_OPTION|segments must be an integer from 3 to 256|{"op":"revolve","part":"x","segments":32.5,"profile":[[0,0],[0.05,0],[0,0.1]]}
INVALID_OPTION|segments must be between 3 and 256|{"op":"revolve","part":"x","segments":2,"profile":[[0,0],[0.05,0],[0,0.1]]}
INVALID_OPTION|segments must be between 3 and 256|{"op":"revolve","part":"x","segments":300,"profile":[[0,0],[0.05,0],[0,0.1]]}
INVALID_OPTION|location must be a finite [x,y,z]|{"op":"revolve","part":"x","location":[0,0],"profile":[[0,0],[0.05,0],[0,0.1]]}
INVALID_PARAMS|profile is required|{"op":"revolve","part":"x"}
INVALID_PROFILE|profile is required and must be an array|{"op":"revolve","part":"x","profile":"nope"}
INVALID_PROFILE|at least 2 points|{"op":"revolve","part":"x","profile":[[0,0]]}
INVALID_PROFILE|profile point 1 must be a finite [r,z] pair|{"op":"revolve","part":"x","profile":[[0,0],[0,"a"],[0,0.1]]}
INVALID_PROFILE|negative radius|{"op":"revolve","part":"x","profile":[[0,0],[-0.1,0.05],[0,0.1]]}
INVALID_PROFILE|must start and end on the axis|{"op":"revolve","part":"x","profile":[[0.01,0],[0.05,0.05],[0.01,0.1]]}
INVALID_PROFILE|open profile point 2 lies on the axis|{"op":"revolve","part":"x","profile":[[0,0],[0.05,0.05],[0,0.1],[0.05,0.15],[0,0.2]]}
INVALID_PROFILE|closed profile point 0 lies on the axis|{"op":"revolve","part":"x","closed":true,"profile":[[0,0.01],[0.05,0.01],[0.05,0.05]]}
INVALID_PROFILE|closed profile repeats its first point at the end|{"op":"revolve","part":"x","closed":true,"profile":[[0.06,0],[0.09,0],[0.09,0.05],[0.06,0]]}
INVALID_PROFILE|profile points 1 and 2 are duplicates|{"op":"revolve","part":"x","profile":[[0,0],[0.05,0],[0.05,0],[0.05,0.1],[0,0.1]]}
INVALID_PROFILE|profile segments 1 and 3 intersect|{"op":"revolve","part":"x","closed":true,"profile":[[0.05,0],[0.1,0],[0.05,0.1],[0.1,0.1]]}
INVALID_PROFILE|profile encloses zero area|{"op":"revolve","part":"x","profile":[[0,0],[0,0.1]]}
CASES
probe "$S_MAIN" "$WORK/t3_after.json"
python3 - "$WORK" "$CASE" <<'PY'
import json, os, sys
w = sys.argv[1]
count = int(sys.argv[2])
assert count == 25, count
def res(n):
    with open(os.path.join(w, n)) as f:
        d = json.load(f)
    assert "result" in d, (n, d)
    return d["result"]
before, after = res("t3_before.json"), res("t3_after.json")
assert before == after, "validation failures left scene residue"
assert before["counts"] == {"objects": 1, "meshes": 1, "materials": 0, "collections": 0}
assert before["objects"][0]["props"] == {"owner": "keep"}
print("ok: 25 invalid parameter cases rejected with structured errors and no residue")
PY

# 4. Metric scene, location, stable IDs across sizes, save/reopen.
log "4. Metric scene, location, stable IDs across sizes, save/reopen"
reset "$S_MAIN"
set_metric_cm "$S_MAIN"
add_cube "$S_MAIN" '{"name":"Metric_Sentinel","location":[1.25,-0.8,0.35],"owner":"keep"}' "$WORK/t4_cube.json"
probe "$S_MAIN" "$WORK/t4_before.json"
T4_A='{"op":"revolve","part":"beaker","label":"Beaker","profile":[[0,0],[0.04,0],[0.04,0.16],[0,0.16]],"segments":48,"location":[0.1,-0.2,0.05]}'
run_geometry "$S_MAIN" "$T4_A" "$WORK/t4_a.json"
probe "$S_MAIN" "$WORK/t4_a_scene.json"
run_script "$S_MAIN" "$INSPECT" '{}' "$WORK/t4_a_inspect.json"
"$BA" --runtime-dir "$RT" --session "$S_MAIN" session.save --path "$WORK/beaker-a.blend" > "$WORK/t4_save.json"
[[ -s "$WORK/beaker-a.blend" ]] || fail "session.save did not write beaker-a.blend"

reset "$S_MAIN"
set_metric_cm "$S_MAIN"
T4_B='{"op":"revolve","part":"beaker","label":"Beaker","profile":[[0,0],[0.05,0],[0.05,0.2],[0,0.2]],"segments":48}'
run_geometry "$S_MAIN" "$T4_B" "$WORK/t4_b.json"
probe "$S_MAIN" "$WORK/t4_b_scene.json"
run_script "$S_MAIN" "$INSPECT" '{}' "$WORK/t4_b_inspect.json"

BAKU_GPU=0 "$BA" --runtime-dir "$RT" --session "$S_REOPEN" session.open --path "$WORK/beaker-a.blend" > "$WORK/t4_open.json"
probe "$S_REOPEN" "$WORK/t4_reopen_scene.json"
run_script "$S_REOPEN" "$INSPECT" '{}' "$WORK/t4_reopen_inspect.json"

python3 - "$WORK" <<'PY'
import json, os, sys
w = sys.argv[1]
def load(n):
    with open(os.path.join(w, n)) as f: return json.load(f)
def res(n):
    d = load(n); assert "result" in d, (n, d); return d["result"]
def near(a, b, tol=1e-5):
    return abs(float(a) - float(b)) <= tol
def vnear(a, b, tol=1e-5):
    return len(a) == len(b) and all(near(x, y, tol) for x, y in zip(a, b))
def boundsNear(a, b, tol=5e-4):
    ok = vnear(a["min"], b["min"], tol) and vnear(a["max"], b["max"], tol)
    if "size" in a and "size" in b:
        ok = ok and vnear(a["size"], b["size"], tol)
    return ok
def obj(d, name):
    return next(o for o in d["objects"] if o["name"] == name)
def mesh(d, name):
    return next(m for m in d["meshes"] if m["object"] == name)
def same(a, b, tol=1e-4):
    if isinstance(a, bool) or isinstance(b, bool):
        return a is b
    if isinstance(a, (int, float)) and isinstance(b, (int, float)):
        return abs(float(a) - float(b)) <= tol * max(1.0, abs(float(a)), abs(float(b)))
    if isinstance(a, list) and isinstance(b, list):
        return len(a) == len(b) and all(same(x, y, tol) for x, y in zip(a, b))
    if isinstance(a, dict) and isinstance(b, dict):
        return set(a) == set(b) and all(same(a[k], b[k], tol) for k in a)
    return a == b
def issuesZero(part):
    for key in ("suspect_normals", "degenerate_faces", "non_manifold_edges"):
        assert part["issues"][key]["count"] == 0, (part["name"], key, part["issues"][key])

a, b = res("t4_a.json"), res("t4_b.json")
assert a["ok"] is True and b["ok"] is True
assert a["params"]["location"] == [0.1, -0.2, 0.05] and b["params"]["location"] == [0, 0, 0]
assert a["params"]["profile"] == [[0,0],[0.04,0],[0.04,0.16],[0,0.16]]
assert b["params"]["profile"] == [[0,0],[0.05,0],[0.05,0.2],[0,0.2]]
assert a["params"]["segments"] == 48 and b["params"]["segments"] == 48
assert boundsNear(a["derived"]["bounds"], {"min": [0.06,-0.24,0.05], "max": [0.14,-0.16,0.21], "size": [0.08,0.08,0.16]}, 5e-4), a["derived"]["bounds"]
assert boundsNear(b["derived"]["bounds"], {"min": [-0.05,-0.05,0], "max": [0.05,0.05,0.2], "size": [0.1,0.1,0.2]}, 5e-4), b["derived"]["bounds"]
for build in (a, b):
    d = build["derived"]
    assert d["vertices"] == 98 and d["faces"] == 144 and d["triangles"] == 192, d
assert near(a["derived"]["dimensions"][0] / b["derived"]["dimensions"][0], 0.8)
assert near(a["derived"]["dimensions"][2] / b["derived"]["dimensions"][2], 0.8)

expected_ids = sorted([
    "object:BK_Geometry_beaker:baku-kit/geometry/v1/object/beaker",
    "object:BK_Geometry_beaker_Root:baku-kit/geometry/v1/root/beaker",
    "mesh:BK_Geometry_beaker_Mesh:baku-kit/geometry/v1/mesh/beaker",
    "collection:BK_Geometry_beaker:baku-kit/geometry/v1/collection/beaker",
])
sa, sb = res("t4_a_scene.json"), res("t4_b_scene.json")
assert sa["ids"] == sb["ids"] == expected_ids
assert [o["name"] for o in a["objects"]] == [o["name"] for o in b["objects"]]
assert [o["bk_id"] for o in a["objects"]] == [o["bk_id"] for o in b["objects"]]
before = res("t4_before.json")
assert sa["unit"]["system"] == "METRIC" and near(sa["unit"]["scale_length"], 0.01, 1e-6)
assert sb["unit"]["system"] == "METRIC" and near(sb["unit"]["scale_length"], 0.01, 1e-6)
assert obj(sa, "Metric_Sentinel") == obj(before, "Metric_Sentinel")
assert mesh(sa, "Metric_Sentinel") == mesh(before, "Metric_Sentinel")
assert sa["counts"] == {"objects": 3, "meshes": 2, "materials": 0, "collections": 1}
assert sb["counts"] == {"objects": 2, "meshes": 1, "materials": 0, "collections": 1}
root = obj(sa, "BK_Geometry_beaker_Root")
part = obj(sa, "BK_Geometry_beaker")
assert vnear(root["scale"], [100, 100, 100], 1e-3), root["scale"]
assert vnear(part["location"], [0.1, -0.2, 0.05], 1e-5)
ma, mb = mesh(sa, "BK_Geometry_beaker"), mesh(sb, "BK_Geometry_beaker")
assert ma["vertices"] == 98 and ma["polygons"] == 144 and ma["triangles"] == 192 and ma["badEdges"] == 0
assert mb["vertices"] == 98 and mb["polygons"] == 144 and mb["triangles"] == 192 and mb["badEdges"] == 0
assert boundsNear(ma["localBounds"], {"min": [-0.04,-0.04,0], "max": [0.04,0.04,0.16], "size": [0.08,0.08,0.16]}, 5e-4)
assert boundsNear(ma["worldBounds"], a["derived"]["bounds"], 5e-4), ma["worldBounds"]
assert boundsNear(mb["localBounds"], {"min": [-0.05,-0.05,0], "max": [0.05,0.05,0.2], "size": [0.1,0.1,0.2]}, 5e-4)
assert ma["finite"] and mb["finite"] and ma["signedVolume"] > 0 and mb["signedVolume"] > 0
assert near(mb["signedVolume"] / ma["signedVolume"], (0.05**2 * 0.2) / (0.04**2 * 0.16), 1e-4)

ia, ib = res("t4_a_inspect.json"), res("t4_b_inspect.json")
for insp, build, size in ((ia, a, [0.08,0.08,0.16]), (ib, b, [0.1,0.1,0.2])):
    assert insp["complete"] is True and insp["duplicate_ids"] == []
    assert near(insp["scale"], 0.01, 1e-6)
    parts = {p["name"]: p for p in insp["parts"]}
    vp = parts["BK_Geometry_beaker"]
    assert vp["id"] == "baku-kit/geometry/v1/object/beaker" and vp["parent"] == "baku-kit/geometry/v1/root/beaker"
    assert vp["triangles"] == 192 and vp["evaluated"] is True
    assert boundsNear(vp["bounds"], build["derived"]["bounds"], 5e-4)
    assert vnear([vp["bounds"]["max"][i] - vp["bounds"]["min"][i] for i in range(3)], size, 5e-4)
    issuesZero(vp)

sr = res("t4_reopen_scene.json")
sa_scene = res("t4_a_scene.json")
assert same(sr, sa_scene, 1e-4), "reopened .blend changed geometry, metadata or placement"
ir = res("t4_reopen_inspect.json")
assert ir["complete"] is True and ir["duplicate_ids"] == []
ir_parts = {p["name"]: p for p in ir["parts"]}
ia_parts = {p["name"]: p for p in ia["parts"]}
assert set(ir_parts) == set(ia_parts)
for name in ia_parts:
    assert ir_parts[name]["id"] == ia_parts[name]["id"]
    if ia_parts[name]["type"] == "MESH":
        assert ir_parts[name]["geometry"] == ia_parts[name]["geometry"]
        assert boundsNear(ir_parts[name]["bounds"], ia_parts[name]["bounds"], 1e-6)
        issuesZero(ir_parts[name])
assert json.loads(obj(sr, "BK_Geometry_beaker_Root")["props"]["bk_params"]) == a["params"]
print("ok: metric scene, location, two sizes with stable IDs, save/reopen")
PY

log "all geometry prototype checks passed"
