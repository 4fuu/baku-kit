#!/usr/bin/env bash
# Backrest angle edit regression tests against Baku 0.7.5.
#
# Uses BK_BA when set, otherwise `ba` on PATH. See docs/runtime.md for the
# pinned runtime install.
#
# Environment:
#   BK_BA          path to the ba 0.7.5 executable
#   BACKREST_KEEP  set to 1 to keep the temporary output directory

set -euo pipefail

ROOT=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
BACKREST="$ROOT/scripts/backrest.js"
CHAIR="$ROOT/scripts/chair.js"
log() { printf '== %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

[[ -f "$BACKREST" ]] || fail "missing $BACKREST"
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

WORK=$(mktemp -d "${TMPDIR:-/tmp}/baku-backrest-test.XXXXXX")
export BAKU_RUNTIME_DIR="$WORK/runtime"
export BAKU_GPU=0
mkdir -p "$BAKU_RUNTIME_DIR" "$WORK/fixtures"
S_MAIN="bkback-main-$$"
S_BASE="bkback-base-$$"
S_S0="bkback-s0-$$"
S_S30="bkback-s30-$$"
S_R0="bkback-r0-$$"
S_R0B="bkback-r0b-$$"
S_R30="bkback-r30-$$"
S_ERR="bkback-err-$$"
SESSIONS="$S_MAIN $S_BASE $S_S0 $S_S30 $S_R0 $S_R0B $S_R30 $S_ERR"
cleanup() {
  local s
  for s in $SESSIONS; do
    "$BA" --session "$s" session.shutdown >/dev/null 2>&1 || true
  done
  if [[ "${BACKREST_KEEP:-0}" == "1" ]]; then
    printf 'Kept test outputs: %s\n' "$WORK"
  else
    rm -rf "$WORK"
  fi
}
trap cleanup EXIT

reset() { "$BA" --session "$1" session.reset --json '{}' >/dev/null; }
open_file() { "$BA" --session "$1" session.open --path "$2" >/dev/null; }
save_file() { "$BA" --session "$1" session.save --path "$2" >/dev/null; }
probe() { "$BA" --session "$1" script "$WORK/probe.js" > "$2" 2>&1; }
edit_backrest() { "$BA" --session "$1" script "$BACKREST" --params "$2" > "$3" 2>&1; }
open_copy() {
  local session=$1 name=$2
  cp "$WORK/fixtures/baseline.blend" "$WORK/$name.blend"
  open_file "$session" "$WORK/$name.blend"
}
expect_backrest_error() {
  local session=$1 name=$2 params=$3 needle=$4
  if edit_backrest "$session" "$params" "$WORK/err_$name.json"; then
    fail "backrest edit accepted invalid case: $name"
  fi
  grep -q -- "$needle" "$WORK/err_$name.json" ||
    fail "error for $name did not mention '$needle': $(cat "$WORK/err_$name.json")"
}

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
    row.polygons = me.polygons.length;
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
    row.rot = Array.from(ob.rotation_euler);
    row.rot_mode = ob.rotation_mode;
    row.scale = Array.from(ob.scale);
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
bk_ids.sort();
const unit = C.scene.unit_settings;
return {
  unit: { system: unit.system, scale_length: unit.scale_length },
  objects: objects, materials: materials, collections: collections, bk_ids: bk_ids,
  counts: { objects: D.objects.length, meshes: D.meshes.length, materials: D.materials.length }
};
JS

cat > "$WORK/sentinel.js" <<'JS'
const me = D.meshes.new("Unrelated_Sentinel_Mesh");
me.from_pydata(
  [[-0.075,-0.06,-0.05],[0.075,-0.06,-0.05],[0.075,0.06,-0.05],[-0.075,0.06,-0.05],
   [-0.075,-0.06,0.05],[0.075,-0.06,0.05],[0.075,0.06,0.05],[-0.075,0.06,0.05]],
  [],
  [[0,1,2,3],[4,7,6,5],[0,4,5,1],[1,5,6,2],[2,6,7,3],[3,7,4,0]]
);
me.update();
me["bk_id"] = "fixture/sentinel/mesh";
me["bk_label"] = "Sentinel Mesh";
const mat = D.materials.new("Unrelated_Sentinel_Material");
mat.use_nodes = true;
mat["bk_id"] = "fixture/sentinel/material";
mat["bk_label"] = "Sentinel Material";
mat["fixture_note"] = "keep-sentinel-material";
me.materials.append(mat);
const ob = D.objects.new("Unrelated_Sentinel", me);
C.scene.collection.objects.link(ob);
ob.location = [1.25, -0.8, 0.35];
ob.rotation_euler = [0.2, -0.15, 0.35];
ob["bk_id"] = "fixture/sentinel/object";
ob["bk_label"] = "Unrelated Sentinel";
ob["owner"] = "keep";
ob["revision"] = 7;
C.view_layer.update();
return ob.name;
JS

cat > "$WORK/freeform.js" <<'JS'
const root = D.objects.get("BK_Chair_Root");
root.name = "Custom_Root_Renamed";
root["fixture_root_note"] = "retain-root-metadata";
const hinge = D.objects.get("BK_Chair_Backrest_Pivot");
hinge.name = "Custom_Hinge_Renamed";
hinge["fixture_hinge_note"] = "retain-hinge-metadata";
const leg = D.objects.get("BK_Chair_Leg_FL");
leg.name = "Custom_Leg_Renamed";
const me = leg.data;
me.name = "Custom_Leg_Mesh";
const n = me.vertices.length;
for (let i = 0; i < n; i++) {
  if (i % 13 === 0) {
    const v = me.vertices[i];
    v.co[0] = v.co[0] + 0.007 + (i / n) * 0.005;
    v.co[1] = v.co[1] - 0.006 - (i % 5) * 0.001;
    v.co[2] = v.co[2] + 0.004 * ((i % 3) - 1);
  }
}
me.update();
const accent = D.materials.new("Custom_Leg_Accent");
accent.use_nodes = true;
accent["bk_id"] = "fixture/leg/accent";
accent["bk_label"] = "Renamed Leg Accent";
accent["fixture_note"] = "keep-accent";
me.materials.append(accent);
const pcount = me.polygons.length;
for (const pi of [0, Math.floor(pcount / 3), pcount - 1]) me.polygons[pi].material_index = 2;
const loc = Array.from(leg.location);
leg.location = [loc[0] + 0.003, loc[1] - 0.005, loc[2] + 0.002];
leg.rotation_euler = [0.0, 0.0, 0.11];
C.view_layer.update();
return { leg: leg.name, mesh: me.name, vertices: n, polygons: pcount };
JS

cat > "$WORK/further_edit.js" <<'JS'
const leg = D.objects.get("BK_Chair_Leg_FR");
const me = leg.data;
const n = me.vertices.length;
for (let i = 0; i < n; i += 11) {
  const v = me.vertices[i];
  v.co[0] = v.co[0] - 0.004;
  v.co[1] = v.co[1] + 0.005;
  v.co[2] = v.co[2] + 0.002 * ((i % 4) - 1.5);
}
me.update();
const loc = Array.from(leg.location);
leg.location = [loc[0] + 0.002, loc[1] + 0.003, loc[2] - 0.001];
leg.rotation_euler = [0.03, -0.02, 0.05];
C.view_layer.update();
return { leg: leg.name, vertices: n };
JS

cat > "$WORK/mutate.js" <<'JS'
const op = params.op;
const root = D.objects.get("Custom_Root_Renamed");
const hinge = D.objects.get("Custom_Hinge_Renamed");
const shell = D.objects.get("BK_Chair_Backrest_Shell");
const frame = D.objects.get("BK_Chair_Backrest_Frame");
const sentinel = D.objects.get("Unrelated_Sentinel");
if (op === "missing_hinge") hinge["bk_id"] = "fixture/missing/hinge";
else if (op === "missing_root") root["bk_id"] = "fixture/missing/root";
else if (op === "missing_shell") shell["bk_id"] = "fixture/missing/shell";
else if (op === "missing_frame") frame["bk_id"] = "fixture/missing/frame";
else if (op === "ambiguous_hinge") {
  const extra = D.objects.new("Ambiguous_Hinge_Extra", null);
  C.scene.collection.objects.link(extra);
  extra["bk_id"] = "baku-kit/chair/v1/object/backrest.pivot";
} else if (op === "ambiguous_root") {
  const extra = D.objects.new("Ambiguous_Root_Extra", null);
  C.scene.collection.objects.link(extra);
  extra["bk_id"] = "baku-kit/chair/v1/object/root";
} else if (op === "ambiguous_mesh_id") {
  D.meshes.get("BK_Chair_Backrest_Shell_Mesh")["bk_id"] = "baku-kit/chair/v1/object/root";
} else if (op === "broken_object_reference") {
  root["bk_id"] = "fixture/moved/root";
  D.meshes.get("Unrelated_Sentinel_Mesh")["bk_id"] = "baku-kit/chair/v1/object/root";
} else if (op === "wrong_hierarchy") hinge.parent = sentinel;
else if (op === "wrong_root_parent") root.parent = sentinel;
else if (op === "wrong_shell_parent") shell.parent = root;
else if (op === "bad_hinge_mode") hinge.rotation_mode = "QUATERNION";
else if (op === "broken_generator") root["bk_generator"] = "fixture/generator";
else if (op === "broken_json") root["bk_params"] = "{not json";
else if (op === "missing_param") {
  const q = JSON.parse(root["bk_params"]);
  delete q.backrest_angle;
  root["bk_params"] = JSON.stringify(q);
} else if (op === "extra_param") {
  const q = JSON.parse(root["bk_params"]);
  q.unexpected = 1;
  root["bk_params"] = JSON.stringify(q);
} else if (op === "mismatch_angle") root["bk_param_backrest_angle"] = 13;
else if (op === "mismatch_width") root["bk_param_seat_width"] = 0.99;
else if (op === "missing_hinge_role") delete hinge["bk_role"];
else if (op === "missing_shell_role") delete shell["bk_role"];
else if (op === "missing_root_label") delete root["bk_label"];
else throw new Error("unknown mutate op " + op);
return op;
JS

cat > "$WORK/checks.py" <<'PY'
import json, math, os, sys

w = sys.argv[1]
phase = sys.argv[2]
ROOT = "Custom_Root_Renamed"
HINGE = "Custom_Hinge_Renamed"
SHELL = "BK_Chair_Backrest_Shell"
FRAME = "BK_Chair_Backrest_Frame"
LEG = "Custom_Leg_Renamed"
SENTINEL = "Unrelated_Sentinel"
BACKREST_SET = {ROOT, HINGE, SHELL, FRAME}


def load(name):
    with open(os.path.join(w, name), encoding="utf-8") as f:
        return json.load(f)


def res(name):
    d = load(name)
    assert "result" in d and d.get("ok") is not False, (name, d)
    return d["result"]


def err(name):
    d = load(name)
    assert d.get("ok") is False and "error" in d and "message" in d["error"], (name, d)
    return d["error"]["message"]


def objs(probe):
    return {o["name"]: o for o in probe["objects"]}


def mats(probe):
    return {m["name"]: m for m in probe["materials"]}


def near(a, b, tol=1e-6):
    return abs(a - b) <= tol * max(1.0, abs(a), abs(b))


def vnear(a, b, tol=1e-5):
    return len(a) == len(b) and all(near(x, y, tol) for x, y in zip(a, b))


def check_result(result, angle, previous):
    assert result["ok"] is True, result
    assert result["generator"] == "baku-kit/chair" and result["operation"] == "backrest_angle", result
    assert result["root"] == ROOT and result["root_bk_id"] == "baku-kit/chair/v1/object/root", result
    assert result["hinge"] == HINGE and result["hinge_bk_id"] == "baku-kit/chair/v1/object/backrest.pivot", result
    assert result["previous_backrest_angle"] == previous, result
    assert result["backrest_angle"] == angle, result
    assert vnear(result["rotation_euler"], [-math.radians(angle), 0, 0], 1e-9), result
    assert result["params"]["backrest_angle"] == angle, result


def check_edit(base, before, after, angle, previous, result=None, further_objects=()):
    if result is not None:
        check_result(result, angle, previous)
    bo, ao = objs(before), objs(after)
    base_objects = objs(base)
    assert set(ao) == set(bo) == set(base_objects), "object set changed"
    assert after["counts"] == before["counts"]
    assert after["unit"] == before["unit"]
    assert after["bk_ids"] == before["bk_ids"] == base["bk_ids"], "bk_ids changed"
    assert len(after["bk_ids"]) == len(set(after["bk_ids"])) == 30, "bk_ids not unique"
    assert after["materials"] == before["materials"] == base["materials"], "materials changed"
    assert after["collections"] == before["collections"] == base["collections"], "collections changed"

    further = set(further_objects)
    for name in base_objects:
        if name in BACKREST_SET or name in further:
            continue
        assert ao[name] == bo[name] == base_objects[name], ("non-backrest object changed", name)
    for name in further:
        assert ao[name] == bo[name], ("further edit lost", name)
        assert ao[name] != base_objects[name], ("further edit not present", name)

    # Root keeps identity, transform and all non-angle metadata.
    br, ar = bo[ROOT], ao[ROOT]
    for key in br:
        if key == "props":
            continue
        assert ar[key] == br[key], ("root field changed", key)
    bp, ap = br["props"], ar["props"]
    base_root_props = base_objects[ROOT]["props"]
    assert set(ap) == set(bp) == set(base_root_props), "root metadata keys changed"
    for key in base_root_props:
        if key in ("bk_params", "bk_param_backrest_angle"):
            continue
        assert ap[key] == bp[key] == base_root_props[key], ("root metadata changed", key)
    expected_params = dict(json.loads(bp["bk_params"]))
    expected_params["backrest_angle"] = angle
    assert json.loads(ap["bk_params"]) == expected_params, "bk_params not updated"
    assert ap["bk_params"] == json.dumps(expected_params, separators=(",", ":")), \
        "bk_params formatting or key order changed"
    assert ap["bk_param_backrest_angle"] == angle, "bk_param_backrest_angle not updated"
    base_params = json.loads(base_root_props["bk_params"])
    assert {k: v for k, v in expected_params.items() if k != "backrest_angle"} == \
        {k: v for k, v in base_params.items() if k != "backrest_angle"}, "other params changed"

    # Hinge metadata and parent stay intact; only its rotation is set absolutely.
    bh, ah = bo[HINGE], ao[HINGE]
    assert ah["name"] == bh["name"] == base_objects[HINGE]["name"] == HINGE
    assert ah["type"] == "EMPTY" and ah["parent"] == bh["parent"] == ROOT
    assert ah["props"] == bh["props"] == base_objects[HINGE]["props"], "hinge metadata changed"
    assert ah["rot_mode"] == "XYZ", ah["rot_mode"]
    assert vnear(ah["rot"], [-math.radians(angle), 0, 0], 1e-5), ("hinge rotation", ah["rot"])
    tx, ty, tz = bh["matrix"][3], bh["matrix"][7], bh["matrix"][11]
    theta = -math.radians(angle)
    c, s = math.cos(theta), math.sin(theta)
    expected_matrix = [1, 0, 0, tx, 0, c, -s, ty, 0, s, c, tz, 0, 0, 0, 1]
    assert vnear(ah["matrix"], expected_matrix, 2e-5), ("hinge world matrix", ah["matrix"])

    # Backrest children keep local geometry, metadata and slots; world placement follows the hinge.
    for name in (SHELL, FRAME):
        b_child, a_child = bo[name], ao[name]
        assert a_child["parent"] == b_child["parent"] == HINGE
        for key in b_child:
            if key in ("matrix", "bounds"):
                continue
            assert a_child[key] == b_child[key] == base_objects[name][key], (name, "changed", key)
        assert vnear(a_child["matrix"], expected_matrix, 2e-5), (name, "world matrix", a_child["matrix"])
        if angle != previous:
            assert a_child["matrix"] != b_child["matrix"], (name, "matrix did not change")
            assert a_child["bounds"] != b_child["bounds"], (name, "bounds did not change")
    return ao


def baseline():
    build = res("build.json")
    freeform = res("freeform.json")
    pre = res("pre_freeform.json")
    base = res("baseline_live.json")
    saved = res("baseline_saved.json")
    assert build["params"] == {
        "seat_width": 0.50, "seat_height": 0.44, "backrest_angle": 17,
        "leg_style": "straight", "material": "metal"
    }, build["params"]
    assert freeform["leg"] == LEG and freeform["mesh"] == "Custom_Leg_Mesh"
    assert base == saved, "baseline changed across save/reopen"
    assert base["counts"] == {"objects": 13, "meshes": 11, "materials": 5}, base["counts"]
    assert len(base["bk_ids"]) == len(set(base["bk_ids"])) == 30, base["bk_ids"]
    po, bo = objs(pre), objs(base)
    assert set(bo) - set(po) == {ROOT, HINGE, LEG}
    assert set(po) - set(bo) == {"BK_Chair_Root", "BK_Chair_Backrest_Pivot", "BK_Chair_Leg_FL"}
    sentinel = bo[SENTINEL]
    assert sentinel == po[SENTINEL], "freeform edit touched the unrelated sentinel"
    assert sentinel["props"] == {
        "bk_id": "fixture/sentinel/object", "bk_label": "Unrelated Sentinel",
        "owner": "keep", "revision": 7
    }, sentinel["props"]
    assert sentinel["slots"] == ["Unrelated_Sentinel_Material"] and sentinel["hash"]
    assert "fixture/sentinel/object" in " ".join(base["bk_ids"])
    assert "fixture/sentinel/mesh" in " ".join(base["bk_ids"])
    assert "fixture/sentinel/material" in " ".join(base["bk_ids"])
    pre_leg = po["BK_Chair_Leg_FL"]
    leg = bo[LEG]
    assert leg["props"] == pre_leg["props"]
    assert leg["hash"] != pre_leg["hash"], "leg geometry edit missing"
    assert leg["bounds"] != pre_leg["bounds"], "leg bounds edit missing"
    assert leg["matrix"] != pre_leg["matrix"], "leg matrix edit missing"
    assert leg["slots"] == ["BK_Chair_Metal_Frame", "BK_Chair_Metal_Hardware", "Custom_Leg_Accent"], leg["slots"]
    assert pre_leg["slots"] == ["BK_Chair_Metal_Frame", "BK_Chair_Metal_Hardware"]
    assert leg["mat_faces"].get("2") == 3, leg["mat_faces"]
    assert sum(leg["mat_faces"].values()) == leg["polygons"]
    assert leg["mesh"] == "Custom_Leg_Mesh" and leg["mesh_props"] == pre_leg["mesh_props"]
    root = bo[ROOT]
    assert root["props"]["fixture_root_note"] == "retain-root-metadata"
    hinge = bo[HINGE]
    assert hinge["props"]["fixture_hinge_note"] == "retain-hinge-metadata"
    params = json.loads(root["props"]["bk_params"])
    assert params == build["params"], params
    assert near(root["props"]["bk_param_backrest_angle"], 17)
    assert near(root["props"]["bk_param_seat_width"], 0.50)
    assert near(root["props"]["bk_param_seat_height"], 0.44)
    assert root["props"]["bk_param_leg_style"] == "straight"
    assert root["props"]["bk_param_material"] == "metal"
    print("ok: baseline saved/reopened with renamed root/hinge/leg, asymmetric leg, extra slot and sentinel")


def siblings():
    base = res("baseline_live.json")
    e0, e30 = res("edit0.json"), res("edit30.json")
    s0, s30 = res("s0_post.json"), res("s30_post.json")
    check_edit(base, base, s0, 0, 17, e0)
    check_edit(base, base, s30, 30, 17, e30)
    o0, o30 = objs(s0), objs(s30)
    assert o0[SHELL]["matrix"] != o30[SHELL]["matrix"]
    assert o0[FRAME]["matrix"] != o30[FRAME]["matrix"]
    b0, b30 = o0[SHELL]["bounds"], o30[SHELL]["bounds"]
    assert b30["max"][1] > b0["max"][1] + 0.05, (b0, b30)
    assert b30["max"][2] < b0["max"][2] - 0.02, (b0, b30)
    assert b30["min"][1] > b0["min"][1] + 0.02, (b0, b30)
    assert vnear(o0[HINGE]["rot"], [0, 0, 0], 1e-6)
    assert vnear(o30[HINGE]["rot"], [-math.radians(30), 0, 0], 1e-5)
    print("ok: 0 and 30 degree siblings update only backrest hinge/children and angle metadata")


def further():
    base = res("baseline_live.json")
    s0, s30 = res("s0_post.json"), res("s30_post.json")
    r0, r30 = res("s0_reopen.json"), res("s30_reopen.json")
    assert r0 == s0, "saved 0 degree sibling changed across reopen"
    assert r30 == s30, "saved 30 degree sibling changed across reopen"
    f0 = res("s0_further.json")
    fo, so = objs(f0), objs(s0)
    assert set(fo) == set(so)
    assert f0["bk_ids"] == s0["bk_ids"] and f0["materials"] == s0["materials"]
    assert f0["collections"] == s0["collections"] and f0["counts"] == s0["counts"]
    changed = [name for name in so if fo[name] != so[name]]
    assert changed == ["BK_Chair_Leg_FR"], changed
    fr_before, fr_after = so["BK_Chair_Leg_FR"], fo["BK_Chair_Leg_FR"]
    assert fr_after["hash"] != fr_before["hash"] and fr_after["matrix"] != fr_before["matrix"]
    assert fr_after["slots"] == fr_before["slots"] and fr_after["props"] == fr_before["props"]
    final0 = res("s0_final.json")
    check_edit(base, f0, final0, 22, 0, res("edit22.json"), further_objects=["BK_Chair_Leg_FR"])
    final0_reopen = res("s0_final_reopen.json")
    assert final0_reopen == final0, "further-edited sibling changed across second reopen"
    final30 = res("s30_final.json")
    check_edit(base, r30, final30, 5, 30, res("edit5.json"))
    recheck = res("baseline_recheck.json")
    assert recheck == base, "original baseline changed"
    assert objs(recheck)[ROOT]["props"]["bk_param_backrest_angle"] == 17
    print("ok: reopened siblings persist and accept further freeform and absolute backrest edits")


def errors():
    parameter_cases = ["param_missing", "param_low", "param_high", "param_string",
                       "param_null", "param_unknown"]
    assert res("before_param.json") == res("after_param.json"), "invalid params mutated the scene"
    for name in parameter_cases:
        assert "error" in load("err_%s.json" % name) and load("err_%s.json" % name).get("ok") is False, name
    ops = ["missing_hinge", "missing_root", "missing_shell", "missing_frame",
           "ambiguous_hinge", "ambiguous_root", "ambiguous_mesh_id", "broken_object_reference",
           "wrong_hierarchy", "wrong_root_parent",
           "wrong_shell_parent", "bad_hinge_mode", "broken_generator", "broken_json",
           "missing_param", "extra_param", "mismatch_angle", "mismatch_width",
           "missing_hinge_role", "missing_shell_role", "missing_root_label"]
    for op in ops:
        assert res("before_%s.json" % op) == res("after_%s.json" % op), \
            "failed edit mutated the scene: " + op
        assert load("err_%s.json" % op).get("ok") is False, op
    assert res("before_collision.json") == res("after_collision.json"), "chair collision refusal mutated the scene"
    assert "refusing collision" in err("err_collision.json")
    print("ok: invalid params, ambiguous/broken references, broken metadata and chair collision leave scene untouched")


if phase == "baseline":
    baseline()
elif phase == "siblings":
    siblings()
elif phase == "further":
    further()
elif phase == "errors":
    errors()
else:
    raise SystemExit("unknown phase " + phase)
PY

log "Baku: $("$BA" --version)"

# 1. Save a baseline with renamed root/hinge/leg, asymmetric leg edit and unrelated sentinel.
log "1. Baseline with renamed objects, asymmetric leg, extra material slot and sentinel"
reset "$S_MAIN"
"$BA" --session "$S_MAIN" script "$WORK/sentinel.js" > "$WORK/sentinel.json"
"$BA" --session "$S_MAIN" script "$CHAIR" \
  --params '{"seat_width":0.50,"seat_height":0.44,"backrest_angle":17,"leg_style":"straight","material":"metal"}' \
  > "$WORK/build.json"
probe "$S_MAIN" "$WORK/pre_freeform.json"
"$BA" --session "$S_MAIN" script "$WORK/freeform.js" > "$WORK/freeform.json"
probe "$S_MAIN" "$WORK/baseline_live.json"
save_file "$S_MAIN" "$WORK/fixtures/baseline.blend"
(cd "$WORK/fixtures" && sha256sum baseline.blend > "$WORK/baseline.sha256")
"$BA" --session "$S_MAIN" session.shutdown >/dev/null 2>&1 || true
open_file "$S_BASE" "$WORK/fixtures/baseline.blend"
probe "$S_BASE" "$WORK/baseline_saved.json"

# Chair creation still refuses colliding with the saved scene without mutation.
open_copy "$S_ERR" collision
probe "$S_ERR" "$WORK/before_collision.json"
if "$BA" --session "$S_ERR" script "$CHAIR" --params '{}' > "$WORK/err_collision.json" 2>&1; then
  fail "chair collision refusal no longer rejects rebuilding over a saved chair"
fi
grep -q -- "refusing collision" "$WORK/err_collision.json" ||
  fail "chair collision error text changed: $(cat "$WORK/err_collision.json")"
probe "$S_ERR" "$WORK/after_collision.json"
python3 "$WORK/checks.py" "$WORK" baseline

# 2. Edit two siblings reopened from copies of the same saved baseline.
log "2. 0 and 30 degree siblings from one saved baseline"
cp "$WORK/fixtures/baseline.blend" "$WORK/fixtures/sibling0.blend"
cp "$WORK/fixtures/baseline.blend" "$WORK/fixtures/sibling30.blend"
open_file "$S_S0" "$WORK/fixtures/sibling0.blend"
edit_backrest "$S_S0" '{"backrest_angle":0}' "$WORK/edit0.json"
probe "$S_S0" "$WORK/s0_post.json"
save_file "$S_S0" "$WORK/fixtures/sibling0_edited.blend"
"$BA" --session "$S_S0" session.shutdown >/dev/null 2>&1 || true

open_file "$S_S30" "$WORK/fixtures/sibling30.blend"
edit_backrest "$S_S30" '{"backrest_angle":30}' "$WORK/edit30.json"
probe "$S_S30" "$WORK/s30_post.json"
save_file "$S_S30" "$WORK/fixtures/sibling30_edited.blend"
"$BA" --session "$S_S30" session.shutdown >/dev/null 2>&1 || true
python3 "$WORK/checks.py" "$WORK" siblings

# 3. Reopen both edited siblings; persist, make further edits, and edit backrest again.
log "3. Reopen siblings, further edits, and absolute re-edits"
open_file "$S_R0" "$WORK/fixtures/sibling0_edited.blend"
probe "$S_R0" "$WORK/s0_reopen.json"
"$BA" --session "$S_R0" script "$WORK/further_edit.js" > "$WORK/further_edit.json"
probe "$S_R0" "$WORK/s0_further.json"
edit_backrest "$S_R0" '{"backrest_angle":22}' "$WORK/edit22.json"
probe "$S_R0" "$WORK/s0_final.json"
save_file "$S_R0" "$WORK/fixtures/sibling0_final.blend"
"$BA" --session "$S_R0" session.shutdown >/dev/null 2>&1 || true
open_file "$S_R0B" "$WORK/fixtures/sibling0_final.blend"
probe "$S_R0B" "$WORK/s0_final_reopen.json"
"$BA" --session "$S_R0B" session.shutdown >/dev/null 2>&1 || true

open_file "$S_R30" "$WORK/fixtures/sibling30_edited.blend"
probe "$S_R30" "$WORK/s30_reopen.json"
edit_backrest "$S_R30" '{"backrest_angle":5}' "$WORK/edit5.json"
probe "$S_R30" "$WORK/s30_final.json"
"$BA" --session "$S_R30" session.shutdown >/dev/null 2>&1 || true

"$BA" --session "$S_BASE" session.shutdown >/dev/null 2>&1 || true
open_file "$S_BASE" "$WORK/fixtures/baseline.blend"
probe "$S_BASE" "$WORK/baseline_recheck.json"
(cd "$WORK/fixtures" && sha256sum -c "$WORK/baseline.sha256")
python3 "$WORK/checks.py" "$WORK" further

# 4. Validation, ambiguous references, broken hierarchy/metadata: all reject before mutation.
log "4. Reject invalid params and ambiguous/broken references without mutation"
reset "$S_ERR"
open_copy "$S_ERR" err_params
probe "$S_ERR" "$WORK/before_param.json"
expect_backrest_error "$S_ERR" param_missing '{}' "backrest_angle"
expect_backrest_error "$S_ERR" param_low '{"backrest_angle":-0.5}' "between 0 and 30"
expect_backrest_error "$S_ERR" param_high '{"backrest_angle":30.5}' "between 0 and 30"
expect_backrest_error "$S_ERR" param_string '{"backrest_angle":"12"}' "finite number"
expect_backrest_error "$S_ERR" param_null '{"backrest_angle":null}' "backrest_angle"
expect_backrest_error "$S_ERR" param_unknown '{"backrest_angle":12,"extra":1}' "unknown parameter"
probe "$S_ERR" "$WORK/after_param.json"

for case in \
  'missing_hinge|missing generated object' \
  'missing_root|missing generated object' \
  'missing_shell|missing generated object' \
  'missing_frame|missing generated object' \
  'ambiguous_hinge|ambiguous bk_id' \
  'ambiguous_root|ambiguous bk_id' \
  'ambiguous_mesh_id|ambiguous bk_id' \
  'broken_object_reference|broken reference' \
  'wrong_hierarchy|broken hierarchy' \
  'wrong_root_parent|broken hierarchy' \
  'wrong_shell_parent|broken hierarchy' \
  'bad_hinge_mode|broken hierarchy' \
  'broken_generator|broken metadata' \
  'broken_json|broken metadata' \
  'missing_param|broken metadata' \
  'extra_param|broken metadata' \
  'mismatch_angle|broken metadata' \
  'mismatch_width|broken metadata' \
  'missing_hinge_role|broken metadata' \
  'missing_shell_role|broken metadata' \
  'missing_root_label|broken metadata'; do
  op=${case%%|*}
  needle=${case##*|}
  open_copy "$S_ERR" "err_$op"
  "$BA" --session "$S_ERR" script "$WORK/mutate.js" --params "{\"op\":\"$op\"}" > "$WORK/mutate_$op.json"
  probe "$S_ERR" "$WORK/before_$op.json"
  expect_backrest_error "$S_ERR" "$op" '{"backrest_angle":0}' "$needle"
  probe "$S_ERR" "$WORK/after_$op.json"
done
python3 "$WORK/checks.py" "$WORK" errors

log "PASS: backrest edit tests passed"
