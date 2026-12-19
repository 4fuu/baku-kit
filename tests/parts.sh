#!/usr/bin/env bash
# Part operations and local component library regression tests (Baku 0.7.5).
#
# Environment:
#   BK_BA   path to the Baku 0.7.5 `ba` executable (or `ba` on PATH)
#   BK      path to the built `bk` binary for the write-on-write check
#           (defaults to `bk` on PATH, then target/release/bk, then target/debug/bk)
#   PARTS_KEEP=1  keep the temporary work directory
#
# Operations are exercised directly through `ba script.run` with the same
# merged params shape the Rust `bk parts` command passes:
#   { "op": "<op>", "part": "<string>", ...options }

set -euo pipefail

ROOT="$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
PARTS="$ROOT/scripts/parts.js"
INSPECT="$ROOT/scripts/inspect.js"
CHAIR="$ROOT/scripts/chair.js"
log() { printf '== %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
need_file() { [[ -f "$1" ]] || fail "missing $1"; }
need_file "$PARTS"
need_file "$INSPECT"
need_file "$CHAIR"

if [[ -n "${BK_BA:-}" ]]; then
  BA="$BK_BA"
elif command -v ba >/dev/null 2>&1; then
  BA="$(command -v ba)"
else
  fail "Baku 0.7.5 not found: set BK_BA or put ba on PATH"
fi
[[ -x "$BA" ]] || fail "Baku executable is not runnable: $BA"
VERSION="$("$BA" --version 2>&1 || true)"
[[ "$VERSION" == *"0.7.5"* ]] || fail "Baku 0.7.5 required; got: $VERSION"
command -v python3 >/dev/null 2>&1 || fail "python3 is required"

if [[ -n "${BK:-}" ]]; then
  BK_BIN="$BK"
elif command -v bk >/dev/null 2>&1; then
  BK_BIN="$(command -v bk)"
elif [[ -x "$ROOT/target/release/bk" ]]; then
  BK_BIN="$ROOT/target/release/bk"
elif [[ -x "$ROOT/target/debug/bk" ]]; then
  BK_BIN="$ROOT/target/debug/bk"
else
  fail "bk binary not found: build with cargo build --release or set BK=/path/to/bk"
fi
[[ -x "$BK_BIN" ]] || fail "bk executable is not runnable: $BK_BIN"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/bk-parts.XXXXXX")"
RT="$WORK/runtime"
BKHOME="$WORK/bkhome"
mkdir -p "$RT" "$BKHOME"
export BAKU_GPU=0 BK_BA="$BA" BK_HOME="$BKHOME"

SESSIONS="lib metric dup reopen mut cow fixture split splitmat splitsel split-shared merge merge-keep merge-shared replace metric-replace sharedid err errdup rollback"
cleanup() {
  local s
  for s in $SESSIONS; do
    "$BA" --runtime-dir "$RT" --session "$s" session.shutdown >/dev/null 2>&1 || true
  done
  for s in cow cow-chair cow-reopen; do
    "$BK_BIN" --session "$s" session close >/dev/null 2>&1 || true
  done
  if [[ "${PARTS_KEEP:-0}" == "1" ]]; then
    printf 'Kept test outputs: %s\n' "$WORK"
  else
    rm -rf "$WORK"
  fi
}
trap cleanup EXIT

ba() { local s="$1"; shift; "$BA" --runtime-dir "$RT" --session "$s" "$@"; }
reset() { ba "$1" session.reset --width 320 --height 240 >/dev/null; }
run_chair() { ba "$1" script "$CHAIR" >/dev/null; }
run_parts() { ba "$1" script "$PARTS" --params "$2"; }
run_inspect() { ba "$1" script "$INSPECT"; }
normalize_all() {
python3 - "$WORK" <<'PY'
import glob, json, os, sys
w = sys.argv[1]
for path in glob.glob(os.path.join(w, "*.json")):
    try:
        with open(path) as f:
            d = json.load(f)
    except Exception:
        continue
    if isinstance(d, dict) and d.get("result") is None and isinstance(d.get("result_file"), str):
        rf = d["result_file"]
        if os.path.isfile(rf):
            with open(rf) as f:
                d["result"] = json.load(f)
            d.pop("result_file", None)
            with open(path, "w") as f:
                json.dump(d, f, separators=(",", ":"))
PY
}

cat > "$WORK/probe.js" <<'JS'
function snapshot(name) {
  const ob = D.objects.get(name);
  if (ob === null) return null;
  const row = {
    id: ob["bk_id"],
    label: ob["bk_label"],
    name: ob.name,
    type: ob.type,
    parent: ob.parent ? ob.parent["bk_id"] : null,
    parentName: ob.parent ? ob.parent.name : null,
    matrix: [0, 1, 2, 3].flatMap((r) => [0, 1, 2, 3].map((c) => ob.matrix_world[r][c])),
    props: {},
    mesh: null,
    dataUsers: null,
    dataName: null,
    meshId: null,
  };
  for (const key of ob.keys()) row.props[key] = ob[key];
  if (ob.type === "MESH") {
    const me = ob.data;
    const uvs = [];
    for (const layer of me.uv_layers) {
      const data = new Float32Array(me.loops.length * 2);
      layer.data.foreach_get("uv", data);
      uvs.push({ name: layer.name, data: Array.from(data) });
    }
    row.dataUsers = me.users;
    row.dataName = me.name;
    row.meshId = me["bk_id"] === undefined ? null : me["bk_id"];
    row.mesh = {
      props: (() => { const p = {}; for (const key of me.keys()) p[key] = me[key]; return p; })(),
      materials: Array.from(me.materials).map((m) => (m ? m.name : null)),
      matIdx: Array.from(me.polygons).map((p) => p.material_index),
      smooth: Array.from(me.polygons).map((p) => !!p.use_smooth),
      vertices: Array.from(me.vertices).map((v) => [v.co.x, v.co.y, v.co.z]),
      faces: Array.from(me.polygons).map((p) => Array.from(p.vertices)),
      uvs: uvs,
      counts: { vertices: me.vertices.length, edges: me.edges.length, faces: me.polygons.length },
    };
  }
  return row;
}
const out = { names: {}, pairs: [] };
for (const name of (params.names || [])) out.names[name] = snapshot(name);
for (const pair of (params.pairs || [])) {
  const a = D.objects.get(pair[0]);
  const b = D.objects.get(pair[1]);
  out.pairs.push({
    a: pair[0],
    b: pair[1],
    exists: !!(a && b),
    shared: !!(a && b && a.type === "MESH" && b.type === "MESH" && a.data === b.data),
    users: [a && a.type === "MESH" ? a.data.users : null, b && b.type === "MESH" ? b.data.users : null],
    dataNames: [a && a.type === "MESH" ? a.data.name : null, b && b.type === "MESH" ? b.data.name : null],
    dataIds: [a && a.type === "MESH" ? a.data["bk_id"] : null, b && b.type === "MESH" ? b.data["bk_id"] : null],
  });
}
return out;
JS

cat > "$WORK/scene.js" <<'JS'
const objects = [];
for (const ob of C.scene.objects) {
  const row = { name: ob.name, type: ob.type, parent: ob.parent ? ob.parent.name : null, id: ob["bk_id"] === undefined ? null : ob["bk_id"] };
  if (ob.type === "MESH") {
    row.mesh = ob.data.name;
    row.meshId = ob.data["bk_id"] === undefined ? null : ob.data["bk_id"];
    row.vertices = ob.data.vertices.length;
    row.faces = ob.data.polygons.length;
  }
  objects.push(row);
}
objects.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
const meshes = [];
for (const me of D.meshes) {
  meshes.push({ name: me.name, id: me["bk_id"] === undefined ? null : me["bk_id"], users: me.users });
}
meshes.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
const materials = Array.from(D.materials).map((m) => ({ name: m.name, id: m["bk_id"] === undefined ? null : m["bk_id"] })).sort((a, b) => (a.name < b.name ? -1 : 1));
return { objects: objects, meshes: meshes, materials: materials };
JS

cat > "$WORK/setup-fixture.js" <<'JS'
function makeMat(name, rgb) {
  const m = D.materials.new(name);
  m.use_nodes = true;
  const bsdf = m.node_tree.nodes.get("Principled BSDF");
  if (bsdf && bsdf.inputs.get("Base Color")) bsdf.inputs.get("Base Color").default_value = [rgb[0], rgb[1], rgb[2], 1];
  m["bk_id"] = "fixture/material/" + name;
  m["bk_label"] = name;
  return m;
}
function box(min, max) {
  const v = [
    [min[0], min[1], min[2]], [max[0], min[1], min[2]], [max[0], max[1], min[2]], [min[0], max[1], min[2]],
    [min[0], min[1], max[2]], [max[0], min[1], max[2]], [max[0], max[1], max[2]], [min[0], max[1], max[2]],
  ];
  const f = [[0, 3, 2, 1], [4, 5, 6, 7], [0, 1, 5, 4], [1, 2, 6, 5], [2, 3, 7, 6], [3, 0, 4, 7]];
  return { v: v, f: f };
}
function meshFrom(name, boxes, mats, matIdx, smoothFlags, uvNames) {
  let verts = [];
  let faces = [];
  for (const b of boxes) {
    const off = verts.length;
    verts = verts.concat(b.v);
    faces = faces.concat(b.f.map((f) => f.map((i) => i + off)));
  }
  const me = D.meshes.new(name);
  me.from_pydata(verts, [], faces);
  me.update();
  for (const m of mats) me.materials.append(m);
  if (matIdx) me.polygons.foreach_set("material_index", new Int32Array(matIdx));
  for (let i = 0; i < me.polygons.length; i++) me.polygons[i].use_smooth = !!smoothFlags[i % smoothFlags.length];
  for (const uvName of uvNames || []) {
    const layer = me.uv_layers.new({ name: uvName });
    for (let i = 0; i < layer.data.length; i++) {
      layer.data[i].uv.x = ((i % 7) * 0.1 + (uvName === "UV2" ? 0.5 : 0)) % 1;
      layer.data[i].uv.y = (i % 5) * 0.2;
    }
  }
  return me;
}
function addOb(name, me, id, label, loc, rot) {
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  if (loc) ob.location = loc;
  if (rot) ob.rotation_euler = rot;
  ob["bk_id"] = id;
  if (label) ob["bk_label"] = label;
  return ob;
}
const mat1 = makeMat("FixtureMat1", [0.8, 0.2, 0.1]);
const mat2 = makeMat("FixtureMat2", [0.1, 0.5, 0.8]);
const mat3 = makeMat("FixtureMat3", [0.2, 0.7, 0.2]);

const root = D.objects.new("FixtureRoot", null);
C.scene.collection.objects.link(root);
root.location = [1, 2, 3];
root.rotation_euler = [0, 0, Math.PI / 2];
root.scale = [2, 2, 2];
root["bk_id"] = "fixture-root";
root["bk_label"] = "Fixture Root";

const targetMesh = meshFrom(
  "FixtureTargetMesh",
  [box([0, 0, 0], [1, 0.8, 0.6]), box([1.2, 0, 0], [1.8, 0.4, 0.3])],
  [mat1, mat2],
  [0, 0, 1, 1, 0, 1, 0, 1, 1, 0, 1, 0],
  [true, false],
  ["UVMap"]
);
targetMesh["bk_id"] = "fixture-target/mesh";
targetMesh["bk_label"] = "Fixture Target Mesh";
targetMesh["bk_object_id"] = "fixture-target";
targetMesh["custom_target_mesh"] = 42;
const target = addOb("FixtureTarget", targetMesh, "fixture-target", "Fixture Target", [0.1, 0.2, 0.3], [0.1, 0.2, 0.3]);
target.parent = root;
target["bk_role"] = "fixture.target";
target["custom_target_obj"] = "keep-target";

const donorParent = D.objects.new("FixtureDonorParent", null);
C.scene.collection.objects.link(donorParent);
donorParent.location = [-1, 0.5, 2];
donorParent.rotation_euler = [0.2, 0.1, 0.4];
donorParent.scale = [1.5, 1.5, 1.5];
donorParent["bk_id"] = "fixture-donor-parent";
const donorMesh = meshFrom("FixtureDonorMesh", [box([0, -0.3, -0.2], [0.7, 0.3, 0.2])], [mat3, mat1], [0, 1, 0, 1, 0, 1], [true], ["UVMap", "UV2"]);
donorMesh["bk_id"] = "fixture-donor/mesh";
donorMesh["bk_label"] = "Fixture Donor Mesh";
const donor = addOb("FixtureDonor", donorMesh, "fixture-donor", "Fixture Donor", [0.2, 0.1, 0], [0, 0.3, 0]);
donor.parent = donorParent;
donor["bk_role"] = "fixture.donor";

const islandsMesh = meshFrom(
  "FixtureIslandsMesh",
  [box([0, 0, 0], [0.2, 0.2, 0.2]), box([0.5, 0, 0], [0.7, 0.2, 0.2]), box([1.0, 0, 0], [1.2, 0.2, 0.2])],
  [mat1, mat2],
  [0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0],
  [true, false, false],
  ["UVMap"]
);
islandsMesh["bk_id"] = "fixture-islands/mesh";
islandsMesh["bk_label"] = "Fixture Islands Mesh";
islandsMesh["custom_islands_mesh"] = "keep-islands";
const islands = addOb("FixtureIslands", islandsMesh, "fixture-islands", "Fixture Islands", [0, 0, 1], [0, 0, 0.5]);
islands.parent = root;
islands["custom_islands_obj"] = "keep-islands-obj";

const singleMesh = meshFrom("FixtureSingleMesh", [box([0, 0, 0], [0.4, 0.3, 0.2])], [mat1], [0, 0, 0, 0, 0, 0], [false], ["UVMap"]);
singleMesh["bk_id"] = "fixture-single/mesh";
const single = addOb("FixtureSingleBox", singleMesh, "fixture-single-box", "Fixture Single Box", [0.2, 0, 0.4]);
single.parent = root;

const noMatMesh = meshFrom("FixtureNoMatMesh", [box([0, 0, 0], [0.3, 0.2, 0.1])], [], null, [false], []);
noMatMesh["bk_id"] = "fixture-nomat/mesh";
const noMat = addOb("FixtureNoMat", noMatMesh, "fixture-nomat", "Fixture No Material");
const noMatBMesh = meshFrom("FixtureNoMatBMesh", [box([0, 0, 0], [0.2, 0.2, 0.2])], [], null, [false], []);
noMatBMesh["bk_id"] = "fixture-nomat-b/mesh";
const noMatB = addOb("FixtureNoMatB", noMatBMesh, "fixture-nomat-b", "Fixture No Material B", [1, 0, 0]);

const withChildMesh = meshFrom("FixtureWithChildMesh", [box([0, 0, 0], [0.2, 0.2, 0.2])], [mat1], null, [false], []);
withChildMesh["bk_id"] = "fixture-parent/mesh";
const withChild = addOb("FixtureWithChild", withChildMesh, "fixture-parent-mesh", "Fixture With Child", [2, 0, 0]);
const childMesh = meshFrom("FixtureChildMesh", [box([0, 0, 0], [0.1, 0.1, 0.1])], [mat1], null, [false], []);
childMesh["bk_id"] = "fixture-child/mesh";
const child = addOb("FixtureChild", childMesh, "fixture-child", "Fixture Child", [0, 0, 0.3]);
child.parent = withChild;

const conflictOb = D.objects.new("ConflictHolder", null);
C.scene.collection.objects.link(conflictOb);
conflictOb["bk_id"] = "taken.1";
const takenNameMesh = meshFrom("TakenNameMesh", [box([0, 0, 0], [0.1, 0.1, 0.1])], [], null, [false], []);
takenNameMesh["bk_id"] = "taken-name-holder/mesh";
addOb("Taken_1", takenNameMesh, "taken-name-holder", "Taken Name Holder");
const dupIdA = D.objects.new("DupIdA", null);
C.scene.collection.objects.link(dupIdA);
dupIdA["bk_id"] = "fixture-duplicate-id";
const dupIdB = D.objects.new("DupIdB", null);
C.scene.collection.objects.link(dupIdB);
dupIdB["bk_id"] = "fixture-duplicate-id";
const numericId = D.objects.new("NumericId", null);
C.scene.collection.objects.link(numericId);
numericId["bk_id"] = 7;

const mirrorBoxMesh = meshFrom("FixtureMirrorTargetMesh", [box([0, 0, 0], [0.4, 0.5, 0.3])], [mat1], null, [false], []);
mirrorBoxMesh["bk_id"] = "fixture-mirror-target/mesh";
const mirrorTarget = addOb("FixtureMirrorTarget", mirrorBoxMesh, "fixture-mirror-target", "Fixture Mirror Target");
const mirrorParent = D.objects.new("FixtureMirrorParent", null);
C.scene.collection.objects.link(mirrorParent);
mirrorParent.location = [1, 0, 0];
mirrorParent.scale = [-1, 1, 1];
mirrorParent["bk_id"] = "fixture-mirror-parent";
const mirrorDonorMesh = meshFrom("FixtureMirrorDonorMesh", [box([0, 0, 0], [0.4, 0.5, 0.3])], [mat1], null, [false], []);
mirrorDonorMesh["bk_id"] = "fixture-mirror-donor/mesh";
const mirrorDonor = addOb("FixtureMirrorDonor", mirrorDonorMesh, "fixture-mirror-donor", "Fixture Mirror Donor", [0.2, 0, 0]);
mirrorDonor.parent = mirrorParent;

C.view_layer.update();
return { objects: Array.from(C.scene.objects).length };
JS

cat > "$WORK/metric.js" <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.01;
return { scale_length: C.scene.unit_settings.scale_length };
JS

cat > "$WORK/setup-cow.js" <<'JS'
function box(min, max) {
  const v = [
    [min[0], min[1], min[2]], [max[0], min[1], min[2]], [max[0], max[1], min[2]], [min[0], max[1], min[2]],
    [min[0], min[1], max[2]], [max[0], min[1], max[2]], [max[0], max[1], max[2]], [min[0], max[1], max[2]],
  ];
  const f = [[0, 3, 2, 1], [4, 5, 6, 7], [0, 1, 5, 4], [1, 2, 6, 5], [2, 3, 7, 6], [3, 0, 4, 7]];
  return { v: v, f: f };
}
const b = box([-0.2, -0.15, 0], [0.2, 0.15, 0.4]);
const me = D.meshes.new("CowSourceMesh");
me.from_pydata(b.v, [], b.f);
me.update();
me["bk_id"] = "cow-source/mesh";
me["bk_label"] = "Cow Source Mesh";
me["bk_object_id"] = "cow-source";
const mat = D.materials.new("CowMat");
mat.use_nodes = true;
mat["bk_id"] = "cow-material";
me.materials.append(mat);
const root = D.objects.new("CowRoot", null);
C.scene.collection.objects.link(root);
root.location = [0, 0, 0];
root["bk_id"] = "cow-root";
const ob = D.objects.new("CowSource", me);
C.scene.collection.objects.link(ob);
ob.parent = root;
ob.location = [0, 0, 0.2];
ob["bk_id"] = "cow-source";
ob["bk_label"] = "Cow Source";
const bridgeVerts = [];
for (const z0 of [0, 0.6]) {
  const z1 = z0 + 0.3;
  for (const z of [z0, z1]) for (const [x, y] of [[-0.5,-0.5],[0.5,-0.5],[0.5,0.5],[-0.5,0.5]]) bridgeVerts.push([x, y, z]);
}
const bridgeFaces = [[0, 3, 2, 1]];
for (let i = 0; i < 4; i++) bridgeFaces.push([i, (i + 1) % 4, (i + 1) % 4 + 4, i + 4]);
bridgeFaces.push([12, 13, 14, 15]);
for (let i = 0; i < 4; i++) bridgeFaces.push([8 + i, 8 + (i + 1) % 4, 8 + (i + 1) % 4 + 4, 8 + i + 4]);
const bridgeMesh = D.meshes.new("CowBridgeMesh");
bridgeMesh.from_pydata(bridgeVerts, [], bridgeFaces);
bridgeMesh.update();
bridgeMesh["bk_id"] = "cow-bridge/mesh";
bridgeMesh["bk_label"] = "Cow Bridge Mesh";
bridgeMesh["bk_object_id"] = "cow-bridge";
bridgeMesh.materials.append(mat);
const bridge = D.objects.new("CowBridge", bridgeMesh);
C.scene.collection.objects.link(bridge);
bridge.location = [3, 0, 0];
bridge["bk_id"] = "cow-bridge";
bridge["bk_label"] = "Cow Bridge";
C.view_layer.update();
return { objects: Array.from(C.scene.objects).length };
JS

cat > "$WORK/probe-cow.js" <<'JS'
function propOrNull(datablock, key) {
  for (const k of datablock.keys()) if (k === key) return datablock[key] === undefined ? null : datablock[key];
  return null;
}
function state(name) {
  const ob = D.objects.get(name);
  if (!ob) return null;
  const me = ob.data;
  const props = {};
  for (const k of me.keys()) props[k] = me[k];
  return {
    id: ob["bk_id"],
    name: ob.name,
    dataName: me.name,
    meshId: propOrNull(me, "bk_id"),
    meshObjectId: propOrNull(me, "bk_object_id"),
    meshLabel: propOrNull(me, "bk_label"),
    meshProps: props,
    users: me.users,
    vertices: me.vertices.length,
    faces: me.polygons.length,
    location: [ob.location[0], ob.location[1], ob.location[2]],
    materials: Array.from(me.materials).map((m) => (m ? m.name : null)),
  };
}
const src = D.objects.get("CowSource");
const dup = D.objects.get("CowDup");
const a = D.objects.get("CowInstA");
const b = D.objects.get("CowInstB");
const entries = [];
for (const store of [D.objects, D.meshes, D.materials, D.collections]) {
  for (const item of store) {
    const id = propOrNull(item, "bk_id");
    if (id !== null) entries.push({ name: item.name, id: String(id) });
  }
}
const counts = {};
for (const entry of entries) counts[entry.id] = (counts[entry.id] || 0) + 1;
return {
  source: state("CowSource"),
  dup: state("CowDup"),
  instA: state("CowInstA"),
  instB: state("CowInstB"),
  mirrorInst: state("CowMirrorInst"),
  boolInst: state("CowBoolInst"),
  bridgeSrc: state("CowBridge"),
  bridgeInst: state("CowBridgeInst"),
  shares: {
    dupWithSource: !!(src && dup && dup.data === src.data),
    aWithSource: !!(src && a && a.data === src.data),
    bWithSource: !!(src && b && b.data === src.data),
    aWithB: !!(a && b && a.data === b.data),
  },
  duplicates: entries.filter((entry) => counts[entry.id] > 1),
};
JS

cat > "$WORK/probe-chair-id.js" <<'JS'
function propOrNull(datablock, key) {
  for (const k of datablock.keys()) if (k === key) return datablock[key] === undefined ? null : datablock[key];
  return null;
}
const objects = [];
for (const ob of D.objects) {
  if (ob.type !== "MESH") continue;
  const me = ob.data;
  objects.push({
    name: ob.name,
    id: propOrNull(ob, "bk_id"),
    parent: ob.parent ? propOrNull(ob.parent, "bk_id") : null,
    meshName: me.name,
    meshId: propOrNull(me, "bk_id"),
    meshObjectId: propOrNull(me, "bk_object_id"),
    meshLabel: propOrNull(me, "bk_label"),
    meshUsers: me.users,
    faces: me.polygons.length,
    vertices: me.vertices.length,
    materials: Array.from(me.materials).map((m) => (m ? m.name : null)),
  });
}
objects.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
const meshes = [];
for (const me of D.meshes) {
  meshes.push({
    name: me.name,
    id: propOrNull(me, "bk_id"),
    objectId: propOrNull(me, "bk_object_id"),
    label: propOrNull(me, "bk_label"),
    users: me.users,
  });
}
meshes.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
const entries = [];
for (const store of [D.objects, D.meshes, D.materials, D.collections]) {
  for (const item of store) {
    const id = propOrNull(item, "bk_id");
    if (id !== null) entries.push({ name: item.name, id: String(id) });
  }
}
const counts = {};
for (const entry of entries) counts[entry.id] = (counts[entry.id] || 0) + 1;
return { objects: objects, meshes: meshes, duplicates: entries.filter((entry) => counts[entry.id] > 1) };
JS

cat > "$WORK/setup-shared-split.js" <<'JS'
function box(min, max) {
  const v = [
    [min[0], min[1], min[2]], [max[0], min[1], min[2]], [max[0], max[1], min[2]], [min[0], max[1], min[2]],
    [min[0], min[1], max[2]], [max[0], min[1], max[2]], [max[0], max[1], max[2]], [min[0], max[1], max[2]],
  ];
  const f = [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]];
  return { v: v, f: f };
}
const verts = [];
const faces = [];
for (const [x0, x1] of [[0, 0.2], [0.5, 0.7]]) {
  const b = box([x0, 0, 0], [x1, 0.2, 0.2]);
  const off = verts.length;
  for (const p of b.v) verts.push(p);
  for (const f of b.f) faces.push(f.map((i) => i + off));
}
const me = D.meshes.new("SharedSplitMesh");
me.from_pydata(verts, [], faces);
me.update();
me["bk_id"] = "shared-split/mesh";
me["bk_label"] = "Shared Split Mesh";
me["bk_object_id"] = "shared-split";
const mat = D.materials.new("SharedSplitMat");
mat.use_nodes = true;
mat["bk_id"] = "shared-split/material";
mat["bk_label"] = "Shared Split Mat";
me.materials.append(mat);
const ob = D.objects.new("SharedSplit", me);
C.scene.collection.objects.link(ob);
ob["bk_id"] = "shared-split";
ob["bk_label"] = "Shared Split";
C.view_layer.update();
return true;
JS

# ---------------------------------------------------------------------------
# 0. Local component library, catalog, metric placement and errors
# ---------------------------------------------------------------------------
log "0. Local library catalog, six components, metadata, metric placement and validation"
reset lib
run_parts lib '{"op":"library","part":"list"}' > "$WORK/lib-list.json"
run_parts lib '{"op":"library","part":"hinge","id":"lib-hinge","name":"LibHinge","params":{"height":0.1,"width":0.08,"thickness":0.004,"knuckle_radius":0.005,"pin_radius":0.002,"pin_extension":0.005}}' > "$WORK/lib-hinge.json"
run_parts lib '{"op":"library","part":"handle","id":"lib-handle","name":"LibHandle","params":{"width":0.2,"projection":0.05,"bar_radius":0.006,"mount_radius":0.01,"corner_radius":0.008,"mount_height":0.004}}' > "$WORK/lib-handle.json"
run_parts lib '{"op":"library","part":"gear","id":"lib-gear","name":"LibGear","params":{"teeth":12,"outer_radius":0.05,"tooth_depth":0.006,"thickness":0.01,"bore_radius":0.01}}' > "$WORK/lib-gear.json"
run_parts lib '{"op":"library","part":"screw","id":"lib-screw","name":"LibScrew","params":{"shaft_radius":0.003,"length":0.04,"head_radius":0.008,"head_height":0.005,"tip_length":0.004,"head":"round"}}' > "$WORK/lib-screw.json"
run_parts lib '{"op":"library","part":"cable","id":"lib-cable","name":"LibCable","params":{"length":0.3,"sag":0.08,"radius":0.005,"segments":20,"sides":8}}' > "$WORK/lib-cable.json"
run_parts lib '{"op":"library","part":"railing","id":"lib-railing","name":"LibRailing","params":{"length":0.8,"height":0.7,"post_radius":0.02,"rail_radius":0.012,"posts":3,"rails":2,"balusters":4}}' > "$WORK/lib-railing.json"
run_parts lib '{"op":"library","part":"hinge","label":"Auto Hinge 1"}' > "$WORK/lib-auto1.json"
run_parts lib '{"op":"library","part":"hinge","label":"Auto Hinge 2"}' > "$WORK/lib-auto2.json"
run_inspect lib > "$WORK/lib-inspect.json"
ba lib script "$WORK/probe.js" --params '{"names":["LibHinge","LibHandle","LibGear","LibScrew","LibCable","LibRailing","BK_Library_Hinge","BK_Library_Hinge_2"]}' > "$WORK/lib-probe.json"
ba lib script "$WORK/scene.js" > "$WORK/lib-scene.json"

reset metric
ba metric script "$WORK/metric.js" > /dev/null
cat > "$WORK/metric-fixture.js" <<'JS'
const mat = D.materials.new("MetricMat");
mat.use_nodes = true;
mat["bk_id"] = "metric/material";
const v = [[-1, -1, -1], [1, -1, -1], [1, 1, -1], [-1, 1, -1], [-1, -1, 1], [1, -1, 1], [1, 1, 1], [-1, 1, 1]];
const f = [[0, 3, 2, 1], [4, 5, 6, 7], [0, 1, 5, 4], [1, 2, 6, 5], [2, 3, 7, 6], [3, 0, 4, 7]];
const me = D.meshes.new("MetricTargetMesh");
me.from_pydata(v, [], f);
me.update();
me.materials.append(mat);
me["bk_id"] = "metric-target/mesh";
const target = D.objects.new("MetricTarget", me);
C.scene.collection.objects.link(target);
target["bk_id"] = "metric-target";
const root = D.objects.new("MetricRoot", null);
C.scene.collection.objects.link(root);
root.location = [1, 2, 3];
root.rotation_euler = [0, 0, Math.PI / 2];
root.scale = [2, 2, 2];
root["bk_id"] = "metric-root";
C.view_layer.update();
return true;
JS
ba metric script "$WORK/metric-fixture.js" > /dev/null
run_parts metric '{"op":"library","part":"handle","id":"metric-handle","name":"MetricHandle","parent":"metric-root","location":[0.5,0,0],"params":{"width":0.2,"projection":0.05}}' > "$WORK/metric-lib.json"
run_parts metric '{"op":"replace","part":"metric-target","component":"gear","component_params":{"teeth":16,"outer_radius":0.05,"bore_radius":0.012}}' > "$WORK/metric-replace.json"
run_inspect metric > "$WORK/metric-inspect.json"
ba metric script "$WORK/probe.js" --params '{"names":["MetricHandle","MetricTarget"]}' > "$WORK/metric-probe.json"

ba lib script "$WORK/scene.js" > "$WORK/lib-scene-before-errors.json"
run_parts lib '{"op":"library","part":"bogus"}' > "$WORK/lib-err-unknown.json"
run_parts lib '{"op":"library","part":"hinge","params":{"nope":1}}' > "$WORK/lib-err-param.json"
run_parts lib '{"op":"library","part":"hinge","params":{"width":0.001}}' > "$WORK/lib-err-range.json"
run_parts lib '{"op":"library","part":"gear","params":{"teeth":16,"outer_radius":0.01,"tooth_depth":0.02}}' > "$WORK/lib-err-cross.json"
run_parts lib '{"op":"library","part":"hinge","id":"lib-hinge"}' > "$WORK/lib-err-id.json"
run_parts lib '{"op":"library","part":"hinge","name":"LibHinge"}' > "$WORK/lib-err-name.json"
run_parts lib '{"op":"library","part":"hinge","material":"MissingMat"}' > "$WORK/lib-err-mat.json"
run_parts lib '{"op":"library","part":"hinge","parent":"missing-parent"}' > "$WORK/lib-err-parent.json"
run_parts lib '{"op":"library","part":"list","id":"x"}' > "$WORK/lib-err-list.json"
ba lib script "$WORK/scene.js" > "$WORK/lib-scene-after-errors.json"

normalize_all
python3 - "$WORK" <<'PY'
import json, math, os, sys
w = sys.argv[1]
def load(name):
    with open(os.path.join(w, name)) as f:
        d = json.load(f)
    if d.get("result") is None and isinstance(d.get("result_file"), str):
        with open(d["result_file"]) as f:
            d["result"] = json.load(f)
    return d
def env(name):
    d = load(name)
    assert "result" in d, (name, d)
    return d["result"]
def part(insp, name):
    hits = [p for p in insp["parts"] if p["name"] == name]
    assert len(hits) == 1, (name, len(hits))
    return hits[0]
def near(a, b, tol=1e-4):
    return abs(a - b) <= tol
def vnear(a, b, tol=1e-4):
    return all(near(x, y, tol) for x, y in zip(a, b))
def bounds_near(b, mn, mx, tol=2e-4):
    return b is not None and vnear(b["min"], mn, tol) and vnear(b["max"], mx, tol)

lst = env("lib-list.json")
assert lst["ok"] is True and lst["read_only"] is True and lst["changed"] is False and lst["part"] is None
assert lst["result"]["schema"] == "baku-kit/parts/library/v1"
comps = lst["result"]["components"]
assert [c["kind"] for c in comps] == ["hinge", "handle", "gear", "screw", "cable", "railing"]
assert all(c["params"] and c["axes"] and c["label"] for c in comps)

expected = {
    "lib-hinge": ("hinge", 76, 46, [-0.04, -0.005, -0.005], [0.04, 0.005, 0.105]),
    "lib-handle": ("handle", None, None, [-0.1, 0.0, -0.01], [0.1, 0.05, 0.01]),
    "lib-gear": ("gear", 192, 192, None, None),
    "lib-screw": ("screw", 96, 54, [-0.008, -0.008, 0.0], [0.008, 0.008, 0.04]),
    "lib-cable": ("cable", 168, 162, None, None),
    "lib-railing": ("railing", 176, 106, [-0.4, -0.02, 0.0], [0.4, 0.02, 0.7]),
}
for fname, (kind, verts, faces, mn, mx) in expected.items():
    e = env(fname + ".json")
    assert e["ok"] is True and e["changed"] is True and e["op"] == "library", (fname, e)
    assert e["part"]["id"] == fname and e["part"]["type"] == "MESH"
    r = e["result"]
    assert r["component"] == kind and r["material"]["created"] is True
    assert r["mesh"]["name"] == fname.replace("lib-", "Lib") + "_Mesh" or r["mesh"]["name"].endswith("_Mesh")
    if verts is not None:
        assert r["mesh"]["vertices"] == verts and r["mesh"]["faces"] == faces, (fname, r["mesh"])
    if mn is not None:
        b = r["mesh"]["local_bounds_m"]
        assert bounds_near(b, mn, mx), (fname, b, mn, mx)
    assert r["bounds"] is not None
    # metadata
    assert r["params"] and set(r["params"]) == set(comps[[c["kind"] for c in comps].index(kind)]["params"])
assert env("lib-handle.json")["result"]["mesh"]["faces"] == 188
assert env("lib-handle.json")["result"]["mesh"]["vertices"] == 224

insp = env("lib-inspect.json")
assert insp["complete"] is True and insp["duplicate_ids"] == []
assert len(insp["parts"]) == 8, len(insp["parts"])
for p in insp["parts"]:
    assert p["evaluated"] is True
    for k in ("suspect_normals", "degenerate_faces", "non_manifold_edges"):
        assert p["issues"][k]["count"] == 0, (p["name"], k, p["issues"][k])

probe = env("lib-probe.json")["names"]
for name in ["LibHinge", "LibHandle", "LibGear", "LibScrew", "LibCable", "LibRailing"]:
    row = probe[name]
    assert row["props"]["bk_library"] == "baku-kit/parts/library/v1"
    assert row["props"]["bk_kind"] == "library"
    assert row["mesh"]["props"]["bk_library"] == "baku-kit/parts/library/v1"
    assert row["mesh"]["props"]["bk_object_id"] == row["id"]
    assert row["mesh"]["props"]["bk_id"] == row["meshId"]
    assert json.loads(row["props"]["bk_component_params"]) and isinstance(row["props"]["bk_component_params"], str)
    assert row["mesh"]["props"]["bk_component_params"] == row["props"]["bk_component_params"]
    assert row["props"]["bk_role"] == "library." + row["props"]["bk_component"]
    assert row["mesh"]["materials"] == [row["mesh"]["materials"][0]]
    assert row["props"]["bk_library_axes"]
auto1 = probe["BK_Library_Hinge"]; auto2 = probe["BK_Library_Hinge_2"]
assert auto1["id"] == "baku-kit/parts/library/v1/object/hinge"
assert auto2["id"] == "baku-kit/parts/library/v1/object/hinge-2"
assert auto1["label"] == "Auto Hinge 1" and auto2["label"] == "Auto Hinge 2"
assert auto1["mesh"]["materials"][0] != auto2["mesh"]["materials"][0]
scene = env("lib-scene.json")
all_ids = [o["id"] for o in scene["objects"] if o["id"]] + [m["id"] for m in scene["meshes"] if m["id"]] + [m["id"] for m in scene["materials"] if m["id"]]
assert len(all_ids) == len(set(all_ids)), "library created duplicate datablock bk_ids"

# metric parented handle: physical sizes independent of unit scale and parent scale/rotation
ml = env("metric-lib.json")
assert ml["ok"] is True
r = ml["result"]
assert vnear(r["scale"], [50, 50, 50], 1e-3), r["scale"]
mi = env("metric-inspect.json")
assert near(mi["scale"], 0.01, 1e-6)
mh = part(mi, "MetricHandle")
# Parent raw location [1,2,3] is 0.01 m/unit; rotated Z 90deg, scale 2. Child offset 0.5 m
# along rotated parent X puts the physical handle centre at [0.01, 0.52, 0.03]; physical
# handle size is 0.2 wide (X local), 0.05 deep (Y local), 0.028 high (2 * mount_radius).
assert bounds_near(mh["bounds"], [-0.04, 0.42, 0.016], [0.01, 0.62, 0.044], 3e-4), mh["bounds"]
for k in ("suspect_normals", "degenerate_faces", "non_manifold_edges"):
    assert mh["issues"][k]["count"] == 0

mr = env("metric-replace.json")
assert mr["ok"] is True and mr["result"]["source"]["kind"] == "component"
mt = part(mi, "MetricTarget")
assert mt["id"] == "metric-target" and mt["parent"] is None
assert vnear([mt["matrix"][i] for i in range(16)], [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1], 1e-6)
b = mt["bounds"]
assert abs((b["max"][0] - b["min"][0]) - 0.0998) < 0.001, b
assert abs((b["max"][1] - b["min"][1]) - 0.0998) < 0.001, b
assert abs((b["max"][2] - b["min"][2]) - 0.012) < 0.001, b
assert mt["issues"]["suspect_normals"]["count"] == 0
probe_m = env("metric-probe.json")["names"]
assert probe_m["MetricTarget"]["mesh"]["counts"] == {"vertices": 256, "edges": 512, "faces": 256}
assert probe_m["MetricTarget"]["mesh"]["materials"] == ["MetricMat"]

for fname, code in [
    ("lib-err-unknown.json", "COMPONENT_UNKNOWN"),
    ("lib-err-param.json", "INVALID_COMPONENT_PARAM"),
    ("lib-err-range.json", "INVALID_COMPONENT_PARAM"),
    ("lib-err-cross.json", "INVALID_COMPONENT_PARAM"),
    ("lib-err-id.json", "ID_CONFLICT"),
    ("lib-err-name.json", "NAME_CONFLICT"),
    ("lib-err-mat.json", "MATERIAL_NOT_FOUND"),
    ("lib-err-parent.json", "TARGET_NOT_FOUND"),
    ("lib-err-list.json", "INVALID_OPTION"),
]:
    e = env(fname)
    assert e["ok"] is False and e["changed"] is False, (fname, e)
    assert e["error"]["code"] == code, (fname, e["error"])
    assert isinstance(e["error"]["message"], str) and e["error"]["message"]
    assert isinstance(e["error"]["hint"], str) and e["error"]["hint"]
assert load("lib-scene-before-errors.json")["result"] == load("lib-scene-after-errors.json")["result"]
print("ok: six local components build cleanly with metadata; metric placement/replace uses physical metres; validation errors are structured and non-mutating")
PY

# ---------------------------------------------------------------------------
# 1. Duplicate, instance, hierarchy, reopen and shared-data mutation
# ---------------------------------------------------------------------------
log "1. Duplicate/instance first samples, pivot hierarchy, save/reopen and shared mesh mutation"
reset dup
run_chair dup
run_inspect dup > "$WORK/dup-inspect-before.json"
ba dup script "$WORK/probe.js" --params '{"names":["BK_Chair_Seat_Cushion","BK_Chair_Backrest_Pivot"]}' > "$WORK/dup-before.json"
run_parts dup '{"op":"duplicate","part":"baku-kit/chair/v1/object/seat.cushion","id":"dup-cushion","name":"CushionCopy","label":"Cushion Copy Label"}' > "$WORK/dup-copy.json"
run_parts dup '{"op":"instance","part":"baku-kit/chair/v1/object/seat.cushion","id":"inst-cushion","name":"CushionInst","label":"Cushion Instance Label"}' > "$WORK/dup-inst.json"
run_parts dup '{"op":"duplicate","part":"baku-kit/chair/v1/object/backrest.pivot","id":"pivot-copy","translate":[0.5,0,0]}' > "$WORK/dup-pivot.json"
run_parts dup '{"op":"instance","part":"baku-kit/chair/v1/object/backrest.pivot","id":"pivot-inst","recursive":false}' > "$WORK/dup-pivot-inst.json"
run_inspect dup > "$WORK/dup-inspect-after.json"
PROBE_DUP='{"names":["BK_Chair_Seat_Cushion","CushionCopy","CushionInst","BK_Chair_Backrest_Pivot","BK_Chair_Backrest_Shell","BK_Chair_Backrest_Frame","BK_Chair_Backrest_Pivot_Copy","BK_Chair_Backrest_Shell_Copy","BK_Chair_Backrest_Frame_Copy"],"pairs":[["BK_Chair_Seat_Cushion","CushionCopy"],["BK_Chair_Seat_Cushion","CushionInst"],["CushionInst","CushionCopy"],["BK_Chair_Backrest_Shell","BK_Chair_Backrest_Shell_Copy"],["BK_Chair_Backrest_Frame","BK_Chair_Backrest_Frame_Copy"]]}'
ba dup script "$WORK/probe.js" --params "$PROBE_DUP" > "$WORK/dup-probe.json"
ba dup session.save --json "{\"path\":\"$WORK/parts-dup.blend\"}" > "$WORK/dup-save.json"
normalize_all
ba dup session.shutdown >/dev/null 2>&1 || true
ba reopen session.open --json "{\"path\":\"$WORK/parts-dup.blend\"}" > "$WORK/reopen-open.json"
run_inspect reopen > "$WORK/reopen-inspect.json"
ba reopen script "$WORK/probe.js" --params "$PROBE_DUP" > "$WORK/reopen-probe.json"

# Direct mutation of the shared mesh datablock on a fresh session.
reset mut
run_chair mut
run_parts mut '{"op":"duplicate","part":"baku-kit/chair/v1/object/seat.cushion","id":"dup-cushion","name":"CushionCopy"}' > "$WORK/mut-dup.json"
run_parts mut '{"op":"instance","part":"baku-kit/chair/v1/object/seat.cushion","id":"inst-cushion","name":"CushionInst"}' > "$WORK/mut-inst.json"
run_inspect mut > "$WORK/mut-inspect-before.json"
cat > "$WORK/mutate-shared.js" <<'JS'
const orig = D.objects.get("BK_Chair_Seat_Cushion");
orig.data.vertices[0].co.z += 0.05;
orig.data.update();
C.view_layer.update();
return { z: orig.data.vertices[0].co.z };
JS
ba mut script "$WORK/mutate-shared.js" > "$WORK/mut-mutation.json"
run_inspect mut > "$WORK/mut-inspect-after.json"
ba mut script "$WORK/probe.js" --params '{"names":["BK_Chair_Seat_Cushion","CushionCopy","CushionInst"],"pairs":[["BK_Chair_Seat_Cushion","CushionInst"],["BK_Chair_Seat_Cushion","CushionCopy"]]}' > "$WORK/mut-probe.json"

normalize_all
python3 - "$WORK" <<'PY'
import json, math, os, sys
w = sys.argv[1]
def load(name):
    with open(os.path.join(w, name)) as f:
        d = json.load(f)
    if d.get("result") is None and isinstance(d.get("result_file"), str):
        with open(d["result_file"]) as f:
            d["result"] = json.load(f)
    return d
def env(name):
    d = load(name)
    assert "result" in d, (name, d)
    return d["result"]
def by_name(insp):
    return {p["name"]: p for p in insp["parts"]}
def near(a, b, tol=1e-5):
    return abs(a - b) <= tol
def matrix_close(a, b, tol=1e-5):
    return all(near(x, y, tol) for x, y in zip(a, b))
def bounds_close(a, b, tol=1e-5):
    return near(a["min"][0], b["min"][0], tol) and near(a["min"][1], b["min"][1], tol) and near(a["min"][2], b["min"][2], tol) and near(a["max"][0], b["max"][0], tol) and near(a["max"][1], b["max"][1], tol) and near(a["max"][2], b["max"][2], tol)

before = env("dup-inspect-before.json")
after = env("dup-inspect-after.json")
assert after["complete"] is True and after["duplicate_ids"] == []
bp, ap = by_name(before), by_name(after)
orig = bp["BK_Chair_Seat_Cushion"]
for name, wanted_id, wanted_label in [("CushionCopy", "dup-cushion", "Cushion Copy Label"), ("CushionInst", "inst-cushion", "Cushion Instance Label")]:
    p = ap[name]
    assert p["id"] == wanted_id and p["label"] == wanted_label and p["parent"] == orig["parent"]
    assert matrix_close(p["matrix"], orig["matrix"])
    assert bounds_close(p["bounds"], orig["bounds"])
    assert p["geometry"] == orig["geometry"]
assert ap["CushionCopy"]["geometry"] == orig["geometry"] and ap["CushionInst"]["geometry"] == orig["geometry"]

cp = env("dup-copy.json")
assert cp["ok"] is True and cp["op"] == "duplicate" and cp["changed"] is True
assert cp["part"]["id"] == "dup-cushion" and cp["part"]["label"] == "Cushion Copy Label"
assert cp["result"]["mode"] == "copy" and cp["result"]["data_sharing"] == "independent"
assert cp["result"]["created"][0]["id"] == "dup-cushion" and cp["result"]["created"][0]["mesh_shared"] is False
assert cp["result"]["created"][0]["mesh_id"] == "dup-cushion/mesh"
ip = env("dup-inst.json")
assert ip["ok"] is True and ip["op"] == "instance"
assert ip["result"]["mode"] == "instance" and ip["result"]["data_sharing"] == "shared"
assert ip["result"]["created"][0]["mesh_shared"] is True
assert ip["result"]["created"][0]["mesh_id"] == "baku-kit/chair/v1/mesh/seat.cushion"

special = env("dup-pivot.json")
assert special["ok"] is True and special["part"]["type"] == "EMPTY"
assert special["part"]["id"] == "pivot-copy"
created = {c["id"]: c for c in special["result"]["created"]}
assert set(created) == {"pivot-copy", "pivot-copy/backrest.shell", "pivot-copy/backrest.frame"}, created
assert created["pivot-copy"]["parent"] == "baku-kit/chair/v1/object/root"
assert created["pivot-copy/backrest.shell"]["parent"] == "pivot-copy"
assert created["pivot-copy/backrest.frame"]["parent"] == "pivot-copy"
assert all(created[k]["mesh_shared"] is False for k in ("pivot-copy/backrest.shell", "pivot-copy/backrest.frame"))
inst_pivot = env("dup-pivot-inst.json")
assert inst_pivot["ok"] is True and len(inst_pivot["result"]["created"]) == 1
assert inst_pivot["result"]["created"][0]["id"] == "pivot-inst" and inst_pivot["part"]["type"] == "EMPTY"

probe = env("dup-probe.json")
pm = {p["a"] + "->" + p["b"]: p for p in probe["pairs"]}
assert pm["BK_Chair_Seat_Cushion->CushionCopy"]["shared"] is False
assert pm["BK_Chair_Seat_Cushion->CushionInst"]["shared"] is True
assert pm["BK_Chair_Seat_Cushion->CushionInst"]["users"][0] == 2
assert pm["BK_Chair_Seat_Cushion->CushionInst"]["users"][1] == 2
assert pm["BK_Chair_Backrest_Shell->BK_Chair_Backrest_Shell_Copy"]["shared"] is False
assert pm["BK_Chair_Backrest_Frame->BK_Chair_Backrest_Frame_Copy"]["shared"] is False
name_probe = probe["names"]
assert name_probe["CushionCopy"]["mesh"]["props"]["bk_id"] == "dup-cushion/mesh"
assert name_probe["CushionCopy"]["props"]["bk_id"] == "dup-cushion"
assert name_probe["CushionInst"]["mesh"]["props"]["bk_id"] == "baku-kit/chair/v1/mesh/seat.cushion"
# Pivot copy world transforms shift by exactly +0.5 m in X and preserve materials.
for orig_name, copy_name in [("BK_Chair_Backrest_Pivot", "BK_Chair_Backrest_Pivot_Copy"), ("BK_Chair_Backrest_Shell", "BK_Chair_Backrest_Shell_Copy"), ("BK_Chair_Backrest_Frame", "BK_Chair_Backrest_Frame_Copy")]:
    o, c = name_probe[orig_name], name_probe[copy_name]
    for i in range(16):
        expected = o["matrix"][i] + (0.5 if i == 3 else 0.0)
        assert near(c["matrix"][i], expected, 1e-5), (orig_name, copy_name, i, c["matrix"][i], expected)
for orig_name, copy_name in [("BK_Chair_Backrest_Shell", "BK_Chair_Backrest_Shell_Copy"), ("BK_Chair_Backrest_Frame", "BK_Chair_Backrest_Frame_Copy")]:
    o, c = name_probe[orig_name], name_probe[copy_name]
    assert c["mesh"]["materials"] == o["mesh"]["materials"]
    assert c["mesh"]["matIdx"] == o["mesh"]["matIdx"]

# Reopen: IDs, geometry, bounds, labels, parents and data sharing survive.
reopen = env("reopen-inspect.json")
assert reopen["complete"] is True and reopen["duplicate_ids"] == []
rp = by_name(reopen)
for name, p in ap.items():
    q = rp[name]
    for key in ("id", "label", "parent", "type", "evaluated", "triangles", "geometry"):
        assert q[key] == p[key], (name, key, q[key], p[key])
    assert matrix_close(q["matrix"], p["matrix"])
    if p["type"] == "MESH":
        assert bounds_close(q["bounds"], p["bounds"])
        for k in ("suspect_normals", "degenerate_faces", "non_manifold_edges"):
            assert q["issues"][k]["count"] == p["issues"][k]["count"]
    else:
        assert q["bounds"] is None and q["geometry"] is None and q["issues"] is None
rprobe = env("reopen-probe.json")
rpm = {p["a"] + "->" + p["b"]: p for p in rprobe["pairs"]}
assert rpm["BK_Chair_Seat_Cushion->CushionInst"]["shared"] is True
assert rpm["BK_Chair_Seat_Cushion->CushionCopy"]["shared"] is False
assert rpm["BK_Chair_Backrest_Shell->BK_Chair_Backrest_Shell_Copy"]["shared"] is False
assert rpm["BK_Chair_Backrest_Frame->BK_Chair_Backrest_Frame_Copy"]["shared"] is False
rn = rprobe["names"]
assert rn["CushionCopy"]["mesh"]["props"]["bk_id"] == "dup-cushion/mesh"
assert rn["CushionInst"]["mesh"]["props"]["bk_id"] == "baku-kit/chair/v1/mesh/seat.cushion"

# Directly mutate the shared mesh: instance follows, duplicate stays independent.
mut_before, mut_after = env("mut-inspect-before.json"), env("mut-inspect-after.json")
mb, ma = by_name(mut_before), by_name(mut_after)
o0, c0, i0 = mb["BK_Chair_Seat_Cushion"], mb["CushionCopy"], mb["CushionInst"]
o1, c1, i1 = ma["BK_Chair_Seat_Cushion"], ma["CushionCopy"], ma["CushionInst"]
assert o0["geometry"] == i0["geometry"] == c0["geometry"]
assert o1["geometry"] != o0["geometry"]
assert i1["geometry"] == o1["geometry"]
assert c1["geometry"] == c0["geometry"]
assert bounds_close(i1["bounds"], o1["bounds"])
assert bounds_close(c1["bounds"], c0["bounds"])
mut_probe = env("mut-probe.json")
mp = {p["a"] + "->" + p["b"]: p for p in mut_probe["pairs"]}
assert mp["BK_Chair_Seat_Cushion->CushionInst"]["shared"] is True
assert mp["BK_Chair_Seat_Cushion->CushionCopy"]["shared"] is False
print("ok: duplicate is independent, instance shares data, pivot subtree preserves hierarchy/world/materials, reopen keeps IDs/geometry, shared mutation affects only instance")
PY

# ---------------------------------------------------------------------------
# 2. Copy-on-write with `bk edit` on a single instance
# ---------------------------------------------------------------------------
log "2. bk single-part mesh edit detaches only the edited instance (edit.js copy-on-write)"
"$BK_BIN" --session cow session reset > "$WORK/cow-reset.json"
"$BK_BIN" --session cow script "$WORK/setup-cow.js" --params '{}' --json > "$WORK/cow-setup.json"
jq -e '.ok == true' "$WORK/cow-setup.json" >/dev/null || fail "cow setup failed"
"$BK_BIN" --session cow script "$PARTS" --params '{"op":"duplicate","part":"cow-source","id":"cow-dup","name":"CowDup","translate":[0.5,0,0]}' --json > "$WORK/cow-dup.json"
"$BK_BIN" --session cow script "$PARTS" --params '{"op":"instance","part":"cow-source","id":"cow-inst-a","name":"CowInstA"}' --json > "$WORK/cow-inst-a.json"
"$BK_BIN" --session cow script "$PARTS" --params '{"op":"instance","part":"cow-source","id":"cow-inst-b","name":"CowInstB"}' --json > "$WORK/cow-inst-b.json"
jq -e '.ok == true and .data.result.ok == true' "$WORK/cow-dup.json" >/dev/null || fail "cow duplicate failed"
jq -e '.ok == true and .data.result.ok == true' "$WORK/cow-inst-a.json" >/dev/null || fail "cow instance A failed"
jq -e '.ok == true and .data.result.ok == true' "$WORK/cow-inst-b.json" >/dev/null || fail "cow instance B failed"
"$BK_BIN" --session cow sync --json > "$WORK/cow-sync.json"
jq -e '.ok == true' "$WORK/cow-sync.json" >/dev/null || fail "cow sync failed"
"$BK_BIN" --session cow script "$WORK/probe-cow.js" --params '{}' --json > "$WORK/cow-before.json"
"$BK_BIN" --session cow edit bevel cow-inst-a '{"width":0.005,"selection":{"by":"edge_angle","min_degrees":30}}' --json > "$WORK/cow-bevel.json"
jq -e '.ok == true and .data.result.action == "bevel" and .data.result.result.after.faces > 6' "$WORK/cow-bevel.json" >/dev/null || fail "bk edit bevel failed"
"$BK_BIN" --session cow script "$WORK/probe-cow.js" --params '{}' --json > "$WORK/cow-after-bevel.json"
"$BK_BIN" --session cow edit transform cow-inst-b '{"translate":[0,0,0.05]}' --json > "$WORK/cow-move.json"
jq -e '.ok == true and .data.result.action == "transform" and .data.result.result.scope == "object"' "$WORK/cow-move.json" >/dev/null || fail "bk edit object transform failed"
"$BK_BIN" --session cow script "$WORK/probe-cow.js" --params '{}' --json > "$WORK/cow-after-move.json"
# Owner-direction detach also keeps the source identity on the source and gives the remaining instance a unique identity.
"$BK_BIN" --session cow edit bevel cow-source '{"width":0.005,"selection":{"by":"edge_angle","min_degrees":30}}' --json > "$WORK/cow-owner-bevel.json"
jq -e '.ok == true and .data.result.action == "bevel" and .data.result.result.after.faces > 6' "$WORK/cow-owner-bevel.json" >/dev/null || fail "bk edit owner bevel failed"
"$BK_BIN" --session cow script "$WORK/probe-cow.js" --params '{}' --json > "$WORK/cow-after-owner.json"
# Exercise the mirror, boolean and bridge copy paths on ID-bearing meshes.
"$BK_BIN" --session cow script "$PARTS" --params '{"op":"instance","part":"cow-dup","id":"cow-mirror-inst","name":"CowMirrorInst"}' --json > "$WORK/cow-mirror-inst.json"
"$BK_BIN" --session cow script "$PARTS" --params '{"op":"instance","part":"cow-dup","id":"cow-bool-inst","name":"CowBoolInst"}' --json > "$WORK/cow-bool-inst.json"
"$BK_BIN" --session cow script "$PARTS" --params '{"op":"instance","part":"cow-bridge","id":"cow-bridge-inst","name":"CowBridgeInst"}' --json > "$WORK/cow-bridge-inst.json"
for f in cow-mirror-inst.json cow-bool-inst.json cow-bridge-inst.json; do
  jq -e '.ok == true and .data.result.ok == true' "$WORK/$f" >/dev/null || fail "cow parts setup failed: $f"
done
"$BK_BIN" --session cow sync --json > "$WORK/cow-paths-sync.json"
jq -e '.ok == true' "$WORK/cow-paths-sync.json" >/dev/null || fail "cow paths sync failed"
"$BK_BIN" --session cow edit mirror cow-mirror-inst '{"selection":{"by":"part"},"plane":{"point":[2,0,0],"normal":[1,0,0]}}' --json > "$WORK/cow-mirror.json"
jq -e '.ok == true and .data.result.action == "mirror"' "$WORK/cow-mirror.json" >/dev/null || fail "bk edit mirror failed"
"$BK_BIN" --session cow edit boolean cow-bool-inst '{"operand":"cow-source","operation":"union"}' --json > "$WORK/cow-bool.json"
jq -e '.ok == true and .data.result.action == "boolean"' "$WORK/cow-bool.json" >/dev/null || fail "bk edit boolean failed"
"$BK_BIN" --session cow script "$ROOT/scripts/edit.js" --params '{"action":"bridge","target":"cow-bridge-inst","selection":{"by":"boundary"}}' --json > "$WORK/cow-bridge.json"
jq -e '.ok == true and .data.result.ok == true and .data.result.action == "bridge" and .data.result.result.bridged_faces == 4' "$WORK/cow-bridge.json" >/dev/null || fail "bridge script failed"
"$BK_BIN" --session cow script "$WORK/probe-cow.js" --params '{}' --json > "$WORK/cow-paths-probe.json"

normalize_all
python3 - "$WORK" <<'PY'
import json, os, sys
w = sys.argv[1]
def env(name):
    with open(os.path.join(w, name)) as f:
        return json.load(f)["data"]["result"]
def cow(name):
    with open(os.path.join(w, name)) as f:
        return json.load(f)["data"]["result"]
b = cow("cow-before.json")
assert b["shares"] == {"dupWithSource": False, "aWithSource": True, "bWithSource": True, "aWithB": True}, b["shares"]
assert b["source"]["users"] == 3 and b["dup"]["users"] == 1
assert b["source"]["faces"] == 6 and b["dup"]["faces"] == 6
assert b["source"]["materials"] == b["dup"]["materials"] == ["CowMat"]
assert b["source"]["meshId"] == "cow-source/mesh" and b["source"]["meshObjectId"] == "cow-source"
assert b["dup"]["meshId"] == "cow-dup/mesh" and b["dup"]["meshObjectId"] == "cow-dup"
assert b["instA"]["meshId"] == b["instB"]["meshId"] == "cow-source/mesh"
assert b["duplicates"] == []
after = cow("cow-after-bevel.json")
assert after["shares"]["aWithSource"] is False and after["shares"]["bWithSource"] is True
assert after["shares"]["dupWithSource"] is False and after["shares"]["aWithB"] is False
assert after["instA"]["faces"] > 6 and after["source"]["faces"] == 6 and after["instB"]["faces"] == 6 and after["dup"]["faces"] == 6
assert after["instA"]["dataName"] != after["source"]["dataName"]
assert after["source"]["users"] == 2 and after["instB"]["users"] == 2 and after["instA"]["users"] == 1
assert after["instA"]["meshId"] == "cow-inst-a/mesh" and after["instA"]["meshObjectId"] == "cow-inst-a"
assert after["instA"]["meshLabel"] == "Cow Source Mesh" and after["instA"]["meshProps"]["bk_object_id"] == "cow-inst-a"
assert after["source"]["meshId"] == "cow-source/mesh" and after["source"]["meshObjectId"] == "cow-source"
assert after["dup"]["meshId"] == "cow-dup/mesh" and after["dup"]["meshObjectId"] == "cow-dup"
assert after["duplicates"] == []
moved = cow("cow-after-move.json")
# Object-only transform moves instB but keeps it sharing the source mesh (edit.js only detaches mesh edits).
assert moved["shares"]["bWithSource"] is True
assert moved["instB"]["location"][2] > after["instB"]["location"][2] + 0.04
assert moved["instB"]["faces"] == 6 and moved["source"]["faces"] == 6
owner = cow("cow-after-owner.json")
assert owner["source"]["users"] == 1 and owner["instB"]["users"] == 1
assert owner["shares"]["bWithSource"] is False
assert owner["source"]["faces"] > 6 and owner["instB"]["faces"] == 6
assert owner["source"]["meshId"] == "cow-source/mesh" and owner["source"]["meshObjectId"] == "cow-source"
assert owner["source"]["meshLabel"] == "Cow Source Mesh"
assert owner["instB"]["meshId"] == "cow-inst-b/mesh" and owner["instB"]["meshObjectId"] == "cow-inst-b"
assert owner["instB"]["dataName"] != owner["source"]["dataName"]
assert owner["instA"]["meshId"] == "cow-inst-a/mesh" and owner["instA"]["meshObjectId"] == "cow-inst-a"
assert owner["dup"]["meshId"] == "cow-dup/mesh" and owner["dup"]["meshObjectId"] == "cow-dup"
assert owner["duplicates"] == []
paths = cow("cow-paths-probe.json")
assert paths["mirrorInst"]["meshId"] == "cow-mirror-inst/mesh" and paths["mirrorInst"]["meshObjectId"] == "cow-mirror-inst"
assert paths["mirrorInst"]["meshLabel"] == "Cow Source Copy Mesh" and paths["mirrorInst"]["users"] == 1
assert paths["boolInst"]["meshId"] == "cow-bool-inst/mesh" and paths["boolInst"]["meshObjectId"] == "cow-bool-inst"
assert paths["boolInst"]["meshLabel"] == "Cow Source Copy Mesh" and paths["boolInst"]["users"] == 1
assert paths["boolInst"]["faces"] > paths["dup"]["faces"]
assert paths["bridgeSrc"]["meshId"] == "cow-bridge/mesh" and paths["bridgeSrc"]["meshObjectId"] == "cow-bridge"
assert paths["bridgeSrc"]["users"] == 1 and paths["bridgeSrc"]["faces"] == 10
assert paths["bridgeInst"]["meshId"] == "cow-bridge-inst/mesh" and paths["bridgeInst"]["meshObjectId"] == "cow-bridge-inst"
assert paths["bridgeInst"]["meshLabel"] == "Cow Bridge Mesh" and paths["bridgeInst"]["users"] == 1
assert paths["bridgeInst"]["faces"] == 14
assert paths["dup"]["meshId"] == "cow-dup/mesh" and paths["dup"]["meshObjectId"] == "cow-dup"
assert paths["duplicates"] == []
print("ok: bk edit copy paths detach only edited meshes with unique associated IDs; mirror/boolean/bridge keep metadata; duplicate and object transform behavior unchanged")
PY

# Real chair cushion: ID-bearing source part + duplicate + instance, vertex edit of one instance,
# save/reopen, copy again and edit the new shared instance.
"$BK_BIN" --session cow-chair session reset --json > "$WORK/cow-chair-reset.json"
jq -e '.ok == true' "$WORK/cow-chair-reset.json" >/dev/null || fail "cow chair reset failed"
"$BK_BIN" --session cow-chair chair --seat-width 0.44 --json > "$WORK/cow-chair-chair.json"
jq -e '.ok == true' "$WORK/cow-chair-chair.json" >/dev/null || fail "cow chair create failed"
"$BK_BIN" --session cow-chair script "$PARTS" --params '{"op":"duplicate","part":"baku-kit/chair/v1/object/seat.cushion","id":"dup-cushion","name":"CushionCopy"}' --json > "$WORK/cow-chair-dup.json"
"$BK_BIN" --session cow-chair script "$PARTS" --params '{"op":"instance","part":"baku-kit/chair/v1/object/seat.cushion","id":"inst-cushion","name":"CushionInst"}' --json > "$WORK/cow-chair-inst.json"
jq -e '.ok == true and .data.result.ok == true' "$WORK/cow-chair-dup.json" >/dev/null || fail "cow chair duplicate failed"
jq -e '.ok == true and .data.result.ok == true' "$WORK/cow-chair-inst.json" >/dev/null || fail "cow chair instance failed"
"$BK_BIN" --session cow-chair sync --json > "$WORK/cow-chair-sync.json"
jq -e '.ok == true' "$WORK/cow-chair-sync.json" >/dev/null || fail "cow chair sync failed"
"$BK_BIN" --session cow-chair script "$WORK/probe-chair-id.js" --params '{}' --json > "$WORK/cow-chair-before-probe.json"
"$BK_BIN" --session cow-chair inspect --json > "$WORK/cow-chair-before-inspect.json"
"$BK_BIN" --session cow-chair edit transform inst-cushion '{"selection":{"by":"normal","normal":[0,0,1],"min_dot":0.9},"translate":[0,0,0.01]}' --json > "$WORK/cow-chair-vertex.json"
jq -e '.ok == true and .data.result.ok == true and .data.result.action == "transform" and .data.result.result.scope == "vertices" and .data.result.result.moved_vertices > 0' "$WORK/cow-chair-vertex.json" >/dev/null || fail "cow chair vertex transform failed"
"$BK_BIN" --session cow-chair script "$WORK/probe-chair-id.js" --params '{}' --json > "$WORK/cow-chair-after-probe.json"
"$BK_BIN" --session cow-chair inspect --json > "$WORK/cow-chair-after-inspect.json"
"$BK_BIN" --session cow-chair session save "$WORK/parts-cow-chair.blend" --json > "$WORK/cow-chair-save.json"
jq -e '.ok == true and .data.durable == true' "$WORK/cow-chair-save.json" >/dev/null || fail "cow chair save failed"
"$BK_BIN" --session cow-chair session close --json >/dev/null 2>&1 || true
"$BK_BIN" --session cow-reopen session open "$WORK/parts-cow-chair.blend" --json > "$WORK/cow-chair-open.json"
jq -e '.ok == true and .data.object_count > 0' "$WORK/cow-chair-open.json" >/dev/null || fail "cow chair reopen failed"
"$BK_BIN" --session cow-reopen script "$WORK/probe-chair-id.js" --params '{}' --json > "$WORK/cow-chair-reopen-probe.json"
"$BK_BIN" --session cow-reopen inspect --json > "$WORK/cow-chair-reopen-inspect.json"
"$BK_BIN" --session cow-reopen script "$PARTS" --params '{"op":"duplicate","part":"inst-cushion","id":"inst-copy","name":"CushionInstCopy"}' --json > "$WORK/cow-chair-recopy-dup.json"
"$BK_BIN" --session cow-reopen script "$PARTS" --params '{"op":"instance","part":"inst-cushion","id":"inst-copy-inst","name":"CushionInstShared"}' --json > "$WORK/cow-chair-recopy-inst.json"
jq -e '.ok == true and .data.result.ok == true' "$WORK/cow-chair-recopy-dup.json" >/dev/null || fail "cow chair re-copy duplicate failed"
jq -e '.ok == true and .data.result.ok == true' "$WORK/cow-chair-recopy-inst.json" >/dev/null || fail "cow chair re-copy instance failed"
"$BK_BIN" --session cow-reopen sync --json > "$WORK/cow-chair-recopy-sync.json"
jq -e '.ok == true' "$WORK/cow-chair-recopy-sync.json" >/dev/null || fail "cow chair re-copy sync failed"
"$BK_BIN" --session cow-reopen script "$WORK/probe-chair-id.js" --params '{}' --json > "$WORK/cow-chair-recopy-probe.json"
"$BK_BIN" --session cow-reopen inspect --json > "$WORK/cow-chair-recopy-inspect.json"
"$BK_BIN" --session cow-reopen edit transform inst-copy-inst '{"selection":{"by":"normal","normal":[0,0,1],"min_dot":0.9},"translate":[0,0,0.01]}' --json > "$WORK/cow-chair-recopy-edit.json"
jq -e '.ok == true and .data.result.ok == true and .data.result.action == "transform" and .data.result.result.scope == "vertices" and .data.result.result.moved_vertices > 0' "$WORK/cow-chair-recopy-edit.json" >/dev/null || fail "cow chair re-copy edit failed"
"$BK_BIN" --session cow-reopen script "$WORK/probe-chair-id.js" --params '{}' --json > "$WORK/cow-chair-recopy-edit-probe.json"
"$BK_BIN" --session cow-reopen inspect --json > "$WORK/cow-chair-recopy-edit-inspect.json"

normalize_all
python3 - "$WORK" <<'PY'
import json, os, sys
w = sys.argv[1]
def load(name):
    with open(os.path.join(w, name)) as f:
        d = json.load(f)
    if d.get("result") is None and isinstance(d.get("result_file"), str):
        with open(d["result_file"]) as f:
            d["result"] = json.load(f)
    return d
def bk_result(name):
    d = load(name)
    assert d.get("ok") is True, (name, d)
    return d["data"]["result"]
def bk_inspect(name):
    d = load(name)
    assert d.get("ok") is True, (name, d)
    return d["data"]
def part(insp, name):
    hits = [p for p in insp["parts"] if p["name"] == name]
    assert len(hits) == 1, (name, len(hits))
    return hits[0]
def objects(probe):
    return {row["name"]: row for row in probe["objects"]}
def assert_independent_associations(probe):
    assert probe["duplicates"] == [], probe["duplicates"]
    for row in probe["objects"]:
        if row["meshUsers"] == 1 and row["meshId"] is not None and row["id"] is not None:
            assert row["meshObjectId"] == row["id"], (row["name"], row)
def near(a, b, tol=1e-5):
    return abs(a - b) <= tol
def bounds_close(a, b, tol=1e-5):
    return all(near(x, y, tol) for x, y in zip(a["min"] + a["max"], b["min"] + b["max"]))

source = "BK_Chair_Seat_Cushion"
copy = "CushionCopy"
inst = "CushionInst"
source_id = "baku-kit/chair/v1/object/seat.cushion"
source_mesh_id = "baku-kit/chair/v1/mesh/seat.cushion"

bp = bk_result("cow-chair-before-probe.json")
bi = bk_inspect("cow-chair-before-inspect.json")
assert_independent_associations(bp)
assert bi["duplicate_ids"] == []
bo = objects(bp)
assert bo[source]["meshId"] == source_mesh_id and bo[source]["meshObjectId"] == source_id
assert bo[source]["meshUsers"] == 2 and bo[inst]["meshUsers"] == 2
assert bo[inst]["meshId"] == source_mesh_id and bo[inst]["meshObjectId"] == source_id
assert bo[inst]["meshName"] == bo[source]["meshName"]
assert bo[copy]["meshId"] == "dup-cushion/mesh" and bo[copy]["meshObjectId"] == "dup-cushion"
assert bo[copy]["meshUsers"] == 1
bparts = {p["name"]: p for p in bi["parts"]}
assert bparts[source]["geometry"] == bparts[copy]["geometry"] == bparts[inst]["geometry"]
assert bparts[source]["id"] == source_id and bparts[copy]["id"] == "dup-cushion" and bparts[inst]["id"] == "inst-cushion"

edit = bk_result("cow-chair-vertex.json")
assert edit["ok"] is True and edit["action"] == "transform"
assert edit["result"]["scope"] == "vertices" and edit["result"]["moved_vertices"] > 0
ap = bk_result("cow-chair-after-probe.json")
ai = bk_inspect("cow-chair-after-inspect.json")
assert_independent_associations(ap)
assert ai["duplicate_ids"] == []
ao = objects(ap)
assert ao[source]["meshId"] == source_mesh_id and ao[source]["meshObjectId"] == source_id
assert ao[source]["meshUsers"] == 1
assert ao[copy]["meshId"] == "dup-cushion/mesh" and ao[copy]["meshObjectId"] == "dup-cushion"
assert ao[copy]["meshUsers"] == 1
assert ao[inst]["meshId"] == "inst-cushion/mesh" and ao[inst]["meshObjectId"] == "inst-cushion"
assert ao[inst]["meshUsers"] == 1 and ao[inst]["meshName"] != ao[source]["meshName"]
assert ao[inst]["meshLabel"] == "Seat Cushion Mesh"
assert ao[inst]["faces"] == ao[source]["faces"] and ao[inst]["materials"] == ao[source]["materials"]
aparts = {p["name"]: p for p in ai["parts"]}
assert aparts[source]["geometry"] == bparts[source]["geometry"]
assert aparts[copy]["geometry"] == bparts[copy]["geometry"]
assert aparts[inst]["geometry"] != bparts[inst]["geometry"]
assert not bounds_close(aparts[inst]["bounds"], bparts[inst]["bounds"])

rp = bk_result("cow-chair-reopen-probe.json")
ri = bk_inspect("cow-chair-reopen-inspect.json")
assert_independent_associations(rp)
assert rp["objects"] == ap["objects"] and rp["meshes"] == ap["meshes"]
assert ri["duplicate_ids"] == []
for name in (source, copy, inst):
    before_part, after_part = aparts[name], part(ri, name)
    assert after_part["id"] == before_part["id"] and after_part["parent"] == before_part["parent"]
    assert after_part["geometry"] == before_part["geometry"]
    assert bounds_close(after_part["bounds"], before_part["bounds"])
    assert all(near(x, y, 1e-6) for x, y in zip(after_part["matrix"], before_part["matrix"]))

recopy_dup = bk_result("cow-chair-recopy-dup.json")
assert recopy_dup["ok"] is True and recopy_dup["op"] == "duplicate"
assert recopy_dup["result"]["created"][0]["mesh_id"] == "inst-copy/mesh"
assert recopy_dup["result"]["created"][0]["mesh_shared"] is False
recopy_inst = bk_result("cow-chair-recopy-inst.json")
assert recopy_inst["ok"] is True and recopy_inst["op"] == "instance"
assert recopy_inst["result"]["created"][0]["mesh_id"] == "inst-cushion/mesh"
assert recopy_inst["result"]["created"][0]["mesh_shared"] is True
cp = bk_result("cow-chair-recopy-probe.json")
ci = bk_inspect("cow-chair-recopy-inspect.json")
assert_independent_associations(cp)
assert ci["duplicate_ids"] == []
co = objects(cp)
assert co[inst]["meshId"] == "inst-cushion/mesh" and co[inst]["meshObjectId"] == "inst-cushion"
assert co[inst]["meshUsers"] == 2
assert co["CushionInstCopy"]["meshId"] == "inst-copy/mesh" and co["CushionInstCopy"]["meshObjectId"] == "inst-copy"
assert co["CushionInstCopy"]["meshUsers"] == 1 and co["CushionInstCopy"]["faces"] == co[inst]["faces"]
assert co["CushionInstShared"]["meshId"] == "inst-cushion/mesh" and co["CushionInstShared"]["meshObjectId"] == "inst-cushion"
assert co["CushionInstShared"]["meshUsers"] == 2 and co["CushionInstShared"]["meshName"] == co[inst]["meshName"]
cparts = {p["name"]: p for p in ci["parts"]}
for name in ("CushionInstCopy", "CushionInstShared"):
    assert cparts[name]["geometry"] == aparts[inst]["geometry"]
    assert bounds_close(cparts[name]["bounds"], aparts[inst]["bounds"])

recopy_edit = bk_result("cow-chair-recopy-edit.json")
assert recopy_edit["ok"] is True and recopy_edit["result"]["scope"] == "vertices"
assert recopy_edit["result"]["moved_vertices"] > 0
ep = bk_result("cow-chair-recopy-edit-probe.json")
ei = bk_inspect("cow-chair-recopy-edit-inspect.json")
assert_independent_associations(ep)
assert ei["duplicate_ids"] == []
eo = objects(ep)
assert eo["CushionInstShared"]["meshId"] == "inst-copy-inst/mesh"
assert eo["CushionInstShared"]["meshObjectId"] == "inst-copy-inst"
assert eo["CushionInstShared"]["meshUsers"] == 1
assert eo[inst]["meshId"] == "inst-cushion/mesh" and eo[inst]["meshObjectId"] == "inst-cushion"
assert eo[inst]["meshUsers"] == 1
assert eo["CushionInstCopy"]["meshId"] == "inst-copy/mesh" and eo["CushionInstCopy"]["meshObjectId"] == "inst-copy"
assert eo["CushionInstCopy"]["meshUsers"] == 1
assert eo[source]["meshId"] == source_mesh_id and eo[source]["meshObjectId"] == source_id
assert eo[copy]["meshId"] == "dup-cushion/mesh" and eo[copy]["meshObjectId"] == "dup-cushion"
eparts = {p["name"]: p for p in ei["parts"]}
assert eparts[inst]["geometry"] == aparts[inst]["geometry"]
assert eparts["CushionInstCopy"]["geometry"] == aparts[inst]["geometry"]
assert eparts["CushionInstShared"]["geometry"] != cparts["CushionInstShared"]["geometry"]
print("ok: real chair instance edit keeps unique associated mesh IDs across source/duplicate/instance, save/reopen, re-copy and another edit")
PY

# ---------------------------------------------------------------------------
# 3. Split
# ---------------------------------------------------------------------------
log "3. Split by loose islands, materials and selection; prefix/ID prechecks; shared detach"
reset split
ba split script "$WORK/setup-fixture.js" > /dev/null
run_inspect split > "$WORK/split-inspect-before.json"
ba split script "$WORK/probe.js" --params '{"names":["FixtureIslands","FixtureTarget","FixtureSingleBox"]}' > "$WORK/split-before-probe.json"
ba split script "$WORK/scene.js" > "$WORK/split-scene-before-errors.json"
run_parts split '{"op":"split","part":"fixture-single-box","by":"loose"}' > "$WORK/split-err-single.json"
run_parts split '{"op":"split","part":"fixture-single-box","by":"material"}' > "$WORK/split-err-single-mat.json"
run_parts split '{"op":"split","part":"fixture-islands","by":"selection","selection":{"by":"edge_angle","min_degrees":30}}' > "$WORK/split-err-edge.json"
run_parts split '{"op":"split","part":"fixture-islands","by":"selection","selection":{"by":"part"}}' > "$WORK/split-err-all.json"
run_parts split '{"op":"split","part":"fixture-islands","by":"selection","selection":{"by":"region","min":[1,0,0],"max":[0,0,0]}}' > "$WORK/split-err-invalid-sel.json"
run_parts split '{"op":"split","part":"fixture-islands","by":"selection"}' > "$WORK/split-err-missing-sel.json"
run_parts split '{"op":"split","part":"fixture-islands","by":"loose","id_prefix":"taken"}' > "$WORK/split-err-id-prefix.json"
run_parts split '{"op":"split","part":"fixture-islands","by":"loose","name_prefix":"Taken"}' > "$WORK/split-err-name-prefix.json"
run_parts split '{"op":"split","part":"fixture-islands","by":"bogus"}' > "$WORK/split-err-by.json"
run_parts split '{"op":"split","part":"fixture-islands","by":"loose","selection":{"by":"part"}}' > "$WORK/split-err-selection-extra.json"
ba split script "$WORK/scene.js" > "$WORK/split-scene-after-errors.json"
run_parts split '{"op":"split","part":"fixture-islands","by":"loose"}' > "$WORK/split-loose.json"
run_parts split '{"op":"split","part":"fixture-target","by":"material"}' > "$WORK/split-material.json"
run_inspect split > "$WORK/split-inspect-after.json"
ba split script "$WORK/probe.js" --params '{"names":["FixtureIslands","FixtureIslands_Split_1","FixtureIslands_Split_2","FixtureTarget","FixtureTarget_Split_1"]}' > "$WORK/split-after-probe.json"

reset splitsel
run_chair splitsel
run_inspect splitsel > "$WORK/splitsel-before.json"
run_parts splitsel '{"op":"split","part":"baku-kit/chair/v1/object/seat.cushion","by":"selection","selection":{"by":"normal","normal":[0,0,1],"min_dot":0.9}}' > "$WORK/splitsel-result.json"
run_inspect splitsel > "$WORK/splitsel-after.json"

reset split-shared
run_chair split-shared
run_parts split-shared '{"op":"instance","part":"baku-kit/chair/v1/object/seat.cushion","id":"split-inst","name":"CushionSplitInst"}' > /dev/null
run_parts split-shared '{"op":"split","part":"split-inst","by":"loose","id_prefix":"cust-split","name_prefix":"CustomSplit","label_prefix":"Custom Part"}' > "$WORK/split-shared-result.json"
run_inspect split-shared > "$WORK/split-shared-inspect.json"
ba split-shared script "$WORK/probe.js" --params '{"names":["BK_Chair_Seat_Cushion","CushionSplitInst","CustomSplit_1"],"pairs":[["BK_Chair_Seat_Cushion","CushionSplitInst"]]}' > "$WORK/split-shared-probe.json"

normalize_all
python3 - "$WORK" <<'PY'
import json, os, sys
w = sys.argv[1]
def load(name):
    with open(os.path.join(w, name)) as f:
        d = json.load(f)
    if d.get("result") is None and isinstance(d.get("result_file"), str):
        with open(d["result_file"]) as f:
            d["result"] = json.load(f)
    return d
def env(name):
    d = load(name)
    assert "result" in d, (name, d)
    return d["result"]
def by_name(insp):
    return {p["name"]: p for p in insp["parts"]}
def near(a, b, tol=1e-5):
    return abs(a - b) <= tol
def matrix_close(a, b, tol=1e-5):
    return all(near(x, y, tol) for x, y in zip(a, b))
def bounds_close(a, b, tol=1e-5):
    return all(near(a[end][i], b[end][i], tol) for end in ("min", "max") for i in range(3))
def union_bounds(a, b):
    return {"min": [min(a["min"][i], b["min"][i]) for i in range(3)], "max": [max(a["max"][i], b["max"][i]) for i in range(3)]}

for fname, code in [
    ("split-err-single.json", "SPLIT_NOT_APPLICABLE"),
    ("split-err-single-mat.json", "SPLIT_NOT_APPLICABLE"),
    ("split-err-edge.json", "SELECTION_NOT_APPLICABLE"),
    ("split-err-all.json", "SPLIT_NOT_APPLICABLE"),
    ("split-err-invalid-sel.json", "INVALID_SELECTION"),
    ("split-err-missing-sel.json", "INVALID_SELECTION"),
    ("split-err-id-prefix.json", "ID_CONFLICT"),
    ("split-err-name-prefix.json", "NAME_CONFLICT"),
    ("split-err-by.json", "INVALID_OPTION"),
    ("split-err-selection-extra.json", "INVALID_OPTION"),
]:
    e = env(fname)
    assert e["ok"] is False and e["changed"] is False, (fname, e)
    assert e["error"]["code"] == code, (fname, e["error"])
    assert e["error"]["message"] and e["error"]["hint"]
assert load("split-scene-before-errors.json")["result"] == load("split-scene-after-errors.json")["result"], "split errors mutated the scene"

before_probe = env("split-before-probe.json")["names"]
after_probe = env("split-after-probe.json")["names"]
isl0, tgt0 = before_probe["FixtureIslands"], before_probe["FixtureTarget"]
src, s1, s2 = after_probe["FixtureIslands"], after_probe["FixtureIslands_Split_1"], after_probe["FixtureIslands_Split_2"]
res = env("split-loose.json")
assert res["ok"] is True and res["result"]["by"] == "loose" and res["result"]["created_count"] == 2
assert res["part"]["id"] == "fixture-islands" and res["part"]["label"] == "Fixture Islands"
assert [c["id"] for c in res["result"]["created"]] == ["fixture-islands/split.1", "fixture-islands/split.2"]
assert [c["name"] for c in res["result"]["created"]] == ["FixtureIslands_Split_1", "FixtureIslands_Split_2"]
assert [c["label"] for c in res["result"]["created"]] == ["Fixture Islands Split 1", "Fixture Islands Split 2"]
assert [c["source_faces"] for c in res["result"]["created"]] == [6, 6]
assert res["result"]["source_faces"] == 6

# Source and new parts preserve identity/parent/world transform, materials, smooth flags, UVs and custom props.
assert src["id"] == isl0["id"] == "fixture-islands" and src["label"] == isl0["label"] and src["parent"] == isl0["parent"]
assert src["props"]["custom_islands_obj"] == "keep-islands-obj"
assert src["mesh"]["props"]["custom_islands_mesh"] == "keep-islands"
for row, wanted_id, wanted_name in [(s1, "fixture-islands/split.1", "FixtureIslands_Split_1"), (s2, "fixture-islands/split.2", "FixtureIslands_Split_2")]:
    assert row["id"] == wanted_id and row["name"] == wanted_name and row["parent"] == isl0["parent"]
    assert matrix_close(row["matrix"], isl0["matrix"])
    assert row["props"]["custom_islands_obj"] == "keep-islands-obj"
    assert row["mesh"]["props"]["bk_id"] == wanted_id + "/mesh"
    assert row["mesh"]["props"]["bk_object_id"] == wanted_id
    assert row["mesh"]["props"]["custom_islands_mesh"] == "keep-islands"
assert matrix_close(src["matrix"], isl0["matrix"])
assert src["mesh"]["props"]["bk_id"] == isl0["meshId"]
assert src["mesh"]["props"]["custom_islands_mesh"] == "keep-islands"
assert src["mesh"]["materials"] == s1["mesh"]["materials"] == s2["mesh"]["materials"] == ["FixtureMat1", "FixtureMat2"]
assert src["mesh"]["matIdx"] == [0] * 6 and s1["mesh"]["matIdx"] == [1] * 6 and s2["mesh"]["matIdx"] == [0] * 6
assert src["mesh"]["smooth"] == isl0["mesh"]["smooth"][:6] == [True, False, False, True, False, False]
assert s1["mesh"]["smooth"] == isl0["mesh"]["smooth"][6:12]
assert s2["mesh"]["smooth"] == isl0["mesh"]["smooth"][12:18]
assert src["mesh"]["vertices"] == isl0["mesh"]["vertices"][0:8]
assert s1["mesh"]["vertices"] == isl0["mesh"]["vertices"][8:16]
assert s2["mesh"]["vertices"] == isl0["mesh"]["vertices"][16:24]
assert src["mesh"]["uvs"][0]["name"] == s1["mesh"]["uvs"][0]["name"] == s2["mesh"]["uvs"][0]["name"] == "UVMap"
full_uv = isl0["mesh"]["uvs"][0]["data"]
assert src["mesh"]["uvs"][0]["data"] + s1["mesh"]["uvs"][0]["data"] + s2["mesh"]["uvs"][0]["data"] == full_uv

# Material split on FixtureTarget (two used slots, 6 faces each).
tm = env("split-material.json")
assert tm["ok"] is True and tm["result"]["by"] == "material" and tm["result"]["created_count"] == 1
assert tm["result"]["source_faces"] == 6 and tm["result"]["created"][0]["source_faces"] == 6
tsrc, tsplit = after_probe["FixtureTarget"], after_probe["FixtureTarget_Split_1"]
assert tsrc["id"] == tgt0["id"] and tsplit["id"] == "fixture-target/split.1"
assert tsplit["mesh"]["props"]["bk_id"] == "fixture-target/split.1/mesh"
assert matrix_close(tsrc["matrix"], tgt0["matrix"]) and matrix_close(tsplit["matrix"], tgt0["matrix"])
assert tsrc["mesh"]["materials"] == tsplit["mesh"]["materials"] == ["FixtureMat1", "FixtureMat2"]
assert tsrc["mesh"]["matIdx"] == [0] * 6 and tsplit["mesh"]["matIdx"] == [1] * 6
assert tsrc["mesh"]["counts"]["faces"] == 6 and tsplit["mesh"]["counts"]["faces"] == 6
inspect_after = by_name(env("split-inspect-after.json"))
assert inspect_after["FixtureIslands"]["id"] == "fixture-islands"
assert inspect_after["FixtureIslands_Split_1"]["id"] == "fixture-islands/split.1"
assert inspect_after["FixtureIslands_Split_2"]["id"] == "fixture-islands/split.2"
assert inspect_after["FixtureIslands_Split_1"]["parent"] == "fixture-root"
for name in ("FixtureIslands", "FixtureIslands_Split_1", "FixtureIslands_Split_2"):
    for key in ("suspect_normals", "degenerate_faces", "non_manifold_edges"):
        assert inspect_after[name]["issues"][key]["count"] == 0, (name, key)
assert env("split-inspect-after.json")["duplicate_ids"] == []

# Selection split on the chair cushion.
sel_before, sel_after = env("splitsel-before.json"), env("splitsel-after.json")
sel_res = env("splitsel-result.json")
assert sel_res["ok"] is True and sel_res["result"]["by"] == "selection"
assert sel_res["result"]["selected"]["faces"] == 172 and sel_res["result"]["selected"]["vertices"] == 229
assert sel_res["result"]["source_faces"] == 716 and sel_res["result"]["created"][0]["source_faces"] == 172
sb, sa = by_name(sel_before), by_name(sel_after)
orig_cushion = sb["BK_Chair_Seat_Cushion"]
source_after = sa["BK_Chair_Seat_Cushion"]
new_after = sa["BK_Chair_Seat_Cushion_Split_1"]
assert source_after["id"] == orig_cushion["id"] and source_after["parent"] == orig_cushion["parent"]
assert new_after["id"] == "baku-kit/chair/v1/object/seat.cushion/split.1" and new_after["parent"] == orig_cushion["parent"]
assert matrix_close(new_after["matrix"], source_after["matrix"])
assert bounds_close(union_bounds(source_after["bounds"], new_after["bounds"]), orig_cushion["bounds"], 2e-4)
for p in (source_after, new_after):
    assert p["parent"] == "baku-kit/chair/v1/object/root"

# Split attached to a shared instance detaches the edited object and honors explicit prefixes.
sh = env("split-shared-result.json")
assert sh["ok"] is True
assert sh["result"]["created_count"] == 1
c = sh["result"]["created"][0]
assert c["id"] == "cust-split.1" and c["name"] == "CustomSplit_1" and c["label"] == "Custom Part 1"
assert c["mesh_name"] == "CustomSplit_1_Mesh" and c["mesh_id"] == "cust-split.1/mesh"
assert c["source_faces"] == 288
sp = env("split-shared-probe.json")
assert sp["pairs"][0]["shared"] is False, "split must detach a shared target mesh"
assert sp["pairs"][0]["users"] == [1, 1]
assert sp["names"]["BK_Chair_Seat_Cushion"]["mesh"]["counts"]["faces"] == 888
assert sp["names"]["BK_Chair_Seat_Cushion"]["meshId"] == "baku-kit/chair/v1/mesh/seat.cushion"
assert sp["names"]["CushionSplitInst"]["mesh"]["counts"]["faces"] == 600
assert sp["names"]["CushionSplitInst"]["meshId"] == "split-inst/mesh"
assert sp["names"]["CushionSplitInst"]["mesh"]["props"]["bk_object_id"] == "split-inst"
assert sp["names"]["BK_Chair_Seat_Cushion"]["mesh"]["props"]["bk_object_id"] == "baku-kit/chair/v1/object/seat.cushion"
assert sp["names"]["CustomSplit_1"]["mesh"]["counts"]["faces"] == 288
assert sp["names"]["CustomSplit_1"]["mesh"]["materials"] == ["BK_Chair_Wood_Upholstery", "BK_Chair_Wood_Hardware"]
sh_insp = by_name(env("split-shared-inspect.json"))
for name in ("BK_Chair_Seat_Cushion", "CushionSplitInst", "CustomSplit_1"):
    for key in ("suspect_normals", "degenerate_faces", "non_manifold_edges"):
        assert sh_insp[name]["issues"][key]["count"] == 0, (name, key)
print("ok: split groups loose islands/material slots/selection faces, preserves hierarchy/world/materials/UVs/props and rejects conflicts before writing")
PY

# ---------------------------------------------------------------------------
# 4. Merge
# ---------------------------------------------------------------------------
log "4. Merge across transforms, donors/UVs/materials, mirrored winding, keep-donors, shared detach"
reset merge
ba merge script "$WORK/setup-fixture.js" > /dev/null
run_inspect merge > "$WORK/merge-inspect-before.json"
ba merge script "$WORK/probe.js" --params '{"names":["FixtureTarget","FixtureDonor","FixtureMirrorTarget","FixtureMirrorDonor","FixtureNoMat","FixtureNoMatB"]}' > "$WORK/merge-before-probe.json"
run_parts merge '{"op":"merge","part":"fixture-target","parts":["fixture-donor"]}' > "$WORK/merge-result.json"
ba merge script "$WORK/probe.js" --params '{"names":["FixtureTarget","FixtureDonor"]}' > "$WORK/merge-after-probe.json"
run_inspect merge > "$WORK/merge-inspect-after.json"
run_parts merge '{"op":"merge","part":"fixture-mirror-target","parts":["fixture-mirror-donor"]}' > "$WORK/merge-mirror.json"
run_inspect merge > "$WORK/merge-inspect-after-mirror.json"
run_parts merge '{"op":"merge","part":"fixture-nomat","parts":["fixture-nomat-b"]}' > "$WORK/merge-nomat.json"
ba merge script "$WORK/scene.js" > "$WORK/merge-scene-before-child-error.json"
run_parts merge '{"op":"merge","part":"fixture-target","parts":["fixture-parent-mesh"]}' > "$WORK/merge-err-child.json"
ba merge script "$WORK/scene.js" > "$WORK/merge-scene-after-child-error.json"

reset merge-keep
run_chair merge-keep
ba merge-keep script "$WORK/probe.js" --params '{"names":["BK_Chair_Seat_Cushion","BK_Chair_Seat_Apron"]}' > "$WORK/merge-keep-before.json"
run_parts merge-keep '{"op":"merge","part":"baku-kit/chair/v1/object/seat.cushion","parts":["baku-kit/chair/v1/object/seat.apron"],"remove_sources":false}' > "$WORK/merge-keep-result.json"
run_inspect merge-keep > "$WORK/merge-keep-inspect.json"
ba merge-keep script "$WORK/probe.js" --params '{"names":["BK_Chair_Seat_Cushion","BK_Chair_Seat_Apron"]}' > "$WORK/merge-keep-after.json"

reset merge-shared
run_chair merge-shared
run_parts merge-shared '{"op":"instance","part":"baku-kit/chair/v1/object/seat.cushion","id":"merge-inst","name":"MergeInst"}' > /dev/null
run_parts merge-shared '{"op":"merge","part":"merge-inst","parts":["baku-kit/chair/v1/object/seat.apron"]}' > "$WORK/merge-shared-result.json"
ba merge-shared script "$WORK/probe.js" --params '{"names":["BK_Chair_Seat_Cushion","MergeInst","BK_Chair_Seat_Apron"],"pairs":[["BK_Chair_Seat_Cushion","MergeInst"]]}' > "$WORK/merge-shared-probe.json"
run_inspect merge-shared > "$WORK/merge-shared-inspect.json"

normalize_all
python3 - "$WORK" <<'PY'
import json, os, sys
w = sys.argv[1]
def load(name):
    with open(os.path.join(w, name)) as f:
        d = json.load(f)
    if d.get("result") is None and isinstance(d.get("result_file"), str):
        with open(d["result_file"]) as f:
            d["result"] = json.load(f)
    return d
def env(name):
    d = load(name)
    assert "result" in d, (name, d)
    return d["result"]
def by_name(insp):
    return {p["name"]: p for p in insp["parts"]}
def near(a, b, tol=1e-4):
    return abs(a - b) <= tol
def matrix_close(a, b, tol=1e-5):
    return all(near(x, y, tol) for x, y in zip(a, b))
def bounds_close(a, b, tol=1e-5):
    return all(near(a[end][i], b[end][i], tol) for end in ("min", "max") for i in range(3))
def union_bounds(a, b):
    return {"min": [min(a["min"][i], b["min"][i]) for i in range(3)], "max": [max(a["max"][i], b["max"][i]) for i in range(3)]}
def matmul4(a, b):
    return [sum(a[r*4+k] * b[k*4+c] for k in range(4)) for r in range(4) for c in range(4)]
def inv_affine(m):
    a,b,c = m[0],m[1],m[2]; d,e,f = m[4],m[5],m[6]; g,h,i = m[8],m[9],m[10]
    c00=e*i-f*h; c10=f*g-d*i; c20=d*h-e*g; det=a*c00+b*c10+c*c20
    assert abs(det) > 1e-12
    r0=c00/det; r1=(c*h-b*i)/det; r2=(b*f-c*e)/det
    r3=c10/det; r4=(a*i-c*g)/det; r5=(c*d-a*f)/det
    r6=c20/det; r7=(b*g-a*h)/det; r8=(a*e-b*d)/det
    tx=-(r0*m[3]+r1*m[7]+r2*m[11]); ty=-(r3*m[3]+r4*m[7]+r5*m[11]); tz=-(r6*m[3]+r7*m[7]+r8*m[11])
    return [r0,r1,r2,tx,r3,r4,r5,ty,r6,r7,r8,tz,0,0,0,1]
def apply_point(m, v):
    return [m[0]*v[0]+m[1]*v[1]+m[2]*v[2]+m[3], m[4]*v[0]+m[5]*v[1]+m[6]*v[2]+m[7], m[8]*v[0]+m[9]*v[1]+m[10]*v[2]+m[11]]

bp = env("merge-before-probe.json")["names"]
t0, d0 = bp["FixtureTarget"], bp["FixtureDonor"]
res = env("merge-result.json")
assert res["ok"] is True and res["op"] == "merge" and res["changed"] is True
assert res["part"] == {"id": "fixture-target", "label": "Fixture Target", "name": "FixtureTarget", "type": "MESH", "parent": "fixture-root"}
r = res["result"]
assert r["merged_parts"] == ["fixture-donor"] and r["removed"] == ["fixture-donor"] and r["remove_sources"] is True
assert r["vertices"] == 24 and r["faces"] == 18
assert r["material_slots"] == ["FixtureMat1", "FixtureMat2", "FixtureMat3"]
assert r["target_material_slots"] == ["FixtureMat1", "FixtureMat2"]
assert r["uv_layers"] == ["UVMap", "UV2"]
assert r["after"]["materials"] == r["material_slots"]

ap = env("merge-after-probe.json")["names"]
t1, d1 = ap["FixtureTarget"], ap["FixtureDonor"]
assert d1 is None, "donor must be removed by default"
assert t1["id"] == t0["id"] and t1["label"] == t0["label"] and t1["parent"] == t0["parent"]
assert matrix_close(t1["matrix"], t0["matrix"])
assert t1["props"] == t0["props"] and t1["mesh"]["props"] == t0["mesh"]["props"]
assert t1["mesh"]["materials"] == ["FixtureMat1", "FixtureMat2", "FixtureMat3"]
assert t1["mesh"]["matIdx"] == t0["mesh"]["matIdx"] + [2, 0, 2, 0, 2, 0]
assert t1["mesh"]["smooth"] == t0["mesh"]["smooth"] + d0["mesh"]["smooth"]
assert t1["mesh"]["counts"]["vertices"] == 24 and t1["mesh"]["counts"]["faces"] == 18
# Target geometry unchanged; donor vertices transformed into target local space.
assert t1["mesh"]["vertices"][:16] == t0["mesh"]["vertices"]
rel = matmul4(inv_affine(t0["matrix"]), d0["matrix"])
expected_donor_verts = [apply_point(rel, v) for v in d0["mesh"]["vertices"]]
for got, want in zip(t1["mesh"]["vertices"][16:], expected_donor_verts):
    assert all(near(a, b, 2e-4) for a, b in zip(got, want)), (got, want)
# Faces keep order and add donor faces after the target faces.
assert t1["mesh"]["faces"][:12] == t0["mesh"]["faces"]
for i, face in enumerate(d0["mesh"]["faces"]):
    assert t1["mesh"]["faces"][12 + i] == [v + 16 for v in face]
# UVs: target layer values stay first; target lacks UV2 so those corners are zeros; donor UVMap/UV2 follow.
t_uv = {u["name"]: u["data"] for u in t0["mesh"]["uvs"]}
d_uv = {u["name"]: u["data"] for u in d0["mesh"]["uvs"]}
a_uv = {u["name"]: u["data"] for u in t1["mesh"]["uvs"]}
assert list(a_uv) == ["UVMap", "UV2"]
assert a_uv["UVMap"] == t_uv["UVMap"] + d_uv["UVMap"]
assert a_uv["UV2"][:len(t_uv["UVMap"])] == [0.0] * len(t_uv["UVMap"])
assert a_uv["UV2"][len(t_uv["UVMap"]):] == d_uv["UV2"]

insp_before = by_name(env("merge-inspect-before.json"))
insp_after = by_name(env("merge-inspect-after.json"))
assert "FixtureDonor" not in insp_after
expect_bounds = union_bounds(insp_before["FixtureTarget"]["bounds"], insp_before["FixtureDonor"]["bounds"])
assert bounds_close(insp_after["FixtureTarget"]["bounds"], expect_bounds, 2e-4)
for key in ("suspect_normals", "degenerate_faces", "non_manifold_edges"):
    assert insp_after["FixtureTarget"]["issues"][key]["count"] == 0, key

# Mirrored donor: winding reverses to keep outward normals, bounds are the union.
mir = env("merge-mirror.json")
assert mir["ok"] is True and mir["result"]["faces"] == 12
mi = by_name(env("merge-inspect-after-mirror.json"))
mb = by_name(env("merge-inspect-before.json"))
assert "FixtureMirrorDonor" not in mi and "FixtureMirrorTarget" in mi
expect_mirror = union_bounds(mb["FixtureMirrorTarget"]["bounds"], mb["FixtureMirrorDonor"]["bounds"])
assert bounds_close(mi["FixtureMirrorTarget"]["bounds"], expect_mirror, 2e-4)
for key in ("suspect_normals", "degenerate_faces", "non_manifold_edges"):
    assert mi["FixtureMirrorTarget"]["issues"][key]["count"] == 0, key

# No-material merge keeps zero slots.
nm = env("merge-nomat.json")
assert nm["ok"] is True and nm["result"]["faces"] == 12 and nm["result"]["vertices"] == 16 and nm["result"]["material_slots"] == []

# Donor with children is refused before any write.
ce = env("merge-err-child.json")
assert ce["ok"] is False and ce["error"]["code"] == "PART_HAS_CHILDREN"
assert load("merge-scene-before-child-error.json")["result"] == load("merge-scene-after-child-error.json")["result"]

# remove_sources:false keeps the donor untouched.
keep0 = env("merge-keep-before.json")["names"]
keep1 = env("merge-keep-after.json")["names"]
kr = env("merge-keep-result.json")
assert kr["ok"] is True and kr["result"]["remove_sources"] is False and kr["result"]["removed"] == []
assert keep1["BK_Chair_Seat_Apron"] == keep0["BK_Chair_Seat_Apron"]
assert keep1["BK_Chair_Seat_Cushion"]["mesh"]["counts"]["faces"] == 1488
ki = by_name(env("merge-keep-inspect.json"))
assert "BK_Chair_Seat_Apron" in ki and ki["BK_Chair_Seat_Cushion"]["issues"]["non_manifold_edges"]["count"] == 0

# Merging into an instance detaches the target mesh only.
ms = env("merge-shared-result.json")
assert ms["ok"] is True and ms["result"]["faces"] == 1488 and ms["result"]["removed"] == ["baku-kit/chair/v1/object/seat.apron"]
mp = env("merge-shared-probe.json")
assert mp["pairs"][0]["shared"] is False and mp["pairs"][0]["users"] == [1, 1]
mn = mp["names"]
assert mn["BK_Chair_Seat_Cushion"]["meshId"] == "baku-kit/chair/v1/mesh/seat.cushion"
assert mn["BK_Chair_Seat_Cushion"]["mesh"]["counts"]["faces"] == 888
assert mn["MergeInst"]["meshId"] == "merge-inst/mesh"
assert mn["MergeInst"]["mesh"]["props"]["bk_object_id"] == "merge-inst"
assert mn["BK_Chair_Seat_Cushion"]["mesh"]["props"]["bk_object_id"] == "baku-kit/chair/v1/object/seat.cushion"
assert mn["MergeInst"]["mesh"]["counts"]["faces"] == 1488
assert mn["BK_Chair_Seat_Apron"] is None
msi = by_name(env("merge-shared-inspect.json"))
for name in ("BK_Chair_Seat_Cushion", "MergeInst"):
    for key in ("suspect_normals", "degenerate_faces", "non_manifold_edges"):
        assert msi[name]["issues"][key]["count"] == 0, (name, key)
print("ok: merge preserves target identity/hierarchy/world/materials/UVs, transforms donors, reverses mirrored winding, removes donors by default, keeps donors on request and detaches shared target data")
PY

# ---------------------------------------------------------------------------
# 5. Replace
# ---------------------------------------------------------------------------
log "5. Replace with another part and with library components, material override, no-material target"
reset replace
ba replace script "$WORK/setup-fixture.js" > /dev/null
run_inspect replace > "$WORK/replace-before-inspect.json"
ba replace script "$WORK/probe.js" --params '{"names":["FixtureTarget","FixtureDonor","FixtureIslands","FixtureSingleBox","FixtureNoMat"]}' > "$WORK/replace-before-probe.json"
run_parts replace '{"op":"replace","part":"fixture-target","with":"fixture-donor"}' > "$WORK/replace-with.json"
ba replace script "$WORK/probe.js" --params '{"names":["FixtureTarget","FixtureDonor"]}' > "$WORK/replace-after-with-probe.json"
run_inspect replace > "$WORK/replace-inspect-with.json"
run_parts replace '{"op":"replace","part":"fixture-target","component":"hinge"}' > "$WORK/replace-hinge.json"
ba replace script "$WORK/probe.js" --params '{"names":["FixtureTarget"]}' > "$WORK/replace-after-hinge-probe.json"
run_parts replace '{"op":"replace","part":"fixture-islands","component":{"kind":"gear","params":{"teeth":12,"outer_radius":0.05,"bore_radius":0.012}}}' > "$WORK/replace-gear.json"
run_parts replace '{"op":"replace","part":"fixture-single-box","component":"screw","material":"FixtureMat2"}' > "$WORK/replace-screw-mat.json"
run_parts replace '{"op":"replace","part":"fixture-nomat","component":"cable"}' > "$WORK/replace-cable-nomat.json"
run_inspect replace > "$WORK/replace-inspect-final.json"
ba replace script "$WORK/probe.js" --params '{"names":["FixtureTarget","FixtureDonor","FixtureIslands","FixtureSingleBox","FixtureNoMat"]}' > "$WORK/replace-final-probe.json"

normalize_all
python3 - "$WORK" <<'PY'
import json, os, sys
w = sys.argv[1]
def load(name):
    with open(os.path.join(w, name)) as f:
        d = json.load(f)
    if d.get("result") is None and isinstance(d.get("result_file"), str):
        with open(d["result_file"]) as f:
            d["result"] = json.load(f)
    return d
def env(name):
    d = load(name)
    assert "result" in d, (name, d)
    return d["result"]
def by_name(insp):
    return {p["name"]: p for p in insp["parts"]}
def near(a, b, tol=1e-5):
    return abs(a - b) <= tol
def matrix_close(a, b, tol=1e-5):
    return all(near(x, y, tol) for x, y in zip(a, b))

b = env("replace-before-probe.json")["names"]
t0, d0, i0, s0, n0 = b["FixtureTarget"], b["FixtureDonor"], b["FixtureIslands"], b["FixtureSingleBox"], b["FixtureNoMat"]

# Replace target geometry from another part in target-local coordinates.
rw = env("replace-with.json")
assert rw["ok"] is True and rw["op"] == "replace" and rw["changed"] is True
assert rw["part"] == {"id": "fixture-target", "label": "Fixture Target", "name": "FixtureTarget", "type": "MESH", "parent": "fixture-root"}
r = rw["result"]
assert r["source"] == {"kind": "part", "id": "fixture-donor", "name": "FixtureDonor"}
assert r["material_override"] is None and r["material_slots"] == ["FixtureMat1", "FixtureMat2", "FixtureMat3"]
assert r["target_material_slots_preserved"] is True and r["world_transform_preserved"] is True and r["hierarchy_preserved"] is True and r["materials_preserved"] is True
aw = env("replace-after-with-probe.json")["names"]
t1, d1 = aw["FixtureTarget"], aw["FixtureDonor"]
assert d1 == d0, "replace must leave the source part untouched"
assert t1["id"] == t0["id"] and t1["label"] == t0["label"] and t1["parent"] == t0["parent"]
assert matrix_close(t1["matrix"], t0["matrix"])
assert t1["props"] == t0["props"] and t1["mesh"]["props"] == t0["mesh"]["props"]
assert t1["mesh"]["vertices"] == d0["mesh"]["vertices"]
assert t1["mesh"]["faces"] == d0["mesh"]["faces"]
assert t1["mesh"]["materials"] == ["FixtureMat1", "FixtureMat2", "FixtureMat3"]
assert t1["mesh"]["matIdx"] == [2, 0, 2, 0, 2, 0]
assert t1["mesh"]["smooth"] == d0["mesh"]["smooth"] == [True] * 6
assert t1["mesh"]["uvs"] == d0["mesh"]["uvs"]
wi = by_name(env("replace-inspect-with.json"))
for key in ("suspect_normals", "degenerate_faces", "non_manifold_edges"):
    assert wi["FixtureTarget"]["issues"][key]["count"] == 0, key

# Replace with a library component preserves target identity, transform, props and material slots.
rh = env("replace-hinge.json")
assert rh["ok"] is True and rh["result"]["source"]["kind"] == "component" and rh["result"]["source"]["component"] == "hinge"
assert rh["result"]["source"]["params"]["height"] == 0.10 and rh["result"]["source"]["params"]["width"] == 0.09
assert rh["result"]["material_slots"] == ["FixtureMat1", "FixtureMat2", "FixtureMat3"]
t2 = env("replace-after-hinge-probe.json")["names"]["FixtureTarget"]
assert t2["id"] == t0["id"] and t2["label"] == t0["label"] and t2["parent"] == t0["parent"]
assert matrix_close(t2["matrix"], t0["matrix"])
assert t2["props"] == t0["props"] and t2["mesh"]["props"] == t0["mesh"]["props"]
assert t2["mesh"]["counts"]["vertices"] == 76 and t2["mesh"]["counts"]["faces"] == 46
assert t2["mesh"]["materials"] == ["FixtureMat1", "FixtureMat2", "FixtureMat3"]
assert t2["mesh"]["matIdx"] == [0] * 46 and t2["mesh"]["smooth"] == [False] * 46 and t2["mesh"]["uvs"] == []

# Object-form component replace on FixtureIslands.
rg = env("replace-gear.json")
assert rg["ok"] is True and rg["result"]["source"]["component"] == "gear"
assert rg["result"]["source"]["params"] == {"teeth": 12, "outer_radius": 0.05, "tooth_depth": 0.008, "thickness": 0.012, "bore_radius": 0.012}
assert rg["result"]["material_slots"] == ["FixtureMat1", "FixtureMat2"]
fi = env("replace-final-probe.json")["names"]
i1 = fi["FixtureIslands"]
assert i1["id"] == i0["id"] and i1["label"] == i0["label"] and i1["parent"] == i0["parent"]
assert matrix_close(i1["matrix"], i0["matrix"])
assert i1["props"] == i0["props"] and i1["mesh"]["props"] == i0["mesh"]["props"]
assert i1["mesh"]["counts"]["vertices"] == 192 and i1["mesh"]["counts"]["faces"] == 192
assert i1["mesh"]["materials"] == ["FixtureMat1", "FixtureMat2"] and set(i1["mesh"]["matIdx"]) == {0}

# Material override appends an existing material slot while preserving the target slots.
rs = env("replace-screw-mat.json")
assert rs["ok"] is True and rs["result"]["material_override"] == "FixtureMat2"
assert rs["result"]["material_slots"] == ["FixtureMat1", "FixtureMat2"]
s1 = fi["FixtureSingleBox"]
assert s1["id"] == s0["id"] and s1["parent"] == s0["parent"] and matrix_close(s1["matrix"], s0["matrix"])
assert s1["props"] == s0["props"] and s1["mesh"]["props"] == s0["mesh"]["props"]
assert s1["mesh"]["materials"] == ["FixtureMat1", "FixtureMat2"]
assert s1["mesh"]["counts"] == {"vertices": 60, "edges": 90, "faces": 36}
assert s1["mesh"]["matIdx"] == [1] * 36

# No-material target keeps zero slots and builds a clean cable.
rc = env("replace-cable-nomat.json")
assert rc["ok"] is True and rc["result"]["material_override"] is None and rc["result"]["material_slots"] == []
n1 = fi["FixtureNoMat"]
assert n1["id"] == n0["id"] and n1["parent"] is None and matrix_close(n1["matrix"], n0["matrix"])
assert n1["props"] == n0["props"] and n1["mesh"]["props"] == n0["mesh"]["props"]
assert n1["mesh"]["materials"] == [] and n1["mesh"]["counts"]["vertices"] == 200 and n1["mesh"]["counts"]["faces"] == 194
assert n1["mesh"]["uvs"] == []

final = env("replace-inspect-final.json")
assert final["duplicate_ids"] == []
fm = by_name(final)
for name in ("FixtureTarget", "FixtureIslands", "FixtureSingleBox", "FixtureNoMat"):
    for key in ("suspect_normals", "degenerate_faces", "non_manifold_edges"):
        assert fm[name]["issues"][key]["count"] == 0, (name, key)
print("ok: replace preserves target identity/hierarchy/world/materials/mesh props; copies part geometry/UV/smooth; builds components and material override")
PY

# ---------------------------------------------------------------------------
# 5b. Shared mesh identity for replace, split and merge
# ---------------------------------------------------------------------------
log "5b. replace/split/merge shared mesh identity: owner separation, donor removal and unique associations"

reset sharedid
run_parts sharedid '{"op":"library","part":"gear","id":"g"}' > "$WORK/shared-replace-lib.json"
run_parts sharedid '{"op":"instance","part":"g","id":"i"}' > "$WORK/shared-replace-inst-i.json"
run_parts sharedid '{"op":"replace","part":"i","component":"screw"}' > "$WORK/shared-replace-i.json"
run_inspect sharedid > "$WORK/shared-replace-a-inspect.json"
ba sharedid script "$WORK/probe.js" --params '{"names":["BK_Library_Gear","BK_Library_Gear_Instance"],"pairs":[["BK_Library_Gear","BK_Library_Gear_Instance"]]}' > "$WORK/shared-replace-a-probe.json"
run_parts sharedid '{"op":"instance","part":"g","id":"j"}' > "$WORK/shared-replace-inst-j.json"
run_parts sharedid '{"op":"replace","part":"g","component":"hinge"}' > "$WORK/shared-replace-g.json"
run_inspect sharedid > "$WORK/shared-replace-b-inspect.json"
ba sharedid script "$WORK/probe.js" --params '{"names":["BK_Library_Gear","BK_Library_Gear_Instance","BK_Library_Gear_Instance_2"],"pairs":[["BK_Library_Gear","BK_Library_Gear_Instance"],["BK_Library_Gear","BK_Library_Gear_Instance_2"]]}' > "$WORK/shared-replace-b-probe.json"

reset sharedid
ba sharedid script "$WORK/setup-shared-split.js" > /dev/null
run_parts sharedid '{"op":"instance","part":"shared-split","id":"split-inst"}' > "$WORK/shared-split-inst.json"
run_parts sharedid '{"op":"split","part":"split-inst","by":"loose"}' > "$WORK/shared-split-inst-result.json"
run_inspect sharedid > "$WORK/shared-split-a-inspect.json"
ba sharedid script "$WORK/probe.js" --params '{"names":["SharedSplit","SharedSplit_Instance","SharedSplit_Instance_Split_1"],"pairs":[["SharedSplit","SharedSplit_Instance"]]}' > "$WORK/shared-split-a-probe.json"
run_parts sharedid '{"op":"instance","part":"shared-split","id":"split-owner-inst"}' > "$WORK/shared-split-owner-inst.json"
run_parts sharedid '{"op":"split","part":"shared-split","by":"loose"}' > "$WORK/shared-split-owner-result.json"
run_inspect sharedid > "$WORK/shared-split-b-inspect.json"
ba sharedid script "$WORK/probe.js" --params '{"names":["SharedSplit","SharedSplit_Instance","SharedSplit_Instance_Split_1","SharedSplit_Instance_2","SharedSplit_Split_1"],"pairs":[["SharedSplit","SharedSplit_Instance_2"]]}' > "$WORK/shared-split-b-probe.json"

reset sharedid
run_parts sharedid '{"op":"library","part":"gear","id":"mg"}' > "$WORK/shared-merge-mg.json"
run_parts sharedid '{"op":"instance","part":"mg","id":"mi"}' > "$WORK/shared-merge-mi.json"
run_parts sharedid '{"op":"merge","part":"mi","parts":["mg"]}' > "$WORK/shared-merge-target-inst-result.json"
run_inspect sharedid > "$WORK/shared-merge-target-inst-inspect.json"
ba sharedid script "$WORK/probe.js" --params '{"names":["BK_Library_Gear","BK_Library_Gear_Instance"]}' > "$WORK/shared-merge-target-inst-probe.json"

reset sharedid
run_parts sharedid '{"op":"library","part":"gear","id":"og"}' > "$WORK/shared-merge-og.json"
run_parts sharedid '{"op":"instance","part":"og","id":"oi"}' > "$WORK/shared-merge-oi.json"
run_parts sharedid '{"op":"library","part":"gear","id":"od"}' > "$WORK/shared-merge-od.json"
run_parts sharedid '{"op":"merge","part":"og","parts":["od"]}' > "$WORK/shared-merge-owner-result.json"
run_inspect sharedid > "$WORK/shared-merge-owner-inspect.json"
ba sharedid script "$WORK/probe.js" --params '{"names":["BK_Library_Gear","BK_Library_Gear_Instance","BK_Library_Gear_2"],"pairs":[["BK_Library_Gear","BK_Library_Gear_Instance"]]}' > "$WORK/shared-merge-owner-probe.json"

reset sharedid
run_parts sharedid '{"op":"library","part":"gear","id":"dg"}' > "$WORK/shared-merge-dg.json"
run_parts sharedid '{"op":"instance","part":"dg","id":"di"}' > "$WORK/shared-merge-di.json"
run_parts sharedid '{"op":"library","part":"hinge","id":"dt"}' > "$WORK/shared-merge-dt.json"
run_parts sharedid '{"op":"merge","part":"dt","parts":["dg"]}' > "$WORK/shared-merge-donor-result.json"
run_inspect sharedid > "$WORK/shared-merge-donor-inspect.json"
ba sharedid script "$WORK/probe.js" --params '{"names":["BK_Library_Gear","BK_Library_Gear_Instance","BK_Library_Hinge"]}' > "$WORK/shared-merge-donor-probe.json"

normalize_all
python3 - "$WORK" <<'PY'
import json, os, sys
w = sys.argv[1]
def load(name):
    with open(os.path.join(w, name)) as f:
        d = json.load(f)
    if d.get("result") is None and isinstance(d.get("result_file"), str):
        with open(d["result_file"]) as f:
            d["result"] = json.load(f)
    return d
def env(name):
    d = load(name)
    assert "result" in d, (name, d)
    return d["result"]
def by_name(insp):
    return {p["name"]: p for p in insp["parts"]}
def no_dupes(insp):
    assert insp["duplicate_ids"] == [], insp["duplicate_ids"]
def zero_issues(insp, name):
    for key in ("suspect_normals", "degenerate_faces", "non_manifold_edges"):
        assert insp[name]["issues"][key]["count"] == 0, (name, key, insp[name]["issues"][key])

# Replace on an instance: target gets its own object-associated identity; owner stays untouched.
ri = env("shared-replace-i.json")
assert ri["ok"] is True and ri["result"]["source"]["component"] == "screw"
ra = env("shared-replace-a-probe.json")
g, i = ra["names"]["BK_Library_Gear"], ra["names"]["BK_Library_Gear_Instance"]
assert ra["pairs"][0]["shared"] is False and ra["pairs"][0]["users"] == [1, 1]
assert g["meshId"] == "g/mesh" and g["mesh"]["props"]["bk_object_id"] == "g"
assert i["meshId"] == "i/mesh" and i["mesh"]["props"]["bk_object_id"] == "i"
assert i["mesh"]["props"]["bk_id"] == "i/mesh" and i["mesh"]["props"]["bk_label"] == "Gear Mesh"
assert g["mesh"]["counts"] == {"vertices": 256, "edges": 512, "faces": 256}
assert i["mesh"]["counts"] == {"vertices": 60, "edges": 90, "faces": 36}
assert i["mesh"]["materials"] == ["BK_Library_Gear_Material"]
rai = env("shared-replace-a-inspect.json")
no_dupes(rai)
zero_issues(by_name(rai), "BK_Library_Gear")
zero_issues(by_name(rai), "BK_Library_Gear_Instance")

# Replace on the owner while an instance remains: owner keeps its original identity; the old shared mesh moves to the instance.
rgo = env("shared-replace-g.json")
assert rgo["ok"] is True and rgo["result"]["source"]["component"] == "hinge"
rb = env("shared-replace-b-probe.json")
g, i, j = rb["names"]["BK_Library_Gear"], rb["names"]["BK_Library_Gear_Instance"], rb["names"]["BK_Library_Gear_Instance_2"]
assert rb["pairs"][0]["shared"] is False and rb["pairs"][1]["shared"] is False
assert g["meshId"] == "g/mesh" and g["mesh"]["props"]["bk_object_id"] == "g"
assert g["mesh"]["counts"] == {"vertices": 76, "edges": 114, "faces": 46}
assert i["meshId"] == "i/mesh" and i["mesh"]["props"]["bk_object_id"] == "i"
assert i["mesh"]["counts"] == {"vertices": 60, "edges": 90, "faces": 36}
assert j["meshId"] == "j/mesh" and j["mesh"]["props"]["bk_object_id"] == "j"
assert j["mesh"]["props"]["bk_id"] == "j/mesh" and j["mesh"]["props"]["bk_label"] == "Gear Mesh"
assert j["mesh"]["counts"] == {"vertices": 256, "edges": 512, "faces": 256}
rbi = env("shared-replace-b-inspect.json")
no_dupes(rbi)
zero_issues(by_name(rbi), "BK_Library_Gear")
zero_issues(by_name(rbi), "BK_Library_Gear_Instance")
zero_issues(by_name(rbi), "BK_Library_Gear_Instance_2")

# Split an instance: new source mesh is associated with the instance; original owner keeps its identity.
si = env("shared-split-inst-result.json")
assert si["ok"] is True and si["result"]["created_count"] == 1
assert si["result"]["created"][0]["id"] == "split-inst/split.1"
assert si["result"]["created"][0]["mesh_id"] == "split-inst/split.1/mesh"
sa = env("shared-split-a-probe.json")
src, inst, part1 = sa["names"]["SharedSplit"], sa["names"]["SharedSplit_Instance"], sa["names"]["SharedSplit_Instance_Split_1"]
assert sa["pairs"][0]["shared"] is False and sa["pairs"][0]["users"] == [1, 1]
assert src["meshId"] == "shared-split/mesh" and src["mesh"]["props"]["bk_object_id"] == "shared-split"
assert src["mesh"]["counts"]["faces"] == 12
assert inst["meshId"] == "split-inst/mesh" and inst["mesh"]["props"]["bk_object_id"] == "split-inst"
assert inst["mesh"]["props"]["bk_id"] == "split-inst/mesh" and inst["mesh"]["props"]["bk_label"] == "Shared Split Mesh"
assert inst["mesh"]["counts"]["faces"] == 6
assert part1["meshId"] == "split-inst/split.1/mesh" and part1["mesh"]["props"]["bk_object_id"] == "split-inst/split.1"
assert part1["mesh"]["counts"]["faces"] == 6
sai = env("shared-split-a-inspect.json")
no_dupes(sai)
for name in ("SharedSplit", "SharedSplit_Instance", "SharedSplit_Instance_Split_1"):
    zero_issues(by_name(sai), name)

# Split the owner while another instance remains: owner keeps the original mesh identity; old shared mesh is reassigned to the instance.
so = env("shared-split-owner-result.json")
assert so["ok"] is True and so["result"]["created_count"] == 1
assert so["result"]["created"][0]["id"] == "shared-split/split.1"
assert so["result"]["created"][0]["mesh_id"] == "shared-split/split.1/mesh"
sb = env("shared-split-b-probe.json")
src, inst, part1 = sb["names"]["SharedSplit"], sb["names"]["SharedSplit_Instance"], sb["names"]["SharedSplit_Instance_Split_1"]
inst2, part2 = sb["names"]["SharedSplit_Instance_2"], sb["names"]["SharedSplit_Split_1"]
assert sb["pairs"][0]["shared"] is False and sb["pairs"][0]["users"] == [1, 1]
assert src["meshId"] == "shared-split/mesh" and src["mesh"]["props"]["bk_object_id"] == "shared-split"
assert src["mesh"]["counts"]["faces"] == 6
assert part2["meshId"] == "shared-split/split.1/mesh" and part2["mesh"]["props"]["bk_object_id"] == "shared-split/split.1"
assert part2["mesh"]["counts"]["faces"] == 6
assert inst2["meshId"] == "split-owner-inst/mesh" and inst2["mesh"]["props"]["bk_object_id"] == "split-owner-inst"
assert inst2["mesh"]["props"]["bk_id"] == "split-owner-inst/mesh" and inst2["mesh"]["props"]["bk_label"] == "Shared Split Mesh"
assert inst2["mesh"]["counts"]["faces"] == 12
assert inst["meshId"] == "split-inst/mesh" and inst["mesh"]["props"]["bk_object_id"] == "split-inst"
assert part1["meshId"] == "split-inst/split.1/mesh" and part1["mesh"]["props"]["bk_object_id"] == "split-inst/split.1"
sbi = env("shared-split-b-inspect.json")
no_dupes(sbi)
for name in ("SharedSplit", "SharedSplit_Instance", "SharedSplit_Instance_Split_1", "SharedSplit_Instance_2", "SharedSplit_Split_1"):
    zero_issues(by_name(sbi), name)

# Merge an instance target with its owner as donor and remove the donor: target keeps a stale-free identity, old mesh removed.
mt = env("shared-merge-target-inst-result.json")
assert mt["ok"] is True and mt["result"]["removed"] == ["mg"] and mt["result"]["faces"] == 512
mtp = env("shared-merge-target-inst-probe.json")["names"]
assert mtp["BK_Library_Gear"] is None
assert mtp["BK_Library_Gear_Instance"]["meshId"] == "mi/mesh"
assert mtp["BK_Library_Gear_Instance"]["mesh"]["props"]["bk_object_id"] == "mi"
assert mtp["BK_Library_Gear_Instance"]["mesh"]["props"]["bk_id"] == "mi/mesh"
assert mtp["BK_Library_Gear_Instance"]["mesh"]["props"]["bk_label"] == "Gear Mesh"
assert mtp["BK_Library_Gear_Instance"]["mesh"]["counts"] == {"vertices": 512, "edges": 1024, "faces": 512}
mti = env("shared-merge-target-inst-inspect.json")
no_dupes(mti)
assert "BK_Library_Gear" not in by_name(mti)
zero_issues(by_name(mti), "BK_Library_Gear_Instance")

# Merge the owner with a separate donor while an instance remains: owner keeps identity; old shared mesh moves to instance.
mo = env("shared-merge-owner-result.json")
assert mo["ok"] is True and mo["result"]["removed"] == ["od"] and mo["result"]["faces"] == 512
mop = env("shared-merge-owner-probe.json")
owner, inst, donor = mop["names"]["BK_Library_Gear"], mop["names"]["BK_Library_Gear_Instance"], mop["names"]["BK_Library_Gear_2"]
assert mop["pairs"][0]["shared"] is False and mop["pairs"][0]["users"] == [1, 1]
assert donor is None
assert owner["meshId"] == "og/mesh" and owner["mesh"]["props"]["bk_object_id"] == "og"
assert owner["mesh"]["counts"] == {"vertices": 512, "edges": 1024, "faces": 512}
assert inst["meshId"] == "oi/mesh" and inst["mesh"]["props"]["bk_object_id"] == "oi"
assert inst["mesh"]["props"]["bk_id"] == "oi/mesh" and inst["mesh"]["props"]["bk_label"] == "Gear Mesh"
assert inst["mesh"]["counts"] == {"vertices": 256, "edges": 512, "faces": 256}
moi = env("shared-merge-owner-inspect.json")
no_dupes(moi)
zero_issues(by_name(moi), "BK_Library_Gear")
zero_issues(by_name(moi), "BK_Library_Gear_Instance")
assert "BK_Library_Gear_2" not in by_name(moi)

# Remove a donor owner: remaining mesh reference moves to the surviving instance with a unique associated identity.
md = env("shared-merge-donor-result.json")
assert md["ok"] is True and md["result"]["removed"] == ["dg"] and md["result"]["faces"] == 302
mdp = env("shared-merge-donor-probe.json")["names"]
assert mdp["BK_Library_Gear"] is None
assert mdp["BK_Library_Gear_Instance"]["meshId"] == "di/mesh"
assert mdp["BK_Library_Gear_Instance"]["mesh"]["props"]["bk_object_id"] == "di"
assert mdp["BK_Library_Gear_Instance"]["mesh"]["props"]["bk_id"] == "di/mesh"
assert mdp["BK_Library_Gear_Instance"]["mesh"]["props"]["bk_label"] == "Gear Mesh"
assert mdp["BK_Library_Gear_Instance"]["mesh"]["counts"] == {"vertices": 256, "edges": 512, "faces": 256}
assert mdp["BK_Library_Hinge"]["meshId"] == "dt/mesh"
assert mdp["BK_Library_Hinge"]["mesh"]["props"]["bk_object_id"] == "dt"
assert mdp["BK_Library_Hinge"]["mesh"]["counts"] == {"vertices": 332, "edges": 626, "faces": 302}
mdi = env("shared-merge-donor-inspect.json")
no_dupes(mdi)
assert "BK_Library_Gear" not in by_name(mdi)
zero_issues(by_name(mdi), "BK_Library_Gear_Instance")
zero_issues(by_name(mdi), "BK_Library_Hinge")
print("ok: replace/split/merge keep unique object-associated mesh identities across instance detach, owner separation and donor removal")
PY

# ---------------------------------------------------------------------------
# 6. Preflight error contract and post-write throw rollback
# ---------------------------------------------------------------------------
log "6. Structured pre-write errors and post-write throw rollback"
reset err
ba err script "$WORK/setup-fixture.js" > /dev/null
ba err script "$WORK/scene.js" > "$WORK/err-scene-before.json"
run_parts err '{"op":"duplicate","part":"no-such-part"}' > "$WORK/e-dup-missing.json"
run_parts err '{"op":"duplicate","part":"fixture-duplicate-id"}' > "$WORK/e-dup-dup-id.json"
run_parts err '{"op":"duplicate","part":"7"}' > "$WORK/e-dup-numeric-id.json"
run_parts err '{"op":"duplicate","part":""}' > "$WORK/e-dup-empty-part.json"
run_parts err '{"op":"duplicate","part":"fixture-target","id":""}' > "$WORK/e-dup-empty-id.json"
run_parts err '{"op":"duplicate","part":"fixture-target","id":"fixture-target"}' > "$WORK/e-dup-id-conflict.json"
run_parts err '{"op":"duplicate","part":"fixture-target","name":"FixtureTarget"}' > "$WORK/e-dup-name-conflict.json"
run_parts err '{"op":"duplicate","part":"fixture-target","translate":[1,"x",0]}' > "$WORK/e-dup-bad-translate.json"
run_parts err '{"op":"duplicate","part":"fixture-target","recursive":"yes"}' > "$WORK/e-dup-bad-recursive.json"
run_parts err '{"op":"duplicate","part":"fixture-target","unknown":1}' > "$WORK/e-dup-unknown.json"
run_parts err '{"op":"merge","part":"fixture-target"}' > "$WORK/e-merge-missing.json"
run_parts err '{"op":"merge","part":"fixture-target","parts":[]}' > "$WORK/e-merge-empty.json"
run_parts err '{"op":"merge","part":"fixture-target","parts":["fixture-donor","fixture-donor"]}' > "$WORK/e-merge-repeat.json"
run_parts err '{"op":"merge","part":"fixture-target","parts":["fixture-target"]}' > "$WORK/e-merge-self.json"
run_parts err '{"op":"merge","part":"fixture-target","parts":["fixture-nomat-b"],"remove_sources":"no"}' > "$WORK/e-merge-bad-remove.json"
run_parts err '{"op":"split","part":"fixture-root","by":"loose"}' > "$WORK/e-split-empty.json"
run_parts err '{"op":"replace","part":"fixture-target"}' > "$WORK/e-replace-neither.json"
run_parts err '{"op":"replace","part":"fixture-target","with":"fixture-donor","component":"hinge"}' > "$WORK/e-replace-both.json"
run_parts err '{"op":"replace","part":"fixture-target","with":"fixture-target"}' > "$WORK/e-replace-self.json"
run_parts err '{"op":"replace","part":"fixture-target","with":"missing"}' > "$WORK/e-replace-missing.json"
run_parts err '{"op":"replace","part":"fixture-target","with":"fixture-donor","component_params":{}}' > "$WORK/e-replace-params-with.json"
run_parts err '{"op":"replace","part":"fixture-target","component":{"kind":"hinge","other":1}}' > "$WORK/e-replace-comp-unknown.json"
run_parts err '{"op":"replace","part":"fixture-target","component":"hinge","material":"NoSuchMat"}' > "$WORK/e-replace-mat-missing.json"
run_parts err '{"op":"replace","part":"fixture-target","component":"unknown-component"}' > "$WORK/e-replace-comp-missing.json"
run_parts err '{"op":"replace","part":"fixture-target","component":"gear","component_params":{"teeth":2}}' > "$WORK/e-replace-comp-param.json"
run_parts err '{"op":"merge","part":"fixture-nomat","parts":["no-such-donor"]}' > "$WORK/e-merge-donor-missing.json"
run_parts err '{"op":"bogus","part":"fixture-target"}' > "$WORK/e-bad-op.json"
run_parts err '{"part":"fixture-target"}' > "$WORK/e-missing-op.json"
run_parts err '{"op":"duplicate"}' > "$WORK/e-missing-part.json"
ba err script "$WORK/scene.js" > "$WORK/err-scene-after.json"

reset rollback
run_chair rollback
ba rollback script "$WORK/scene.js" > "$WORK/rollback-scene-before.json"
if run_parts rollback '{"op":"duplicate","part":"baku-kit/chair/v1/object/seat.cushion","id":"huge-copy","translate":[1e308,0,0]}' > "$WORK/rollback-out.json" 2>&1; then
  fail "expected post-write matrix failure to throw"
fi
ba rollback script "$WORK/scene.js" > "$WORK/rollback-scene-after.json"

normalize_all
python3 - "$WORK" <<'PY'
import json, os, sys
w = sys.argv[1]
def load(name):
    with open(os.path.join(w, name)) as f:
        d = json.load(f)
    if d.get("result") is None and isinstance(d.get("result_file"), str):
        with open(d["result_file"]) as f:
            d["result"] = json.load(f)
    return d
def env(name):
    d = load(name)
    assert "result" in d, (name, d)
    return d["result"]

cases = [
    ("e-dup-missing.json", "TARGET_NOT_FOUND", "duplicate"),
    ("e-dup-dup-id.json", "DUPLICATE_TARGET_ID", "duplicate"),
    ("e-dup-numeric-id.json", "TARGET_NOT_FOUND", "duplicate"),
    ("e-dup-empty-part.json", "INVALID_PART", "duplicate"),
    ("e-dup-empty-id.json", "INVALID_OPTION", "duplicate"),
    ("e-dup-id-conflict.json", "ID_CONFLICT", "duplicate"),
    ("e-dup-name-conflict.json", "NAME_CONFLICT", "duplicate"),
    ("e-dup-bad-translate.json", "INVALID_OPTION", "duplicate"),
    ("e-dup-bad-recursive.json", "INVALID_OPTION", "duplicate"),
    ("e-dup-unknown.json", "INVALID_OPTION", "duplicate"),
    ("e-merge-missing.json", "INVALID_OPTION", "merge"),
    ("e-merge-empty.json", "INVALID_OPTION", "merge"),
    ("e-merge-repeat.json", "INVALID_OPTION", "merge"),
    ("e-merge-self.json", "INVALID_OPTION", "merge"),
    ("e-merge-bad-remove.json", "INVALID_OPTION", "merge"),
    ("e-merge-donor-missing.json", "TARGET_NOT_FOUND", "merge"),
    ("e-split-empty.json", "TARGET_NOT_MESH", "split"),
    ("e-replace-neither.json", "INVALID_OPTION", "replace"),
    ("e-replace-both.json", "INVALID_OPTION", "replace"),
    ("e-replace-self.json", "INVALID_OPTION", "replace"),
    ("e-replace-missing.json", "TARGET_NOT_FOUND", "replace"),
    ("e-replace-params-with.json", "INVALID_OPTION", "replace"),
    ("e-replace-comp-unknown.json", "INVALID_OPTION", "replace"),
    ("e-replace-mat-missing.json", "MATERIAL_NOT_FOUND", "replace"),
    ("e-replace-comp-missing.json", "COMPONENT_UNKNOWN", "replace"),
    ("e-replace-comp-param.json", "INVALID_COMPONENT_PARAM", "replace"),
    ("e-bad-op.json", "INVALID_OP", None),
    ("e-missing-op.json", "INVALID_OP", None),
    ("e-missing-part.json", "INVALID_PART", "duplicate"),
]
for fname, code, op in cases:
    e = env(fname)
    assert e["ok"] is False and e["changed"] is False, (fname, e)
    assert e["error"]["code"] == code, (fname, e["error"])
    assert isinstance(e["error"]["message"], str) and e["error"]["message"], fname
    assert isinstance(e["error"]["hint"], str) and e["error"]["hint"], fname
    if op is not None:
        assert e["op"] == op, (fname, e["op"], op)
assert load("err-scene-before.json")["result"] == load("err-scene-after.json")["result"], "preflight errors mutated the scene"

rb = load("rollback-out.json")
assert rb["ok"] is False, rb
assert rb["error"]["code"] == "SCRIPT_ERROR", rb
assert rb["error"]["details"]["rolled_back"] is True, rb["error"]
assert "not finite" in rb["error"]["message"] or "finite" in rb["error"]["message"]
assert "result" not in rb, "post-write failure must throw instead of returning a parts ok:false envelope"
assert load("rollback-scene-before.json")["result"] == load("rollback-scene-after.json")["result"], "thrown post-write failure did not roll back the scene"
names = [o["name"] for o in load("rollback-scene-after.json")["result"]["objects"]]
assert "CushionCopy" not in names and "huge-copy" not in names
print("ok: all pre-write failures return structured ok:false without mutations; post-write failures throw and roll back")
PY

log "PASS: parts operation and local library tests passed"
