#!/usr/bin/env bash
# Chair generator regression tests against Baku 0.7.5.
#
# Uses BK_BA when set, otherwise `ba` on PATH. See docs/runtime.md for the
# pinned runtime install. Preview renders are scratch work and are not part
# of this test.
#
# Environment:
#   BK_BA       path to the ba 0.7.5 executable
#   CHAIR_KEEP  set to 1 to keep the temporary output directory

set -euo pipefail

ROOT=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
CHAIR="$ROOT/scripts/chair.js"
log() { printf '== %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

[[ -f "$CHAIR" ]] || fail "missing $CHAIR"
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

WORK=$(mktemp -d "${TMPDIR:-/tmp}/baku-chair-test.XXXXXX")
export BAKU_RUNTIME_DIR="$WORK/runtime"
mkdir -p "$BAKU_RUNTIME_DIR"
S_MAIN="bkchair-main-$$"
S_REOPEN="bkchair-reopen-$$"
S_EDGE="bkchair-edge-$$"
S_VAR="bkchair-var-$$"
S_GLB="bkchair-glb-$$"
S_IMPORT="bkchair-import-$$"
S_METRIC="bkchair-metric-$$"
SESSIONS="$S_MAIN $S_REOPEN $S_EDGE $S_VAR $S_GLB $S_IMPORT $S_METRIC"
cleanup() {
  local s
  for s in $SESSIONS; do
    "$BA" --session "$s" session.shutdown >/dev/null 2>&1 || true
  done
  if [[ "${CHAIR_KEEP:-0}" == "1" ]]; then
    printf 'Kept test outputs: %s\n' "$WORK"
  else
    rm -rf "$WORK"
  fi
}
trap cleanup EXIT

cat > "$WORK/probe.js" <<'JS'
C.view_layer.update();
function items(coll) { const a = []; for (const x of coll.values()) a.push(x); return a; }
function byName(coll) { return items(coll).sort((a, b) => String(a.name) < String(b.name) ? -1 : (String(a.name) > String(b.name) ? 1 : 0)); }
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
function mat16(m) { const o = []; for (let r = 0; r < 4; r++) for (let c = 0; c < 4; c++) o.push(m[r][c]); return o; }
function vhash(me) {
  let h = 2166136261 >>> 0;
  for (const v of me.vertices.values()) for (const c of [v.co[0], v.co[1], v.co[2]]) {
    let q = Math.round(c * 1e6);
    if (q < 0) q += 4294967296;
    h ^= q & 65535; h = Math.imul(h, 16777619) >>> 0;
    h ^= Math.floor(q / 65536) & 65535; h = Math.imul(h, 16777619) >>> 0;
  }
  return (h >>> 0).toString(16);
}
const objects = byName(D.objects).map((ob) => {
  const row = { name: ob.name, type: ob.type, parent: ob.parent ? ob.parent.name : null, props: props(ob), matrix: mat16(ob.matrix_world) };
  if (ob.type === "MESH") {
    const me = ob.data;
    row.mesh = me.name;
    row.mesh_props = props(me);
    row.hash = vhash(me);
    row.vertices = me.vertices.length;
    row.triangles = me.loop_triangles.length;
    row.slots = items(me.materials).map((m) => m ? m.name : null);
    const min = [Infinity, Infinity, Infinity], max = [-Infinity, -Infinity, -Infinity];
    for (const v of me.vertices.values()) {
      const p = ob.matrix_world.matmul(v.co);
      for (let i = 0; i < 3; i++) { if (p[i] < min[i]) min[i] = p[i]; if (p[i] > max[i]) max[i] = p[i]; }
    }
    row.bounds = { min: min.map(Number), max: max.map(Number), size: [0, 1, 2].map((i) => Number(max[i] - min[i])) };
    const faces = {};
    for (const poly of me.polygons.values()) { const k = String(poly.material_index); faces[k] = (faces[k] || 0) + 1; }
    row.mat_faces = faces;
  } else if (ob.type === "EMPTY") {
    row.loc = [ob.matrix_world[0][3], ob.matrix_world[1][3], ob.matrix_world[2][3]];
    row.rot = Array.from(ob.rotation_euler);
  }
  return row;
});
const materials = byName(D.materials).map((m) => {
  let sheen = null;
  if (m.node_tree) {
    const bsdf = m.node_tree.nodes.get("Principled BSDF");
    if (bsdf) sheen = bsdf.inputs.get("Sheen Weight").default_value;
  }
  return { name: m.name, props: props(m), nodes: m.node_tree ? m.node_tree.nodes.length : 0, sheen };
});
const collections = byName(D.collections).map((c) => ({ name: c.name, props: props(c), objects: items(c.objects).map((o) => o.name).sort() }));
const bk_ids = [];
for (const pair of [["object", D.objects], ["mesh", D.meshes], ["material", D.materials], ["collection", D.collections]]) {
  for (const item of pair[1].values()) {
    const p = props(item);
    if (p.bk_id) bk_ids.push(pair[0] + ":" + item.name + ":" + p.bk_id);
  }
}
const unit = C.scene.unit_settings;
return {
  unit: { system: unit.system, scale_length: unit.scale_length },
  objects: objects, materials: materials, collections: collections, bk_ids: bk_ids,
  counts: { objects: D.objects.length, meshes: D.meshes.length, materials: D.materials.length }
};
JS

cat > "$WORK/cube.js" <<'JS'
const me = D.meshes.new(params.name + "Mesh");
me.from_pydata([[-0.1,-0.1,-0.1],[0.1,-0.1,-0.1],[0.1,0.1,-0.1],[-0.1,0.1,-0.1],[-0.1,-0.1,0.1],[0.1,-0.1,0.1],[0.1,0.1,0.1],[-0.1,0.1,0.1]], [], [[0,1,2,3],[4,7,6,5],[0,4,5,1],[1,5,6,2],[2,6,7,3],[3,7,4,0]]);
me.update();
if (params.mesh_bk_id) me["bk_id"] = params.mesh_bk_id;
const ob = D.objects.new(params.name, me);
C.scene.collection.objects.link(ob);
if (params.location) ob.location = params.location;
if (params.owner) ob["owner"] = params.owner;
if (params.bk_id) ob["bk_id"] = params.bk_id;
return ob.name;
JS

cat > "$WORK/export.js" <<'JS'
return await bpy.ops.export_scene.gltf({ filepath: params.path, export_format: "GLB", export_extras: true });
JS

reset() { "$BA" --session "$1" session.reset --json '{}' >/dev/null; }
build() { "$BA" --session "$1" script "$CHAIR" --params "$2" > "$3" 2>&1; }
probe() { "$BA" --session "$1" script "$WORK/probe.js" > "$2" 2>&1; }
add_cube() { "$BA" --session "$1" script "$WORK/cube.js" --params "$2" > /dev/null; }

log "Baku: $("$BA" --version)"

# 1. Default chair with unrelated sentinel: save, reopen, and collision refusal.
log "1. Default build, unrelated sentinel, reopen, collision refusal"
reset "$S_MAIN"
add_cube "$S_MAIN" '{"name":"Existing_Sentinel","location":[1.25,-0.8,0.35],"owner":"keep"}'
build "$S_MAIN" '{}' "$WORK/build_default.json"
probe "$S_MAIN" "$WORK/live.json"
"$BA" --session "$S_MAIN" session.save --json "{\"path\":\"$WORK/default.blend\"}" > "$WORK/save.json"
"$BA" --session "$S_REOPEN" session.open --json "{\"path\":\"$WORK/default.blend\"}" > /dev/null
probe "$S_REOPEN" "$WORK/reopened.json"
if build "$S_REOPEN" '{}' "$WORK/collide_reopen.json"; then fail "rebuild on same scene should refuse collision"; fi
probe "$S_REOPEN" "$WORK/after_collision.json"

python3 - "$WORK" <<'PY'
import json, math, os, sys
w = sys.argv[1]
def load(n):
    with open(os.path.join(w, n)) as f: return json.load(f)
def res(n):
    d = load(n); assert "result" in d, (n, d); return d["result"]
def err(n):
    d = load(n); assert "error" in d and d.get("ok") is False, (n, d); return d["error"]["message"]

b = res("build_default.json")
assert b["params"] == {"seat_width": 0.46, "seat_height": 0.46, "backrest_angle": 12, "leg_style": "splayed", "material": "wood"}
assert b["counts"] == {"objects": 12, "meshes": 10, "materials": 3}
assert [m["name"] for m in b["materials"]] == ["BK_Chair_Wood_Frame", "BK_Chair_Wood_Upholstery", "BK_Chair_Wood_Hardware"]
assert load("save.json").get("result", load("save.json")).get("bytes", 0) > 100000

live, reopened, after = res("live.json"), res("reopened.json"), res("after_collision.json")
assert live["counts"] == {"objects": 13, "meshes": 11, "materials": 3}
assert reopened["objects"] == live["objects"] and reopened["materials"] == live["materials"]
assert reopened["collections"] == live["collections"] and reopened["bk_ids"] == live["bk_ids"]
obs = {o["name"]: o for o in reopened["objects"]}
assert set(obs) == {"Existing_Sentinel", "BK_Chair_Root", "BK_Chair_Seat_Cushion", "BK_Chair_Seat_Apron",
    "BK_Chair_Backrest_Pivot", "BK_Chair_Backrest_Shell", "BK_Chair_Backrest_Frame", "BK_Chair_Leg_FL",
    "BK_Chair_Leg_FR", "BK_Chair_Leg_RL", "BK_Chair_Leg_RR", "BK_Chair_Stretcher_L", "BK_Chair_Stretcher_R"}
# Unrelated sentinel survives unchanged.
s = obs["Existing_Sentinel"]
assert s["props"] == {"owner": "keep"} and s["parent"] is None and s["mesh"] == "Existing_SentinelMesh"
assert abs(s["matrix"][3] - 1.25) < 1e-6 and abs(s["matrix"][7] + 0.8) < 1e-6 and abs(s["matrix"][11] - 0.35) < 1e-6
# Hierarchy, labels and unique stable IDs.
roles = {"BK_Chair_Root": "root", "BK_Chair_Backrest_Pivot": "backrest.pivot",
 "BK_Chair_Seat_Cushion": "seat.cushion", "BK_Chair_Seat_Apron": "seat.apron",
 "BK_Chair_Backrest_Shell": "backrest.shell", "BK_Chair_Backrest_Frame": "backrest.frame",
 "BK_Chair_Leg_FL": "leg.fl", "BK_Chair_Leg_FR": "leg.fr", "BK_Chair_Leg_RL": "leg.rl", "BK_Chair_Leg_RR": "leg.rr",
 "BK_Chair_Stretcher_L": "stretcher.l", "BK_Chair_Stretcher_R": "stretcher.r"}
assert obs["BK_Chair_Root"]["parent"] is None
assert obs["BK_Chair_Backrest_Pivot"]["parent"] == "BK_Chair_Root"
assert obs["BK_Chair_Backrest_Shell"]["parent"] == "BK_Chair_Backrest_Pivot"
assert obs["BK_Chair_Backrest_Frame"]["parent"] == "BK_Chair_Backrest_Pivot"
for n, role in roles.items():
    assert obs[n]["props"]["bk_role"] == role and obs[n]["props"].get("bk_id") and obs[n]["props"].get("bk_label"), n
    assert "label" not in obs[n]["props"], n
    if n not in ("BK_Chair_Root", "BK_Chair_Backrest_Pivot", "BK_Chair_Backrest_Shell", "BK_Chair_Backrest_Frame"):
        assert obs[n]["parent"] == "BK_Chair_Root", n
ids = [x.split(":")[-1] for x in reopened["bk_ids"]]
assert len(ids) == len(set(ids)) == 26 and all(i.startswith("baku-kit/chair/v1/") for i in ids)
colls = reopened["collections"]
assert [c["name"] for c in colls] == ["BK_Chair"] and len(colls[0]["objects"]) == 12
assert obs["BK_Chair_Root"]["props"]["bk_params"] == json.dumps({"seat_width":0.46,"seat_height":0.46,"backrest_angle":12,"leg_style":"splayed","material":"wood"}, separators=(",",":"))
root = obs["BK_Chair_Root"]["props"]
assert root["bk_units"] == "meters" and (root["bk_up_axis"], root["bk_width_axis"], root["bk_front_axis"]) == ("Z", "X", "-Y")
assert abs(root["bk_param_seat_width"] - 0.46) < 1e-6 and root["bk_param_material"] == "wood"
# Dimensions, orientation and material slots.
c = obs["BK_Chair_Seat_Cushion"]["bounds"]
assert abs(c["size"][0] - 0.46) < 2e-4 and abs(c["max"][2] - 0.46) < 2e-4 and abs(c["min"][2] - 0.39) < 2e-4
assert abs(obs["BK_Chair_Seat_Cushion"]["matrix"][3]) < 1e-6, "seat must be centered on X=0"
shell = obs["BK_Chair_Backrest_Shell"]["bounds"]
assert shell["min"][1] > 0.15 and shell["max"][1] > c["max"][1] and shell["max"][2] > 0.75
for n in ("BK_Chair_Leg_FL", "BK_Chair_Leg_FR", "BK_Chair_Leg_RL", "BK_Chair_Leg_RR"):
    assert abs(obs[n]["bounds"]["min"][2]) < 5e-4, (n, obs[n]["bounds"])
assert obs["BK_Chair_Leg_FL"]["bounds"]["max"][1] < 0 and obs["BK_Chair_Leg_RL"]["bounds"]["min"][1] > 0
assert abs(obs["BK_Chair_Backrest_Pivot"]["rot"][0] + math.radians(12)) < 1e-5
assert obs["BK_Chair_Seat_Cushion"]["slots"] == ["BK_Chair_Wood_Upholstery", "BK_Chair_Wood_Hardware"]
assert obs["BK_Chair_Seat_Apron"]["slots"] == ["BK_Chair_Wood_Frame"]
assert obs["BK_Chair_Leg_FL"]["slots"] == ["BK_Chair_Wood_Frame", "BK_Chair_Wood_Hardware"]
assert set(obs["BK_Chair_Seat_Cushion"]["mat_faces"]) == {"0", "1"}
assert obs["BK_Chair_Backrest_Shell"]["slots"] == ["BK_Chair_Wood_Upholstery", "BK_Chair_Wood_Hardware"]
assert all("bk_label" in m["props"] and "label" not in m["props"] for m in reopened["materials"])
assert "bk_label" in colls[0]["props"] and "label" not in colls[0]["props"]
assert all("bk_label" in o["mesh_props"] and "label" not in o["mesh_props"] for o in reopened["objects"] if o["type"] == "MESH" and o["name"].startswith("BK_Chair_"))
# Collision leaves the scene untouched.
msg = err("collide_reopen.json")
assert "refusing collision" in msg and "BK_Chair_Seat_Cushion" in msg, msg
assert after["objects"] == reopened["objects"] and after["collections"] == reopened["collections"] and after["bk_ids"] == reopened["bk_ids"]
print("ok: default build, hierarchy, IDs, slots, parameters, sentinel, reopen, collision")
PY

# 2. Validation and collision refusal.
log "2. Validation and collision refusal"
reset "$S_EDGE"
add_cube "$S_EDGE" '{"name":"Validation_Sentinel","owner":"keep"}'
probe "$S_EDGE" "$WORK/validation_before.json"
for case in \
  '{"seat_width":46}|metres' \
  '{"seat_height":0.2}|seat_height' \
  '{"backrest_angle":45}|backrest_angle' \
  '{"leg_style":"folding"}|leg_style' \
  '{"material":"plastic"}|material' \
  '{"unknown":1}|unknown parameter'; do
  params=${case%%|*}
  want=${case##*|}
  if build "$S_EDGE" "$params" "$WORK/invalid.json"; then fail "invalid params accepted: $params"; fi
  grep -q "$want" "$WORK/invalid.json" || fail "error for $params did not mention $want"
done
probe "$S_EDGE" "$WORK/validation_after.json"

reset "$S_EDGE"
add_cube "$S_EDGE" '{"name":"BK_Chair_Seat_Cushion","owner":"unrelated"}'
add_cube "$S_EDGE" '{"name":"Keep_Unrelated","location":[2,0,0],"owner":"unrelated"}'
if build "$S_EDGE" '{}' "$WORK/collide_name.json"; then fail "object name collision accepted"; fi
probe "$S_EDGE" "$WORK/collide_name_scene.json"

reset "$S_EDGE"
add_cube "$S_EDGE" '{"name":"Foreign_Object","owner":"foreign","bk_id":"baku-kit/chair/v1/object/leg.fl"}'
add_cube "$S_EDGE" '{"name":"Foreign_Mesh_Object","location":[1,0,0],"owner":"foreign","mesh_bk_id":"baku-kit/chair/v1/mesh/seat.cushion"}'
if build "$S_EDGE" '{}' "$WORK/collide_id.json"; then fail "bk_id collision accepted"; fi
probe "$S_EDGE" "$WORK/collide_id_scene.json"

python3 - "$WORK" <<'PY'
import json, os, sys
w = sys.argv[1]
def load(n):
    with open(os.path.join(w, n)) as f: return json.load(f)
def res(n):
    d = load(n); assert "result" in d, (n, d); return d["result"]
def err(n):
    d = load(n); assert d.get("ok") is False and "error" in d, (n, d); return d["error"]["message"]

a, b = res("validation_before.json"), res("validation_after.json")
assert a == b, "validation failures modified the scene"
assert a["counts"] == {"objects": 1, "meshes": 1, "materials": 0}
msg = err("collide_name.json")
assert "refusing collision" in msg and "object 'BK_Chair_Seat_Cushion'" in msg, msg
s = res("collide_name_scene.json")
assert s["counts"] == {"objects": 2, "meshes": 2, "materials": 0} and s["collections"] == []
assert {o["props"]["owner"] for o in s["objects"]} == {"unrelated"}
msg = err("collide_id.json")
assert "refusing collision" in msg and "baku-kit/chair/v1/object/leg.fl" in msg and "baku-kit/chair/v1/mesh/seat.cushion" in msg, msg
s = res("collide_id_scene.json")
assert s["counts"] == {"objects": 2, "meshes": 2, "materials": 0} and s["collections"] == []
assert {o["props"]["owner"] for o in s["objects"]} == {"foreign"}
print("ok: validation rejects bad params without edits; name and bk_id collisions refused")
PY

# 3. 40 cm and 50 cm seat widths.
log "3. 40 cm vs 50 cm widths"
reset "$S_VAR"
build "$S_VAR" '{"seat_width":0.40}' "$WORK/build_40.json"
probe "$S_VAR" "$WORK/width40.json"
reset "$S_VAR"
build "$S_VAR" '{"seat_width":0.50}' "$WORK/build_50.json"
probe "$S_VAR" "$WORK/width50.json"

python3 - "$WORK" <<'PY'
import json, os, sys
w = sys.argv[1]
def res(n):
    with open(os.path.join(w, n)) as f: d = json.load(f)
    assert "result" in d, (n, d); return d["result"]
p40, p50 = res("width40.json"), res("width50.json")
sets = []
for p, width in [(p40, 0.40), (p50, 0.50)]:
    obs = {o["name"]: o for o in p["objects"]}
    c = obs["BK_Chair_Seat_Cushion"]["bounds"]
    assert abs(c["size"][0] - width) < 2e-4 and abs(c["max"][2] - 0.46) < 2e-4
    assert abs(c["min"][0] + c["max"][0]) < 2e-4, "seat not centered on X=0"
    q = json.loads(obs["BK_Chair_Root"]["props"]["bk_params"])
    assert abs(q["seat_width"] - width) < 1e-9 and q["seat_height"] == 0.46
    xs = [o["bounds"]["min"][0] for o in p["objects"] if "bounds" in o] + [o["bounds"]["max"][0] for o in p["objects"] if "bounds" in o]
    assert abs((max(xs) - min(xs)) - width) < 2e-4
    assert abs(obs["BK_Chair_Backrest_Shell"]["bounds"]["size"][0] - width * 0.92) < 3e-4
    sets.append(sorted(x.split(":")[-1] for x in p["bk_ids"]))
assert sets[0] == sets[1], "bk_ids must stay stable across widths"
print("ok: 40 cm and 50 cm widths measure exactly, centered, with stable IDs")
PY

# 4. Backrest extremes: 0 and 30 degrees, legs unchanged, frame physically joined.
log "4. Backrest extremes 0 and 30 degrees"
for ang in 0 30; do
  reset "$S_VAR"
  build "$S_VAR" "{\"backrest_angle\":$ang}" "$WORK/build_${ang}.json"
  probe "$S_VAR" "$WORK/back_${ang}.json"
  "$BA" --session "$S_VAR" spatial.clearance --json '{"a":"BK_Chair_Backrest_Frame","b":"BK_Chair_Seat_Apron"}' > "$WORK/clear_apron_${ang}.json"
  "$BA" --session "$S_VAR" spatial.clearance --json '{"a":"BK_Chair_Backrest_Frame","b":"BK_Chair_Backrest_Shell"}' > "$WORK/clear_shell_${ang}.json"
done

python3 - "$WORK" <<'PY'
import json, math, os, sys
w = sys.argv[1]
def load(n):
    with open(os.path.join(w, n)) as f: return json.load(f)
def res(n):
    d = load(n)
    assert "result" in d, (n, d); return d["result"]
p0, p30 = res("back_0.json"), res("back_30.json")
o0, o30 = {o["name"]: o for o in p0["objects"]}, {o["name"]: o for o in p30["objects"]}
fixed = ["BK_Chair_Leg_FL", "BK_Chair_Leg_FR", "BK_Chair_Leg_RL", "BK_Chair_Leg_RR",
         "BK_Chair_Stretcher_L", "BK_Chair_Stretcher_R", "BK_Chair_Seat_Cushion", "BK_Chair_Seat_Apron"]
for n in fixed:
    for key in ("matrix", "hash", "bounds", "props"):
        assert o0[n][key] == o30[n][key], (n, key)
assert abs(o0["BK_Chair_Backrest_Pivot"]["rot"][0]) < 1e-6
assert abs(o30["BK_Chair_Backrest_Pivot"]["rot"][0] + math.radians(30)) < 1e-5
for n in ("BK_Chair_Backrest_Shell", "BK_Chair_Backrest_Frame"):
    assert o0[n]["matrix"] != o30[n]["matrix"]
s0, s30 = o0["BK_Chair_Backrest_Shell"]["bounds"], o30["BK_Chair_Backrest_Shell"]["bounds"]
assert s30["max"][1] > s0["max"][1] + 0.05 and s30["max"][2] < s0["max"][2] - 0.02
for f in ("clear_apron_0.json", "clear_shell_0.json", "clear_apron_30.json", "clear_shell_30.json"):
    c = load(f).get("result", load(f))
    assert c.get("state") == "INTERSECTING", (f, c)
print("ok: 0 to 30 degrees leaves legs/seat bit-identical; frame intersects apron and back at both extremes")
PY

# 5. Remaining material and leg presets.
log "5. Material and leg options"
reset "$S_VAR"
build "$S_VAR" '{"material":"metal","leg_style":"straight"}' "$WORK/build_metal.json"
probe "$S_VAR" "$WORK/scene_metal.json"
reset "$S_VAR"
build "$S_VAR" '{"material":"solid","leg_style":"sled"}' "$WORK/build_solid.json"
probe "$S_VAR" "$WORK/scene_solid.json"

python3 - "$WORK" <<'PY'
import json, os, sys
w = sys.argv[1]
def res(n):
    with open(os.path.join(w, n)) as f: d = json.load(f)
    assert "result" in d, (n, d); return d["result"]
for mat, leg, count, mesh_count in [("metal", "straight", 12, 10), ("solid", "sled", 10, 8)]:
    p = res("scene_%s.json" % mat)
    b = res("build_%s.json" % mat)
    assert b["params"]["material"] == mat and b["params"]["leg_style"] == leg
    prefix = "BK_Chair_%s_" % mat.capitalize()
    assert [m["name"] for m in b["materials"]] == [prefix + "Frame", prefix + "Upholstery", prefix + "Hardware"]
    assert p["counts"] == {"objects": count, "meshes": mesh_count, "materials": 3}
    obs = {o["name"]: o for o in p["objects"]}
    if leg == "sled":
        leg_names = {"BK_Chair_Leg_Rail_L", "BK_Chair_Leg_Rail_R", "BK_Chair_Leg_Crossbar_F", "BK_Chair_Leg_Crossbar_R"}
        assert obs["BK_Chair_Seat_Apron"]["slots"] == [prefix + "Frame"]
    else:
        leg_names = {"BK_Chair_Leg_FL", "BK_Chair_Leg_FR", "BK_Chair_Leg_RL", "BK_Chair_Leg_RR", "BK_Chair_Stretcher_L", "BK_Chair_Stretcher_R"}
        assert obs["BK_Chair_Leg_FL"]["slots"] == [prefix + "Frame", prefix + "Hardware"]
    assert leg_names <= set(obs)
    assert obs["BK_Chair_Seat_Cushion"]["slots"] == [prefix + "Upholstery", prefix + "Hardware"]
    c = obs["BK_Chair_Seat_Cushion"]["bounds"]
    assert abs(c["size"][0] - 0.46) < 2e-4 and abs(c["max"][2] - 0.46) < 2e-4
    ids = [x.split(":")[-1] for x in p["bk_ids"]]
    assert len(ids) == len(set(ids)) == count + mesh_count + 3 + 1
    for n in leg_names:
        assert "bounds" in obs[n]
print("ok: metal/straight and solid/sled presets build with expected parts, slots and IDs")
PY

# 6. Native glTF export with export_extras and round trip.
log "6. Native GLB export with export_extras and round trip"
reset "$S_GLB"
build "$S_GLB" '{}' "$WORK/build_glb.json"
probe "$S_GLB" "$WORK/glb_source.json"
"$BA" --session "$S_GLB" script "$WORK/export.js" --params "{\"path\":\"$WORK/chair.glb\"}" > "$WORK/export.json"
reset "$S_IMPORT"
"$BA" --session "$S_IMPORT" asset.import --json "{\"path\":\"$WORK/chair.glb\"}" > "$WORK/import.json"
probe "$S_IMPORT" "$WORK/glb_import.json"

python3 - "$WORK" <<'PY'
import json, os, struct, sys
w = sys.argv[1]
def load(n):
    with open(os.path.join(w, n)) as f: return json.load(f)
def res(n):
    d = load(n); assert "result" in d, (n, d); return d["result"]
def same(a, b, tol=5e-4):
    if isinstance(a, (int, float)) and isinstance(b, (int, float)):
        return abs(float(a) - float(b)) <= tol * max(1.0, abs(float(a)))
    if isinstance(a, list) and isinstance(b, list):
        return len(a) == len(b) and all(same(x, y, tol) for x, y in zip(a, b))
    if isinstance(a, dict) and isinstance(b, dict):
        return set(a) == set(b) and all(same(a[k], b[k], tol) for k in a)
    return a == b

assert res("export.json") == ["FINISHED"]
with open(os.path.join(w, "chair.glb"), "rb") as f: blob = f.read()
magic, ver, size = struct.unpack("<4sII", blob[:12])
assert magic == b"glTF" and ver == 2 and size == len(blob)
clen, ctype = struct.unpack("<I4s", blob[12:20])
assert ctype == b"JSON"
gltf = json.loads(blob[20:20 + clen])
nodes = {n["name"]: n for n in gltf["nodes"]}
assert len(nodes) == 12 and len(gltf["meshes"]) == 10 and len(gltf["materials"]) == 3
assert all(n.get("extras", {}).get("bk_id") and n.get("extras", {}).get("bk_label") and "label" not in n.get("extras", {}) for n in gltf["nodes"])
idx = lambda name: next(i for i, n in enumerate(gltf["nodes"]) if n.get("name") == name)
assert idx("BK_Chair_Backrest_Pivot") in nodes["BK_Chair_Root"]["children"]
assert idx("BK_Chair_Backrest_Shell") in nodes["BK_Chair_Backrest_Pivot"]["children"]
assert idx("BK_Chair_Backrest_Frame") in nodes["BK_Chair_Backrest_Pivot"]["children"]
assert json.loads(nodes["BK_Chair_Root"]["extras"]["bk_params"])["seat_width"] == 0.46
assert all("bk_id" in m.get("extras", {}) and "bk_label" in m.get("extras", {}) and "label" not in m.get("extras", {}) for m in gltf["materials"])

src, imp = res("glb_source.json"), res("glb_import.json")
s, i = {o["name"]: o for o in src["objects"]}, {o["name"]: o for o in imp["objects"]}
assert set(s) == set(i) and imp["counts"] == src["counts"] == {"objects": 12, "meshes": 10, "materials": 3}
assert sum(o["triangles"] for o in src["objects"] if o["type"] == "MESH") == sum(o["triangles"] for o in imp["objects"] if o["type"] == "MESH")
for name in s:
    a, b = s[name], i[name]
    assert a["type"] == b["type"] and a["parent"] == b["parent"], name
    assert same(a["matrix"], b["matrix"]), (name, "matrix")
    for key, val in a["props"].items():
        assert key in b["props"] and same(val, b["props"][key]), (name, key)
    if a["type"] == "MESH":
        assert same(a["bounds"], b["bounds"]), (name, "bounds")
        assert a["slots"] == b["slots"], (name, "slots")
        assert set(a["mat_faces"]) == set(b["mat_faces"]), name
        assert a["mesh_props"] == b["mesh_props"], name

mats_s = {m["name"]: m for m in src["materials"]}
mats_i = {m["name"]: m for m in imp["materials"]}
losses = []
if not imp["collections"]: losses.append("collection membership is not restored")
if all(not m["props"] for m in mats_i.values()): losses.append("material custom properties are in GLB extras but not restored on import")
if any(mats_i[n]["nodes"] < mats_s[n]["nodes"] for n in mats_s): losses.append("procedural shader graphs/bump are not exported (materials reduce to Principled + Output)")
if abs(mats_i["BK_Chair_Wood_Upholstery"]["sheen"] - mats_s["BK_Chair_Wood_Upholstery"]["sheen"]) > 1e-3: losses.append("sheen weight is approximated via KHR_materials_sheen")
if any(s[n]["vertices"] != i[n]["vertices"] for n in s if s[n]["type"] == "MESH"): losses.append("triangulation/seam splitting changes vertex counts")
print("ok: GLB exports extras and restores hierarchy, params, slots, bounds and triangles")
print("GLB losses: " + "; ".join(losses))
PY

# 7. Actual scripts/inspect.js integration in a metric scene (scale_length = 0.01).
log "7. Inspector integration in metric scene (scale_length=0.01)"
reset "$S_METRIC"
"$BA" --session "$S_METRIC" script --json '{"code":"C.scene.unit_settings.system=\"METRIC\"; C.scene.unit_settings.scale_length=0.01; return true;"}' > /dev/null
add_cube "$S_METRIC" '{"name":"Metric_Sentinel","location":[1.25,-0.8,0.35],"owner":"keep"}'
probe "$S_METRIC" "$WORK/metric_before.json"
build "$S_METRIC" '{"seat_width":0.40}' "$WORK/metric_build.json"
probe "$S_METRIC" "$WORK/metric_after.json"
"$BA" --session "$S_METRIC" script "$ROOT/scripts/inspect.js" > "$WORK/metric_inspect.json"
probe "$S_METRIC" "$WORK/metric_after_inspect.json"

python3 - "$WORK" <<'PY'
import json, os, sys
w = sys.argv[1]
def load(n):
    with open(os.path.join(w, n)) as f: return json.load(f)
def res(n):
    d = load(n); assert "result" in d, (n, d); return d["result"]

build = res("metric_build.json")
assert abs(build["params"]["seat_width"] - 0.40) < 1e-9 and build["params"]["seat_height"] == 0.46
before, after, after_inspect = res("metric_before.json"), res("metric_after.json"), res("metric_after_inspect.json")
assert before["unit"]["system"] == "METRIC" and abs(before["unit"]["scale_length"] - 0.01) < 1e-9
assert after["unit"] == before["unit"] and after_inspect["unit"] == before["unit"], "generator/inspector changed scene units"
sb = {o["name"]: o for o in before["objects"]}["Metric_Sentinel"]
sa = {o["name"]: o for o in after["objects"]}["Metric_Sentinel"]
sai = {o["name"]: o for o in after_inspect["objects"]}["Metric_Sentinel"]
assert sb == sa == sai, "unrelated sentinel changed"
assert after["objects"] == after_inspect["objects"], "inspector mutated the scene"
root = {o["name"]: o for o in after["objects"]}["BK_Chair_Root"]
assert abs(root["props"]["bk_param_seat_width"] - 0.40) < 1e-6
assert abs(json.loads(root["props"]["bk_params"])["seat_width"] - 0.40) < 1e-6

raw = load("metric_inspect.json")
assert raw.get("truncated") is False, raw
insp = raw["result"]
assert abs(insp["scale"] - 0.01) < 1e-6 and insp["complete"] is True
assert insp["duplicate_ids"] == []
parts = {p["name"]: p for p in insp["parts"]}
assert len(parts) == 13, len(parts)
cushion = parts["BK_Chair_Seat_Cushion"]
assert cushion["id"] == "baku-kit/chair/v1/object/seat.cushion"
assert cushion["label"] == "Seat Cushion", cushion["label"]
assert cushion["parent"] == "baku-kit/chair/v1/object/root"
c = cushion["bounds"]
assert abs((c["max"][0] - c["min"][0]) - 0.40) < 1e-5, c
assert abs(c["max"][0] + c["min"][0]) < 1e-5, c
assert abs(c["max"][2] - 0.46) < 1e-5, c
assert abs(c["min"][2] - 0.39) < 1e-5, c
shell = parts["BK_Chair_Backrest_Shell"]
assert shell["label"] == "Backrest Shell" and shell["parent"] == "baku-kit/chair/v1/object/backrest.pivot"
assert parts["BK_Chair_Root"]["label"] == "Baku Chair"
assert parts["BK_Chair_Backrest_Pivot"]["label"] == "Backrest Hinge"
assert parts["Metric_Sentinel"]["label"] == "Metric_Sentinel"
for name, part in parts.items():
    if name == "Metric_Sentinel":
        continue
    assert part["evaluated"] is True, name
    if part["type"] == "MESH":
        for issue in ("suspect_normals", "degenerate_faces", "non_manifold_edges"):
            assert part["issues"][issue]["count"] == 0, (name, issue, part["issues"][issue])
print("ok: actual inspector reads bk_label and reports 0.40 m width, 0.46 m seat height at scale_length=0.01 without mutation")
PY

log "PASS: chair generator tests passed"
