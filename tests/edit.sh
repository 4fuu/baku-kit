#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
EDIT="$ROOT/scripts/edit.js"
INSPECT="$ROOT/scripts/inspect.js"

BA="${BK_BA:-ba}"
if ! command -v "$BA" >/dev/null 2>&1; then
  echo "tests/edit.sh: Baku 0.7.5 not found; set BK_BA or add ba to PATH (see docs/runtime.md)" >&2
  exit 1
fi
VERSION="$("$BA" --version)"
case "$VERSION" in
  "ba 0.7.5 "*) ;;
  *)
    echo "tests/edit.sh: requires Baku 0.7.5, got: $VERSION" >&2
    exit 1
    ;;
esac

WORK="$(mktemp -d "${TMPDIR:-/tmp}/be.XXXXXX")"
RT="$WORK/r"
mkdir -p "$RT"
cleanup() {
  "$BA" --runtime-dir "$RT" --session edit-test session.shutdown >/dev/null 2>&1 || true
  "$BA" --runtime-dir "$RT" --session edit-metric session.shutdown >/dev/null 2>&1 || true
  "$BA" --runtime-dir "$RT" --session edit-guards session.shutdown >/dev/null 2>&1 || true
  rm -rf "$WORK"
}
trap cleanup EXIT

cat > "$WORK/lib.jq" <<'JQ'
def absv: if . < 0 then -. else . end;
def near($a; $b; $tol): (($a - $b) | absv) <= $tol;
def vnear($a; $b; $tol):
  ($a | type) == "array" and ($b | type) == "array" and
  ($a | length) == ($b | length) and
  (reduce range(0; $a | length) as $i (true; . and near($a[$i]; $b[$i]; $tol)));
def expect($cond; $msg): if $cond then . else error($msg) end;
def part($r; $name):
  ([$r.parts[] | select(.name == $name)]) as $p
  | if ($p | length) == 1 then $p[0] else error("expected one part " + $name) end;
def boundsNear($b; $min; $max; $tol):
  $b != null and vnear($b.min; $min; $tol) and vnear($b.max; $max; $tol);
def samePart($a; $b; $name):
  (part($a; $name)) as $x | (part($b; $name)) as $y |
  $x.id == $y.id and $x.label == $y.label and $x.name == $y.name and $x.parent == $y.parent and
  $x.type == $y.type and $x.evaluated == $y.evaluated and
  vnear($x.matrix; $y.matrix; 1e-9) and
  (($x.bounds == null and $y.bounds == null) or
   ($x.bounds != null and $y.bounds != null and
    vnear($x.bounds.min; $y.bounds.min; 1e-9) and vnear($x.bounds.max; $y.bounds.max; 1e-9))) and
  $x.triangles == $y.triangles and $x.geometry == $y.geometry and $x.issues == $y.issues;
def othersSame($a; $b; $allowed):
  all($b.parts[] | select(.name as $n | ($allowed | index($n)) == null);
      . as $p | samePart($a; $b; $p.name));
def isError($code):
  .ok == false and .changed == false and .error.code == $code and
  (.error.message | type == "string" and length > 0) and
  (.error.hint | type == "string" and length > 0);
JQ

check() {
  local msg="$1" file="$2" filter="$3"
  if ! jq -e "$(cat "$WORK/lib.jq")"$'\n'"$filter" "$file" >"$WORK/jq.out" 2>&1; then
    echo "FAIL: $msg" >&2
    cat "$WORK/jq.out" >&2
    exit 1
  fi
}
check_two() {
  local msg="$1" fa="$2" fb="$3" filter="$4"
  if ! jq -e -n --slurpfile a "$fa" --slurpfile b "$fb" "$(cat "$WORK/lib.jq")"$'\n'"true | ($filter)" >"$WORK/jq.out" 2>&1; then
    echo "FAIL: $msg" >&2
    cat "$WORK/jq.out" >&2
    exit 1
  fi
}

cat > "$WORK/setup.js" <<'JS'
function addMesh(name, me, loc) {
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  if (loc) ob.location = loc;
  return ob;
}
function boxData(name, min, max) {
  const v = [
    [min[0], min[1], min[2]], [max[0], min[1], min[2]], [max[0], max[1], min[2]], [min[0], max[1], min[2]],
    [min[0], min[1], max[2]], [max[0], min[1], max[2]], [max[0], max[1], max[2]], [min[0], max[1], max[2]],
  ];
  const f = [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]];
  const me = D.meshes.new(name + "Data");
  me.from_pydata(v, [], f);
  me.update();
  return me;
}
function addBox(name, min, max, id, loc) {
  const ob = addMesh(name, boxData(name, min, max), loc);
  ob["bk_id"] = id;
  return ob;
}

addBox("Seat", [-0.75,-0.4,0.4], [0.75,0.4,0.6], "seat");
addBox("LegFront", [-0.65,-0.35,0], [-0.45,-0.15,0.4], "leg-front");
addBox("LegBack", [0.45,0.2,0], [0.65,0.35,0.4], "leg-back");

const rig = D.objects.new("RigRoot", null);
C.scene.collection.objects.link(rig);
rig.location = [0.3, 0.1, 0.05];
rig.rotation_euler = [0, 0, Math.PI / 2];
rig["bk_id"] = "rig-root";

const backrest = addBox("Backrest", [0,0,0], [0.2,0.5,0.8], "backrest");
backrest["bk_label"] = "Backrest Panel";
backrest.parent = rig;
backrest.location = [0, 0, 0.4];

const cushion = addBox("Cushion", [0,0,0], [0.2,0.3,0.1], "backrest-cushion");
cushion.parent = backrest;
cushion.location = [0.1, 0.15, 0.1];

const selVerts = [];
const selFaces = [];
for (const [x, y, z, w, h, d] of [[0,0,0,1,2,0.5],[5,0,0,1,1,0.5]]) {
  const v = [
    [x+0,y+0,z+0],[x+w,y+0,z+0],[x+w,y+h,z+0],[x+0,y+h,z+0],
    [x+0,y+0,z+d],[x+w,y+0,z+d],[x+w,y+h,z+d],[x+0,y+h,z+d],
  ];
  const b = selVerts.length;
  for (const p of v) selVerts.push(p);
  for (const f of [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]) {
    selFaces.push(f.map((i) => i + b));
  }
}
const selMe = D.meshes.new("SelectionData");
selMe.from_pydata(selVerts, [], selFaces);
selMe.update();
const sel = addMesh("SelectionMesh", selMe);
sel["bk_id"] = "sel";

const numericEmpty = D.objects.new("NumericSeven", null);
C.scene.collection.objects.link(numericEmpty);
numericEmpty.location = [1, 4, 0];
numericEmpty["bk_id"] = 7;
const seven = addBox("IdSeven", [0,0,0], [0.5,0.5,0.5], "7");
seven.parent = numericEmpty;

addBox("DupOne", [-3,0,0], [-2.5,0.5,0.5], "dup-id");
addBox("DupTwo", [-3,1,0], [-2.5,1.5,0.5], "dup-id");

const sharedData = boxData("SharedBevel", [-0.3,-0.25,-0.2], [0.3,0.25,0.2]);
const sharedA = addMesh("SharedBevelA", sharedData, [-2, 3, 0]);
sharedA["bk_id"] = "shared-bevel-a";
const sharedB = addMesh("SharedBevelB", sharedData, [-2, 4, 0]);
sharedB["bk_id"] = "shared-bevel-b";

addBox("TransformBox", [0,0,0], [1,0.8,0.6], "transform-box", [0, 6, 0]);

const extrude = addBox("ExtrudeBox", [0,0,0], [0.8,0.6,0.4], "extrude-box", [3, 0, 0]);
extrude.rotation_euler = [0, 0, Math.PI / 2];

const mirrorBox = addBox("MirrorBox", [0,0,0], [0.4,0.6,0.8], "mirror-box", [4, 1, 0]);
mirrorBox.rotation_euler = [0, 0, Math.PI / 2];
const mirrorMat = D.materials.new("MirrorMat");
mirrorBox.data.materials.append(mirrorMat);

addBox("MirrorInPlace", [-0.2,-0.3,0], [0.5,0.4,0.2], "mirror-inplace");

const boolData = boxData("BoolShared", [0,0,0], [1,2,1]);
const boolDiff = addMesh("BoolDiff", boolData, [2, 0, 0]);
boolDiff["bk_id"] = "bool-diff";
const boolUnion = addMesh("BoolUnion", boolData, [2, 4, 0]);
boolUnion["bk_id"] = "bool-union";
addBox("BoolInter", [0,0,0], [1,2,1], "bool-inter", [2, 8, 0]);

addBox("ToolDiff", [2.5,-1,-1], [4,3,2], "tool-diff");
addBox("ToolUnion", [2.5,3,-1], [4,7,2], "tool-union");
addBox("ToolInter", [2.5,7,-1], [4,9,2], "tool-inter");

bpy.ops.object.select_all({action: "DESELECT"});
const seat = D.objects.get("Seat");
seat.select_set(true);
C.view_layer.objects.active = seat;
return Array.from(C.scene.objects).length;
JS

cat > "$WORK/state.js" <<'JS'
const s = C.scene.unit_settings;
let ws = 1;
if (s && s.system === "METRIC" && s.scale_length > 0) ws = s.scale_length;
const flags = {};
for (const ob of C.scene.objects) {
  if (ob.type !== "MESH") continue;
  const me = ob.data;
  flags[ob.name] =
    Array.from(me.vertices).map((v) => (v.select ? "1" : "0")).join("") + "|" +
    Array.from(me.edges).map((e) => (e.select ? "1" : "0")).join("") + "|" +
    Array.from(me.polygons).map((p) => (p.select ? "1" : "0")).join("");
}
return {
  mode: C.mode,
  active: C.view_layer.objects.active ? C.view_layer.objects.active.name : null,
  selected: Array.from(C.selected_objects || []).map((o) => o.name).sort(),
  scale: ws,
  flags: flags,
};
JS

cat > "$WORK/points.js" <<'JS'
const s = C.scene.unit_settings;
let ws = 1;
if (s && s.system === "METRIC" && s.scale_length > 0) ws = s.scale_length;
function worldOf(m, x, y, z) {
  return [
    ws * (m[0][0] * x + m[0][1] * y + m[0][2] * z + m[0][3]),
    ws * (m[1][0] * x + m[1][1] * y + m[1][2] * z + m[1][3]),
    ws * (m[2][0] * x + m[2][1] * y + m[2][2] * z + m[2][3]),
  ];
}
const out = {};
for (const spec of params.objects) {
  const ob = D.objects.get(spec.name);
  const m = ob.matrix_world;
  const indices = spec.indices === "all"
    ? Array.from(ob.data.vertices).map((_, i) => i)
    : spec.indices;
  out[spec.name] = {
    parent: ob.parent ? ob.parent.name : null,
    local_location: Array.from(ob.location),
    origin: worldOf(m, 0, 0, 0),
    points: indices.map((i) => {
      const co = ob.data.vertices[i].co;
      return { index: i, world: worldOf(m, co.x, co.y, co.z) };
    }),
  };
}
return out;
JS

cat > "$WORK/setup-metric.js" <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.01;

function addMesh(name, me, loc) {
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  if (loc) ob.location = loc;
  return ob;
}
function boxData(name, min, max) {
  const v = [
    [min[0], min[1], min[2]], [max[0], min[1], min[2]], [max[0], max[1], min[2]], [min[0], max[1], min[2]],
    [min[0], min[1], max[2]], [max[0], min[1], max[2]], [max[0], max[1], max[2]], [min[0], max[1], max[2]],
  ];
  const f = [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]];
  const me = D.meshes.new(name + "Data");
  me.from_pydata(v, [], f);
  me.update();
  return me;
}
function addBox(name, min, max, id, loc, parent) {
  const ob = addMesh(name, boxData(name, min, max), loc);
  ob["bk_id"] = id;
  if (parent) ob.parent = parent;
  return ob;
}

const root = D.objects.new("TallRoot", null);
C.scene.collection.objects.link(root);
root.location = [10, -20, 5];
root.rotation_euler = [0, 0, Math.PI / 2];
root.scale = [100, 100, 100];
root["bk_id"] = "tall-root";

const backrest = addBox("BackrestMetric", [0,0,0], [0.2,0.5,0.8], "backrest-metric", [0,0,0], root);
const cushion = addBox("CushionMetric", [0,0,0], [0.1,0.2,0.1], "cushion-metric", [0.1,0.15,0.2], backrest);
addBox("SeatMetric", [0,0,0], [0.5,0.4,0.1], "seat-metric", [-0.3,0,0], root);
const cube = addBox("MetricCube", [-0.4,-0.2,-0.2], [0.4,0.2,0.2], "metric-cube", [0,0.5,0], root);
cube.scale = [0.5, 0.5, 0.5];
addBox("MetricExtrude", [0,0,0], [0.4,0.4,0.2], "metric-extrude", [0,1.0,0], root);

bpy.ops.object.select_all({action: "DESELECT"});
const seat = D.objects.get("SeatMetric");
seat.select_set(true);
C.view_layer.objects.active = seat;
return Array.from(C.scene.objects).length;
JS

cat > "$WORK/setup-guards.js" <<'JS'
function addMesh(name, me, loc) {
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  if (loc) ob.location = loc;
  return ob;
}
function boxData(name, min, max) {
  const v = [
    [min[0], min[1], min[2]], [max[0], min[1], min[2]], [max[0], max[1], min[2]], [min[0], max[1], min[2]],
    [min[0], min[1], max[2]], [max[0], min[1], max[2]], [max[0], max[1], max[2]], [min[0], max[1], max[2]],
  ];
  const f = [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]];
  const me = D.meshes.new(name + "Data");
  me.from_pydata(v, [], f);
  me.update();
  return me;
}
function addBox(name, id, loc) {
  const ob = addMesh(name, boxData(name, [0,0,0], [0.4,0.4,0.4]), loc);
  ob["bk_id"] = id;
  return ob;
}

const nonuniform = addBox("BevelNonuniform", "bevel-nonuniform", [0, 0, 0]);
nonuniform.scale = [2, 1, 1];

const shearRoot = D.objects.new("ShearRoot", null);
C.scene.collection.objects.link(shearRoot);
shearRoot.location = [3, 0, 0];
shearRoot.scale = [2, 1, 1];
const sheared = addBox("BevelSheared", "bevel-sheared", [0, 0, 0]);
sheared.parent = shearRoot;
sheared.rotation_euler = [0, 0, Math.PI / 4];

const vgOb = addBox("MirrorVG", "mirror-vg", [5, 0, 0]);
const vg = vgOb.vertex_groups.new({name: "Pin"});
vg.add([0, 1], 0.5, "REPLACE");

const skOb = addBox("MirrorSK", "mirror-sk", [5, 1, 0]);
skOb.shape_key_add({name: "Basis"});
skOb.shape_key_add({name: "Smile"});

const attrOb = addBox("MirrorAttr", "mirror-attr", [5, 2, 0]);
const mass = attrOb.data.attributes.new({name: "mass", type: "FLOAT", domain: "POINT"});
mass.data[0].value = 2.5;
attrOb.data.color_attributes.new({name: "Paint", type: "FLOAT_COLOR", domain: "POINT"});

const uvMe = D.meshes.new("MirrorUVData");
uvMe.from_pydata([[0,0,0],[0.4,0,0],[0.4,0.4,0],[0,0.4,0]], [], [[0,1,2,3]]);
uvMe.update();
const uvLayer = uvMe.uv_layers.new({name: "UVMap"});
for (let i = 0; i < 4; i++) {
  uvLayer.data[i].uv.x = i * 0.1;
  uvLayer.data[i].uv.y = i * 0.2;
}
const uvOb = addMesh("MirrorUV", uvMe, [0, -3, 0]);
uvOb["bk_id"] = "mirror-uv";

function centeredBox(name, id, loc) {
  const ob = addMesh(name, boxData(name, [-0.5,-0.5,-0.5], [0.5,0.5,0.5]), loc);
  ob["bk_id"] = id;
  return ob;
}
const rotated = centeredBox("TransformRotated", "transform-rotated", [0, 0, 0]);
rotated.rotation_euler = [0, 0, Math.PI / 4];
const delta = centeredBox("TransformDelta", "transform-delta", [5, 0, 0]);
delta.delta_scale = [2, 1, 1];
const deltaShear = centeredBox("TransformDeltaShear", "transform-delta-shear", [10, 0, 0]);
deltaShear.rotation_euler = [0, 0, Math.PI / 4];
deltaShear.delta_scale = [2, 1, 1];

const pRoot1 = D.objects.new("NonuniformRoot", null);
C.scene.collection.objects.link(pRoot1);
pRoot1.location = [0, 6, 0];
pRoot1.scale = [2, 1, 1];
pRoot1["bk_id"] = "nonuniform-root";
const pTranslate = centeredBox("ParentTranslate", "parent-translate", [0, 0, 0]);
pTranslate.parent = pRoot1;

const pRoot2 = D.objects.new("NonuniformRoot2", null);
C.scene.collection.objects.link(pRoot2);
pRoot2.location = [0, 8, 0];
pRoot2.scale = [2, 1, 1];
pRoot2["bk_id"] = "nonuniform-root-2";
const pScale = centeredBox("ParentScale", "parent-scale", [0, 0, 0]);
pScale.parent = pRoot2;

const pRoot3 = D.objects.new("NonuniformRoot3", null);
C.scene.collection.objects.link(pRoot3);
pRoot3.location = [0, 10, 0];
pRoot3.scale = [2, 1, 1];
pRoot3["bk_id"] = "nonuniform-root-3";
const pRotate = centeredBox("ParentRotate", "parent-rotate", [0, 0, 0]);
pRotate.parent = pRoot3;

const legData = boxData("MirrorLeg", [-0.2, -0.1, 0], [0.2, 0.1, 0.5]);
const legFrame = D.materials.new("MirrorLegFrame");
const legHardware = D.materials.new("MirrorLegHardware");
legData.materials.append(legFrame);
legData.materials.append(legHardware);
legData.polygons.foreach_set("material_index", new Int32Array([0, 1, 0, 1, 0, 1]));
legData.shade_smooth();
legData.update();
legData["bk_id"] = "mirror-leg/mesh";
legData["bk_label"] = "Mirror Leg Mesh";
legData["bk_object_id"] = "mirror-leg";
const legOb = addMesh("MirrorLeg", legData, [0, 4, 0]);
legOb["bk_id"] = "mirror-leg";
legOb["bk_label"] = "Mirror Leg";

return Array.from(C.scene.objects).length;
JS

cat > "$WORK/leg-state.js" <<'JS'
const ob = D.objects.get("MirrorLeg");
const me = ob.data;
const props = {};
for (const key of me.keys()) props[key] = me[key];
return {
  meshProps: props,
  obId: ob["bk_id"],
  obLabel: ob["bk_label"],
  mats: Array.from(me.materials).map((m) => m.name),
  matIdx: Array.from(me.polygons).map((p) => p.material_index),
  smooth: Array.from(me.polygons).map((p) => (p.use_smooth ? 1 : 0)),
  attrs: Array.from(me.attributes).map((a) => a.name),
  verts: me.vertices.length,
  faces: me.polygons.length,
};
JS

cat > "$WORK/guard-state.js" <<'JS'
const vgOb = D.objects.get("MirrorVG");
const skData = D.objects.get("MirrorSK").data;
const attrNames = Array.from(D.objects.get("MirrorAttr").data.attributes).map((a) => a.name);
return {
  vgCount: vgOb.vertex_groups.length,
  vgName: vgOb.vertex_groups[0].name,
  vgWeight: vgOb.data.vertices[0].groups[0].weight,
  shapeKeys: Array.from(skData.shape_keys.key_blocks).map((k) => k.name),
  attrs: attrNames,
};
JS

cat > "$WORK/uv-state.js" <<'JS'
const me = D.objects.get("MirrorUV").data;
const uv = me.uv_layers[0];
const vals = [];
for (let i = 0; i < uv.data.length; i++) {
  vals.push([Number(uv.data[i].uv.x.toFixed(3)), Number(uv.data[i].uv.y.toFixed(3))]);
}
return {
  layers: me.uv_layers.length,
  name: uv.name,
  values: vals,
  vertices: me.vertices.length,
  faces: me.polygons.length,
};
JS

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

run_edit() {
  local session="$1" params="$2" out="$3"
  run_script "$session" "$EDIT" "$params" "$out"
}

run_inspect() {
  local session="$1" out="$2"
  run_script "$session" "$INSPECT" '{}' "$out"
  cp "$out.res" "$out"
}

snapshot_save() {
  local session="$1" name="$2"
  "$BA" --runtime-dir "$RT" --session "$session" snapshot.save --name "$name" >/dev/null
}

snapshot_unchanged() {
  local session="$1" name="$2" msg="$3"
  "$BA" --runtime-dir "$RT" --session "$session" snapshot.diff --name "$name" > "$WORK/diff.json"
  if ! jq -e '
    .summary.added == 0 and .summary.changed == 0 and .summary.removed == 0 and
    (.objects.added | length) == 0 and
    (.objects.changed | length) == 0 and
    (.objects.removed | length) == 0
  ' "$WORK/diff.json" >/dev/null; then
    echo "FAIL: $msg" >&2
    cat "$WORK/diff.json" >&2
    exit 1
  fi
}

ERRS=0
expect_error() {
  local msg="$1" code="$2" params="$3"
  ERRS=$((ERRS + 1))
  local out="$WORK/err-$ERRS.json"
  run_edit edit-test "$params" "$out"
  if ! jq -e --arg code "$code" "$(cat "$WORK/lib.jq")"$'\n''isError($code)' "$out.res" >"$WORK/jq.out" 2>&1; then
    echo "FAIL: $msg" >&2
    cat "$out.res" >&2
    cat "$WORK/jq.out" >&2
    exit 1
  fi
}

# ---------- main fixture: previews and validation ----------
"$BA" --runtime-dir "$RT" --session edit-test session.reset --width 320 --height 240 >/dev/null
"$BA" --runtime-dir "$RT" --session edit-test script.run --path "$WORK/setup.js" >/dev/null
snapshot_save edit-test base
run_inspect edit-test "$WORK/inspect-base.json"
run_script edit-test "$WORK/state.js" '{}' "$WORK/state0.json"
run_script edit-test "$WORK/points.js" '{"objects":[{"name":"Backrest","indices":[0,7]},{"name":"Cushion","indices":[0]}]}' "$WORK/pts0.json"

run_edit edit-test '{"action":"preview","target":"sel"}' "$WORK/preview-part.json"
check "preview part summary" "$WORK/preview-part.json.res" '
  expect(.ok == true and .action == "preview" and .read_only == true and .changed == false; "envelope") |
  expect(.target == {id:"sel",label:"SelectionMesh",name:"SelectionMesh",type:"MESH"}; "target metadata") |
  expect(.selection == {by:"part"}; "selection descriptor") |
  expect(.summary.vertices == {selected:16,total:16}; "vertex counts") |
  expect(.summary.edges == {selected:24,total:24}; "edge counts") |
  expect(.summary.faces == {selected:12,total:12}; "face counts") |
  expect(.summary.scale == 1; "scale") |
  expect(boundsNear(.summary.bounds; [0,0,0]; [6,2,0.5]; 1e-9); "bounds") |
  expect(vnear(.summary.location; [3,0.75,0.25]; 1e-6); "location") |
  expect((.samples.vertices | length) == 8; "sample cap") |
  expect(all(.samples.vertices[]; (.location | length) == 3); "sample locations")
'
run_edit edit-test '{"action":"preview","target":"sel","selection":{"by":"region","min":[-0.1,-0.1,-0.1],"max":[0.2,0.2,0.2]}}' "$WORK/preview-region.json"
check "preview region" "$WORK/preview-region.json.res" '
  expect(.ok == true; "ok") |
  expect(.selection == {by:"region",space:"world",min:[-0.1,-0.1,-0.1],max:[0.2,0.2,0.2]}; "normalized selection") |
  expect(.summary.vertices == {selected:1,total:16} and .summary.edges.selected == 0 and .summary.faces.selected == 0; "counts") |
  expect(boundsNear(.summary.bounds; [0,0,0]; [0,0,0]; 1e-9); "bounds") |
  expect((.samples.vertices | length) == 1 and .samples.vertices[0].index == 0; "sample")
'
run_edit edit-test '{"action":"preview","target":"backrest","selection":{"by":"region","min":[-0.001,-0.001,-0.001],"max":[0.001,0.001,0.001],"space":"local"}}' "$WORK/preview-local.json"
check_two "preview local space under parent" "$WORK/preview-local.json.res" "$WORK/pts0.json.res" '
  ($a[0]) as $r | ($b[0].Backrest.points[0].world) as $p |
  expect($r.ok == true and $r.selection.space == "local"; "local selection") |
  expect($r.summary.vertices.selected == 1; "one local vertex") |
  expect(vnear($r.samples.vertices[0].location; $p; 1e-5); "local vertex world location")
'
run_edit edit-test '{"action":"preview","target":"sel","selection":{"by":"normal","normal":[0,0,1],"min_dot":0.9}}' "$WORK/preview-normal.json"
check "preview normal" "$WORK/preview-normal.json.res" '
  expect(.ok == true; "ok") |
  expect(.selection == {by:"normal",normal:[0,0,1],min_dot:0.9,space:"world"}; "selection") |
  expect(.summary.vertices.selected == 8 and .summary.edges.selected == 8 and .summary.faces.selected == 2; "counts") |
  expect(boundsNear(.summary.bounds; [0,0,0.5]; [6,2,0.5]; 1e-9); "bounds") |
  expect(vnear(.summary.location; [3,0.75,0.5]; 1e-6); "location")
'
run_edit edit-test '{"action":"preview","target":"extrude-box","selection":{"by":"normal","normal":[0,1,0],"min_dot":0.9}}' "$WORK/preview-normal-world.json"
check "preview world normal on rotated object" "$WORK/preview-normal-world.json.res" '
  expect(.ok == true and .summary.faces.selected == 1 and .summary.vertices.selected == 4; "counts") |
  expect(boundsNear(.summary.bounds; [2.4,0.8,0]; [3,0.8,0.4]; 1e-5); "y face bounds")
'
run_edit edit-test '{"action":"preview","target":"extrude-box","selection":{"by":"normal","normal":[1,0,0],"min_dot":0.9}}' "$WORK/preview-normal-world2.json"
check "preview second world normal on rotated object" "$WORK/preview-normal-world2.json.res" '
  expect(.ok == true and .summary.faces.selected == 1; "face count") |
  expect(boundsNear(.summary.bounds; [3,0,0]; [3,0.8,0.4]; 1e-5); "x face bounds")
'
run_edit edit-test '{"action":"preview","target":"sel","selection":{"by":"edge_angle","min_degrees":45}}' "$WORK/preview-edge.json"
check "preview edge angle" "$WORK/preview-edge.json.res" '
  expect(.ok == true; "ok") |
  expect(.summary.edges.selected == 24 and .summary.vertices.selected == 16 and .summary.faces.selected == 0; "counts") |
  expect(boundsNear(.summary.bounds; [0,0,0]; [6,2,0.5]; 1e-9); "bounds")
'
run_edit edit-test '{"action":"preview","target":"sel","selection":{"by":"connectivity","seed":[5.2,0.1,0.1]}}' "$WORK/preview-conn.json"
check "preview connectivity" "$WORK/preview-conn.json.res" '
  expect(.ok == true; "ok") |
  expect(.summary.vertices.selected == 8 and .summary.edges.selected == 12 and .summary.faces.selected == 6; "counts") |
  expect(boundsNear(.summary.bounds; [5,0,0]; [6,1,0.5]; 1e-9); "bounds") |
  expect(vnear(.summary.location; [5.5,0.5,0.25]; 1e-6); "location")
'
run_edit edit-test '{"action":"preview","target":"backrest"}' "$WORK/preview-backrest.json"
check_two "preview matches inspect bounds" "$WORK/preview-backrest.json.res" "$WORK/inspect-base.json" '
  ($a[0]) as $p | (part($b[0]; "Backrest")) as $i |
  expect($p.ok == true; "ok") |
  expect($p.target.label == "Backrest Panel"; "label") |
  expect(vnear($p.summary.bounds.min; $i.bounds.min; 1e-9) and vnear($p.summary.bounds.max; $i.bounds.max; 1e-9); "metric bounds match inspect")
'
run_edit edit-test '{"action":"preview","target":"7"}' "$WORK/preview-id7.json"
check "strict string id 7" "$WORK/preview-id7.json.res" '
  expect(.ok == true; "ok") |
  expect(.target.name == "IdSeven" and .target.id == "7" and .target.label == "IdSeven"; "only string id 7") |
  expect(.summary.vertices.selected == 8 and .summary.faces.selected == 6; "mesh geometry") |
  expect(boundsNear(.summary.bounds; [1,4,0]; [1.5,4.5,0.5]; 1e-6); "world bounds")
'
check "inspect preserves typed ids" "$WORK/inspect-base.json" '
  expect(part(.; "IdSeven").id == "7"; "string 7") |
  expect(part(.; "NumericSeven").id == 7; "numeric 7") |
  expect(.duplicate_ids == ["dup-id"]; "duplicate ids")
'
run_edit edit-test '{"action":"preview","target":"sel"}' "$WORK/preview-part2.json"
if ! jq -S . "$WORK/preview-part.json.res" > "$WORK/p1.json" || ! jq -S . "$WORK/preview-part2.json.res" > "$WORK/p2.json" || ! cmp -s "$WORK/p1.json" "$WORK/p2.json"; then
  echo "FAIL: repeated preview output is not stable" >&2
  exit 1
fi

expect_error "missing target" TARGET_NOT_FOUND '{"action":"preview","target":"missing"}'
expect_error "numeric target id rejected" INVALID_TARGET '{"action":"preview","target":7}'
expect_error "empty target id rejected" INVALID_TARGET '{"action":"preview","target":""}'
expect_error "duplicate id preview" DUPLICATE_TARGET_ID '{"action":"preview","target":"dup-id"}'
expect_error "duplicate id edit" DUPLICATE_TARGET_ID '{"action":"transform","target":"dup-id","translate":[1,0,0]}'
expect_error "empty target rejected" TARGET_NOT_MESH '{"action":"preview","target":"rig-root"}'
expect_error "unknown action" INVALID_PARAMS '{"action":"cut","target":"seat"}'
expect_error "unknown top param" INVALID_PARAMS '{"action":"preview","target":"sel","foo":1}'
expect_error "unknown selection kind" INVALID_SELECTION '{"action":"preview","target":"sel","selection":{"by":"faces"}}'
expect_error "bad region order" INVALID_SELECTION '{"action":"preview","target":"sel","selection":{"by":"region","min":[1,1,1],"max":[0,0,0]}}'
expect_error "empty region" EMPTY_SELECTION '{"action":"preview","target":"sel","selection":{"by":"region","min":[100,100,100],"max":[101,101,101]}}'
expect_error "bad space" INVALID_SELECTION '{"action":"preview","target":"sel","selection":{"by":"region","min":[0,0,0],"max":[1,1,1],"space":"object"}}'
expect_error "unknown selection key" INVALID_PARAMS '{"action":"preview","target":"sel","selection":{"by":"normal","normal":[0,0,1],"min_dot":0.9,"extra":1}}'
expect_error "zero normal" INVALID_SELECTION '{"action":"preview","target":"sel","selection":{"by":"normal","normal":[0,0,0],"min_dot":0.9}}'
expect_error "empty normal" EMPTY_SELECTION '{"action":"preview","target":"sel","selection":{"by":"normal","normal":[1,1,1],"min_dot":1.0}}'
expect_error "bad edge angle" INVALID_SELECTION '{"action":"preview","target":"sel","selection":{"by":"edge_angle","min_degrees":0}}'
expect_error "empty edge angle" EMPTY_SELECTION '{"action":"preview","target":"sel","selection":{"by":"edge_angle","min_degrees":179}}'
expect_error "bad seed distance" INVALID_SELECTION '{"action":"preview","target":"sel","selection":{"by":"connectivity","seed":[0,0,0],"max_seed_distance":-1}}'
expect_error "far seed distance" EMPTY_SELECTION '{"action":"preview","target":"sel","selection":{"by":"connectivity","seed":[100,100,100],"max_seed_distance":0.1}}'
expect_error "transform missing options" INVALID_OPTION '{"action":"transform","target":"seat"}'
expect_error "transform bad translate" INVALID_OPTION '{"action":"transform","target":"seat","translate":["x",0,0]}'
expect_error "transform zero axis" INVALID_OPTION '{"action":"transform","target":"seat","rotate":{"axis":[0,0,0],"angle_deg":10}}'
expect_error "transform nonpositive scale" INVALID_OPTION '{"action":"transform","target":"seat","scale":0}'
expect_error "transform bad pivot" INVALID_OPTION '{"action":"transform","target":"seat","translate":[0,0,1],"pivot":[0,0,"x"]}'
expect_error "bevel zero width" INVALID_OPTION '{"action":"bevel","target":"shared-bevel-a","width":0}'
expect_error "bevel bad segments" INVALID_OPTION '{"action":"bevel","target":"shared-bevel-a","width":0.1,"segments":0}'
expect_error "bevel bad affect" INVALID_OPTION '{"action":"bevel","target":"shared-bevel-a","width":0.1,"affect":"faces"}'
expect_error "bevel no edges" SELECTION_NOT_APPLICABLE '{"action":"bevel","target":"sel","selection":{"by":"region","min":[-0.1,-0.1,-0.1],"max":[0.2,0.2,0.2]},"width":0.05}'
expect_error "extrude missing selection" INVALID_SELECTION '{"action":"extrude","target":"extrude-box","offset":[0,0,1]}'
expect_error "extrude part selection" SELECTION_NOT_APPLICABLE '{"action":"extrude","target":"extrude-box","selection":{"by":"part"},"offset":[0,0,1]}'
expect_error "extrude zero offset" INVALID_OPTION '{"action":"extrude","target":"extrude-box","selection":{"by":"normal","normal":[0,0,1],"min_dot":0.9},"offset":[0,0,0]}'
expect_error "extrude no faces" SELECTION_NOT_APPLICABLE '{"action":"extrude","target":"sel","selection":{"by":"region","min":[-0.1,-0.1,-0.1],"max":[0.2,0.2,0.2]},"offset":[0,0,1]}'
expect_error "mirror missing plane" INVALID_OPTION '{"action":"mirror","target":"mirror-box","selection":{"by":"part"}}'
expect_error "mirror zero normal" INVALID_OPTION '{"action":"mirror","target":"mirror-box","plane":{"normal":[0,0,0]}}'
expect_error "mirror bad point" INVALID_OPTION '{"action":"mirror","target":"mirror-box","plane":{"normal":[1,0,0],"point":[0,0,"x"]}}'
expect_error "mirror bad duplicate" INVALID_OPTION '{"action":"mirror","target":"mirror-box","plane":{"normal":[1,0,0]},"duplicate":"yes"}'
expect_error "mirror no faces" SELECTION_NOT_APPLICABLE '{"action":"mirror","target":"sel","selection":{"by":"edge_angle","min_degrees":45},"plane":{"normal":[1,0,0]}}'
expect_error "boolean missing operand" INVALID_OPTION '{"action":"boolean","target":"bool-diff","operation":"difference"}'
expect_error "boolean self operand" INVALID_OPTION '{"action":"boolean","target":"bool-diff","operand":"bool-diff","operation":"difference"}'
expect_error "boolean bad operation" INVALID_OPTION '{"action":"boolean","target":"bool-diff","operand":"tool-diff","operation":"cut"}'
expect_error "boolean with face selection" SELECTION_NOT_APPLICABLE '{"action":"boolean","target":"bool-diff","operand":"tool-diff","operation":"difference","selection":{"by":"normal","normal":[0,0,1],"min_dot":0.9}}'
expect_error "boolean missing operand object" TARGET_NOT_FOUND '{"action":"boolean","target":"bool-diff","operand":"missing","operation":"difference"}'
expect_error "boolean non-mesh operand" TARGET_NOT_MESH '{"action":"boolean","target":"bool-diff","operand":"rig-root","operation":"difference"}'

snapshot_unchanged edit-test base "previews or rejected inputs changed the scene"
run_inspect edit-test "$WORK/inspect-after-invalid.json"
if ! cmp -s <(jq -S . "$WORK/inspect-base.json") <(jq -S . "$WORK/inspect-after-invalid.json"); then
  echo "FAIL: previews or rejected inputs changed inspect.js output" >&2
  exit 1
fi
run_script edit-test "$WORK/state.js" '{}' "$WORK/state1.json"
if ! cmp -s <(jq -S . "$WORK/state0.json.res") <(jq -S . "$WORK/state1.json.res"); then
  echo "FAIL: previews or rejected inputs changed selection state" >&2
  diff -u <(jq -S . "$WORK/state0.json.res") <(jq -S . "$WORK/state1.json.res") >&2 || true
  exit 1
fi

# ---------- parented backrest pivot transform ----------
PIVOT="$(jq -c '.Backrest.points[0].world' "$WORK/pts0.json.res")"
PARAMS="$(jq -n --argjson pivot "$PIVOT" '{action:"transform",target:"backrest",rotate:{axis:[1,0,0],angle_deg:25},pivot:$pivot}')"
run_edit edit-test "$PARAMS" "$WORK/transform-backrest.json"
check "backrest pivot transform result" "$WORK/transform-backrest.json.res" '
  expect(.ok == true and .changed == true and .read_only == false; "envelope") |
  expect(.result.scope == "object" and .result.moved_vertices == 8; "scope") |
  expect(.result.after.vertices == 8 and .result.after.edges == 12 and .result.after.faces == 6; "counts")
'
run_inspect edit-test "$WORK/inspect-after-backrest.json"
check_two "backrest transform leaves others unchanged" "$WORK/inspect-base.json" "$WORK/inspect-after-backrest.json" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect(othersSame($before; $after; ["Backrest","Cushion"]); "non-target parts changed") |
  expect(part($before; "Backrest").geometry == part($after; "Backrest").geometry; "backrest mesh changed") |
  expect(part($before; "Backrest").matrix != part($after; "Backrest").matrix; "backrest matrix unchanged") |
  expect(part($before; "Backrest").bounds != part($after; "Backrest").bounds; "backrest bounds unchanged") |
  expect(part($before; "Cushion").geometry == part($after; "Cushion").geometry; "cushion mesh changed") |
  expect(part($before; "Cushion").matrix != part($after; "Cushion").matrix; "cushion did not follow")
'
run_script edit-test "$WORK/points.js" '{"objects":[{"name":"Backrest","indices":[0,7]},{"name":"Cushion","indices":[0]}]}' "$WORK/pts1.json"
check_two "backrest pivot geometry" "$WORK/pts0.json.res" "$WORK/pts1.json.res" '
  ($a[0]) as $p0 | ($b[0]) as $p1 |
  ($p0.Backrest.points[0].world) as $pivot |
  ($p0.Backrest.points[1].world) as $oldp |
  ($p1.Backrest.points[1].world) as $newp |
  (25 * 3.141592653589793 / 180) as $a25 |
  ([$oldp[0]-$pivot[0], $oldp[1]-$pivot[1], $oldp[2]-$pivot[2]]) as $v0 |
  ([$newp[0]-$pivot[0], $newp[1]-$pivot[1], $newp[2]-$pivot[2]]) as $v1 |
  ([ $pivot[0] + $v0[0],
     $pivot[1] + $v0[1] * ($a25 | cos) - $v0[2] * ($a25 | sin),
     $pivot[2] + $v0[1] * ($a25 | sin) + $v0[2] * ($a25 | cos) ]) as $expected |
  ([ $p0.Cushion.origin[0],
     $pivot[1] + ($p0.Cushion.origin[1]-$pivot[1]) * ($a25 | cos) - ($p0.Cushion.origin[2]-$pivot[2]) * ($a25 | sin),
     $pivot[2] + ($p0.Cushion.origin[1]-$pivot[1]) * ($a25 | sin) + ($p0.Cushion.origin[2]-$pivot[2]) * ($a25 | cos) ]) as $expectedCushion |
  expect(vnear($p1.Backrest.points[0].world; $pivot; 1e-5); "hinge vertex moved") |
  expect(vnear($newp; $expected; 1e-4); "backrest vertex rotation wrong") |
  expect(vnear($p1.Cushion.origin; $expectedCushion; 1e-4); "cushion did not rotate with parent") |
  expect($p0.Cushion.local_location == $p1.Cushion.local_location and $p1.Cushion.parent == "Backrest"; "cushion local transform changed")
'

# ---------- vertex-level transform and scale ----------
run_edit edit-test '{"action":"transform","target":"transform-box","selection":{"by":"region","min":[0.9,6.7,0.5],"max":[1.1,6.9,0.7]},"translate":[0.2,0,0.1]}' "$WORK/transform-verts.json"
check "vertex transform result" "$WORK/transform-verts.json.res" '
  expect(.ok == true and .result.scope == "vertices" and .result.moved_vertices == 1; "scope") |
  expect(.result.after.vertices == 8 and boundsNear(.result.after.bounds; [0,6,0]; [1.2,6.8,0.7]; 1e-5); "after bounds")
'
run_inspect edit-test "$WORK/inspect-after-verts.json"
check_two "vertex transform unchanged others" "$WORK/inspect-after-backrest.json" "$WORK/inspect-after-verts.json" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect(othersSame($before; $after; ["TransformBox"]); "non-target changed") |
  expect(part($before; "TransformBox").geometry != part($after; "TransformBox").geometry; "target geometry unchanged") |
  expect(boundsNear(part($after; "TransformBox").bounds; [0,6,0]; [1.2,6.8,0.7]; 1e-5); "target bounds")
'
run_edit edit-test '{"action":"transform","target":"transform-box","scale":2}' "$WORK/transform-scale.json"
check "scale transform result" "$WORK/transform-scale.json.res" '
  expect(.ok == true and .result.scope == "object"; "scope") |
  expect(boundsNear(.result.after.bounds; [-0.6,5.6,-0.35]; [1.8,7.2,1.05]; 1e-5); "scale bounds")
'
run_inspect edit-test "$WORK/inspect-after-scale.json"
check_two "scale transform unchanged others" "$WORK/inspect-after-verts.json" "$WORK/inspect-after-scale.json" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect(othersSame($before; $after; ["TransformBox"]); "non-target changed") |
  expect(part($before; "TransformBox").geometry == part($after; "TransformBox").geometry; "scale changed mesh data")
'

# ---------- bevel with shared mesh data ----------
run_edit edit-test '{"action":"bevel","target":"shared-bevel-a","selection":{"by":"edge_angle","min_degrees":45},"width":0.1,"segments":1}' "$WORK/bevel.json"
check "bevel result" "$WORK/bevel.json.res" '
  expect(.ok == true; "ok") |
  expect(.result.width == 0.1 and .result.segments == 1 and .result.affect == "edges"; "options echoed") |
  expect(.result.after.vertices > 8 and .result.after.edges > 12 and .result.after.faces > 6; "topology grew")
'
run_inspect edit-test "$WORK/inspect-after-bevel.json"
check_two "bevel shared and non-target safety" "$WORK/inspect-after-scale.json" "$WORK/inspect-after-bevel.json" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect(othersSame($before; $after; ["SharedBevelA"]); "non-target or shared object changed") |
  expect(samePart($before; $after; "SharedBevelB"); "shared mesh object changed") |
  expect(part($before; "SharedBevelA").geometry != part($after; "SharedBevelA").geometry; "bevel geometry unchanged") |
  expect(part($before; "SharedBevelA").triangles < part($after; "SharedBevelA").triangles; "triangles did not grow") |
  expect(vnear(part($before; "SharedBevelA").bounds.min; part($after; "SharedBevelA").bounds.min; 1e-6) and vnear(part($before; "SharedBevelA").bounds.max; part($after; "SharedBevelA").bounds.max; 1e-6); "bevel changed bounds")
'

# ---------- extrusion on rotated object ----------
run_edit edit-test '{"action":"extrude","target":"extrude-box","selection":{"by":"normal","normal":[0,0,1],"min_dot":0.9},"offset":[0.3,0,0.5]}' "$WORK/extrude.json"
check "extrude result" "$WORK/extrude.json.res" '
  expect(.ok == true; "ok") |
  expect(.result.after.vertices == 12 and .result.after.edges == 20 and .result.after.faces == 10; "topology") |
  expect(boundsNear(.result.after.bounds; [2.4,0,0]; [3.3,0.8,0.9]; 1e-5); "world offset bounds")
'
run_inspect edit-test "$WORK/inspect-after-extrude.json"
check_two "extrude unchanged others" "$WORK/inspect-after-bevel.json" "$WORK/inspect-after-extrude.json" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect(othersSame($before; $after; ["ExtrudeBox"]); "non-target changed") |
  expect(boundsNear(part($after; "ExtrudeBox").bounds; [2.4,0,0]; [3.3,0.8,0.9]; 1e-5); "inspect bounds") |
  expect(part($before; "ExtrudeBox").geometry != part($after; "ExtrudeBox").geometry; "geometry unchanged")
'

# ---------- mirror ----------
run_edit edit-test '{"action":"mirror","target":"mirror-box","selection":{"by":"part"},"plane":{"point":[4,0,0],"normal":[1,0,0]}}' "$WORK/mirror.json"
check "mirror duplicate result" "$WORK/mirror.json.res" '
  expect(.ok == true and .result.duplicate == true; "duplicate default") |
  expect(.result.mirrored_vertices == 8 and .result.mirrored_faces == 6; "mirrored counts") |
  expect(.result.after.vertices == 16 and .result.after.edges == 24 and .result.after.faces == 12; "after topology") |
  expect(boundsNear(.result.after.bounds; [3.4,1,0]; [4.6,1.4,0.8]; 1e-5); "mirror bounds")
'
run_inspect edit-test "$WORK/inspect-after-mirror.json"
check_two "mirror unchanged others" "$WORK/inspect-after-extrude.json" "$WORK/inspect-after-mirror.json" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect(othersSame($before; $after; ["MirrorBox"]); "non-target changed") |
  expect(boundsNear(part($after; "MirrorBox").bounds; [3.4,1,0]; [4.6,1.4,0.8]; 1e-5); "inspect bounds") |
  expect(part($after; "MirrorBox").triangles == 24; "mirrored triangles")
'
"$BA" --runtime-dir "$RT" --session edit-test script.run --code \
  'const me = D.objects.get("MirrorBox").data; return {mats: Array.from(me.materials).map((m) => m && m.name), indices: Array.from(me.polygons).map((p) => p.material_index)};' \
  > "$WORK/mirror-mat.json"
if ! jq -e '.result.mats == ["MirrorMat"] and (.result.indices | all(. == 0))' "$WORK/mirror-mat.json" >/dev/null; then
  echo "FAIL: mirror did not preserve materials" >&2
  cat "$WORK/mirror-mat.json" >&2
  exit 1
fi
run_edit edit-test '{"action":"mirror","target":"mirror-inplace","selection":{"by":"part"},"plane":{"point":[0,0,0],"normal":[1,0,0]},"duplicate":false}' "$WORK/mirror-inplace.json"
check "mirror in place result" "$WORK/mirror-inplace.json.res" '
  expect(.ok == true and .result.duplicate == false; "duplicate false") |
  expect(.result.after.vertices == 8 and .result.after.edges == 12 and .result.after.faces == 6; "topology kept") |
  expect(boundsNear(.result.after.bounds; [-0.5,-0.3,0]; [0.2,0.4,0.2]; 1e-5); "reflected bounds")
'
run_inspect edit-test "$WORK/inspect-after-mirror-inplace.json"
check_two "in-place mirror unchanged others" "$WORK/inspect-after-mirror.json" "$WORK/inspect-after-mirror-inplace.json" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect(othersSame($before; $after; ["MirrorInPlace"]); "non-target changed") |
  expect(part($after; "MirrorInPlace").triangles == 12; "triangles") |
  expect(boundsNear(part($after; "MirrorInPlace").bounds; [-0.5,-0.3,0]; [0.2,0.4,0.2]; 1e-5); "inspect bounds")
'

# ---------- booleans on shared and distinct targets ----------
run_edit edit-test '{"action":"boolean","target":"bool-diff","operand":"tool-diff","operation":"difference"}' "$WORK/bool-diff.json"
check "boolean difference result" "$WORK/bool-diff.json.res" '
  expect(.ok == true and .result.operation == "difference" and .result.operand.id == "tool-diff"; "result") |
  expect(boundsNear(.result.after.bounds; [2,0,0]; [2.5,2,1]; 1e-5); "difference bounds")
'
run_inspect edit-test "$WORK/inspect-after-bool-diff.json"
check_two "difference safety" "$WORK/inspect-after-mirror-inplace.json" "$WORK/inspect-after-bool-diff.json" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect(othersSame($before; $after; ["BoolDiff"]); "non-target or shared operand changed") |
  expect(samePart($before; $after; "BoolUnion"); "shared bool mesh object changed") |
  expect(samePart($before; $after; "ToolDiff"); "boolean operand changed") |
  expect(boundsNear(part($after; "BoolDiff").bounds; [2,0,0]; [2.5,2,1]; 1e-5); "inspect bounds")
'
run_edit edit-test '{"action":"boolean","target":"bool-union","operand":"tool-union","operation":"union"}' "$WORK/bool-union.json"
check "boolean union result" "$WORK/bool-union.json.res" '
  expect(.ok == true and .result.operation == "union"; "result") |
  expect(boundsNear(.result.after.bounds; [2,3,-1]; [4,7,2]; 1e-5); "union bounds")
'
run_inspect edit-test "$WORK/inspect-after-bool-union.json"
check_two "union safety" "$WORK/inspect-after-bool-diff.json" "$WORK/inspect-after-bool-union.json" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect(othersSame($before; $after; ["BoolUnion"]); "non-target changed") |
  expect(samePart($before; $after; "ToolUnion"); "boolean operand changed") |
  expect(boundsNear(part($after; "BoolUnion").bounds; [2,3,-1]; [4,7,2]; 1e-5); "inspect bounds")
'
run_edit edit-test '{"action":"boolean","target":"bool-inter","operand":"tool-inter","operation":"intersect"}' "$WORK/bool-inter.json"
check "boolean intersect result" "$WORK/bool-inter.json.res" '
  expect(.ok == true and .result.operation == "intersect"; "result") |
  expect(boundsNear(.result.after.bounds; [2.5,8,0]; [3,9,1]; 1e-5); "intersect bounds")
'
run_inspect edit-test "$WORK/inspect-after-bool-inter.json"
check_two "intersection safety" "$WORK/inspect-after-bool-union.json" "$WORK/inspect-after-bool-inter.json" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect(othersSame($before; $after; ["BoolInter"]); "non-target changed") |
  expect(samePart($before; $after; "ToolInter"); "boolean operand changed") |
  expect(boundsNear(part($after; "BoolInter").bounds; [2.5,8,0]; [3,9,1]; 1e-5); "inspect bounds")
'

# ---------- no persistent selection state ----------
run_script edit-test "$WORK/state.js" '{}' "$WORK/state2.json"
check_two "object selection state preserved after edits" "$WORK/state0.json.res" "$WORK/state2.json.res" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect($after.mode == $before.mode and $after.mode == "OBJECT"; "mode changed") |
  expect($after.active == $before.active; "active object changed") |
  expect($after.selected == $before.selected; "selected objects changed") |
  expect($after.scale == $before.scale; "scale changed")
'
"$BA" --runtime-dir "$RT" --session edit-test script.run --code \
  'const out = {}; for (const name of ["BoolDiff","BoolUnion","BoolInter"]) out[name] = D.objects.get(name).modifiers.length; return out;' \
  > "$WORK/mods.json"
if ! jq -e '.result == {"BoolDiff":0,"BoolUnion":0,"BoolInter":0}' "$WORK/mods.json" >/dev/null; then
  echo "FAIL: temporary boolean modifier left behind" >&2
  cat "$WORK/mods.json" >&2
  exit 1
fi

# ---------- metric parent scale 100 and METRIC 0.01 ----------
"$BA" --runtime-dir "$RT" --session edit-metric session.reset --width 320 --height 240 >/dev/null
"$BA" --runtime-dir "$RT" --session edit-metric script.run --path "$WORK/setup-metric.js" >/dev/null
run_inspect edit-metric "$WORK/metric-base.json"
run_script edit-metric "$WORK/state.js" '{}' "$WORK/metric-state0.json"
run_script edit-metric "$WORK/points.js" '{"objects":[{"name":"BackrestMetric","indices":[0,7]},{"name":"CushionMetric","indices":[0]},{"name":"MetricCube","indices":"all"}]}' "$WORK/metric-pts0.json"

run_edit edit-metric '{"action":"preview","target":"backrest-metric"}' "$WORK/metric-preview.json"
check_two "metric preview matches inspect" "$WORK/metric-preview.json.res" "$WORK/metric-base.json" '
  ($a[0]) as $p | (part($b[0]; "BackrestMetric")) as $i |
  expect($p.ok == true and near($p.summary.scale; 0.01; 1e-6); "metric scale") |
  expect(vnear($p.summary.bounds.min; $i.bounds.min; 1e-7) and vnear($p.summary.bounds.max; $i.bounds.max; 1e-7); "bounds")
'
run_edit edit-metric '{"action":"preview","target":"backrest-metric","selection":{"by":"region","min":[-0.001,-0.001,-0.001],"max":[0.001,0.001,0.001],"space":"local"}}' "$WORK/metric-local.json"
check_two "metric local selection" "$WORK/metric-local.json.res" "$WORK/metric-pts0.json.res" '
  ($a[0]) as $p | ($b[0].BackrestMetric.points[0].world) as $w |
  expect($p.ok == true and $p.summary.vertices.selected == 1; "one vertex") |
  expect(vnear($p.samples.vertices[0].location; $w; 1e-5); "world location")
'
check "metric parent scale inspect" "$WORK/metric-base.json" '
  expect(near(.scale; 0.01; 1e-6); "scale") |
  expect(part(.; "BackrestMetric").parent == "tall-root"; "empty parent")
'
METRIC_PIVOT="$(jq -c '.BackrestMetric.points[0].world' "$WORK/metric-pts0.json.res")"
METRIC_PARAMS="$(jq -n --argjson pivot "$METRIC_PIVOT" '{action:"transform",target:"backrest-metric",rotate:{axis:[1,0,0],angle_deg:20},pivot:$pivot}')"
run_edit edit-metric "$METRIC_PARAMS" "$WORK/metric-transform.json"
check "metric parent transform result" "$WORK/metric-transform.json.res" '
  expect(.ok == true and .result.scope == "object"; "scope") |
  expect(.result.after.vertices == 8; "counts")
'
run_inspect edit-metric "$WORK/metric-after-transform.json"
check_two "metric parent transform safety" "$WORK/metric-base.json" "$WORK/metric-after-transform.json" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect(othersSame($before; $after; ["BackrestMetric","CushionMetric"]); "non-target changed") |
  expect(part($before; "BackrestMetric").geometry == part($after; "BackrestMetric").geometry; "mesh changed") |
  expect(part($before; "BackrestMetric").matrix != part($after; "BackrestMetric").matrix; "matrix unchanged") |
  expect(part($before; "CushionMetric").matrix != part($after; "CushionMetric").matrix; "child did not follow")
'
run_script edit-metric "$WORK/points.js" '{"objects":[{"name":"BackrestMetric","indices":[0,7]},{"name":"CushionMetric","indices":[0]}]}' "$WORK/metric-pts1.json"
check_two "metric parent pivot math" "$WORK/metric-pts0.json.res" "$WORK/metric-pts1.json.res" '
  ($a[0]) as $p0 | ($b[0]) as $p1 |
  ($p0.BackrestMetric.points[0].world) as $pivot |
  ($p0.BackrestMetric.points[1].world) as $oldp |
  ($p1.BackrestMetric.points[1].world) as $newp |
  (20 * 3.141592653589793 / 180) as $a20 |
  ([$oldp[0]-$pivot[0], $oldp[1]-$pivot[1], $oldp[2]-$pivot[2]]) as $v0 |
  ([ $pivot[0] + $v0[0],
     $pivot[1] + $v0[1] * ($a20 | cos) - $v0[2] * ($a20 | sin),
     $pivot[2] + $v0[1] * ($a20 | sin) + $v0[2] * ($a20 | cos) ]) as $expected |
  ([ $p0.CushionMetric.origin[0],
     $pivot[1] + ($p0.CushionMetric.origin[1]-$pivot[1]) * ($a20 | cos) - ($p0.CushionMetric.origin[2]-$pivot[2]) * ($a20 | sin),
     $pivot[2] + ($p0.CushionMetric.origin[1]-$pivot[1]) * ($a20 | sin) + ($p0.CushionMetric.origin[2]-$pivot[2]) * ($a20 | cos) ]) as $expectedCushion |
  expect(vnear($p1.BackrestMetric.points[0].world; $pivot; 1e-4); "hinge moved") |
  expect(vnear($newp; $expected; 1e-3); "rotation wrong") |
  expect(vnear($p1.CushionMetric.origin; $expectedCushion; 1e-3); "child did not follow") |
  expect($p0.CushionMetric.local_location == $p1.CushionMetric.local_location; "child local changed")
'

run_edit edit-metric '{"action":"extrude","target":"metric-extrude","selection":{"by":"normal","normal":[0,0,1],"min_dot":0.9},"offset":[0,0,0.1]}' "$WORK/metric-extrude.json"
check_two "metric extrude world offset" "$WORK/metric-extrude.json.res" "$WORK/metric-base.json" '
  ($a[0]) as $r | (part($b[0]; "MetricExtrude")) as $before |
  expect($r.ok == true; "ok") |
  expect(vnear($r.result.after.bounds.min; $before.bounds.min; 1e-5); "min bounds changed") |
  expect(vnear($r.result.after.bounds.max; [$before.bounds.max[0], $before.bounds.max[1], $before.bounds.max[2] + 0.1]; 1e-5); "z offset wrong")
'
run_inspect edit-metric "$WORK/metric-after-extrude.json"
check_two "metric extrude inspect" "$WORK/metric-after-transform.json" "$WORK/metric-after-extrude.json" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect(othersSame($before; $after; ["MetricExtrude"]); "non-target changed")
'

run_edit edit-metric '{"action":"bevel","target":"metric-cube","selection":{"by":"edge_angle","min_degrees":45},"width":0.05,"segments":1}' "$WORK/metric-bevel.json"
check "metric bevel result" "$WORK/metric-bevel.json.res" '
  expect(.ok == true; "ok") |
  expect(.result.after.vertices == 24 and .result.after.faces == 26; "topology")
'
run_inspect edit-metric "$WORK/metric-after-bevel.json"
check_two "metric bevel bounds and safety" "$WORK/metric-after-extrude.json" "$WORK/metric-after-bevel.json" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect(othersSame($before; $after; ["MetricCube"]); "non-target changed") |
  expect(part($before; "MetricCube").geometry != part($after; "MetricCube").geometry; "geometry unchanged") |
  expect(vnear(part($before; "MetricCube").bounds.min; part($after; "MetricCube").bounds.min; 1e-6) and vnear(part($before; "MetricCube").bounds.max; part($after; "MetricCube").bounds.max; 1e-6); "bounds changed")
'
run_script edit-metric "$WORK/points.js" '{"objects":[{"name":"MetricCube","indices":"all"}]}' "$WORK/metric-cube-after.json"
check_two "metric bevel width uses world metres" "$WORK/metric-pts0.json.res" "$WORK/metric-cube-after.json.res" '
  ($a[0].MetricCube.points | map(.world)) as $corners |
  ($b[0].MetricCube.points | map(.world)) as $verts |
  def dist2($p; $q): (($p[0]-$q[0])*($p[0]-$q[0]) + ($p[1]-$q[1])*($p[1]-$q[1]) + ($p[2]-$q[2])*($p[2]-$q[2]));
  ([ $verts[] as $v | (($corners | map(dist2($v; .)) | min) | sqrt) ]) as $nearest |
  expect(($verts | length) == 24; "vertex count") |
  expect(all($nearest[]; near(. ; 0.070710678; 1e-4)); "bevel width did not use metric world scale")
'

run_script edit-metric "$WORK/state.js" '{}' "$WORK/metric-state1.json"
check_two "metric selection state preserved" "$WORK/metric-state0.json.res" "$WORK/metric-state1.json.res" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect($after.mode == "OBJECT" and $after.active == $before.active and $after.selected == $before.selected; "selection state changed")
'

# ---------- loss guards: nonuniform/sheared bevel and mirror data ----------
"$BA" --runtime-dir "$RT" --session edit-guards session.reset --width 320 --height 240 >/dev/null
"$BA" --runtime-dir "$RT" --session edit-guards script.run --path "$WORK/setup-guards.js" >/dev/null
snapshot_save edit-guards guard-base
run_inspect edit-guards "$WORK/guard-base.json"
run_script edit-guards "$WORK/guard-state.js" '{}' "$WORK/guard-state0.json"

run_edit edit-guards '{"action":"bevel","target":"bevel-nonuniform","selection":{"by":"part"},"width":0.01}' "$WORK/guard-nonuniform.json"
check "bevel rejects nonuniform world scale" "$WORK/guard-nonuniform.json.res" '
  expect(.ok == false and .changed == false and .error.code == "UNSUPPORTED_BEVEL_TRANSFORM"; "error envelope") |
  expect(.error.message | test("nonuniform"); "message names nonuniform") |
  expect(.error.hint | test("uniform") and test("scale"); "actionable hint")
'
run_edit edit-guards '{"action":"bevel","target":"bevel-sheared","selection":{"by":"part"},"width":0.01}' "$WORK/guard-sheared.json"
check "bevel rejects sheared world transform" "$WORK/guard-sheared.json.res" '
  expect(.ok == false and .changed == false and .error.code == "UNSUPPORTED_BEVEL_TRANSFORM"; "error envelope") |
  expect(.error.message | test("sheared"); "message names shear") |
  expect(.error.hint | test("uniform") and test("rotation"); "actionable hint")
'
run_edit edit-guards '{"action":"mirror","target":"mirror-vg","selection":{"by":"part"},"plane":{"point":[5,0,0],"normal":[1,0,0]}}' "$WORK/guard-mirror-vg.json"
check "mirror rejects vertex groups" "$WORK/guard-mirror-vg.json.res" '
  expect(.ok == false and .changed == false and .error.code == "UNSUPPORTED_MIRROR_DATA"; "error envelope") |
  expect(.error.message | test("vertex groups") and test("Pin"); "message names vertex group") |
  expect(.error.details.vertex_groups == ["Pin"]; "details") |
  expect(.error.hint | test("vertex groups"); "actionable hint")
'
run_edit edit-guards '{"action":"mirror","target":"mirror-sk","selection":{"by":"part"},"plane":{"point":[5,0,0],"normal":[1,0,0]}}' "$WORK/guard-mirror-sk.json"
check "mirror rejects shape keys" "$WORK/guard-mirror-sk.json.res" '
  expect(.ok == false and .changed == false and .error.code == "UNSUPPORTED_MIRROR_DATA"; "error envelope") |
  expect(.error.message | test("shape keys") and test("Smile"); "message names shape keys") |
  expect(.error.details.shape_keys == ["Basis","Smile"]; "details") |
  expect(.error.hint | test("shape keys"); "actionable hint")
'
run_edit edit-guards '{"action":"mirror","target":"mirror-attr","selection":{"by":"part"},"plane":{"point":[5,0,0],"normal":[1,0,0]}}' "$WORK/guard-mirror-attr.json"
check "mirror rejects user attributes" "$WORK/guard-mirror-attr.json.res" '
  expect(.ok == false and .changed == false and .error.code == "UNSUPPORTED_MIRROR_DATA"; "error envelope") |
  expect(.error.message | test("attributes") and test("mass") and test("Paint"); "message names attributes") |
  expect((.error.details.attributes | index("mass")) != null and (.error.details.attributes | index("Paint")) != null; "details") |
  expect(.error.hint | test("user attributes"); "actionable hint")
'
run_edit edit-guards '{"action":"transform","target":"transform-rotated","scale":[2,1,1]}' "$WORK/guard-rot-shear.json"
check "transform rejects rotated shear" "$WORK/guard-rot-shear.json.res" '
  expect(.ok == false and .changed == false and .error.code == "UNREPRESENTABLE_TRANSFORM"; "error envelope") |
  expect(.error.message | test("shear"); "message names shear") |
  expect(.error.hint | test("vertex selection") and test("align"); "actionable hint")
'
run_edit edit-guards '{"action":"transform","target":"transform-delta-shear","scale":[2,1,1]}' "$WORK/guard-delta-shear.json"
check "transform rejects delta_scale shear" "$WORK/guard-delta-shear.json.res" '
  expect(.ok == false and .changed == false and .error.code == "UNREPRESENTABLE_TRANSFORM"; "error envelope") |
  expect(.error.hint | test("vertex selection"); "actionable hint")
'
run_edit edit-guards '{"action":"transform","target":"parent-rotate","rotate":{"axis":[0,0,1],"angle_deg":45}}' "$WORK/guard-parent-shear.json"
check "transform rejects nonuniform parent shear" "$WORK/guard-parent-shear.json.res" '
  expect(.ok == false and .changed == false and .error.code == "UNREPRESENTABLE_TRANSFORM"; "error envelope") |
  expect(.error.hint | test("vertex selection"); "actionable hint")
'
snapshot_unchanged edit-guards guard-base "bevel, mirror or transform guards changed the scene"
run_inspect edit-guards "$WORK/guard-after-errors.json"
if ! cmp -s <(jq -S . "$WORK/guard-base.json") <(jq -S . "$WORK/guard-after-errors.json"); then
  echo "FAIL: rejected guard inputs changed inspect.js output" >&2
  exit 1
fi
run_script edit-guards "$WORK/guard-state.js" '{}' "$WORK/guard-state1.json"
check_two "rejected mirror targets keep metadata" "$WORK/guard-state0.json.res" "$WORK/guard-state1.json.res" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect($after == $before; "vertex group, shape key or attribute metadata changed") |
  expect($after.vgCount == 1 and $after.vgName == "Pin" and near($after.vgWeight; 0.5; 1e-9); "vertex group lost") |
  expect($after.shapeKeys == ["Basis","Smile"]; "shape keys lost") |
  expect(($after.attrs | index("mass")) != null and ($after.attrs | index("Paint")) != null; "attributes lost")
'

run_inspect edit-guards "$WORK/guard-before-transform-ok.json"
run_edit edit-guards '{"action":"transform","target":"transform-delta","scale":[2,1,1]}' "$WORK/guard-delta-ok.json"
check "delta_scale representable transform" "$WORK/guard-delta-ok.json.res" '
  expect(.ok == true and .result.scope == "object"; "scope") |
  expect(boundsNear(.result.after.bounds; [3,-0.5,-0.5]; [7,0.5,0.5]; 1e-5); "bounds")
'
run_inspect edit-guards "$WORK/guard-after-delta-ok.json"
check_two "delta_scale transform safety" "$WORK/guard-before-transform-ok.json" "$WORK/guard-after-delta-ok.json" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect(othersSame($before; $after; ["TransformDelta"]); "non-target changed") |
  expect(boundsNear(part($after; "TransformDelta").bounds; [3,-0.5,-0.5]; [7,0.5,0.5]; 1e-5); "inspect bounds")
'
run_edit edit-guards '{"action":"transform","target":"parent-translate","translate":[0.5,0.3,0]}' "$WORK/guard-parent-translate-ok.json"
check "nonuniform parent translation" "$WORK/guard-parent-translate-ok.json.res" '
  expect(.ok == true and .result.scope == "object"; "scope") |
  expect(boundsNear(.result.after.bounds; [-0.5,5.8,-0.5]; [1.5,6.8,0.5]; 1e-5); "bounds")
'
run_inspect edit-guards "$WORK/guard-after-parent-translate-ok.json"
check_two "nonuniform parent translation safety" "$WORK/guard-after-delta-ok.json" "$WORK/guard-after-parent-translate-ok.json" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect(othersSame($before; $after; ["ParentTranslate"]); "non-target changed") |
  expect(boundsNear(part($after; "ParentTranslate").bounds; [-0.5,5.8,-0.5]; [1.5,6.8,0.5]; 1e-5); "inspect bounds")
'
run_edit edit-guards '{"action":"transform","target":"parent-scale","scale":[2,1,1]}' "$WORK/guard-parent-scale-ok.json"
check "nonuniform parent scale" "$WORK/guard-parent-scale-ok.json.res" '
  expect(.ok == true and .result.scope == "object"; "scope") |
  expect(boundsNear(.result.after.bounds; [-2,7.5,-0.5]; [2,8.5,0.5]; 1e-5); "bounds")
'
run_inspect edit-guards "$WORK/guard-after-parent-scale-ok.json"
check_two "nonuniform parent scale safety" "$WORK/guard-after-parent-translate-ok.json" "$WORK/guard-after-parent-scale-ok.json" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect(othersSame($before; $after; ["ParentScale"]); "non-target changed") |
  expect(boundsNear(part($after; "ParentScale").bounds; [-2,7.5,-0.5]; [2,8.5,0.5]; 1e-5); "inspect bounds")
'

run_inspect edit-guards "$WORK/guard-before-leg.json"
run_script edit-guards "$WORK/leg-state.js" '{}' "$WORK/leg-state0.json"
run_edit edit-guards '{"action":"mirror","target":"mirror-leg","selection":{"by":"part"},"plane":{"point":[1,4,0],"normal":[1,0,0]}}' "$WORK/guard-leg.json"
check "chair-style leg mirrors with materials and props" "$WORK/guard-leg.json.res" '
  expect(.ok == true and .result.mirrored_vertices == 8 and .result.mirrored_faces == 6; "mirror counts") |
  expect(.result.after.vertices == 16 and .result.after.faces == 12; "topology") |
  expect(boundsNear(.result.after.bounds; [-0.2,3.9,0]; [2.2,4.1,0.5]; 1e-5); "bounds")
'
run_inspect edit-guards "$WORK/guard-after-leg.json"
check_two "leg mirror leaves other parts unchanged" "$WORK/guard-before-leg.json" "$WORK/guard-after-leg.json" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect(othersSame($before; $after; ["MirrorLeg"]); "non-target changed") |
  expect(boundsNear(part($after; "MirrorLeg").bounds; [-0.2,3.9,0]; [2.2,4.1,0.5]; 1e-5); "inspect bounds")
'
run_script edit-guards "$WORK/leg-state.js" '{}' "$WORK/leg-state1.json"
check_two "leg mirror preserves materials and mesh props" "$WORK/leg-state0.json.res" "$WORK/leg-state1.json.res" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect($after.meshProps == $before.meshProps and $after.meshProps.bk_id == "mirror-leg/mesh" and $after.meshProps.bk_label == "Mirror Leg Mesh" and $after.meshProps.bk_object_id == "mirror-leg"; "mesh props") |
  expect($after.obId == $before.obId and $after.obLabel == $before.obLabel; "object props") |
  expect($after.mats == ["MirrorLegFrame","MirrorLegHardware"]; "materials") |
  expect($after.matIdx == [0,1,0,1,0,1,0,1,0,1,0,1]; "face material assignments") |
  expect($after.smooth == ([1,1,1,1,1,1,1,1,1,1,1,1]); "smooth flags") |
  expect(($after.attrs | index("material_index")) != null; "material_index attribute")
'

run_inspect edit-guards "$WORK/guard-before-uv.json"
run_edit edit-guards '{"action":"mirror","target":"mirror-uv","selection":{"by":"part"},"plane":{"point":[1,0,0],"normal":[1,0,0]}}' "$WORK/guard-uv-mirror.json"
check "ordinary UV mesh mirrors" "$WORK/guard-uv-mirror.json.res" '
  expect(.ok == true and .result.duplicate == true; "mirror succeeded") |
  expect(.result.mirrored_vertices == 4 and .result.mirrored_faces == 1; "mirrored counts") |
  expect(.result.after.vertices == 8 and .result.after.faces == 2; "topology") |
  expect(boundsNear(.result.after.bounds; [0,-3,0]; [2,-2.6,0]; 1e-5); "mirror bounds")
'
run_inspect edit-guards "$WORK/guard-after-uv.json"
check_two "UV mirror leaves guards unchanged" "$WORK/guard-before-uv.json" "$WORK/guard-after-uv.json" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect(othersSame($before; $after; ["MirrorUV"]); "non-target changed") |
  expect(boundsNear(part($after; "MirrorUV").bounds; [0,-3,0]; [2,-2.6,0]; 1e-5); "inspect bounds")
'
run_script edit-guards "$WORK/uv-state.js" '{}' "$WORK/uv-state.json"
check "UV layers preserved on mirrored mesh" "$WORK/uv-state.json.res" '
  expect(.layers == 1 and .name == "UVMap" and .vertices == 8 and .faces == 2; "UV metadata") |
  expect(.values == [[0,0],[0.1,0.2],[0.2,0.4],[0.3,0.6],[0.3,0.6],[0.2,0.4],[0.1,0.2],[0,0]]; "UV values")
'

echo "ok: edit backend checks passed"
