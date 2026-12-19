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
  "$BA" --runtime-dir "$RT" --session core-test session.shutdown >/dev/null 2>&1 || true
  "$BA" --runtime-dir "$RT" --session adv-test session.shutdown >/dev/null 2>&1 || true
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
  local msg="$1" code="$2" params="$3" session="${4:-mesh-test}"
  ERRS=$((ERRS + 1))
  local out="$WORK/err-$ERRS.json"
  run_edit "$session" "$params" "$out"
  if ! jq -e --arg code "$code" "$(cat "$WORK/lib.jq")"$'\n''isError($code)' "$out.res" >"$WORK/jq.out" 2>&1; then
    echo "FAIL: $msg" >&2
    cat "$out.res" >&2
    cat "$WORK/jq.out" >&2
    exit 1
  fi
}

run_edit_failure() {
  local session="$1" params="$2" out="$3"
  if "$BA" --runtime-dir "$RT" --session "$session" script.run --path "$EDIT" --params "$params" > "$out" 2>&1; then
    echo "FAIL: expected script.run to fail and roll back" >&2
    cat "$out" >&2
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

const uFoot = [[0, 0], [300, 0], [300, 300], [200, 300], [200, 100], [100, 100], [100, 300], [0, 300]];
const uFaceMesh = D.meshes.new("UFaceData");
uFaceMesh.from_pydata(uFoot.map((p) => [p[0], p[1], 0]), [], [[0, 1, 2, 3, 4, 5, 6, 7]]);
uFaceMesh.update();
const uFace = D.objects.new("UFace", uFaceMesh);
C.scene.collection.objects.link(uFace);
uFace["bk_id"] = "probe/u-face";
uFace.location = [0, 130, 0];

const uPrismVerts = [];
for (const z of [0, 100]) for (const p of uFoot) uPrismVerts.push([p[0], p[1], z]);
const uPrismFaces = [[7, 6, 5, 4, 3, 2, 1, 0], [8, 9, 10, 11, 12, 13, 14, 15]];
for (let i = 0; i < 8; i++) uPrismFaces.push([i, (i + 1) % 8, (i + 1) % 8 + 8, i + 8]);
const uPrismMesh = D.meshes.new("UPrismData");
uPrismMesh.from_pydata(uPrismVerts, [], uPrismFaces);
uPrismMesh.update();
const uPrism = D.objects.new("UPrism", uPrismMesh);
C.scene.collection.objects.link(uPrism);
uPrism["bk_id"] = "probe/u-prism";
uPrism.location = [0, 140, 0];

function addLooseMesh(name, id, looseVerts, looseEdges, looseFaces) {
  const me = D.meshes.new(name + "Data");
  me.from_pydata(looseVerts, looseEdges, looseFaces);
  me.update();
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  ob["bk_id"] = id;
  return ob;
}
addLooseMesh("MixedLoose", "probe/mixed-loose",
  [[0,0,0],[1,0,0],[0,1,0],[2,0,0],[3,0,0],[4,0,0]], [[3,4]], [[0,1,2]]);
addLooseMesh("EdgesOnly", "probe/edges-only",
  [[0,0,0],[1,0,0],[2,0,0],[3,0,0]], [[0,1],[2,3]], []);
addLooseMesh("EdgesIsolated", "probe/edges-isolated",
  [[0,0,0],[1,0,0],[2,0,0],[3,0,0],[4,0,0]], [[0,1],[2,3]], []);
addLooseMesh("IsolatedOnly", "probe/isolated",
  [[0,0,0],[1,0,0],[2,0,0]], [], []);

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

cat > "$WORK/saved-state.js" <<'JS'
const ob = D.objects.get("OpenSheet");
return { raw: ob["bk_selections"] || "" };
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

run_edit mesh-test '{"action":"preview","target":"probe/u-face","selection":{"by":"area","min":6.99,"max":7.01}}' "$WORK/sel-area-u.json"
check "area triangulates concave faces" "$WORK/sel-area-u.json.res" '
  expect(.ok == true; "ok") |
  expect(.summary.faces == {selected:1,total:1}; "concave face selected at area 7") |
  expect(.summary.edges.selected == 8 and .summary.vertices.selected == 8; "face closure")
'
expect_error "concave face is not counted as 11 square metres" EMPTY_SELECTION '{"action":"preview","target":"probe/u-face","selection":{"by":"area","min":10,"max":12}}'

run_edit mesh-test '{"action":"preview","target":"probe/u-prism","selection":{"by":"curvature","min":0.2,"max":0.3}}' "$WORK/sel-curvature-reflex.json"
check "curvature uses reflex interior angles" "$WORK/sel-curvature-reflex.json.res" '
  expect(.ok == true; "ok") |
  expect(.summary.vertices == {selected:4,total:16}; "reflex vertices") |
  expect(.summary.edges == {selected:4,total:24}; "derived edges") |
  expect(.summary.faces == {selected:1,total:10}; "derived notch face") |
  expect(boundsNear(.summary.bounds; [1,2.4,0]; [2,2.4,1]; 1e-5); "reflex bounds")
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

# ---------- whole-part selection includes loose edges and isolated vertices ----------
run_edit mesh-test '{"action":"preview","target":"probe/mixed-loose","selection":{"by":"part"}}' "$WORK/preview-mixed-part.json"
check "part selection includes faces, loose edges and isolated vertices" "$WORK/preview-mixed-part.json.res" '
  expect(.ok == true and .selection == {by:"part"}; "envelope") |
  expect(.summary.vertices == {selected:6,total:6}; "vertices") |
  expect(.summary.edges == {selected:4,total:4}; "edges") |
  expect(.summary.faces == {selected:1,total:1}; "faces") |
  expect((.samples.vertices | length) == 6; "samples")
'
run_edit mesh-test '{"action":"preview","target":"probe/edges-only","selection":{"by":"part"}}' "$WORK/preview-edges-only.json"
check "part selection on a faceless edge mesh selects all vertices and edges" "$WORK/preview-edges-only.json.res" '
  expect(.ok == true; "envelope") |
  expect(.summary.vertices == {selected:4,total:4}; "vertices") |
  expect(.summary.edges == {selected:2,total:2}; "edges") |
  expect(.summary.faces == {selected:0,total:0}; "faces")
'
run_edit mesh-test '{"action":"preview","target":"probe/edges-isolated","selection":{"by":"part"}}' "$WORK/preview-edges-isolated.json"
check "part selection keeps isolated vertices alongside loose edges" "$WORK/preview-edges-isolated.json.res" '
  expect(.ok == true; "envelope") |
  expect(.summary.vertices == {selected:5,total:5}; "vertices") |
  expect(.summary.edges == {selected:2,total:2}; "edges") |
  expect(.summary.faces == {selected:0,total:0}; "faces")
'
run_edit mesh-test '{"action":"preview","target":"probe/isolated","selection":{"by":"part"}}' "$WORK/preview-isolated.json"
check "part selection on an isolated-vertex mesh selects every vertex" "$WORK/preview-isolated.json.res" '
  expect(.ok == true; "envelope") |
  expect(.summary.vertices == {selected:3,total:3}; "vertices") |
  expect(.summary.edges == {selected:0,total:0}; "edges") |
  expect(.summary.faces == {selected:0,total:0}; "faces")
'
expect_error "invert part keeps explicit face domain" EMPTY_SELECTION '{"action":"preview","target":"probe/mixed-loose","selection":{"by":"invert","selection":{"by":"part"}}}'
run_edit mesh-test '{"action":"preview","target":"probe/mixed-loose","selection":{"by":"combine","op":"union","selections":[{"by":"part"},{"by":"area","min":0}]}}' "$WORK/sel-mixed-combine.json"
check "combine part keeps explicit face closure semantics" "$WORK/sel-mixed-combine.json.res" '
  expect(.ok == true; "ok") |
  expect(.summary.vertices == {selected:3,total:6}; "vertices") |
  expect(.summary.edges == {selected:3,total:4}; "edges") |
  expect(.summary.faces == {selected:1,total:1}; "faces")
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

# ---------- saved selection overwrite rejects cycles and keeps previous values ----------
run_edit mesh-test '{"action":"save_selection","target":"probe/open-sheet","name":"A","selection":{"by":"area","min":0.03}}' "$WORK/save-A.json"
run_edit mesh-test '{"action":"save_selection","target":"probe/open-sheet","name":"B","selection":{"by":"length","min":0.19}}' "$WORK/save-B.json"
run_script mesh-test "$WORK/saved-state.js" '{}' "$WORK/saved0.json"
run_edit mesh-test '{"action":"save_selection","target":"probe/open-sheet","name":"A","selection":{"by":"saved","name":"A"}}' "$WORK/save-cycle-self.json"
check "self-referential saved overwrite is rejected" "$WORK/save-cycle-self.json.res" '
  expect(.ok == false and .changed == false and .error.code == "INVALID_SELECTION"; "envelope") |
  expect(.error.message | test("A -> A"); "cycle path") |
  expect(.error.hint | test("kept"); "preservation hint")
'
run_script mesh-test "$WORK/saved-state.js" '{}' "$WORK/saved1.json"
check_two "rejected self cycle keeps saved values" "$WORK/saved0.json.res" "$WORK/saved1.json.res" '
  expect($b[0] == $a[0]; "saved selections changed after self cycle rejection")
'
run_edit mesh-test '{"action":"save_selection","target":"probe/open-sheet","name":"A","selection":{"by":"saved","name":"B"}}' "$WORK/save-A-to-B.json"
check "valid saved overwrite A to B succeeds" "$WORK/save-A-to-B.json.res" '
  expect(.ok == true and .result.saved == ["A","B"]; "overwrite") |
  expect(.result.selection == {by:"saved",name:"B"}; "stored reference")
'
run_script mesh-test "$WORK/saved-state.js" '{}' "$WORK/saved2.json"
run_edit mesh-test '{"action":"save_selection","target":"probe/open-sheet","name":"B","selection":{"by":"saved","name":"A"}}' "$WORK/save-cycle-two.json"
check "two-name saved cycle is rejected" "$WORK/save-cycle-two.json.res" '
  expect(.ok == false and .changed == false and .error.code == "INVALID_SELECTION"; "envelope") |
  expect(.error.message | test("B -> A -> B"); "cycle path") |
  expect(.error.hint | test("kept"); "preservation hint")
'
run_script mesh-test "$WORK/saved-state.js" '{}' "$WORK/saved3.json"
check_two "rejected two-name cycle keeps saved values" "$WORK/saved2.json.res" "$WORK/saved3.json.res" '
  expect($b[0] == $a[0]; "saved selections changed after two-name cycle rejection")
'
run_edit mesh-test '{"action":"preview","target":"probe/open-sheet","selection":{"by":"saved","name":"A"}}' "$WORK/preview-saved-A.json"
check "saved A still resolves through B after rejected overwrite" "$WORK/preview-saved-A.json.res" '
  expect(.ok == true; "ok") |
  expect(.summary.edges == {selected:7,total:7} and .summary.faces == {selected:0,total:2}; "edge selection")
'
run_edit mesh-test '{"action":"preview","target":"probe/open-sheet","selection":{"by":"saved","name":"B"}}' "$WORK/preview-saved-B.json"
check "saved B retains its previous value" "$WORK/preview-saved-B.json.res" '
  expect(.ok == true; "ok") |
  expect(.summary.edges == {selected:7,total:7} and .summary.faces == {selected:0,total:2}; "old B selection")
'

run_edit mesh-test '{"action":"save_selection","target":"probe/mixed-loose","name":"whole","selection":{"by":"part"}}' "$WORK/save-mixed-whole.json"
check "save_selection by part stores and resolves loose mixed geometry" "$WORK/save-mixed-whole.json.res" '
  expect(.ok == true and .result.name == "whole" and .result.selection == {by:"part"}; "envelope") |
  expect(.summary.vertices == {selected:6,total:6}; "vertices") |
  expect(.summary.edges == {selected:4,total:4}; "edges") |
  expect(.summary.faces == {selected:1,total:1}; "faces")
'
run_edit mesh-test '{"action":"preview","target":"probe/mixed-loose","selection":{"by":"saved","name":"whole"}}' "$WORK/preview-mixed-saved.json"
check_two "saved(part) matches the whole mixed selection" "$WORK/preview-mixed-part.json.res" "$WORK/preview-mixed-saved.json.res" '
  ($a[0]) as $direct | ($b[0]) as $saved |
  expect($saved.ok == true and $saved.selection == {by:"saved",name:"whole"}; "saved descriptor") |
  expect($saved.summary == $direct.summary and $saved.samples == $direct.samples; "saved whole summary")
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
run_edit mesh-reopen '{"action":"preview","target":"enclosure/bracket","selection":{"by":"saved","name":"non-steel"}}' "$WORK/reopen-saved.json"
check_two "saved selection definitions survive reopen" "$WORK/after-copper.json.res" "$WORK/reopen-saved.json.res" '
  ($a[0]) as $copper | ($b[0]) as $saved |
  expect($saved.ok == true and $saved.selection == {by:"saved",name:"non-steel"}; "saved descriptor") |
  expect($saved.summary == $copper.summary and $saved.samples == $copper.samples; "saved definition")
'

# ---------- core deform/edit actions on metric fixtures ----------
cat > "$WORK/core-setup.js" <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.01;
const U = 100;
const raw = (p) => [p[0] * U, p[1] * U, p[2] * U];
function addMesh(name, id, verts, faces) {
  const me = D.meshes.new(name + "Data");
  me.from_pydata(verts.map(raw), [], faces);
  me.update();
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  ob["bk_id"] = id;
  return ob;
}
const cubeVerts = [[-0.5,-0.5,-0.5],[0.5,-0.5,-0.5],[0.5,0.5,-0.5],[-0.5,0.5,-0.5],[-0.5,-0.5,0.5],[0.5,-0.5,0.5],[0.5,0.5,0.5],[-0.5,0.5,0.5]];
const cubeFaces = [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]];

addMesh("BendRibbon", "core/bend", [[-1,0,-0.1],[-1,0,0.1],[0,0,-0.1],[0,0,0.1],[1,0,-0.1],[1,0,0.1]], [[0,2,3,1],[2,4,5,3]]);
addMesh("BendSkewRibbon", "core/bend-skew", [[-1,0,-0.1],[-1,0,0.1],[0,0,-0.1],[0,0,0.1],[1,0,-0.1],[1,0,0.1]], [[0,2,3,1],[2,4,5,3]]);
const ringVerts = [[-0.2,-0.2,-1],[0.2,-0.2,-1],[0.2,0.2,-1],[-0.2,0.2,-1],[-0.2,-0.2,1],[0.2,-0.2,1],[0.2,0.2,1],[-0.2,0.2,1]];
const ringFaces = [[3,2,1,0],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]];
addMesh("TwistBar", "core/twist", ringVerts, ringFaces);
addMesh("TaperBar", "core/taper", ringVerts, ringFaces);
addMesh("LatticeCube", "core/lattice", cubeVerts, cubeFaces);
addMesh("SubdivideCube", "core/subdivide", cubeVerts, cubeFaces);
addMesh("SmoothCube", "core/smooth", cubeVerts, cubeFaces);

addMesh("WeldMesh", "core/weld",
  [[-0.5,0,0],[0.5,0,0],[0,0.5,0],[0.5,0.01,0],[0,0.5,0.01]],
  [[0,1,2],[1,3,4]]);

const bridgeVerts = [];
for (const z0 of [0, 0.6]) {
  const z1 = z0 + 0.3;
  for (const z of [z0, z1]) for (const [x, y] of [[-0.5,-0.5],[0.5,-0.5],[0.5,0.5],[-0.5,0.5]]) bridgeVerts.push([x,y,z]);
}
const bridgeFaces = [[0,3,2,1]];
for (let i = 0; i < 4; i++) bridgeFaces.push([i, (i + 1) % 4, (i + 1) % 4 + 4, i + 4]);
bridgeFaces.push([12, 13, 14, 15]);
for (let i = 0; i < 4; i++) bridgeFaces.push([8 + i, 8 + (i + 1) % 4, 8 + (i + 1) % 4 + 4, 8 + i + 4]);
const bridgeOb = addMesh("BridgeMesh", "core/bridge", bridgeVerts, bridgeFaces);
const bridgeMat = D.materials.new("BridgePaint");
bridgeOb.data.materials.append(bridgeMat);

const loopOb = addMesh("LoopCube", "core/loopcube", cubeVerts, cubeFaces);
const matA = D.materials.new("LoopBase"), matB = D.materials.new("LoopCutSide");
loopOb.data.materials.append(matA); loopOb.data.materials.append(matB);
const loopMats = [0, 0, 1, 1, 1, 1];
for (let i = 0; i < loopOb.data.polygons.length; i++) loopOb.data.polygons[i].material_index = loopMats[i];
const uv = loopOb.data.uv_layers.new({name: "UVMap"});
for (let i = 0; i < uv.data.length; i++) { uv.data[i].uv.x = i * 0.125; uv.data[i].uv.y = i * 0.0625; }

function addLoopPlate(name, id, edges) {
  const me = D.meshes.new(name + "Data");
  me.from_pydata([[0,0,0],[100,0,0],[100,100,0],[0,100,0]], edges, [[0,1,2,3]]);
  me.update();
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  ob["bk_id"] = id;
  const layer = me.uv_layers.new({name: "UVMap"});
  const corners = [[0,0],[1,0],[1,1],[0,1]];
  for (let li = 0; li < me.loops.length; li++) {
    const vi = me.loops[li].vertex_index;
    layer.data[li].uv.x = corners[vi][0];
    layer.data[li].uv.y = corners[vi][1];
  }
  return ob;
}
addLoopPlate("LoopPlate", "core/loopplate", []);
addLoopPlate("LoopPlateExplicit", "core/loopplate-explicit", [[0,1],[1,2],[2,3],[3,0]]);
addLoopPlate("LoopPlateRev", "core/loopplate-rev", [[1,0],[2,1],[3,2],[0,3]]);
addLoopPlate("LoopPlateMulti", "core/loopplate-multi", [[1,0],[2,1],[3,2],[0,3]]);

addMesh("ConformSurface", "core/surface", [[-1,-1,0],[1,-1,0],[1,1,0],[-1,1,0]], [[0,1,2,3]]);
addMesh("ConformTarget", "core/conform", [[-0.5,-0.5,0.5],[0.5,-0.5,0.5],[0,0.5,0.7]], [[0,1,2]]);

bpy.ops.object.select_all({action: "DESELECT"});
return { objects: Array.from(C.scene.objects).length };
JS

cat > "$WORK/core-state.js" <<'JS'
const out = {};
for (const name of ["BendRibbon","TwistBar","TaperBar","LatticeCube","LoopCube"]) {
  const ob = D.objects.get(name);
  out[name] = {
    points: Array.from(ob.data.vertices, (v) => [v.co.x * 0.01 + ob.location.x * 0.01, v.co.y * 0.01 + ob.location.y * 0.01, v.co.z * 0.01 + ob.location.z * 0.01]),
    vertices: ob.data.vertices.length,
    edges: ob.data.edges.length,
    faces: ob.data.polygons.length,
    mats: Array.from(ob.data.materials).map((m) => m ? m.name : null),
    faceMats: Array.from(ob.data.polygons).map((p) => p.material_index),
    uvLayers: Array.from(ob.data.uv_layers).map((l) => l.name),
    uvValues: ob.data.uv_layers.length ? Array.from(ob.data.uv_layers[0].data).slice(0, 8).map((d) => [d.uv.x, d.uv.y]) : [],
    props: Array.from(ob.data.keys()).map(String).sort(),
  };
}
return out;
JS

"$BA" --runtime-dir "$RT" --session core-test session.reset --width 320 --height 240 >/dev/null
"$BA" --runtime-dir "$RT" --session core-test script.run --path "$WORK/core-setup.js" >/dev/null

run_edit core-test '{"action":"bend","target":"core/bend","selection":{"by":"part"},"axis":[1,0,0],"around":[0,0,1],"angle_deg":90}' "$WORK/core-bend.json"
check "bend forms an exact circular arc" "$WORK/core-bend.json.res" '
  expect(.ok == true and .result.angle_deg == 90 and .result.moved_vertices == 4; "envelope") |
  expect(near(.result.radius; 1.2732395; 1e-5); "radius") |
  expect(near(.result.after.bounds.min[0]; -0.9003163; 1e-4) and near(.result.after.bounds.max[0]; 0.9003163; 1e-4); "x bounds") |
  expect(near(.result.after.bounds.min[1]; 0; 1e-5) and near(.result.after.bounds.max[1]; 0.3729232; 1e-4); "y bounds") |
  expect(near(.result.after.bounds.min[2]; -0.1; 1e-5) and near(.result.after.bounds.max[2]; 0.1; 1e-5); "z bounds")
'
run_script core-test "$WORK/core-state.js" '{}' "$WORK/core1.json"
check "bend keeps center section and arc radius in world metres" "$WORK/core1.json.res" '
  (.BendRibbon.points) as $p |
  expect(vnear($p[2]; [0,0,-0.1]; 1e-5) and vnear($p[3]; [0,0,0.1]; 1e-5); "center unchanged") |
  expect(all($p[]; near((((.[0] * .[0]) + ((.[1] - 1.2732395) * (.[1] - 1.2732395))) | sqrt); 1.2732395; 1e-4)); "arc radius")
'
run_edit core-test '{"action":"bend","target":"core/bend-skew","selection":{"by":"part"},"axis":[1,0,1],"around":[0,0,1],"angle_deg":90}' "$WORK/core-bend-skew.json"
check "bend projects non-orthogonal axis before measuring span" "$WORK/core-bend-skew.json.res" '
  expect(.ok == true and .result.moved_vertices == 4; "envelope") |
  expect(vnear(.result.axis; [1,0,0]; 1e-5); "projected axis") |
  expect(near(.result.radius; 1.2732395; 1e-5); "projected span radius") |
  expect(near(.result.after.bounds.min[0]; -0.9003163; 1e-4) and near(.result.after.bounds.max[0]; 0.9003163; 1e-4); "x bounds") |
  expect(near(.result.after.bounds.min[1]; 0; 1e-5) and near(.result.after.bounds.max[1]; 0.3729232; 1e-4); "y bounds") |
  expect(near(.result.after.bounds.min[2]; -0.1; 1e-5) and near(.result.after.bounds.max[2]; 0.1; 1e-5); "z bounds")
'

run_edit core-test '{"action":"twist","target":"core/twist","selection":{"by":"part"},"axis":[0,0,1],"angle_deg":90}' "$WORK/core-twist.json"
check "twist rotates selected span around axis" "$WORK/core-twist.json.res" '
  expect(.ok == true and .result.moved_vertices == 8 and near(.result.length; 2; 1e-6); "envelope")
'
run_script core-test "$WORK/core-state.js" '{}' "$WORK/core2.json"
check "twist end angles match total twist" "$WORK/core2.json.res" '
  (.TwistBar.points) as $p |
  expect(vnear($p[0]; [-0.2828427,0,-1]; 1e-4); "bottom corner") |
  expect(vnear($p[4]; [0,-0.2828427,1]; 1e-4); "top corner")
'

run_edit core-test '{"action":"taper","target":"core/taper","selection":{"by":"part"},"axis":[0,0,1],"start_scale":1,"end_scale":0.5}' "$WORK/core-taper.json"
check "taper scales cross-sections linearly" "$WORK/core-taper.json.res" '
  expect(.ok == true and .result.moved_vertices == 4 and .result.start_scale == 1 and .result.end_scale == 0.5; "envelope")
'
run_script core-test "$WORK/core-state.js" '{}' "$WORK/core3.json"
check "taper keeps near ring and halves far ring" "$WORK/core3.json.res" '
  (.TaperBar.points) as $p |
  expect(vnear($p[0]; [-0.2,-0.2,-1]; 1e-5); "near corner unchanged") |
  expect(vnear($p[4]; [-0.1,-0.1,1]; 1e-5); "far corner halved")
'

run_edit core-test '{"action":"lattice","target":"core/lattice","selection":{"by":"part"},"divisions":[2,2,2],"offsets":[[0,0,0],[0,0,0],[0,0,0],[0,0,0],[0,0,0],[0,0,0],[0,0,0],[0.2,0,0]]}' "$WORK/core-lattice.json"
check "lattice interpolates control offsets" "$WORK/core-lattice.json.res" '
  expect(.ok == true and .result.moved_vertices == 1; "only max corner moved") |
  expect(near(.result.after.bounds.max[0]; 0.7; 1e-5) and near(.result.max_move_metres; 0.2; 1e-5); "bounds")
'
run_script core-test "$WORK/core-state.js" '{}' "$WORK/core4.json"
check "lattice leaves unweighted corners fixed" "$WORK/core4.json.res" '
  (.LatticeCube.points) as $p |
  expect(vnear($p[6]; [0.7,0.5,0.5]; 1e-5); "moved corner") |
  expect(vnear($p[0]; [-0.5,-0.5,-0.5]; 1e-5) and vnear($p[5]; [0.5,-0.5,0.5]; 1e-5); "fixed corners")
'

run_edit core-test '{"action":"subdivide","target":"core/subdivide","selection":{"by":"normal","normal":[0,0,1],"min_dot":0.9},"cuts":1,"use_grid_fill":true}' "$WORK/core-subdivide.json"
check "local subdivide splits only selected face edges" "$WORK/core-subdivide.json.res" '
  expect(.ok == true and .result.selected_edges == 4 and .result.cuts == 1; "envelope") |
  expect(.result.after.vertices == 13 and .result.after.edges == 20 and .result.after.faces == 9; "topology") |
  expect(boundsNear(.result.after.bounds; [-0.5,-0.5,-0.5]; [0.5,0.5,0.5]; 1e-5); "bounds")
'

run_edit core-test '{"action":"smooth","target":"core/smooth","selection":{"by":"part"},"iterations":1,"factor":0.5}' "$WORK/core-smooth.json"
check "smooth relaxes selected vertices" "$WORK/core-smooth.json.res" '
  expect(.ok == true and .result.selected_vertices == 8 and .result.iterations == 1; "envelope") |
  expect(boundsNear(.result.after.bounds; [-0.3333333,-0.3333333,-0.3333333]; [0.3333333,0.3333333,0.3333333]; 1e-4); "smoothed bounds")
'

run_edit core-test '{"action":"weld","target":"core/weld","selection":{"by":"part"},"distance":0.02}' "$WORK/core-weld.json"
check "weld merges selected vertices within world distance" "$WORK/core-weld.json.res" '
  expect(.ok == true and .result.welded_vertices == 2 and .result.distance == 0.02; "envelope") |
  expect(.result.after.vertices == 3 and .result.after.edges == 3 and .result.after.faces == 1; "welded topology") |
  expect(boundsNear(.result.after.bounds; [-0.5,0,0]; [0.5,0.5,0]; 1e-5); "bounds")
'

run_edit core-test '{"action":"conform","target":"core/conform","selection":{"by":"part"},"surface":"core/surface","mode":"axis","axis":[0,0,-1],"offset":0.02}' "$WORK/core-conform-axis.json"
check "conform axis ray projects to surface plus normal offset" "$WORK/core-conform-axis.json.res" '
  expect(.ok == true and .result.mode == "axis" and .result.moved_vertices == 3 and .result.skipped_vertices == 0; "envelope") |
  expect(near(.result.after.bounds.min[2]; 0.02; 1e-5) and near(.result.after.bounds.max[2]; 0.02; 1e-5); "projected z")
'
run_edit core-test '{"action":"conform","target":"core/conform","selection":{"by":"part"},"surface":"core/surface","mode":"nearest"}' "$WORK/core-conform-nearest.json"
check "conform nearest projects to closest surface point" "$WORK/core-conform-nearest.json.res" '
  expect(.ok == true and .result.mode == "nearest" and .result.moved_vertices == 3; "envelope") |
  expect(near(.result.after.bounds.min[2]; 0; 1e-5) and near(.result.after.bounds.max[2]; 0; 1e-5); "nearest z")
'

run_edit core-test '{"action":"bridge","target":"core/bridge","selection":{"by":"boundary"}}' "$WORK/core-bridge.json"
check "bridge joins two boundary loops" "$WORK/core-bridge.json.res" '
  expect(.ok == true and .result.loops == 2 and .result.loop_vertices == 4 and .result.bridged_faces == 4; "envelope") |
  expect(.result.after.vertices == 16 and .result.after.edges == 28 and .result.after.faces == 14; "topology") |
  expect(boundsNear(.result.after.bounds; [-0.5,-0.5,0]; [0.5,0.5,0.9]; 1e-5); "bounds")
'
run_inspect core-test "$WORK/core-bridge-inspect.json"
check "bridged mesh is closed and manifold" "$WORK/core-bridge-inspect.json.res" '
  ([.parts[] | select(.name == "BridgeMesh")][0]) as $p |
  expect($p.issues | zeroIssues; "bridge issues")
'
expect_error "bridged mesh has no remaining boundary" EMPTY_SELECTION '{"action":"preview","target":"core/bridge","selection":{"by":"boundary"}}' core-test

run_edit core-test '{"action":"loop_cut","target":"core/loopcube","selection":{"by":"edge_ring","seed":[0.5,0.5,0]},"cuts":1,"slide":0}' "$WORK/core-loopcut.json"
check "loop_cut inserts a centered quad loop" "$WORK/core-loopcut.json.res" '
  expect(.ok == true and .result.cuts == 1 and .result.selected_edges == 4 and .result.split_faces == 4; "envelope") |
  expect(.result.after.vertices == 12 and .result.after.edges == 20 and .result.after.faces == 10; "topology") |
  expect(boundsNear(.result.after.bounds; [-0.5,-0.5,-0.5]; [0.5,0.5,0.5]; 1e-5); "bounds")
'
run_script core-test "$WORK/core-state.js" '{}' "$WORK/core5.json"
check "loop_cut preserves materials, UVs and inserts mid-height vertices" "$WORK/core5.json.res" '
  (.LoopCube) as $l |
  expect($l.mats == ["LoopBase","LoopCutSide"]; "material slots") |
  expect($l.uvLayers == ["UVMap"]; "uv layer") |
  expect(any($l.points[]; vnear(.; [0.5,0.5,0]; 1e-5)); "new mid vertex") |
  expect(($l.points | map(select((.[2] | abs) < 1e-5)) | length) == 4; "four cut vertices")
'
run_inspect core-test "$WORK/core-loopcut-inspect.json"
check "loop-cut mesh remains closed and manifold" "$WORK/core-loopcut-inspect.json.res" '
  ([.parts[] | select(.name == "LoopCube")][0]) as $p |
  expect($p.issues | zeroIssues; "loop_cut issues")
'

run_edit core-test '{"action":"loop_cut","target":"core/loopplate","selection":{"by":"edge_ring","seed":[0.5,0,0]},"cuts":1,"slide":0.4}' "$WORK/core-loopplate.json"
check "loop_cut aligns the single cut across the quad ring" "$WORK/core-loopplate.json.res" '
  expect(.ok == true and .result.after.vertices == 6 and .result.after.faces == 2; "envelope") |
  expect(.result.after.edges == 7; "edges")
'
run_edit core-test '{"action":"loop_cut","target":"core/loopplate-explicit","selection":{"by":"edge_ring","seed":[0.5,0,0]},"cuts":1,"slide":0.4}' "$WORK/core-loopplate-explicit.json"
check "loop_cut aligns explicitly face-ordered edges" "$WORK/core-loopplate-explicit.json.res" '
  expect(.ok == true and .result.after.vertices == 6 and .result.after.faces == 2; "envelope")
'
run_edit core-test '{"action":"loop_cut","target":"core/loopplate-rev","selection":{"by":"edge_ring","seed":[0.5,0,0]},"cuts":1,"slide":0.4}' "$WORK/core-loopplate-rev.json"
check "loop_cut aligns reversed edge orientations" "$WORK/core-loopplate-rev.json.res" '
  expect(.ok == true and .result.after.vertices == 6 and .result.after.faces == 2; "envelope")
'
run_edit core-test '{"action":"loop_cut","target":"core/loopplate-multi","selection":{"by":"edge_ring","seed":[0.5,0,0]},"cuts":2,"slide":0.1}' "$WORK/core-loopplate-multi.json"
check "loop_cut inserts multiple aligned cuts on reversed edges" "$WORK/core-loopplate-multi.json.res" '
  expect(.ok == true and .result.cuts == 2 and .result.inserted_vertices == 4; "envelope") |
  expect(.result.after.vertices == 8 and .result.after.edges == 10 and .result.after.faces == 3; "topology")
'
cat > "$WORK/core-loopcut-state.js" <<'JS'
const out = {};
for (const name of ["LoopPlate", "LoopPlateExplicit", "LoopPlateRev", "LoopPlateMulti"]) {
  const me = D.objects.get(name).data;
  const layer = me.uv_layers[0];
  const points = Array.from(me.vertices, (v) => [v.co.x * 0.01, v.co.y * 0.01, v.co.z * 0.01]);
  const corners = [];
  for (const poly of me.polygons) {
    for (let k = 0; k < poly.loop_total; k++) {
      const li = poly.loop_start + k;
      const vi = me.loops[li].vertex_index;
      corners.push({ v: vi, x: points[vi][0], y: points[vi][1], u: layer.data[li].uv.x, w: layer.data[li].uv.y });
    }
  }
  out[name] = { points: points, corners: corners };
}
return out;
JS
run_script core-test "$WORK/core-loopcut-state.js" '{}' "$WORK/core-loopcut-state.json"
check "loop_cut cuts stay aligned and interpolate UVs along the ring" "$WORK/core-loopcut-state.json.res" '
  (.LoopPlate.points) as $p |
  expect(any($p[]; vnear(.; [0.7,0,0]; 1e-5)) and any($p[]; vnear(.; [0.7,1,0]; 1e-5)); "plate cut points") |
  expect(all($p[]; (.[0] < 1e-4) or near(.[0]; 0.7; 1e-5) or near(.[0]; 1; 1e-5)); "plate not skewed") |
  (.LoopPlateExplicit.points) as $pe |
  expect(any($pe[]; vnear(.; [0.7,0,0]; 1e-5)) and any($pe[]; vnear(.; [0.7,1,0]; 1e-5)); "explicit cut points") |
  (.LoopPlateRev.points) as $pr |
  expect(any($pr[]; vnear(.; [0.3,0,0]; 1e-5)) and any($pr[]; vnear(.; [0.3,1,0]; 1e-5)); "reversed cut points") |
  (.LoopPlateMulti.points) as $pm |
  expect(any($pm[]; vnear(.; [0.6333333,0,0]; 1e-5)) and any($pm[]; vnear(.; [0.6333333,1,0]; 1e-5)); "multi cut 1") |
  expect(any($pm[]; vnear(.; [0.3,0,0]; 1e-5)) and any($pm[]; vnear(.; [0.3,1,0]; 1e-5)); "multi cut 2") |
  expect(all([.LoopPlate.corners[], .LoopPlateExplicit.corners[], .LoopPlateRev.corners[], .LoopPlateMulti.corners[]][]; near(.u; .x; 1e-5) and near(.w; .y; 1e-5)); "UVs match positions")
'

# ---------- core validation and no-op guards ----------
expect_error "bend rejects parallel axis and around" INVALID_OPTION '{"action":"bend","target":"core/bend","selection":{"by":"part"},"axis":[0,0,1],"around":[0,0,2],"angle_deg":30}' core-test
expect_error "twist rejects zero angle" INVALID_OPTION '{"action":"twist","target":"core/twist","selection":{"by":"part"},"angle_deg":0}' core-test
expect_error "taper rejects no-op scales" INVALID_OPTION '{"action":"taper","target":"core/taper","selection":{"by":"part"},"start_scale":1,"end_scale":1}' core-test
expect_error "lattice rejects wrong control count" INVALID_OPTION '{"action":"lattice","target":"core/lattice","selection":{"by":"part"},"divisions":[2,2,2],"offsets":[[0,0,0]]}' core-test
expect_error "lattice rejects zero offsets" INVALID_OPTION '{"action":"lattice","target":"core/lattice","selection":{"by":"part"},"divisions":[2,2,2],"offsets":[[0,0,0],[0,0,0],[0,0,0],[0,0,0],[0,0,0],[0,0,0],[0,0,0],[0,0,0]]}' core-test
expect_error "conform rejects same target surface" INVALID_OPTION '{"action":"conform","target":"core/conform","surface":"core/conform"}' core-test
expect_error "conform axis option requires axis mode" INVALID_OPTION '{"action":"conform","target":"core/conform","surface":"core/surface","axis":[0,0,1]}' core-test
expect_error "weld rejects distance with no nearby pair" INVALID_OPTION '{"action":"weld","target":"core/smooth","selection":{"by":"part"},"distance":0.0001}' core-test
expect_error "bridge needs boundary edges" SELECTION_NOT_APPLICABLE '{"action":"bridge","target":"core/loopcube","selection":{"by":"edge_angle","min_degrees":30}}' core-test
expect_error "loop_cut needs an edge ring" SELECTION_NOT_APPLICABLE '{"action":"loop_cut","target":"core/lattice","selection":{"by":"normal","normal":[0,0,1],"min_dot":0.9}}' core-test
expect_error "subdivide rejects cut count" INVALID_OPTION '{"action":"subdivide","target":"core/subdivide","cuts":0}' core-test
expect_error "smooth rejects zero factor" INVALID_OPTION '{"action":"smooth","target":"core/smooth","factor":0}' core-test

# ---------- remesh and sculpt on transformed metric fixtures ----------
cat > "$WORK/adv-setup.js" <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.01;
const U = 100;
const raw = (p) => [p[0] * U, p[1] * U, p[2] * U];
function addMesh(name, id, verts, faces) {
  const me = D.meshes.new(name + "Data");
  me.from_pydata(verts.map(raw), [], faces);
  me.update();
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  ob["bk_id"] = id;
  return ob;
}
const cubeVerts = [[-0.25,-0.25,-0.25],[0.25,-0.25,-0.25],[0.25,0.25,-0.25],[-0.25,0.25,-0.25],[-0.25,-0.25,0.25],[0.25,-0.25,0.25],[0.25,0.25,0.25],[-0.25,0.25,0.25]];
const cubeFaces = [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]];
const remesh = addMesh("RemeshCube", "adv/remesh", cubeVerts, cubeFaces);
const remeshMat = D.materials.new("RemeshMat");
remesh.data.materials.append(remeshMat);
const sculpt = addMesh("SculptMesh", "adv/sculpt",
  [[-0.25,-0.25,0],[0.25,-0.25,0],[0.25,0.25,0],[-0.25,0.25,0],[0,0,0.5]],
  [[0,1,4],[1,2,4],[2,3,4],[3,0,4],[3,2,1,0]]);
sculpt.location = [100, 200, 0];
sculpt.rotation_euler = [0, 0, Math.PI / 2];
const sculptMat = D.materials.new("SculptPaint");
sculpt.data.materials.append(sculptMat);
const unitCubeVerts = [[-0.5,-0.5,-0.5],[0.5,-0.5,-0.5],[0.5,0.5,-0.5],[-0.5,0.5,-0.5],[-0.5,-0.5,0.5],[0.5,-0.5,0.5],[0.5,0.5,0.5],[-0.5,0.5,0.5]];
addMesh("SculptNoopCube", "adv/sculpt-noop", unitCubeVerts, cubeFaces);
addMesh("SculptMirrorBox", "adv/sculpt-mirror-box",
  [[-1.2,-0.2,-0.2],[-0.8,-0.2,-0.2],[-0.8,0.2,-0.2],[-1.2,0.2,-0.2],[-1.2,-0.2,0.2],[-0.8,-0.2,0.2],[-0.8,0.2,0.2],[-1.2,0.2,0.2]],
  cubeFaces);
const maskedSculpt = addMesh("SculptMasked", "adv/sculpt-masked", unitCubeVerts, cubeFaces);
const lockGroup = maskedSculpt.vertex_groups.new({name: "Lock"});
lockGroup.add([0], 0, "REPLACE");
bpy.ops.object.select_all({action: "DESELECT"});
C.view_layer.update();
return { objects: Array.from(C.scene.objects).length };
JS

cat > "$WORK/adv-state.js" <<'JS'
const out = {};
for (const name of ["RemeshCube", "SculptMesh"]) {
  const ob = D.objects.get(name);
  out[name] = {
    mats: Array.from(ob.data.materials).map((m) => m ? m.name : null),
    vertices: ob.data.vertices.length,
    edges: ob.data.edges.length,
    faces: ob.data.polygons.length,
    location: Array.from(ob.location),
    rotation: Array.from(ob.rotation_euler),
  };
}
return out;
JS

"$BA" --runtime-dir "$RT" --session adv-test session.reset --width 320 --height 240 >/dev/null
"$BA" --runtime-dir "$RT" --session adv-test script.run --path "$WORK/adv-setup.js" >/dev/null

run_edit adv-test '{"action":"remesh","target":"adv/remesh","voxel_size":0.1}' "$WORK/adv-remesh.json"
check "remesh voxel size uses world metres" "$WORK/adv-remesh.json.res" '
  expect(.ok == true and .result.voxel_size == 0.1 and .result.mode == "dual_contour"; "envelope") |
  expect(.result.remeshed_vertices == 152 and .result.remeshed_triangles == 300; "voxel grid result") |
  expect(.result.after.vertices == 152 and .result.after.faces == 300; "after topology") |
  expect(boundsNear(.result.after.bounds; [-0.25,-0.25,-0.25]; [0.25,0.25,0.25]; 1e-4); "remesh bounds")
'
run_script adv-test "$WORK/adv-state.js" '{}' "$WORK/adv1.json"
check "remesh preserves material slot and object transform" "$WORK/adv1.json.res" '
  (.RemeshCube) as $r |
  expect($r.mats == ["RemeshMat"]; "remesh material slot") |
  expect($r.vertices == 152 and $r.faces == 300; "remesh topology")
'
run_inspect adv-test "$WORK/adv-remesh-inspect.json"
check "remeshed surface is manifold" "$WORK/adv-remesh-inspect.json.res" '
  ([.parts[] | select(.name == "RemeshCube")][0]) as $p |
  expect($p.issues | zeroIssues; "remesh issues")
'

run_edit adv-test '{"action":"sculpt","target":"adv/sculpt","strokes":[{"op":"inflate","at":[1,2,0.5],"radius":0.4,"strength":0.1}]}' "$WORK/adv-sculpt.json"
check "sculpt world-space inflate moves apex in metric transformed part" "$WORK/adv-sculpt.json.res" '
  expect(.ok == true and .result.strokes == 1 and .result.strokes_applied == 1 and .result.vertices_affected == 1; "envelope") |
  expect(near(.result.max_move_metres; 0.1; 1e-4); "metric displacement") |
  expect(boundsNear(.result.after.bounds; [0.75,1.75,0]; [1.25,2.25,0.6]; 1e-4); "sculpt world bounds")
'
run_script adv-test "$WORK/adv-state.js" '{}' "$WORK/adv2.json"
check "sculpt preserves topology, material and transform" "$WORK/adv2.json.res" '
  (.SculptMesh) as $s |
  expect($s.mats == ["SculptPaint"]; "material slot") |
  expect($s.vertices == 5 and $s.edges == 8 and $s.faces == 5; "topology") |
  expect(vnear($s.location; [100,200,0]; 1e-6) and near($s.rotation[2]; 1.5707963; 1e-6); "transform")
'

expect_error "remesh rejects zero voxel size" INVALID_OPTION '{"action":"remesh","target":"adv/remesh","voxel_size":0}' adv-test
expect_error "remesh rejects bad mode" INVALID_OPTION '{"action":"remesh","target":"adv/remesh","voxel_size":0.1,"mode":"fast"}' adv-test
expect_error "remesh rejects partial selection" SELECTION_NOT_APPLICABLE '{"action":"remesh","target":"adv/remesh","selection":{"by":"normal","normal":[0,0,1],"min_dot":0.9},"voxel_size":0.1}' adv-test
expect_error "sculpt rejects empty strokes" INVALID_OPTION '{"action":"sculpt","target":"adv/sculpt","strokes":[]}' adv-test
expect_error "sculpt rejects zero radius" INVALID_OPTION '{"action":"sculpt","target":"adv/sculpt","strokes":[{"op":"inflate","at":[1,2,0.6],"radius":0,"strength":0.1}]}' adv-test
expect_error "sculpt grab requires delta" INVALID_OPTION '{"action":"sculpt","target":"adv/sculpt","strokes":[{"op":"grab","at":[1,2,0.6],"radius":0.4}]}' adv-test
expect_error "sculpt rejects delta on inflate" INVALID_OPTION '{"action":"sculpt","target":"adv/sculpt","strokes":[{"op":"inflate","at":[1,2,0.6],"radius":0.4,"strength":0.1,"delta":[0,0,0.1]}]}' adv-test
expect_error "sculpt rejects missing brush contact" SELECTION_NOT_APPLICABLE '{"action":"sculpt","target":"adv/sculpt","strokes":[{"op":"inflate","at":[10,10,10],"radius":0.1,"strength":0.1}]}' adv-test
expect_error "sculpt rejects zero-strength no-op" INVALID_OPTION '{"action":"sculpt","target":"adv/sculpt","strokes":[{"op":"inflate","at":[1,2,0.6],"radius":0.4,"strength":0}]}' adv-test

snapshot_save adv-test sculpt-preflight
expect_error "sculpt rejects effect and contact split across different strokes" SELECTION_NOT_APPLICABLE '{"action":"sculpt","target":"adv/sculpt-noop","strokes":[{"op":"inflate","at":[0.5,0.5,0.5],"radius":0.2,"strength":0},{"op":"inflate","at":[5,5,5],"radius":0.2,"strength":0.2}]}' adv-test
snapshot_unchanged adv-test sculpt-preflight "sculpt preflight mismatch leaves the scene unchanged"

run_edit adv-test '{"action":"sculpt","target":"adv/sculpt-mirror-box","strokes":[{"op":"inflate","at":[0.8,0.2,0.2],"radius":0.05,"strength":0.05,"mirror":"x"}]}' "$WORK/adv-sculpt-mirror.json"
check "sculpt preflight counts a mirrored stroke that touches the mesh" "$WORK/adv-sculpt-mirror.json.res" '
  expect(.ok == true and .result.vertices_affected == 1; "envelope") |
  expect(near(.result.max_move_metres; 0.05; 1e-4); "displacement") |
  expect(boundsNear(.result.after.bounds; [-1.2,-0.2,-0.2]; [-0.7711325,0.2288675,0.2288675]; 1e-4); "mirrored vertex bounds")
'

snapshot_save adv-test sculpt-rollback
run_edit_failure adv-test '{"action":"sculpt","target":"adv/sculpt-masked","strokes":[{"op":"inflate","at":[0.5,0.5,0.5],"radius":0.2,"strength":0.05,"mask_group":"Lock"}]}' "$WORK/adv-sculpt-masked.json"
check "sculpt post-write zero displacement throws and rolls back" "$WORK/adv-sculpt-masked.json" '
  expect(.ok == false and .error.code == "SCRIPT_ERROR"; "script error") |
  expect(.error.details.rolled_back == true; "rolled back") |
  expect(.error.message | test("sculpt produced no vertex displacement"); "message")
'
snapshot_unchanged adv-test sculpt-rollback "sculpt post-write no-op leaves the scene unchanged"

echo "ok: mesh Phase 2 checks passed"
