#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
EDIT="$ROOT/scripts/edit.js"
INSPECT="$ROOT/scripts/inspect.js"

BA="${BK_BA:-ba}"
if ! command -v "$BA" >/dev/null 2>&1; then
  echo "tests/mesh.sh: Baku 0.7.5 not found; set BK_BA or add ba to PATH (see docs/runtime.md)" >&2
  exit 1
fi
VERSION="$("$BA" --version)"
case "$VERSION" in
  "ba 0.7.5 "*) ;;
  *)
    echo "tests/mesh.sh: requires Baku 0.7.5, got: $VERSION" >&2
    exit 1
    ;;
esac

WORK="$(mktemp -d "${TMPDIR:-/tmp}/bm.XXXXXX")"
RT="$WORK/r"
mkdir -p "$RT"
cleanup() {
  "$BA" --runtime-dir "$RT" --session mesh-test session.shutdown >/dev/null 2>&1 || true
  "$BA" --runtime-dir "$RT" --session mesh-reopen session.shutdown >/dev/null 2>&1 || true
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
def boundsNear($b; $min; $max; $tol):
  $b != null and vnear($b.min; $min; $tol) and vnear($b.max; $max; $tol);
def isError($code):
  .ok == false and .changed == false and .error.code == $code and
  (.error.message | type == "string" and length > 0) and
  (.error.hint | type == "string" and length > 0);
def zeroIssues:
  .suspect_normals.count == 0 and .degenerate_faces.count == 0 and .non_manifold_edges.count == 0;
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
  run_script "$1" "$EDIT" "$2" "$3"
}

run_inspect() {
  run_script "$1" "$INSPECT" '{}' "$2"
}

snapshot_save() {
  "$BA" --runtime-dir "$RT" --session "$1" snapshot.save --name "$2" >/dev/null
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
  run_edit mesh-test "$params" "$out"
  if ! jq -e --arg code "$code" "$(cat "$WORK/lib.jq")"$'\n''isError($code)' "$out.res" >"$WORK/jq.out" 2>&1; then
    echo "FAIL: $msg" >&2
    cat "$out.res" >&2
    cat "$WORK/jq.out" >&2
    exit 1
  fi
}

cat > "$WORK/setup.js" <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.01;

const foot = [[0, 0], [80, 0], [80, 28], [35, 28], [35, 50], [0, 50]];
const verts = [];
for (const z of [0, 30]) for (const p of foot) verts.push([p[0], p[1], z]);
const faces = [[5, 4, 3, 2, 1, 0], [6, 7, 8, 9, 10, 11]];
for (let i = 0; i < 6; i++) faces.push([i, (i + 1) % 6, (i + 1) % 6 + 6, i + 6]);

const mesh = D.meshes.new("AsymmetricBracketData");
mesh.from_pydata(verts, [], faces);
mesh.update();
const steel = D.materials.new("Steel");
const copper = D.materials.new("Copper");
mesh.materials.append(steel);
mesh.materials.append(copper);
const faceMaterials = [0, 1, 0, 0, 0, 0, 0, 0];
for (let i = 0; i < mesh.polygons.length; i++) mesh.polygons[i].material_index = faceMaterials[i];

const bracket = D.objects.new("AsymmetricBracket", mesh);
C.scene.collection.objects.link(bracket);
bracket["bk_id"] = "enclosure/bracket";
bracket.location = [30, -20, 10];
bracket.rotation_euler = [0, 0, Math.PI / 2];
bracket.scale = [0.5, 0.5, 0.5];

const squashedMesh = D.meshes.new("SquashedBracketData");
squashedMesh.from_pydata(
  [[0, 0, 0], [40, 0, 0], [40, 40, 0], [0, 40, 0],
   [0, 0, 20], [40, 0, 20], [40, 40, 20], [0, 40, 20]],
  [],
  [[0, 3, 2, 1], [4, 5, 6, 7], [0, 1, 5, 4], [1, 2, 6, 5], [2, 3, 7, 6], [3, 0, 4, 7]]
);
squashedMesh.update();
const squashed = D.objects.new("SquashedBracket", squashedMesh);
C.scene.collection.objects.link(squashed);
squashed["bk_id"] = "enclosure/squashed";
squashed.location = [0, 30, 0];
squashed.scale = [1, 0.5, 1];

function addQuadSheet(name, id, loc) {
  const me = D.meshes.new(name + "Data");
  me.from_pydata(
    [[0, 0, 0], [20, 0, 0], [40, 0, 0], [0, 0, 20], [20, 0, 20], [40, 0, 20]],
    [],
    [[0, 3, 4, 1], [1, 4, 5, 2]]
  );
  me.update();
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  ob["bk_id"] = id;
  if (loc) ob.location = loc;
  return ob;
}
addQuadSheet("OpenSheet", "probe/open-sheet", [0, 80, 0]);
addQuadSheet("AdjacentRegion", "probe/adj-region", [0, 90, 0]);
addQuadSheet("AdjacentIndividual", "probe/adj-ind", [0, 100, 0]);

bpy.ops.mesh.primitive_cube_add({size: 100, location: [0, 60, 0]});
const curvatureCube = C.active_object;
curvatureCube.name = "CurvatureCube";
curvatureCube["bk_id"] = "probe/curvature-cube";

bpy.ops.mesh.primitive_cube_add({size: 50, location: [0, 70, 0]});
const primitiveCube = C.active_object;
primitiveCube.name = "PrimitiveCube";
primitiveCube["bk_id"] = "probe/primitive-cube";
primitiveCube.data["bk_marker"] = "untouched";

function unitCubeData(name) {
  const me = D.meshes.new(name);
  me.from_pydata(
    [[-25, -25, -25], [25, -25, -25], [25, 25, -25], [-25, 25, -25],
     [-25, -25, 25], [25, -25, 25], [25, 25, 25], [-25, 25, 25]],
    [],
    [[0, 3, 2, 1], [4, 5, 6, 7], [0, 1, 5, 4], [1, 2, 6, 5], [2, 3, 7, 6], [3, 0, 4, 7]]
  );
  me.update();
  return me;
}

const zeroMesh = unitCubeData("ZeroScaleData");
const zero = D.objects.new("ZeroScale", zeroMesh);
C.scene.collection.objects.link(zero);
zero["bk_id"] = "probe/zero-scale";
zero.location = [0, 110, 0];
zero.scale = [1, 0, 1];

const sharedMesh = unitCubeData("SharedNoopData");
const sharedA = D.objects.new("SharedNoopA", sharedMesh);
C.scene.collection.objects.link(sharedA);
sharedA["bk_id"] = "probe/shared-noop";
sharedA.location = [0, 120, 0];
const sharedB = D.objects.new("SharedNoopB", sharedMesh);
C.scene.collection.objects.link(sharedB);
sharedB["bk_id"] = "probe/shared-noop-mate";
sharedB.location = [80, 120, 0];

bpy.ops.object.select_all({action: "DESELECT"});
bracket.select_set(true);
C.view_layer.objects.active = bracket;
C.view_layer.update();
return { objects: Array.from(C.scene.objects).length };
JS

cat > "$WORK/state.js" <<'JS'
const out = {};
for (const name of ["AsymmetricBracket", "SquashedBracket"]) {
  const ob = D.objects.get(name);
  const me = ob.data;
  out[name] = {
    active: C.view_layer.objects.active ? C.view_layer.objects.active.name : null,
    selected: Array.from(C.selected_objects || []).map((o) => o.name).sort(),
    matrix: Array.from(ob.matrix_world).flat(),
    vertices: Array.from(me.vertices).map((v) => (v.select ? "1" : "0")).join(""),
    edges: Array.from(me.edges).map((e) => (e.select ? "1" : "0")).join(""),
    faces: Array.from(me.polygons).map((p) => (p.select ? "1" : "0")).join(""),
  };
}
return out;
JS

cat > "$WORK/post-state.js" <<'JS'
const ob = D.objects.get("AsymmetricBracket");
const me = ob.data;
const slots = Array.from(ob.material_slots, (slot) => slot.material ? slot.material.name : null);
const faceCounts = {};
for (const poly of me.polygons) {
  const key = String(poly.material_index);
  faceCounts[key] = (faceCounts[key] || 0) + 1;
}
return {
  slots: slots,
  faceCounts: faceCounts,
  vertices: me.vertices.length,
  edges: me.edges.length,
  faces: me.polygons.length,
  selected: Array.from(C.selected_objects || []).map((o) => o.name).sort(),
};
JS

cat > "$WORK/shared-state.js" <<'JS'
const a = D.objects.get("SharedNoopA");
const b = D.objects.get("SharedNoopB");
const p = D.objects.get("PrimitiveCube");
const pme = p.data;
return {
  shared: a.data === b.data,
  aData: a.data.name,
  bData: b.data.name,
  users: a.data.users,
  marker: pme["bk_marker"],
  primitiveVertices: Array.from(pme.vertices, (v) => [v.co.x, v.co.y, v.co.z]),
  primitiveFaces: Array.from(pme.polygons, (f) => Array.from(f.vertices)),
  primitiveEdges: pme.edges.length,
};
JS

"$BA" --runtime-dir "$RT" --session mesh-test session.reset --width 320 --height 240 >/dev/null
"$BA" --runtime-dir "$RT" --session mesh-test script.run --path "$WORK/setup.js" >/dev/null
snapshot_save mesh-test base
run_script mesh-test "$WORK/state.js" '{}' "$WORK/state0.json"
run_script mesh-test "$WORK/shared-state.js" '{}' "$WORK/shared0.json"
run_inspect mesh-test "$WORK/inspect0.json"

# ---------- material selection: name and slot on the asymmetric metric part ----------
run_edit mesh-test '{"action":"preview","target":"enclosure/bracket","selection":{"by":"material","material":"Copper"}}' "$WORK/preview-copper.json"
check "material name selection preview" "$WORK/preview-copper.json.res" '
  expect(.ok == true and .action == "preview" and .read_only == true and .changed == false; "envelope") |
  expect(.target == {id:"enclosure/bracket",label:"AsymmetricBracket",name:"AsymmetricBracket",type:"MESH"}; "target metadata") |
  expect(.selection == {by:"material",material:"Copper"}; "normalized selection") |
  expect(.summary.vertices == {selected:6,total:12}; "vertex counts") |
  expect(.summary.edges == {selected:6,total:18}; "edge counts") |
  expect(.summary.faces == {selected:1,total:8}; "face counts") |
  expect(near(.summary.scale; 0.01; 1e-7); "metric scale") |
  expect(boundsNear(.summary.bounds; [0.05,-0.2,0.25]; [0.3,0.2,0.25]; 1e-5); "world bounds") |
  expect(vnear(.summary.location; [0.17,-0.008333333,0.25]; 1e-5); "centroid") |
  expect((.samples.vertices | length) == 6; "sample cap/count") |
  expect(vnear(.samples.vertices[0].location; [0.3,-0.2,0.25]; 1e-5); "first vertex") |
  expect(vnear(.samples.vertices[5].location; [0.05,-0.2,0.25]; 1e-5); "last vertex")
'

run_edit mesh-test '{"action":"preview","target":"enclosure/bracket","selection":{"by":"material","material":1}}' "$WORK/preview-copper-slot.json"
check_two "material slot 1 matches material name" "$WORK/preview-copper.json.res" "$WORK/preview-copper-slot.json.res" '
  ($a[0]) as $name | ($b[0]) as $slot |
  expect($slot.ok == true and $slot.selection == {by:"material",material:1}; "slot descriptor") |
  expect($slot.summary == $name.summary and $slot.samples == $name.samples; "slot selection payload")
'

run_edit mesh-test '{"action":"preview","target":"enclosure/bracket","selection":{"by":"material","material":0}}' "$WORK/preview-steel-slot.json"
check "material slot 0 selects all supporting geometry" "$WORK/preview-steel-slot.json.res" '
  expect(.ok == true and .selection == {by:"material",material:0}; "slot 0 descriptor") |
  expect(.summary.vertices == {selected:12,total:12}; "vertex counts") |
  expect(.summary.edges == {selected:18,total:18}; "edge counts") |
  expect(.summary.faces == {selected:7,total:8}; "face counts") |
  expect(boundsNear(.summary.bounds; [0.05,-0.2,0.1]; [0.3,0.2,0.25]; 1e-5); "bounds") |
  expect(vnear(.summary.location; [0.17,-0.008333333,0.175]; 1e-5); "centroid")
'

run_edit mesh-test '{"action":"preview","target":"enclosure/bracket","selection":{"by":"material","material":"Steel"}}' "$WORK/preview-steel-name.json"
check_two "material slot 0 matches material name" "$WORK/preview-steel-slot.json.res" "$WORK/preview-steel-name.json.res" '
  ($a[0]) as $slot | ($b[0]) as $name |
  expect($name.ok == true and $name.selection == {by:"material",material:"Steel"}; "name descriptor") |
  expect($name.summary == $slot.summary and $name.samples == $slot.samples; "name selection payload")
'

# ---------- boundary, curvature, length, area ----------
run_edit mesh-test '{"action":"preview","target":"probe/open-sheet","selection":{"by":"boundary"}}' "$WORK/sel-boundary.json"
check "boundary selects open edges and endpoints only" "$WORK/sel-boundary.json.res" '
  expect(.ok == true and .selection == {by:"boundary"}; "envelope") |
  expect(.summary.vertices == {selected:6,total:6}; "vertices") |
  expect(.summary.edges == {selected:6,total:7}; "edges") |
  expect(.summary.faces == {selected:0,total:2}; "faces") |
  expect(boundsNear(.summary.bounds; [0,0.8,0]; [0.4,0.8,0.2]; 1e-5); "world bounds") |
  expect(vnear(.summary.location; [0.2,0.8,0.1]; 1e-5); "centroid")
'

run_edit mesh-test '{"action":"preview","target":"probe/curvature-cube","selection":{"by":"curvature","min":1.5}}' "$WORK/sel-curvature.json"
check "curvature selects closed high-curvature corners" "$WORK/sel-curvature.json.res" '
  expect(.ok == true and .selection == {by:"curvature",min:1.5}; "envelope") |
  expect(.summary.vertices == {selected:8,total:8}; "vertices") |
  expect(.summary.edges == {selected:12,total:12}; "edges") |
  expect(.summary.faces == {selected:6,total:6}; "faces")
'

run_edit mesh-test '{"action":"preview","target":"probe/open-sheet","selection":{"by":"length","min":0.19,"max":0.21}}' "$WORK/sel-length.json"
check "length selects edges in world metres" "$WORK/sel-length.json.res" '
  expect(.ok == true and .selection == {by:"length",min:0.19,max:0.21}; "envelope") |
  expect(.summary.vertices == {selected:6,total:6}; "vertices") |
  expect(.summary.edges == {selected:7,total:7}; "edges") |
  expect(.summary.faces == {selected:0,total:2}; "faces") |
  expect(boundsNear(.summary.bounds; [0,0.8,0]; [0.4,0.8,0.2]; 1e-5); "bounds")
'

run_edit mesh-test '{"action":"preview","target":"probe/open-sheet","selection":{"by":"area","min":0.03}}' "$WORK/sel-area.json"
check "area selects faces by world square metres" "$WORK/sel-area.json.res" '
  expect(.ok == true and .selection == {by:"area",min:0.03}; "envelope") |
  expect(.summary.vertices == {selected:6,total:6}; "vertices") |
  expect(.summary.edges == {selected:7,total:7}; "edges") |
  expect(.summary.faces == {selected:2,total:2}; "faces") |
  expect(boundsNear(.summary.bounds; [0,0.8,0]; [0.4,0.8,0.2]; 1e-5); "bounds")
'

# ---------- combine, invert and saved selections: algebra before deriving edges/vertices ----------
run_edit mesh-test '{"action":"preview","target":"enclosure/bracket","selection":{"by":"invert","selection":{"by":"material","material":"Steel"}}}' "$WORK/sel-invert-steel.json"
check_two "invert Steel equals Copper face closure exactly" "$WORK/preview-copper.json.res" "$WORK/sel-invert-steel.json.res" '
  ($a[0]) as $copper | ($b[0]) as $inverted |
  expect($inverted.ok == true; "ok") |
  expect($inverted.summary == $copper.summary and $inverted.samples == $copper.samples; "inverted closure mismatch") |
  expect($inverted.selection == {by:"invert",selection:{by:"material",material:"Steel"}}; "descriptor")
'

run_edit mesh-test '{"action":"preview","target":"enclosure/bracket","selection":{"by":"combine","op":"difference","selections":[{"by":"area","min":0.07},{"by":"material","material":"Copper"}]}}' "$WORK/sel-difference.json"
check "difference removes face before deriving edges and vertices" "$WORK/sel-difference.json.res" '
  expect(.ok == true and .selection.op == "difference"; "envelope") |
  expect(.summary.vertices == {selected:6,total:12}; "vertices") |
  expect(.summary.edges == {selected:6,total:18}; "edges") |
  expect(.summary.faces == {selected:1,total:8}; "faces") |
  expect(boundsNear(.summary.bounds; [0.05,-0.2,0.1]; [0.3,0.2,0.1]; 1e-5); "bottom face bounds")
'

run_edit mesh-test '{"action":"preview","target":"enclosure/bracket","selection":{"by":"combine","op":"intersect","selections":[{"by":"material","material":"Steel"},{"by":"area","min":0.07}]}}' "$WORK/sel-intersect.json"
check "intersect face selectors before closure" "$WORK/sel-intersect.json.res" '
  expect(.ok == true and .selection.op == "intersect"; "envelope") |
  expect(.summary.vertices == {selected:6,total:12}; "vertices") |
  expect(.summary.edges == {selected:6,total:18}; "edges") |
  expect(.summary.faces == {selected:1,total:8}; "faces") |
  expect(boundsNear(.summary.bounds; [0.05,-0.2,0.1]; [0.3,0.2,0.1]; 1e-5); "bottom face bounds")
'

run_edit mesh-test '{"action":"preview","target":"enclosure/bracket","selection":{"by":"combine","op":"union","selections":[{"by":"length","max":0.12},{"by":"length","min":0.3}]}}' "$WORK/sel-union-edges.json"
check "union edge selectors" "$WORK/sel-union-edges.json.res" '
  expect(.ok == true; "ok") |
  expect(.summary.vertices == {selected:8,total:12}; "vertices") |
  expect(.summary.edges == {selected:4,total:18}; "edges") |
  expect(.summary.faces == {selected:0,total:8}; "faces")
'

# ---------- validation and guard failures do not mutate the scene ----------
expect_error "inset missing thickness" INVALID_OPTION '{"action":"inset","target":"enclosure/bracket","selection":{"by":"material","material":"Copper"}}'
expect_error "inset zero thickness" INVALID_OPTION '{"action":"inset","target":"enclosure/bracket","selection":{"by":"material","material":"Copper"},"thickness":0}'
expect_error "inset negative thickness" INVALID_OPTION '{"action":"inset","target":"enclosure/bracket","selection":{"by":"material","material":"Copper"},"thickness":-0.01}'
expect_error "inset nonnumeric depth" INVALID_OPTION '{"action":"inset","target":"enclosure/bracket","selection":{"by":"material","material":"Copper"},"thickness":0.01,"depth":"deep"}'
expect_error "inset nonboolean individual" INVALID_OPTION '{"action":"inset","target":"enclosure/bracket","selection":{"by":"material","material":"Copper"},"thickness":0.01,"individual":"yes"}'
expect_error "inset unknown parameter" INVALID_PARAMS '{"action":"inset","target":"enclosure/bracket","selection":{"by":"material","material":"Copper"},"thickness":0.01,"height":2}'
expect_error "material missing field" INVALID_SELECTION '{"action":"preview","target":"enclosure/bracket","selection":{"by":"material"}}'
expect_error "material empty name" INVALID_SELECTION '{"action":"preview","target":"enclosure/bracket","selection":{"by":"material","material":""}}'
expect_error "material negative slot" INVALID_SELECTION '{"action":"preview","target":"enclosure/bracket","selection":{"by":"material","material":-1}}'
expect_error "material fractional slot" INVALID_SELECTION '{"action":"preview","target":"enclosure/bracket","selection":{"by":"material","material":1.5}}'
expect_error "material nonstring nonnumber" INVALID_SELECTION '{"action":"preview","target":"enclosure/bracket","selection":{"by":"material","material":["Copper"]}}'
expect_error "material unknown key" INVALID_PARAMS '{"action":"preview","target":"enclosure/bracket","selection":{"by":"material","material":"Copper","slot":1}}'
expect_error "material missing name" EMPTY_SELECTION '{"action":"preview","target":"enclosure/bracket","selection":{"by":"material","material":"Brass"}}'
expect_error "material missing slot" EMPTY_SELECTION '{"action":"preview","target":"enclosure/bracket","selection":{"by":"material","material":4}}'
expect_error "inset needs faces" SELECTION_NOT_APPLICABLE '{"action":"inset","target":"enclosure/bracket","selection":{"by":"edge_angle","min_degrees":30},"thickness":0.01}'
expect_error "inset rejects nonuniform transform" UNSUPPORTED_INSET_TRANSFORM '{"action":"inset","target":"enclosure/squashed","selection":{"by":"part"},"thickness":0.01,"depth":-0.01}'
expect_error "inset rejects closed zero-depth region" INVALID_OPTION '{"action":"inset","target":"probe/primitive-cube","thickness":0.02,"depth":0,"individual":false}'
expect_error "inset rejects shared closed region before copy-on-write" INVALID_OPTION '{"action":"inset","target":"probe/shared-noop","thickness":0.02,"depth":0,"individual":false}'
expect_error "boundary unknown key" INVALID_PARAMS '{"action":"preview","target":"probe/open-sheet","selection":{"by":"boundary","min":1}}'
expect_error "curvature needs threshold" INVALID_SELECTION '{"action":"preview","target":"probe/curvature-cube","selection":{"by":"curvature"}}'
expect_error "length negative threshold" INVALID_SELECTION '{"action":"preview","target":"probe/open-sheet","selection":{"by":"length","min":-0.1}}'
expect_error "area min exceeds max" INVALID_SELECTION '{"action":"preview","target":"probe/open-sheet","selection":{"by":"area","min":0.5,"max":0.1}}'
expect_error "combine bad op" INVALID_SELECTION '{"action":"preview","target":"enclosure/bracket","selection":{"by":"combine","op":"xor","selections":[{"by":"material","material":"Steel"},{"by":"material","material":"Copper"}]}}'
expect_error "combine needs two selectors" INVALID_SELECTION '{"action":"preview","target":"enclosure/bracket","selection":{"by":"combine","op":"union","selections":[{"by":"material","material":"Steel"}]}}'
expect_error "combine rejects mixed domains" INVALID_SELECTION '{"action":"preview","target":"enclosure/bracket","selection":{"by":"combine","op":"union","selections":[{"by":"material","material":"Steel"},{"by":"length","min":0.1}]}}'
expect_error "invert missing child" INVALID_SELECTION '{"action":"preview","target":"enclosure/bracket","selection":{"by":"invert"}}'
expect_error "saved empty name" INVALID_SELECTION '{"action":"preview","target":"enclosure/bracket","selection":{"by":"saved","name":""}}'
expect_error "saved selection missing" SAVED_SELECTION_NOT_FOUND '{"action":"preview","target":"enclosure/bracket","selection":{"by":"saved","name":"missing"}}'
expect_error "save_selection missing selection" INVALID_SELECTION '{"action":"save_selection","target":"enclosure/bracket","name":"x"}'
expect_error "save_selection bad name" INVALID_OPTION '{"action":"save_selection","target":"enclosure/bracket","name":"","selection":{"by":"part"}}'
expect_error "zero-scale preview rejected" INVALID_TARGET '{"action":"preview","target":"probe/zero-scale","selection":{"by":"part"}}'
expect_error "zero-scale transform rejected" INVALID_TARGET '{"action":"transform","target":"probe/zero-scale","translate":[0,0,1]}'
expect_error "zero-scale bevel rejected" INVALID_TARGET '{"action":"bevel","target":"probe/zero-scale","width":0.01}'
expect_error "zero-scale inset rejected" INVALID_TARGET '{"action":"inset","target":"probe/zero-scale","thickness":0.01}'
expect_error "zero-scale mirror rejected" INVALID_TARGET '{"action":"mirror","target":"probe/zero-scale","plane":{"normal":[1,0,0]}}'
expect_error "zero-scale save_selection rejected" INVALID_TARGET '{"action":"save_selection","target":"probe/zero-scale","name":"x","selection":{"by":"part"}}'

run_edit mesh-test '{"action":"preview","target":"probe/zero-scale","selection":{"by":"part"}}' "$WORK/zero-scale.json"
check "zero-scale error is unified and actionable" "$WORK/zero-scale.json.res" '
  expect(.ok == false and .changed == false and .error.code == "INVALID_TARGET"; "envelope") |
  expect(.error.details.zero_scale_axes == ["Y"]; "axis details") |
  expect(.error.message | test("zero scale") and test("local axis Y"); "message names zero scale axis") |
  expect(.error.hint | test("nonzero") and test("X, Y and Z"); "hint")
'

snapshot_unchanged mesh-test base "previews or rejected inputs changed the scene"
run_script mesh-test "$WORK/state.js" '{}' "$WORK/state1.json"
check_two "previews or rejected inputs changed object/selection state" "$WORK/state0.json.res" "$WORK/state1.json.res" '
  expect($b[0] == $a[0]; "state changed")
'
run_script mesh-test "$WORK/shared-state.js" '{}' "$WORK/shared1.json"
check_two "rejected closed inset did not copy or modify mesh data" "$WORK/shared0.json.res" "$WORK/shared1.json.res" '
  expect($b[0] == $a[0]; "shared mesh or primitive cube data changed") |
  expect($b[0].shared == true and $b[0].users == 2; "shared mesh copied")
'

# ---------- adjacent quad inset: region vs individual stays explicit ----------
run_edit mesh-test '{"action":"inset","target":"probe/adj-region","selection":{"by":"part"},"thickness":0.02,"depth":0,"individual":false}' "$WORK/adj-region-inset.json"
check "adjacent quads inset as one region" "$WORK/adj-region-inset.json.res" '
  expect(.ok == true and .result.individual == false; "envelope") |
  expect(.result.after.vertices == 12 and .result.after.edges == 19 and .result.after.faces == 8; "region topology") |
  expect(near(.result.after.bounds.min[1]; 0.9; 1e-5) and near(.result.after.bounds.max[1]; 0.9; 1e-5); "plane preserved")
'
run_edit mesh-test '{"action":"inset","target":"probe/adj-ind","selection":{"by":"part"},"thickness":0.02,"depth":0,"individual":true}' "$WORK/adj-ind-inset.json"
check "adjacent quads inset per face" "$WORK/adj-ind-inset.json.res" '
  expect(.ok == true and .result.individual == true; "envelope") |
  expect(.result.after.vertices == 14 and .result.after.edges == 23 and .result.after.faces == 10; "individual topology") |
  expect(near(.result.after.bounds.min[1]; 1.0; 1e-5) and near(.result.after.bounds.max[1]; 1.0; 1e-5); "plane preserved")
'

# ---------- saved selections persist selector definitions and resolve recursively ----------
run_edit mesh-test '{"action":"save_selection","target":"enclosure/bracket","name":"non-steel","selection":{"by":"invert","selection":{"by":"material","material":"Steel"}}}' "$WORK/save-non-steel.json"
check "save_selection stores normalized selector" "$WORK/save-non-steel.json.res" '
  expect(.ok == true and .action == "save_selection" and .changed == true; "envelope") |
  expect(.result.name == "non-steel" and .result.saved == ["non-steel"]; "stored name") |
  expect(.result.selection == {by:"invert",selection:{by:"material",material:"Steel"}}; "stored selector") |
  expect(.summary.vertices == {selected:6,total:12} and .summary.faces == {selected:1,total:8}; "resolved summary")
'
run_edit mesh-test '{"action":"preview","target":"enclosure/bracket","selection":{"by":"saved","name":"non-steel"}}' "$WORK/preview-saved.json"
check_two "saved non-steel resolves exactly like Copper" "$WORK/preview-copper.json.res" "$WORK/preview-saved.json.res" '
  ($a[0]) as $copper | ($b[0]) as $saved |
  expect($saved.ok == true and $saved.selection == {by:"saved",name:"non-steel"}; "saved descriptor") |
  expect($saved.summary == $copper.summary and $saved.samples == $copper.samples; "saved summary")
'
run_edit mesh-test '{"action":"save_selection","target":"enclosure/bracket","name":"steel-again","selection":{"by":"invert","selection":{"by":"saved","name":"non-steel"}}}' "$WORK/save-steel-again.json"
check "nested saved selection resolves" "$WORK/save-steel-again.json.res" '
  expect(.ok == true and .result.saved == ["non-steel","steel-again"]; "saved list") |
  expect(.summary.vertices == {selected:12,total:12} and .summary.edges == {selected:18,total:18} and .summary.faces == {selected:7,total:8}; "Steel closure")
'

# ---------- inset on the material-selected face, verified in world metres ----------
run_edit mesh-test '{"action":"inset","target":"enclosure/bracket","selection":{"by":"material","material":"Copper"},"thickness":0.06,"depth":-0.04}' "$WORK/inset.json"
check "inset result and metric geometry" "$WORK/inset.json.res" '
  expect(.ok == true and .action == "inset" and .changed == true and .read_only == false; "envelope") |
  expect(.selection == {by:"material",material:"Copper"}; "selection descriptor") |
  expect(.summary.vertices == {selected:6,total:12} and .summary.faces == {selected:1,total:8}; "pre-edit summary") |
  expect(.result.thickness == 0.06 and .result.depth == -0.04 and .result.individual == false and .result.selected_faces == 1; "result options") |
  expect(.result.after.vertices == 18 and .result.after.edges == 30 and .result.after.faces == 14; "post topology counts") |
  expect(boundsNear(.result.after.bounds; [0.05,-0.2,0.1]; [0.3,0.2,0.25]; 1e-5); "post world bounds")
'

run_inspect mesh-test "$WORK/inspect1.json"
check "inset inspect keeps valid geometry and dimensions" "$WORK/inspect1.json.res" '
  ([.parts[] | select(.name == "AsymmetricBracket")][0]) as $part |
  expect($part.id == "enclosure/bracket" and $part.evaluated == true; "part identity") |
  expect($part.issues | zeroIssues; "inset issues") |
  expect($part.triangles > 0; "triangles") |
  expect(boundsNear($part.bounds; [0.05,-0.2,0.1]; [0.3,0.2,0.25]; 1e-5); "inspect bounds")
'
check_two "inset changes only target geometry" "$WORK/inspect0.json.res" "$WORK/inspect1.json.res" '
  ($a[0]) as $before | ($b[0]) as $after |
  ([$before.parts[] | select(.name == "SquashedBracket")][0]) == ([$after.parts[] | select(.name == "SquashedBracket")][0]) and
  ([$after.parts[] | select(.name == "AsymmetricBracket")][0].geometry != [$before.parts[] | select(.name == "AsymmetricBracket")][0].geometry)
'

run_edit mesh-test '{"action":"preview","target":"enclosure/bracket","selection":{"by":"region","min":[-10,-10,0.209],"max":[10,10,0.211]}}' "$WORK/after-inner-top.json"
check "inset depth measured in world metres" "$WORK/after-inner-top.json.res" '
  expect(.ok == true; "ok") |
  expect(.summary.vertices == {selected:6,total:18}; "inner vertices") |
  expect(.summary.edges == {selected:6,total:30}; "inner edges") |
  expect(.summary.faces == {selected:1,total:14}; "inner face") |
  expect(boundsNear(.summary.bounds; [0.11,-0.14,0.21]; [0.24,0.14,0.21]; 1e-5); "inner world bounds") |
  expect(vnear(.summary.location; [0.19,-0.028333333,0.21]; 1e-5); "inner centroid")
'

run_edit mesh-test '{"action":"preview","target":"enclosure/bracket","selection":{"by":"material","material":"Copper"}}' "$WORK/after-copper.json"
check "copper material propagated to inset border faces" "$WORK/after-copper.json.res" '
  expect(.ok == true; "ok") |
  expect(.summary.vertices == {selected:12,total:18}; "copper vertices") |
  expect(.summary.edges == {selected:18,total:30}; "copper edges") |
  expect(.summary.faces == {selected:7,total:14}; "copper faces") |
  expect(boundsNear(.summary.bounds; [0.05,-0.2,0.21]; [0.3,0.2,0.25]; 1e-5); "copper world bounds") |
  expect(vnear(.summary.location; [0.18,-0.018333333,0.23]; 1e-5); "copper centroid")
'

run_edit mesh-test '{"action":"preview","target":"enclosure/bracket","selection":{"by":"material","material":0}}' "$WORK/after-steel.json"
check "steel faces remain separate from inset border" "$WORK/after-steel.json.res" '
  expect(.ok == true; "ok") |
  expect(.summary.vertices == {selected:12,total:18}; "steel vertices") |
  expect(.summary.edges == {selected:18,total:30}; "steel edges") |
  expect(.summary.faces == {selected:7,total:14}; "steel faces") |
  expect(boundsNear(.summary.bounds; [0.05,-0.2,0.1]; [0.3,0.2,0.25]; 1e-5); "steel world bounds")
'

run_script mesh-test "$WORK/post-state.js" '{}' "$WORK/post-state.json"
check "material slots, assignment counts and object selection survive inset" "$WORK/post-state.json.res" '
  expect(.slots == ["Steel","Copper"]; "slot order/names") |
  expect(.faceCounts == {"0":7,"1":7}; "face material counts") |
  expect(.vertices == 18 and .edges == 30 and .faces == 14; "topology") |
  expect(.selected == ["AsymmetricBracket"]; "selection preserved")
'

# ---------- durable save and reopen in another session ----------
"$BA" --runtime-dir "$RT" --session mesh-test session.save --path "$WORK/reopened.blend" >/dev/null
"$BA" --runtime-dir "$RT" --session mesh-test session.shutdown >/dev/null
"$BA" --runtime-dir "$RT" --session mesh-reopen session.open --path "$WORK/reopened.blend" >/dev/null
run_edit mesh-reopen '{"action":"preview","target":"enclosure/bracket","selection":{"by":"material","material":"Copper"}}' "$WORK/reopen-copper.json"
check_two "saved geometry and material selection survive reopen" "$WORK/after-copper.json.res" "$WORK/reopen-copper.json.res" '
  ($a[0]) as $before | ($b[0]) as $after |
  expect($after.ok == true; "reopened preview") |
  expect($after.summary == $before.summary and $after.selection == $before.selection; "reopened selection")
'

echo "ok: mesh Phase 2 sample checks passed"
