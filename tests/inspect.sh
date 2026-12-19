#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
INSPECT="$ROOT/scripts/inspect.js"

BA="${BK_BA:-ba}"
if ! command -v "$BA" >/dev/null 2>&1; then
  echo "tests/inspect.sh: Baku 0.7.5 not found; set BK_BA or add ba to PATH (see docs/runtime.md)" >&2
  exit 1
fi
VERSION="$("$BA" --version)"
case "$VERSION" in
  "ba 0.7.5 "*) ;;
  *)
    echo "tests/inspect.sh: requires Baku 0.7.5, got: $VERSION" >&2
    exit 1
    ;;
esac

WORK="$(mktemp -d "${TMPDIR:-/tmp}/bi.XXXXXX")"
RT="$WORK/r"
mkdir -p "$RT"
cleanup() {
  "$BA" --runtime-dir "$RT" --session inspect-test session.shutdown >/dev/null 2>&1 || true
  "$BA" --runtime-dir "$RT" --session reopened session.shutdown >/dev/null 2>&1 || true
  rm -rf "$WORK"
}
trap cleanup EXIT

cat > "$WORK/setup.js" <<'JS'
function addMesh(me, name) {
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  return ob;
}

const grand = D.objects.new("GrandEmpty", null);
C.scene.collection.objects.link(grand);
grand.location = [0, 5, 0];
grand["bk_id"] = "grand-parent";

const root = D.objects.new("RootEmpty", null);
C.scene.collection.objects.link(root);
root.parent = grand;
root.location = [10, 0, 0];
root.rotation_euler = [0, 0, Math.PI / 2];
root["bk_id"] = "parent-root";
root["bk_label"] = "Root Parent";

bpy.ops.mesh.primitive_cube_add({size: 1});
const clean = C.active_object;
clean.name = "CleanCube";

bpy.ops.mesh.primitive_cube_add({size: 1});
const child = C.active_object;
child.name = "ChildCube";
child.parent = root;
child.location = [2, 0, 0];
child["bk_id"] = "child-1";
child["bk_label"] = "Rotated Child";

bpy.ops.mesh.primitive_cube_add({size: 1});
const modCube = C.active_object;
modCube.name = "ModifierCube";
modCube["bk_id"] = "modifier-cube";
modCube["bk_label"] = "Array Modifier Cube";
const array = modCube.modifiers.new("ArrayX", "ARRAY");
array.count = 2;
array.use_relative_offset = false;
array.use_constant_offset = true;
array.constant_offset_displace = [2, 0, 0];

const emptyMesh = addMesh(D.meshes.new("EmptyMeshData"), "EmptyMesh");
emptyMesh["bk_id"] = "empty-mesh";

function dent(name, apexZ, id) {
  const verts = [
    [-1, -1, -1], [1, -1, -1], [1, 1, -1], [-1, 1, -1],
    [-1, -1, 1], [1, -1, 1], [1, 1, 1], [-1, 1, 1],
    [0, 0, apexZ],
  ];
  const faces = [
    [0, 3, 2, 1],
    [0, 1, 5, 4], [1, 2, 6, 5], [2, 3, 7, 6], [3, 0, 4, 7],
    [4, 5, 8], [5, 6, 8], [6, 7, 8], [7, 4, 8],
  ];
  const me = D.meshes.new(name + "Data");
  me.from_pydata(verts, [], faces);
  me.update();
  const ob = addMesh(me, name);
  ob["bk_id"] = id;
  return ob;
}
dent("DentBase", 1, "dent-base");
dent("DentEdit", 0.75, "dent-edit");

const suspectMe = D.meshes.new("SuspectNormalsData");
suspectMe.from_pydata([[0, 0, 0], [1, 0, 0], [0, 1, 0]], [], [[0, 1, 2]]);
suspectMe.normals_split_custom_set([[0, 0, -1], [0, 0, -1], [0, 0, -1]]);
suspectMe.update();
const suspect = addMesh(suspectMe, "SuspectNormals");
suspect["bk_id"] = "suspect-normals";

const degMe = D.meshes.new("DegenerateFaceData");
degMe.from_pydata(
  [[0, 0, 0], [1, 0, 0], [0, 1, 0], [2, 0, 0]],
  [],
  [[0, 1, 2], [0, 1, 3]]
);
degMe.update();
const deg = addMesh(degMe, "DegenerateFace");
deg["bk_id"] = "degenerate-face";

const nmMe = D.meshes.new("NonManifoldData");
nmMe.from_pydata(
  [[0, 0, 0], [1, 0, 0], [0, 1, 0], [0, -1, 0], [0, 0, 1]],
  [],
  [[0, 1, 2], [0, 1, 3], [0, 1, 4]]
);
nmMe.update();
const nm = addMesh(nmMe, "NonManifold");
nm["bk_id"] = "non-manifold";

const capVerts = [];
const capFaces = [];
for (let i = 0; i < 10; i++) {
  const b = capVerts.length;
  capVerts.push([i * 2, 0, 0], [i * 2 + 1, 0, 0], [i * 2, 1, 0]);
  capFaces.push([b, b + 1, b + 2]);
}
const capMe = D.meshes.new("CappedOpenData");
capMe.from_pydata(capVerts, [], capFaces);
capMe.update();
const cap = addMesh(capMe, "CappedOpen");
cap["bk_id"] = "capped-open";

for (const [name, x, y] of [["DupA", -4, 0], ["DupB", -4, 2]]) {
  bpy.ops.mesh.primitive_cube_add({size: 1, location: [x, y, 0]});
  const ob = C.active_object;
  ob.name = name;
  ob["bk_id"] = "dup-id";
}

const orphan = D.objects.new("OrphanEmpty", null);
C.scene.collection.objects.link(orphan);
orphan.location = [0, 0, -10];
orphan["bk_id"] = "orphan";

bpy.ops.mesh.primitive_cube_add({size: 1});
const hiddenCube = C.active_object;
hiddenCube.name = "HiddenArrayCube";
hiddenCube.parent = root;
hiddenCube.location = [2, 0, 0];
hiddenCube["bk_id"] = "hidden-array";
hiddenCube["bk_label"] = "Hidden Array Cube";
const hiddenArray = hiddenCube.modifiers.new("ArrayX", "ARRAY");
hiddenArray.count = 2;
hiddenArray.use_relative_offset = false;
hiddenArray.use_constant_offset = true;
hiddenArray.constant_offset_displace = [2, 0, 0];
hiddenCube.hide_viewport = true;

const excludedCol = D.collections.new("ExcludedCollection");
C.scene.collection.children.link(excludedCol);
const excMe = D.meshes.new("ExcludedCubeData");
excMe.from_pydata(
  [[-0.5,-0.5,-0.5],[0.5,-0.5,-0.5],[0.5,0.5,-0.5],[-0.5,0.5,-0.5],
   [-0.5,-0.5,0.5],[0.5,-0.5,0.5],[0.5,0.5,0.5],[-0.5,0.5,0.5]],
  [],
  [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]
);
excMe.update();
const excludedCube = D.objects.new("ExcludedCube", excMe);
excludedCol.objects.link(excludedCube);
excludedCube.location = [100, 0, 0];
excludedCube["bk_id"] = "excluded-cube";
C.view_layer.layer_collection.children.get("ExcludedCollection").exclude = true;

return { objects: Array.from(C.scene.objects).map((ob) => ob.name) };
JS

cat > "$WORK/assert.jq" <<'JQ'
def absv: if . < 0 then -. else . end;
def near($a; $b; $tol): (($a - $b) | absv) <= $tol;
def vnear($a; $b; $tol):
  ($a | type) == "array" and ($b | type) == "array" and
  ($a | length) == ($b | length) and
  (reduce range(0; $a | length) as $i (true; . and near($a[$i]; $b[$i]; $tol)));
def zeroIssue($x): $x.count == 0 and ($x.samples | length) == 0;
def zeroIssues:
  zeroIssue(.suspect_normals) and
  zeroIssue(.degenerate_faces) and
  zeroIssue(.non_manifold_edges);
def hex16: type == "string" and test("^[0-9a-f]{16}$");
def expect($cond; $msg): if $cond then . else error($msg) end;
def only($r; $name):
  ([$r.parts[] | select(.name == $name)]) as $a
  | if ($a | length) == 1 then $a[0] else error("expected one part named " + $name) end;
def countNamed($r; $name): [$r.parts[] | select(.name == $name)] | length;

. as $r
| expect(($r | keys | sort) == ["bounds", "complete", "duplicate_ids", "parts", "scale", "triangles"]; "top-level keys")
| expect(($r.parts | length) == 16; "expected 16 parts")
| expect(([$r.parts[].name] == ([$r.parts[].name] | sort)); "parts are not sorted by name")
| expect(all($r.parts[];
    ((keys | sort) == ["bounds", "evaluated", "geometry", "id", "issues", "label", "matrix", "name", "parent", "triangles", "type"]));
  "part field set")
| expect(all($r.parts[]; (.evaluated == true or .evaluated == false)); "evaluated flag type")
| expect(([$r.parts[] | select(.evaluated == true)] | length) == 14; "evaluated part count")
| expect(([$r.parts[] | select(.evaluated == false)] | length) == 2; "unevaluated part count")
| expect(all($r.parts[]; .matrix == null or ((.matrix | length) == 16 and all(.matrix[]; type == "number"))); "part matrix shape")
| expect(all($r.parts[];
    .issues == null or
    ((.issues | keys | sort) == ["degenerate_faces", "non_manifold_edges", "suspect_normals"] and
     all(.issues[]; (.samples | length) <= 8 and .count >= (.samples | length))));
  "issue structure or sample cap")
| expect(($r | tojson | length) < 32768; "result too large; possible mesh buffer leak")
| expect(countNamed($r; "OrphanEmpty") == 0; "unrelated empty was included")

| only($r; "HiddenArrayCube") as $hidden
| expect($hidden.id == "hidden-array" and $hidden.label == "Hidden Array Cube"; "HiddenArrayCube identity")
| expect($hidden.type == "MESH" and $hidden.parent == "parent-root"; "HiddenArrayCube type/parent")
| expect($hidden.evaluated == false; "HiddenArrayCube evaluated flag")
| expect($hidden.matrix == null and $hidden.bounds == null and $hidden.triangles == null and $hidden.geometry == null and $hidden.issues == null; "HiddenArrayCube unreliable fields must be null")

| only($r; "ExcludedCube") as $excluded
| expect($excluded.id == "excluded-cube" and $excluded.label == "ExcludedCube"; "ExcludedCube identity")
| expect($excluded.type == "MESH" and $excluded.parent == null; "ExcludedCube type/parent")
| expect($excluded.evaluated == false; "ExcludedCube evaluated flag")
| expect($excluded.matrix == null and $excluded.bounds == null and $excluded.triangles == null and $excluded.geometry == null and $excluded.issues == null; "ExcludedCube unreliable fields must be null")

| expect(all($r.parts[] | select(.name != "HiddenArrayCube" and .name != "ExcludedCube"); .evaluated == true); "visible parts evaluated")

| only($r; "CleanCube") as $clean
| expect($clean.id == null and $clean.label == "CleanCube"; "CleanCube identity")
| expect($clean.type == "MESH" and $clean.parent == null; "CleanCube type/parent")
| expect($clean.evaluated == true; "CleanCube evaluated flag")
| expect(vnear($clean.matrix; [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1]; 1e-9); "CleanCube matrix")
| expect($clean.bounds != null and vnear($clean.bounds.min; [-0.5,-0.5,-0.5]; 1e-9) and vnear($clean.bounds.max; [0.5,0.5,0.5]; 1e-9); "CleanCube bounds")
| expect($clean.triangles == 12; "CleanCube triangles")
| expect($clean.geometry | hex16; "CleanCube geometry fingerprint")
| expect($clean.issues | zeroIssues; "CleanCube issues")

| only($r; "ChildCube") as $child
| expect($child.id == "child-1" and $child.label == "Rotated Child"; "ChildCube identity")
| expect($child.type == "MESH" and $child.parent == "parent-root"; "ChildCube type/parent")
| expect(vnear($child.matrix; [0,-1,0,10, 1,0,0,7, 0,0,1,0, 0,0,0,1]; 1e-5); "ChildCube row-major matrix")
| expect($child.bounds != null and vnear($child.bounds.min; [9.5,6.5,-0.5]; 1e-5) and vnear($child.bounds.max; [10.5,7.5,0.5]; 1e-5); "ChildCube world bounds")
| expect($child.triangles == 12; "ChildCube triangles")
| expect($child.geometry == $clean.geometry; "ChildCube local fingerprint differs from CleanCube")
| expect($child.issues | zeroIssues; "ChildCube issues")

| only($r; "RootEmpty") as $root
| expect($root.id == "parent-root" and $root.label == "Root Parent"; "RootEmpty identity")
| expect($root.type == "EMPTY" and $root.parent == "grand-parent"; "RootEmpty type/parent")
| expect(vnear($root.matrix; [0,-1,0,10, 1,0,0,5, 0,0,1,0, 0,0,0,1]; 1e-5); "RootEmpty matrix")
| expect($root.bounds == null and $root.triangles == 0 and $root.geometry == null and $root.issues == null; "RootEmpty empty fields")

| only($r; "GrandEmpty") as $grand
| expect($grand.id == "grand-parent" and $grand.label == "GrandEmpty"; "GrandEmpty identity/fallback label")
| expect($grand.type == "EMPTY" and $grand.parent == null; "GrandEmpty type/parent")
| expect(vnear($grand.matrix; [1,0,0,0, 0,1,0,5, 0,0,1,0, 0,0,0,1]; 1e-9); "GrandEmpty matrix")
| expect($grand.bounds == null and $grand.triangles == 0 and $grand.geometry == null and $grand.issues == null; "GrandEmpty empty fields")

| only($r; "ModifierCube") as $mod
| expect($mod.id == "modifier-cube" and $mod.label == "Array Modifier Cube"; "ModifierCube identity")
| expect($mod.bounds != null and vnear($mod.bounds.min; [-0.5,-0.5,-0.5]; 1e-6) and vnear($mod.bounds.max; [2.5,0.5,0.5]; 1e-6); "ModifierCube evaluated bounds")
| expect($mod.triangles == 24; "ModifierCube evaluated triangles")
| expect(($mod.geometry | hex16) and $mod.geometry != $clean.geometry; "ModifierCube geometry")
| expect($mod.issues | zeroIssues; "ModifierCube issues")

| only($r; "EmptyMesh") as $emptyMesh
| expect($emptyMesh.id == "empty-mesh" and $emptyMesh.type == "MESH"; "EmptyMesh identity")
| expect($emptyMesh.bounds == null and $emptyMesh.triangles == 0; "EmptyMesh empty bounds/triangles")
| expect($emptyMesh.geometry | hex16; "EmptyMesh fingerprint")
| expect($emptyMesh.issues | zeroIssues; "EmptyMesh issues")

| only($r; "DentBase") as $base
| only($r; "DentEdit") as $edit
| expect($base.bounds != null and vnear($base.bounds.min; [-1,-1,-1]; 1e-6) and vnear($base.bounds.max; [1,1,1]; 1e-6); "DentBase bounds")
| expect($edit.bounds != null and vnear($edit.bounds.min; [-1,-1,-1]; 1e-6) and vnear($edit.bounds.max; [1,1,1]; 1e-6); "DentEdit bounds")
| expect(vnear($base.bounds.min; $edit.bounds.min; 1e-9) and vnear($base.bounds.max; $edit.bounds.max; 1e-9); "same-bounds fixtures differ in bounds")
| expect($base.triangles == 14 and $edit.triangles == 14; "dent triangles")
| expect(($base.geometry | hex16) and ($edit.geometry | hex16); "dent fingerprints")
| expect($base.geometry != $edit.geometry; "same-bounds interior edit did not change fingerprint")
| expect(($base.issues | zeroIssues) and ($edit.issues | zeroIssues); "dent fixture issues")

| only($r; "SuspectNormals") as $sus
| expect($sus.triangles == 1; "SuspectNormals triangles")
| expect($sus.issues.suspect_normals.count == 3; "SuspectNormals suspect count")
| expect(($sus.issues.suspect_normals.samples | length) == 3; "SuspectNormals sample count")
| expect(all($sus.issues.suspect_normals.samples[];
    .reason == "opposite_face_normal" and .face == 0 and .dot < 0 and
    (.normal | length) == 3 and (.location | length) == 3);
  "SuspectNormals samples")
| expect(([$sus.issues.suspect_normals.samples[].loop] | sort) == [0,1,2]; "SuspectNormals loops")
| expect(([$sus.issues.suspect_normals.samples[].vertex] | sort) == [0,1,2]; "SuspectNormals vertices")
| expect(vnear(($sus.issues.suspect_normals.samples | map(select(.loop == 0)) | .[0].location); [0,0,0]; 1e-6); "SuspectNormals loc 0")
| expect(vnear(($sus.issues.suspect_normals.samples | map(select(.loop == 1)) | .[0].location); [1,0,0]; 1e-6); "SuspectNormals loc 1")
| expect(vnear(($sus.issues.suspect_normals.samples | map(select(.loop == 2)) | .[0].location); [0,1,0]; 1e-6); "SuspectNormals loc 2")
| expect($sus.issues.degenerate_faces.count == 0; "SuspectNormals degenerate")
| expect($sus.issues.non_manifold_edges.count == 3; "SuspectNormals open boundary edges")

| only($r; "DegenerateFace") as $deg
| expect($deg.triangles == 2; "DegenerateFace triangles")
| expect($deg.issues.degenerate_faces.count == 1; "DegenerateFace count")
| expect(($deg.issues.degenerate_faces.samples | length) == 1; "DegenerateFace sample count")
| expect($deg.issues.degenerate_faces.samples[0].face == 1; "DegenerateFace face index")
| expect(near($deg.issues.degenerate_faces.samples[0].area; 0; 1e-12); "DegenerateFace area")
| expect(vnear($deg.issues.degenerate_faces.samples[0].location; [1,0,0]; 1e-6); "DegenerateFace location")
| expect($deg.issues.suspect_normals.count == 0; "DegenerateFace suspect normals")

| only($r; "NonManifold") as $nm
| expect($nm.triangles == 3; "NonManifold triangles")
| expect($nm.issues.non_manifold_edges.count == 7; "NonManifold edge count")
| expect(($nm.issues.non_manifold_edges.samples | length) == 7; "NonManifold sample count")
| expect(any($nm.issues.non_manifold_edges.samples[]; .uses == 3 and .vertices == [0,1]); "NonManifold three-use edge sample")
| expect(all($nm.issues.non_manifold_edges.samples[]; (.location | length) == 3 and (.vertices | length) == 2); "NonManifold sample locations")
| expect($nm.issues.suspect_normals.count == 0 and $nm.issues.degenerate_faces.count == 0; "NonManifold other issues")

| only($r; "CappedOpen") as $cap
| expect($cap.triangles == 10; "CappedOpen triangles")
| expect($cap.issues.non_manifold_edges.count == 30; "CappedOpen full count")
| expect(($cap.issues.non_manifold_edges.samples | length) == 8; "CappedOpen sample cap")
| expect(all($cap.issues.non_manifold_edges.samples[]; .uses == 1 and (.location | length) == 3); "CappedOpen samples")

| only($r; "DupA") as $dupA
| only($r; "DupB") as $dupB
| expect($dupA.id == "dup-id" and $dupB.id == "dup-id"; "duplicate ids preserved")
| expect($r.duplicate_ids == ["dup-id"]; "duplicate_ids flag")

| expect($r.complete == false; "incomplete aggregate flag")
| expect(near($r.scale; 1; 1e-9); "default unit scale")
| expect($r.triangles == 116; "top-level triangles value")
| expect($r.triangles == ([$r.parts[].triangles | select(. != null)] | add); "top-level triangles sum")
| expect($r.bounds != null; "top-level bounds null")
| expect(vnear($r.bounds.min; [-4.5,-1,-1]; 1e-5) and vnear($r.bounds.max; [19,7.5,1]; 1e-5); "top-level bounds value")
| expect(
    near($r.bounds.min[0]; ([$r.parts[].bounds | select(. != null) | .min[0]] | min); 1e-9) and
    near($r.bounds.min[1]; ([$r.parts[].bounds | select(. != null) | .min[1]] | min); 1e-9) and
    near($r.bounds.min[2]; ([$r.parts[].bounds | select(. != null) | .min[2]] | min); 1e-9) and
    near($r.bounds.max[0]; ([$r.parts[].bounds | select(. != null) | .max[0]] | max); 1e-9) and
    near($r.bounds.max[1]; ([$r.parts[].bounds | select(. != null) | .max[1]] | max); 1e-9) and
    near($r.bounds.max[2]; ([$r.parts[].bounds | select(. != null) | .max[2]] | max); 1e-9);
  "top-level bounds union")
| "contract assertions passed"
JQ

cat > "$WORK/assert_metric.jq" <<'JQ'
def absv: if . < 0 then -. else . end;
def near($a; $b; $tol): (($a - $b) | absv) <= $tol;
def vnear($a; $b; $tol):
  ($a | type) == "array" and ($b | type) == "array" and
  ($a | length) == ($b | length) and
  (reduce range(0; $a | length) as $i (true; . and near($a[$i]; $b[$i]; $tol)));
def hex16: type == "string" and test("^[0-9a-f]{16}$");
def expect($cond; $msg): if $cond then . else error($msg) end;
def only($r; $name):
  ([$r.parts[] | select(.name == $name)]) as $a
  | if ($a | length) == 1 then $a[0] else error("expected one part named " + $name) end;

.[0] as $r
| .[1] as $pre
| ($pre.parts | map({key: .name, value: .}) | from_entries) as $preMap
| expect(near($r.scale; 0.01; 1e-6); "metric scale value")
| expect($r.complete == false; "metric complete flag")
| expect($r.triangles == 116; "metric triangles")
| expect($r.triangles == ([$r.parts[].triangles | select(. != null)] | add); "metric triangles sum")
| expect($r.bounds != null; "metric bounds null")
| expect(vnear($r.bounds.min; [-0.045,-0.01,-0.01]; 1e-5) and vnear($r.bounds.max; [0.19,0.075,0.01]; 1e-5); "metric bounds")
| expect(all(($r.parts[] | select(.evaluated == true));
    .name as $n
    | ($preMap[$n].evaluated == true) and
      (.geometry == $preMap[$n].geometry) and
      (.triangles == $preMap[$n].triangles));
  "metric changes local geometry or triangles")
| expect(all(($r.parts[] | select(.evaluated == false));
    .name as $n
    | ($preMap[$n].evaluated == false) and
      .matrix == null and .bounds == null and .triangles == null and
      .geometry == null and .issues == null);
  "metric hidden/excluded fields")

| only($r; "CleanCube") as $clean
| expect($clean.evaluated == true; "metric CleanCube evaluated")
| expect(vnear($clean.matrix; [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1]; 1e-9); "metric CleanCube matrix")
| expect($clean.bounds != null and vnear($clean.bounds.min; [-0.005,-0.005,-0.005]; 1e-5) and vnear($clean.bounds.max; [0.005,0.005,0.005]; 1e-5); "metric CleanCube bounds")

| only($r; "ChildCube") as $child
| expect(vnear($child.matrix; [0,-1,0,0.10, 1,0,0,0.07, 0,0,1,0, 0,0,0,1]; 1e-5); "metric ChildCube matrix")
| expect($child.bounds != null and vnear($child.bounds.min; [0.095,0.065,-0.005]; 1e-5) and vnear($child.bounds.max; [0.105,0.075,0.005]; 1e-5); "metric ChildCube bounds")

| only($r; "GrandEmpty") as $grand
| expect($grand.evaluated == true; "metric GrandEmpty evaluated")
| expect(vnear($grand.matrix; [1,0,0,0, 0,1,0,0.05, 0,0,1,0, 0,0,0,1]; 1e-5); "metric GrandEmpty matrix")

| only($r; "RootEmpty") as $root
| expect($root.evaluated == true; "metric RootEmpty evaluated")
| expect(vnear($root.matrix; [0,-1,0,0.10, 1,0,0,0.05, 0,0,1,0, 0,0,0,1]; 1e-5); "metric RootEmpty matrix")

| only($r; "ModifierCube") as $mod
| expect($mod.bounds != null and vnear($mod.bounds.min; [-0.005,-0.005,-0.005]; 1e-5) and vnear($mod.bounds.max; [0.025,0.005,0.005]; 1e-5) and $mod.triangles == 24; "metric modifier")

| only($r; "SuspectNormals") as $sus
| expect(vnear(($sus.issues.suspect_normals.samples | map(select(.loop == 0)) | .[0].location); [0.02,0,0]; 1e-6); "metric suspect loc 0")
| expect(vnear(($sus.issues.suspect_normals.samples | map(select(.loop == 1)) | .[0].location); [0.03,0,0]; 1e-6); "metric suspect loc 1")
| expect(vnear(($sus.issues.suspect_normals.samples | map(select(.loop == 2)) | .[0].location); [0.02,0.01,0]; 1e-6); "metric suspect loc 2")

| only($r; "DegenerateFace") as $deg
| expect(vnear($deg.issues.degenerate_faces.samples[0].location; [0.01,0.03,0]; 1e-6); "metric degenerate loc")

| only($r; "NonManifold") as $nm
| expect(any($nm.issues.non_manifold_edges.samples[]; .uses == 3 and .vertices == [0,1] and vnear(.location; [0.005,0,0]; 1e-6)); "metric nonmanifold loc")
| "metric assertions passed"
JQ

run_inspect() {
  local session="$1"
  local out="$2"
  if ! "$BA" --runtime-dir "$RT" --session "$session" script.run --path "$INSPECT" > "$out" 2> "$out.err"; then
    echo "inspect script.run failed in session $session" >&2
    cat "$out" >&2 || true
    cat "$out.err" >&2 || true
    exit 1
  fi
  if ! jq -e '.truncated == false and (.result | type == "object")' "$out" >/dev/null; then
    echo "inspect script.run returned an invalid or truncated result" >&2
    head -c 2000 "$out" >&2 || true
    exit 1
  fi
  jq '.result' "$out" > "$WORK/result.json"
}

"$BA" --runtime-dir "$RT" --session inspect-test session.reset --width 320 --height 240 >/dev/null
"$BA" --runtime-dir "$RT" --session inspect-test script.run --path "$WORK/setup.js" >/dev/null
"$BA" --runtime-dir "$RT" --session inspect-test snapshot.save --name before-inspect >/dev/null

run_inspect inspect-test "$WORK/run1.json"
cp "$WORK/result.json" "$WORK/result1.json"
run_inspect inspect-test "$WORK/run2.json"
cp "$WORK/result.json" "$WORK/result2.json"

jq -S . "$WORK/result1.json" > "$WORK/canon1.json"
jq -S . "$WORK/result2.json" > "$WORK/canon2.json"
if ! cmp -s "$WORK/canon1.json" "$WORK/canon2.json"; then
  echo "repeated inspection output is not stable" >&2
  diff -u "$WORK/canon1.json" "$WORK/canon2.json" >&2 || true
  exit 1
fi

if ! jq -e -f "$WORK/assert.jq" "$WORK/result1.json" > "$WORK/assert.out"; then
  echo "contract assertions failed" >&2
  cat "$WORK/assert.out" >&2 || true
  exit 1
fi

"$BA" --runtime-dir "$RT" --session inspect-test snapshot.diff --name before-inspect > "$WORK/diff.json"
if ! jq -e '
  .summary.added == 0 and .summary.changed == 0 and .summary.removed == 0 and
  (.objects.added | length) == 0 and
  (.objects.changed | length) == 0 and
  (.objects.removed | length) == 0
' "$WORK/diff.json" >/dev/null; then
  echo "inspection changed the scene" >&2
  cat "$WORK/diff.json" >&2
  exit 1
fi

"$BA" --runtime-dir "$RT" --session inspect-test script.run --code \
  'return [D.objects.get("HiddenArrayCube").hide_viewport, C.view_layer.layer_collection.children.get("ExcludedCollection").exclude];' \
  > "$WORK/flags.json"
if ! jq -e '.result == [true, true]' "$WORK/flags.json" >/dev/null; then
  echo "inspection changed visibility or exclusion flags" >&2
  cat "$WORK/flags.json" >&2
  exit 1
fi

"$BA" --runtime-dir "$RT" --session inspect-test session.save --path "$WORK/fixture.blend" >/dev/null
"$BA" --runtime-dir "$RT" --session reopened session.open --path "$WORK/fixture.blend" >/dev/null
run_inspect reopened "$WORK/reopen.json"
jq -S . "$WORK/result.json" > "$WORK/canon-reopen.json"
if ! cmp -s "$WORK/canon1.json" "$WORK/canon-reopen.json"; then
  echo "inspection output changed after save/reopen" >&2
  diff -u "$WORK/canon1.json" "$WORK/canon-reopen.json" >&2 || true
  exit 1
fi

"$BA" --runtime-dir "$RT" --session inspect-test script.run --code \
  'C.scene.unit_settings.system = "METRIC"; C.scene.unit_settings.scale_length = 0.01; D.objects.get("SuspectNormals").location = [2, 0, 0]; D.objects.get("DegenerateFace").location = [0, 3, 0]; return true;' \
  >/dev/null
"$BA" --runtime-dir "$RT" --session inspect-test snapshot.save --name before-metric >/dev/null
run_inspect inspect-test "$WORK/metric-run.json"
cp "$WORK/result.json" "$WORK/metric.json"
"$BA" --runtime-dir "$RT" --session inspect-test snapshot.diff --name before-metric > "$WORK/metric-diff.json"
if ! jq -e '
  .summary.added == 0 and .summary.changed == 0 and .summary.removed == 0 and
  (.objects.added | length) == 0 and
  (.objects.changed | length) == 0 and
  (.objects.removed | length) == 0
' "$WORK/metric-diff.json" >/dev/null; then
  echo "metric inspection changed the scene" >&2
  cat "$WORK/metric-diff.json" >&2
  exit 1
fi
if ! jq -s -e -f "$WORK/assert_metric.jq" "$WORK/metric.json" "$WORK/result1.json" > "$WORK/assert-metric.out"; then
  echo "metric contract assertions failed" >&2
  cat "$WORK/assert-metric.out" >&2 || true
  exit 1
fi

jq -r '
  "ok: \(.parts | length) parts (\(.triangles) triangles, complete=\(.complete), scale=\(.scale)), " +
  "bounds=\(.bounds | tojson), duplicate_ids=\(.duplicate_ids | tojson)"
' "$WORK/result1.json"
