#!/usr/bin/env bash
# Tangent-space normal and high-to-low projection first sample regression tests
# on Baku 0.7.5.
#
# Uses BK_BA when set, otherwise `ba` on PATH. Needs python3, jq and ImageMagick
# 6-compatible `convert`. Covers static evaluated target/source meshes, shared
# target UV and unexpanded EMIT occupancy, independent tangent-normal direction
# checks after external PNG decode on normal/rotated/mirrored UV islands over a
# slanted convex ridge, positive/negative green convention, source binding,
# cage/range world-scale binding, empty/backface/neighbor projection failures,
# world-space BVH vs naive traversal parity on parallel rays, near-equidistant
# hits, exact ties and far neighbors, shape-key/modifier/shading rejection,
# failure-safe output, delivery-copy isolation and reopen.
#
# Environment:
#   BK_BA        path to Baku 0.7.5 ba executable
#   NORMAL_KEEP  set to 1 to keep the temporary output directory
set -euo pipefail

ROOT=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
SCRIPT="$ROOT/scripts/normal.js"
log() { printf '== %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

[[ -f "$SCRIPT" ]] || fail "missing $SCRIPT"
if [[ -n "${BK_BA:-}" ]]; then BA="$BK_BA"; elif command -v ba >/dev/null 2>&1; then BA=$(command -v ba); else fail "Baku 0.7.5 not found: set BK_BA or put ba on PATH"; fi
[[ -x "$BA" ]] || fail "Baku executable is not runnable: $BA"
VERSION=$("$BA" --version 2>&1 || true)
[[ "$VERSION" == *"0.7.5"* ]] || fail "Baku 0.7.5 required; got: $VERSION"
command -v python3 >/dev/null 2>&1 || fail "python3 is required"
command -v jq >/dev/null 2>&1 || fail "jq is required"
CONVERT=$(command -v convert || true)
[[ -n "$CONVERT" ]] || fail "ImageMagick 6-compatible convert is required"

WORK=$(mktemp -d "${TMPDIR:-/tmp}/bknrm.XXXXXX")
RT="$WORK/rt"
SOURCE="$WORK/source"
DELIVERY="$WORK/delivery"
MOVED="$WORK/moved"
mkdir -p "$RT" "$SOURCE" "$DELIVERY/out" "$DELIVERY/out_fail" "$DELIVERY/out_world" "$DELIVERY/out_world_fail" "$DELIVERY/out_world_cm" "$DELIVERY/out_world_cm_fail" "$DELIVERY/out_bvh" "$MOVED"
export BAKU_GPU=0

S_BUILD="bkn-build-$$"
S_MAIN="bkn-main-$$"
S_WORLD="bkn-world-$$"
S_WORLD_CM="bkn-world-cm-$$"
S_BVH="bkn-bvh-$$"
S_REOPEN="bkn-reopen-$$"
SESSIONS="$S_BUILD $S_MAIN $S_WORLD $S_WORLD_CM $S_BVH $S_REOPEN"

ba() { "$BA" --runtime-dir "$RT" "$@"; }
close_session() { ba --session "$1" session.shutdown >/dev/null 2>&1 || true; }
cleanup() {
  local s
  for s in $SESSIONS; do close_session "$s"; done
  if [[ "${NORMAL_KEEP:-0}" == "1" ]]; then printf 'Kept test outputs: %s\n' "$WORK"; else rm -rf "$WORK"; fi
}
trap cleanup EXIT

extract_result_to() {
  local raw="$1" dest="$2"
  if jq -e '(.result | type) == "object"' "$raw" >/dev/null 2>&1; then
    jq '.result' "$raw" > "$dest"; return 0
  fi
  if jq -e '(.result_file | type) == "string"' "$raw" >/dev/null 2>&1; then
    local rf; rf=$(jq -r '.result_file' "$raw"); [[ -f "$rf" ]] || return 1; cp "$rf" "$dest"; return 0
  fi
  return 1
}

run_script() {
  local session="$1" path="$2" params="$3" out="$4" root="${5:-}"
  local args=(--session "$session" script.run --path "$path")
  if [[ -n "$params" ]]; then args+=(--params "$params"); fi
  if [[ -n "$root" ]]; then args+=(--root "$root"); fi
  if ! ba "${args[@]}" > "$out" 2> "$out.err"; then
    echo "script.run failed in session $session: $path" >&2
    cat "$out" >&2 || true; cat "$out.err" >&2 || true; exit 1
  fi
  if ! jq -e '.truncated == false and (((.result | type) == "object") or ((.result_file | type) == "string"))' "$out" >/dev/null; then
    echo "script returned invalid or truncated result" >&2; head -c 2000 "$out" >&2; exit 1
  fi
  extract_result_to "$out" "$out.result" || { echo "could not read result from $out" >&2; exit 1; }
}

run_normal() {
  local session="$1" params="$2" out="$3"
  run_script "$session" "$SCRIPT" "$params" "$out" "$DELIVERY"
}

reset_empty() { ba --session "$1" session.reset --width 64 --height 64 >/dev/null; }
open_existing() { reset_empty "$1"; ba --session "$1" session.open --path "$2" >/dev/null; }

# ---------------------------------------------------------------------------
# 0. Build isolated source and delivery copies with valid and failure fixtures
# ---------------------------------------------------------------------------
log "0. Build normal/projection fixture and delivery copy"
cat > "$WORK/build.js" <<'JS'
function makeMat(name) {
  const mat = D.materials.new(name);
  mat.use_nodes = true;
  return mat;
}
function makeObject(name, id, verts, faces, uvs, mat, yOffset) {
  const v = verts.map((p) => [p[0], p[1] + (yOffset || 0), p[2]]);
  const me = D.meshes.new(name + "Mesh");
  me.from_pydata(v, [], faces);
  me.update();
  const uv = me.uv_layers.new({ name: "BakeUV" });
  for (let i = 0; i < uvs.length; i++) {
    uv.data[i].uv.x = uvs[i][0];
    uv.data[i].uv.y = uvs[i][1];
  }
  me.materials.append(mat);
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  ob["bk_id"] = id;
  return ob;
}
function quadVerts(xc, z) {
  return [[xc - 1, -0.5, z], [xc + 1, -0.5, z], [xc + 1, 0.5, z], [xc - 1, 0.5, z]];
}
function quadUVs() { return [[0, 0], [1, 0], [1, 1], [0, 1]]; }

// Valid target: three connected low quads with separate UV islands:
// island 0 normal UV, island 1 rotated 90 degrees, island 2 mirrored U.
const lowVerts = [];
for (const x of [-3, -1, 1, 3]) for (const y of [-0.5, 0.5]) lowVerts.push([x, y, 0]);
const lowFaces = [];
const lowUVs = [];
for (let fi = 0; fi < 3; fi++) {
  const a = fi * 2, b = fi * 2 + 1, c = (fi + 1) * 2 + 1, d = (fi + 1) * 2;
  lowFaces.push([a, d, c, b]);
  let uv;
  if (fi === 0) uv = [[0.03, 0.1], [0.25, 0.1], [0.25, 0.9], [0.03, 0.9]];
  else if (fi === 1) uv = [[0.34, 0.1], [0.34, 0.9], [0.56, 0.9], [0.56, 0.1]];
  else uv = [[0.90, 0.1], [0.68, 0.1], [0.68, 0.9], [0.90, 0.9]];
  lowUVs.push(...uv);
}
const low = makeObject("NormalLow", "fixture/normal-low", lowVerts, lowFaces, lowUVs, makeMat("NormalLowMat"), 0);

// Valid source: three slanted convex ridge quads above the low target:
// A world normal (-0.4, 0, 1), B (-0.25, -0.3, 1), C (-0.3, 0.25, 1).
const highVerts = [];
const highFaces = [];
const highUVs = [];
const slopes = [
  (x, y) => 0.5 + 0.4 * (x + 2),
  (x, y) => 0.5 + 0.25 * x + 0.3 * y,
  (x, y) => 0.5 + 0.3 * (x - 2) - 0.25 * y
];
for (let fi = 0; fi < 3; fi++) {
  const xL = fi * 2 - 3, xR = xL + 2;
  const base = highVerts.length;
  const f = slopes[fi];
  highVerts.push([xL, -0.5, f(xL, -0.5)], [xR, -0.5, f(xR, -0.5)],
                 [xR, 0.5, f(xR, 0.5)], [xL, 0.5, f(xL, 0.5)]);
  highFaces.push([base, base + 1, base + 2, base + 3]);
  highUVs.push([0, 0], [1, 0], [1, 1], [0, 1]);
}
const high = makeObject("NormalHigh", "fixture/normal-high", highVerts, highFaces, highUVs, makeMat("NormalHighMat"), 0);

// Projection failure pairs are separated in Y so they never intersect the valid rays.
const failMat = makeMat("FailMat");
// Missing source half at y=10.
makeObject("MissLow", "fixture/miss-low", quadVerts(0, 0), [[0, 1, 2, 3]], quadUVs(), failMat, 10);
makeObject("MissHigh", "fixture/miss-high",
  [[-1, -0.5, 0.5], [0, -0.5, 0.5], [0, 0.5, 0.5], [-1, 0.5, 0.5]], [[0, 1, 2, 3]], quadUVs(), failMat, 10);
// Backface source at y=20.
makeObject("BackLow", "fixture/back-low", quadVerts(0, 0), [[0, 1, 2, 3]], quadUVs(), failMat, 20);
makeObject("BackHigh", "fixture/back-high", quadVerts(0, 0.5), [[0, 3, 2, 1]], quadUVs(), failMat, 20);
// Neighbor occluder at y=30.
makeObject("NeighLow", "fixture/neigh-low", quadVerts(0, 0), [[0, 1, 2, 3]], quadUVs(), failMat, 30);
makeObject("NeighHigh", "fixture/neigh-high", quadVerts(0, 0.5), [[0, 1, 2, 3]], quadUVs(), failMat, 30);
makeObject("NeighBlock", "fixture/neigh-block", quadVerts(0, 0.8), [[0, 1, 2, 3]], quadUVs(), failMat, 30);
// Shape-key target at y=40.
const skTarget = makeObject("ShapeTargetLow", "fixture/shape-target-low", quadVerts(0, 0), [[0, 1, 2, 3]], quadUVs(), failMat, 40);
skTarget.shape_key_add({ name: "Basis" });
const foldTarget = skTarget.shape_key_add({ name: "Fold" });
foldTarget.data[2].co = [1, 40.5, 0.2];
foldTarget.value = 0;
makeObject("ShapeTargetHigh", "fixture/shape-target-high", quadVerts(0, 0.5), [[0, 1, 2, 3]], quadUVs(), failMat, 40);
// Shape-key source at y=50.
makeObject("ShapeSourceLow", "fixture/shape-source-low", quadVerts(0, 0), [[0, 1, 2, 3]], quadUVs(), failMat, 50);
const skSource = makeObject("ShapeSourceHigh", "fixture/shape-source-high", quadVerts(0, 0.5), [[0, 1, 2, 3]], quadUVs(), failMat, 50);
skSource.shape_key_add({ name: "Basis" });
const foldSource = skSource.shape_key_add({ name: "Fold" });
foldSource.data[2].co = [1, 50.5, 0.8];
// Source modifier at y=60.
makeObject("ModLow", "fixture/mod-low", quadVerts(0, 0), [[0, 1, 2, 3]], quadUVs(), failMat, 60);
const modHigh = makeObject("ModHigh", "fixture/mod-high", quadVerts(0, 0.5), [[0, 1, 2, 3]], quadUVs(), failMat, 60);
modHigh.modifiers.new("Subdivision", "SUBSURF");
// Overlapping target UV at y=70.
{
  const verts = [
    [-1, -0.5, 0], [0, -0.5, 0], [0, 0.5, 0], [-1, 0.5, 0],
    [0, -0.5, 0], [1, -0.5, 0], [1, 0.5, 0], [0, 0.5, 0]
  ].map((p) => [p[0], p[1] + 70, p[2]]);
  const faces = [[0, 1, 2, 3], [4, 5, 6, 7]];
  const uvs = [
    [0.05, 0.1], [0.60, 0.1], [0.60, 0.9], [0.05, 0.9],
    [0.40, 0.1], [0.95, 0.1], [0.95, 0.9], [0.40, 0.9]
  ];
  makeObject("OverlapLow", "fixture/overlap-low", verts, faces, uvs, failMat, 0);
  makeObject("OverlapHigh", "fixture/overlap-high",
    [[-1, -0.5 + 70, 0.5], [1, -0.5 + 70, 0.5], [1, 0.5 + 70, 0.5], [-1, 0.5 + 70, 0.5]],
    [[0, 1, 2, 3]], quadUVs(), failMat, 0);
}
function smoothAll(ob) {
  for (let i = 0; i < ob.data.polygons.length; i++) ob.data.polygons[i].use_smooth = true;
  return ob;
}
function sharpAllEdges(ob) {
  for (let i = 0; i < ob.data.edges.length; i++) ob.data.edges[i].use_edge_sharp = true;
  return ob;
}
// Shading rejection fixtures: two-face and six-face smooth targets,
// smooth+sharp source, custom-normal target and source, plus flat control.
{
  const v2 = [[-1, 0, 0], [0, 0, 0], [0, 1, 0], [-1, 1, 0], [1, 0, 0], [1, 1, 0]];
  const uv2 = [[0.1, 0.2], [0.4, 0.2], [0.4, 0.8], [0.1, 0.8], [0.6, 0.2], [0.6, 0.8], [0.9, 0.2], [0.9, 0.8]];
  const two = makeObject("ShadeTwoLow", "fixture/shade-two-low", v2, [[0, 1, 2, 3], [1, 4, 5, 2]], uv2, failMat, 80);
  smoothAll(two);
  makeObject("ShadeTwoHigh", "fixture/shade-two-high", quadVerts(0, 0.5), [[0, 1, 2, 3]], quadUVs(), failMat, 80);
}
{
  const verts = [], faces = [], uvs = [];
  const xs = [-1.5, -0.5, 0.5, 1.5], ys = [0, 0.5, 1];
  for (let iy = 0; iy < ys.length; iy++) for (let ix = 0; ix < xs.length; ix++) {
    verts.push([xs[ix], ys[iy], 0]);
  }
  for (let iy = 0; iy < 2; iy++) for (let ix = 0; ix < 3; ix++) {
    const a = iy * 4 + ix, b = iy * 4 + ix + 1, c = (iy + 1) * 4 + ix + 1, d = (iy + 1) * 4 + ix;
    faces.push([a, b, c, d]);
    const ux = 0.05 + ix * 0.3, vy = 0.1 + iy * 0.4;
    uvs.push([ux, vy], [ux + 0.25, vy], [ux + 0.25, vy + 0.35], [ux, vy + 0.35]);
  }
  const six = makeObject("ShadeSixLow", "fixture/shade-six-low", verts, faces, uvs, failMat, 90);
  smoothAll(six);
  makeObject("ShadeSixHigh", "fixture/shade-six-high", quadVerts(0, 0.5), [[0, 1, 2, 3]], quadUVs(), failMat, 90);
}
{
  makeObject("ShadeSharpLow", "fixture/shade-sharp-low", quadVerts(0, 0), [[0, 1, 2, 3]], quadUVs(), failMat, 100);
  const hv = [[-1, -0.5, 0.5], [0, -0.5, 0.5], [0, 0.5, 0.5], [-1, 0.5, 0.5],
              [0, -0.5, 0.5], [1, -0.5, 0.5], [1, 0.5, 0.5], [0, 0.5, 0.5]];
  const huvs = [[0, 0], [0.5, 0], [0.5, 1], [0, 1], [0.5, 0], [1, 0], [1, 1], [0.5, 1]];
  const sharpSrc = makeObject("ShadeSharpHigh", "fixture/shade-sharp-high", hv, [[0, 1, 2, 3], [4, 5, 6, 7]], huvs, failMat, 100);
  smoothAll(sharpSrc);
  sharpAllEdges(sharpSrc);
}
{
  const ct = makeObject("CustomTargetLow", "fixture/custom-target-low", quadVerts(0, 0), [[0, 1, 2, 3]], quadUVs(), failMat, 110);
  ct.data.normals_split_custom_set([[0, 0, 1], [0, 0, 1], [0.6, 0, 0.8], [0.6, 0, 0.8]]);
  ct.data.update();
  makeObject("CustomTargetHigh", "fixture/custom-target-high", quadVerts(0, 0.5), [[0, 1, 2, 3]], quadUVs(), failMat, 110);
  makeObject("CustomSourceLow", "fixture/custom-source-low", quadVerts(0, 0), [[0, 1, 2, 3]], quadUVs(), failMat, 120);
  const cs = makeObject("CustomSourceHigh", "fixture/custom-source-high", quadVerts(0, 0.5), [[0, 1, 2, 3]], quadUVs(), failMat, 120);
  cs.data.normals_split_custom_set([[0, 0, 1], [0, 0, 1], [0.6, 0, 0.8], [0.6, 0, 0.8]]);
  cs.data.update();
}

C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 1.0;
C.scene.render.engine = "BLENDER_EEVEE";
C.scene.cycles.samples = 7;
for (const ob of C.scene.objects) ob.select_set(false);
low.select_set(true);
C.view_layer.objects.active = low;
C.view_layer.update();
bpy.ops.wm.save_as_mainfile({ filepath: params.root + "/normal_source.blend" });
return { ok: true, objects: Array.from(C.scene.objects, (o) => o.name) };
JS

reset_empty "$S_BUILD"
run_script "$S_BUILD" "$WORK/build.js" "{\"root\":\"$SOURCE\"}" "$WORK/build.json"
close_session "$S_BUILD"
cp "$SOURCE/normal_source.blend" "$DELIVERY/normal_delivery.blend"
chmod u+w "$DELIVERY/normal_delivery.blend" "$SOURCE/normal_source.blend"
sha256sum "$SOURCE/normal_source.blend" > "$WORK/source.sha256"
sha256sum "$DELIVERY/normal_delivery.blend" > "$WORK/delivery.sha256"

# World-length cage/range and uniform world scale fixture (artifact v16 shape).
cat > "$WORK/build_world.js" <<'JS'
function makeMat(name) { const mat = D.materials.new(name); mat.use_nodes = true; return mat; }
function makeLow(name, id, parentEmpty, stationX, scale, lx0, lx1, ly1) {
  const me = D.meshes.new(name + "Mesh");
  me.from_pydata([[lx0, 0, 0], [lx1, 0, 0], [lx1, ly1, 0], [lx0, ly1, 0]], [], [[0, 1, 2, 3]]);
  me.update();
  const uv = me.uv_layers.new({ name: "BakeUV" });
  const coords = [[0.125, 0.125], [0.875, 0.125], [0.875, 0.75], [0.125, 0.75]];
  for (let i = 0; i < 4; i++) { uv.data[i].uv.x = coords[i][0]; uv.data[i].uv.y = coords[i][1]; }
  me.materials.append(makeMat(name + "Mat"));
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  ob["bk_id"] = id;
  ob.location = [stationX, 0, 0];
  ob.scale = [scale, scale, scale];
  if (parentEmpty) { ob.location = [0, 0, 0]; ob.parent = parentEmpty; }
  return ob;
}
function makeHigh(name, id, stationX) {
  const profile = [[-2, 0.2], [0, 0.2], [0.25, 0.4], [0.5, 0.2], [2, 0.2]];
  const verts = [], faces = [];
  for (let i = 0; i < profile.length; i++) {
    const rx = profile[i][0], z = profile[i][1];
    verts.push([stationX + rx, -1, z], [stationX + rx, 2, z]);
  }
  for (let s = 0; s < profile.length - 1; s++) {
    const a = s * 2, b = a + 1, c = (s + 1) * 2 + 1, d = (s + 1) * 2;
    faces.push([a, d, c, b]);
  }
  const me = D.meshes.new(name + "Mesh");
  me.from_pydata(verts, [], faces);
  me.update();
  me.materials.append(makeMat(name + "Mat"));
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  ob["bk_id"] = id;
  return ob;
}
makeLow("WorldLowScale1", "world/scale1", null, -10, 1, -1, 1, 1);
makeHigh("WorldHighScale1", "world/high-scale1", -10);
makeLow("WorldLowObj2", "world/object2", null, 0, 2, -0.5, 0.5, 0.5);
makeHigh("WorldHighObj2", "world/high-object2", 0);
const parent = D.objects.new("WorldParent2", null);
C.scene.collection.objects.link(parent);
parent.location = [10, 0, 0];
parent.scale = [2, 2, 2];
makeLow("WorldLowParent2", "world/parent2", parent, 0, 1, -0.5, 0.5, 0.5);
makeHigh("WorldHighParent2", "world/high-parent2", 10);
C.view_layer.update();
for (const ob of C.scene.objects) ob.select_set(false);
const s1 = D.objects.get("WorldLowScale1");
s1.select_set(true);
C.view_layer.objects.active = s1;
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 1.0;
bpy.ops.wm.save_as_mainfile({ filepath: params.root + "/world_source.blend" });
C.scene.unit_settings.scale_length = 0.01;
bpy.ops.wm.save_as_mainfile({ filepath: params.root + "/world_cm_source.blend" });
return { ok: true, objects: Array.from(C.scene.objects, (o) => o.name) };
JS
reset_empty "$S_BUILD"
run_script "$S_BUILD" "$WORK/build_world.js" "{\"root\":\"$SOURCE\"}" "$WORK/build_world.json"
close_session "$S_BUILD"
cp "$SOURCE/world_source.blend" "$DELIVERY/world_delivery.blend"
cp "$SOURCE/world_cm_source.blend" "$DELIVERY/world_cm_delivery.blend"
chmod u+w "$DELIVERY/world_delivery.blend" "$DELIVERY/world_cm_delivery.blend" "$SOURCE/world_source.blend" "$SOURCE/world_cm_source.blend"
sha256sum "$SOURCE/world_source.blend" >> "$WORK/source.sha256"
sha256sum "$SOURCE/world_cm_source.blend" >> "$WORK/source.sha256"
sha256sum "$DELIVERY/world_delivery.blend" >> "$WORK/delivery.sha256"
sha256sum "$DELIVERY/world_cm_delivery.blend" >> "$WORK/delivery.sha256"

# BVH-vs-naive fixture: flat target (all rays parallel to -Z), two crossing
# near-equidistant source planes with distinct normals separated by 5e-4 at
# the target center, an exact-tie duplicate source quad with the same normal,
# a far behind-source neighbor hit within range (farther than source), and a
# spatially distant neighbor grid.
cat > "$WORK/build_bvh.js" <<'JS'
function makeMat(name) { const mat = D.materials.new(name); mat.use_nodes = true; return mat; }
function makeObject(name, id, verts, faces, uvs, mat) {
  const me = D.meshes.new(name + "Mesh");
  me.from_pydata(verts, [], faces);
  me.update();
  const uv = me.uv_layers.new({ name: "BakeUV" });
  for (let i = 0; i < uvs.length; i++) {
    uv.data[i].uv.x = uvs[i][0];
    uv.data[i].uv.y = uvs[i][1];
  }
  me.materials.append(mat);
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  ob["bk_id"] = id;
  return ob;
}
function appendPlane(verts, faces, uvs, nx, ny, x0, x1, y0, y1, zf, record) {
  const base = verts.length;
  for (let iy = 0; iy <= ny; iy++) {
    const y = y0 + (y1 - y0) * iy / ny;
    for (let ix = 0; ix <= nx; ix++) {
      const x = x0 + (x1 - x0) * ix / nx;
      verts.push([x, y, zf(x, y)]);
    }
  }
  for (let iy = 0; iy < ny; iy++) {
    for (let ix = 0; ix < nx; ix++) {
      const a = base + iy * (nx + 1) + ix;
      const b = a + 1;
      const c = a + nx + 2;
      const d = a + nx + 1;
      faces.push([a, b, c, d]);
      uvs.push([0, 0], [1, 0], [1, 1], [0, 1]);
      if (record && ix === record.ix && iy === record.iy) {
        record.quad = [[verts[a][0], verts[a][1], verts[a][2]],
                       [verts[b][0], verts[b][1], verts[b][2]],
                       [verts[c][0], verts[c][1], verts[c][2]],
                       [verts[d][0], verts[d][1], verts[d][2]]];
      }
    }
  }
}

const targetVerts = [];
for (let iy = 0; iy < 2; iy++) {
  const y = iy === 0 ? -0.5 : 0.5;
  for (const x of [-1, 0.2, 1]) targetVerts.push([x, y, 0]);
}
const targetFaces = [[0, 1, 4, 3], [1, 2, 5, 4]];
const targetUVs = [];
for (const face of targetFaces) {
  for (const vi of face) {
    const p = targetVerts[vi];
    targetUVs.push([0.125 + (p[0] + 1) * 0.375, 0.125 + (p[1] + 0.5) * 0.75]);
  }
}
const low = makeObject("BvhLow", "bvh/low", targetVerts, targetFaces, targetUVs, makeMat("BvhLowMat"));

const sourceVerts = [], sourceFaces = [], sourceUVs = [];
const aRecord = { ix: 2, iy: 0, quad: null };
appendPlane(sourceVerts, sourceFaces, sourceUVs, 4, 2, -1.05, 1.05, -0.55, 0.55,
  (x) => 0.5 + 0.1 * x, aRecord);
appendPlane(sourceVerts, sourceFaces, sourceUVs, 4, 2, -1.05, 1.05, -0.55, 0.55,
  (x) => 0.5 - 0.1 * x - 0.0005, null);
const dupBase = sourceVerts.length;
for (const p of aRecord.quad) sourceVerts.push([p[0], p[1], p[2]]);
sourceFaces.push([dupBase, dupBase + 1, dupBase + 2, dupBase + 3]);
sourceUVs.push([0, 0], [1, 0], [1, 1], [0, 1]);
makeObject("BvhHigh", "bvh/high", sourceVerts, sourceFaces, sourceUVs, makeMat("BvhHighMat"));

const behindVerts = [], behindFaces = [], behindUVs = [];
appendPlane(behindVerts, behindFaces, behindUVs, 4, 4, -1.05, 1.05, -0.55, 0.55,
  () => -1.2, null);
makeObject("BvhNeighborBehind", "bvh/neighbor-behind", behindVerts, behindFaces, behindUVs, makeMat("BvhNeighborMat"));
const farVerts = [], farFaces = [], farUVs = [];
appendPlane(farVerts, farFaces, farUVs, 4, 4, 8, 10, -1, 1, () => 0.5, null);
makeObject("BvhNeighborFar", "bvh/neighbor-far", farVerts, farFaces, farUVs, makeMat("BvhFarMat"));

for (const ob of C.scene.objects) ob.select_set(false);
low.select_set(true);
C.view_layer.objects.active = low;
C.view_layer.update();
bpy.ops.wm.save_as_mainfile({ filepath: params.root + "/bvh_source.blend" });
return { ok: true, objects: Array.from(C.scene.objects, (o) => o.name) };
JS
reset_empty "$S_BUILD"
run_script "$S_BUILD" "$WORK/build_bvh.js" "{\"root\":\"$SOURCE\"}" "$WORK/build_bvh.json"
close_session "$S_BUILD"
cp "$SOURCE/bvh_source.blend" "$DELIVERY/bvh_delivery.blend"
chmod u+w "$DELIVERY/bvh_delivery.blend" "$SOURCE/bvh_source.blend"
sha256sum "$SOURCE/bvh_source.blend" >> "$WORK/source.sha256"
sha256sum "$DELIVERY/bvh_delivery.blend" >> "$WORK/delivery.sha256"

cat > "$WORK/probe.js" <<'JS'
function nums(arr) { return Array.from(arr || [], (v) => typeof v === "number" ? Math.round(v * 1e6) / 1e6 : v); }
const objects = Array.from(D.objects, (ob) => ({
  name: ob.name, type: ob.type, parent: ob.parent ? ob.parent.name : null,
  bk_id: (() => { try { return ob["bk_id"] || null; } catch (e) { return null; } })(),
  loc: nums(ob.location), rot: nums(ob.rotation_euler), scale: nums(ob.scale),
  materials: Array.from(ob.material_slots || [], (s) => s.material ? s.material.name : null),
  modifiers: Array.from(ob.modifiers || [], (m) => ({ name: m.name, type: m.type, show_viewport: !!m.show_viewport, show_render: !!m.show_render })),
  shape_keys: (() => {
    try {
      const sk = ob.data && ob.data.shape_keys;
      if (!sk) return null;
      return Array.from(sk.key_blocks, (k) => ({ name: k.name, value: Math.round(k.value * 1e6) / 1e6 }));
    } catch (e) { return null; }
  })()
})).sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0);
const meshes = Array.from(D.meshes, (me) => ({
  name: me.name, users: me.users, verts: me.vertices.length, loops: me.loops.length,
  materials: Array.from(me.materials, (m) => m ? m.name : null),
  uv: Array.from(me.uv_layers, (l) => l.name)
})).sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0);
const materials = Array.from(D.materials, (mat) => ({
  name: mat.name, users: mat.users, nodes: mat.use_nodes && mat.node_tree ? Array.from(mat.node_tree.nodes, (n) => ({ name: n.name, type: n.bl_idname })).sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0) : []
})).sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0);
const images = Array.from(D.images, (im) => ({
  name: im.name, users: im.users, packed: !!im.packed_file,
  colorspace: im.colorspace_settings.name, size: [im.size[0], im.size[1]]
})).sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0);
return {
  objects, meshes, materials, images,
  unit_settings: { system: C.scene.unit_settings.system, scale_length: C.scene.unit_settings.scale_length },
  active: C.view_layer.objects.active ? C.view_layer.objects.active.name : null,
  selected: Array.from(C.scene.objects).filter((o) => o.select_get()).map((o) => o.name).sort(),
  engine: C.scene.render.engine, device: C.scene.cycles.device, samples: C.scene.cycles.samples,
  denoise: (() => { try { return C.scene.cycles.use_denoising; } catch (e) { return null; } })()
};
JS

# ---------------------------------------------------------------------------
# 1. Valid normal bake, static/UV/occupancy/projection/normal reports, restore
# ---------------------------------------------------------------------------
log "1. Main normal bake on delivery copy and independent PNG direction decode"
open_existing "$S_MAIN" "$DELIVERY/normal_delivery.blend"
run_script "$S_MAIN" "$WORK/probe.js" "{}" "$WORK/probe_before.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/normal-low\",\"source_part\":\"fixture/normal-high\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":2,\"output\":\"$DELIVERY/out/normal.png\",\"cage_extrusion\":1.2,\"max_ray_distance\":1.2}" "$WORK/normal.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/normal-low\",\"source_part\":\"fixture/normal-high\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":2,\"output\":\"$DELIVERY/out/normal_neg_y.png\",\"green_channel\":\"neg_y\",\"cage_extrusion\":1.2,\"max_ray_distance\":1.2}" "$WORK/normal_neg_y.json"
run_script "$S_MAIN" "$WORK/probe.js" "{}" "$WORK/probe_after.json"

python3 - "$WORK" "$DELIVERY" "$MOVED" "$CONVERT" <<'PY'
import json, math, os, shutil, subprocess, sys
w, delivery, moved, convert = sys.argv[1:5]

def decode(path):
    return subprocess.run([convert, path, "-depth", "8", "rgba:-"], check=True, capture_output=True).stdout

def norm(v):
    l = math.sqrt(sum(x * x for x in v))
    return tuple(x / l for x in v)

def dot(a, b): return sum(x * y for x, y in zip(a, b))

res = json.load(open(os.path.join(w, "normal.json.result")))
assert res["ok"] is True and res["changed"] is False, res.get("error")
assert res["generator"] == "baku-kit/normal" and res["operation"] == "normal" and res["schema"] == 1
assert res["report"]["checks"]["all_ok"] is True
assert res["part"]["id"] == "fixture/normal-low" and res["source_part"]["id"] == "fixture/normal-high"
assert res["params"]["cage_extrusion"] == 1.2 and res["params"]["max_ray_distance"] == 1.2
assert res["report"]["static_evaluation"]["target"]["evaluated"] is True
assert res["report"]["static_evaluation"]["source"]["evaluated"] is True
assert res["report"]["static_evaluation"]["target"]["matches_base_counts"] is True
assert res["report"]["static_evaluation"]["source"]["matches_base_counts"] is True
assert res["report"]["modifiers"]["target"]["count"] == 0 and res["report"]["modifiers"]["source"]["count"] == 0
assert res["report"]["shape_keys"]["target"]["count"] == 0 and res["report"]["shape_keys"]["source"]["count"] == 0
uv = res["report"]["target_uv"]
assert uv["layer"] == "BakeUV" and uv["islands"]["count"] == 3 and uv["triangles"] == 6
assert uv["checks"]["complete"] is True and uv["checks"]["in_bounds"] is True and uv["checks"]["no_overlap"] is True
assert uv["checks"]["no_degenerate_uv"] is True and uv["checks"]["no_empty_islands"] is True and uv["checks"]["margin_ok"] is True
assert uv["overlap"]["pair_count"] == 0 and uv["out_of_bounds"]["face_count"] == 0
cov = uv["coverage"]
assert cov["checks"]["expected_equals_actual"] is True and cov["checks"]["verified"] is True
tot = cov["totals"]
assert tot["strict_center_pixels"] == 8568 and tot["expected_pixels"] == 9048, tot
assert tot["expected_pixels"] == tot["actual_hit_pixels"] == tot["raw_alpha_hit_pixels"], tot
assert tot["missing_hit_pixels"] == 0 and tot["unexpected_hit_pixels"] == 0, tot
assert cov["hit_mask"]["type"] == "EMIT" and cov["hit_mask"]["margin_px"] == 0
assert len(cov["groups"]) == 3 and all(g["strict_center_pixels"] == 2856 and len(g["verification_samples"]) == 4 for g in cov["groups"])
for g in cov["groups"]:
    vs = g["verification_sampling"]
    assert vs["candidate_pool"]["per_triangle_max_rows"] == 12 and vs["candidate_pool"]["per_row_max_points"] == 5
    assert vs["candidate_pool"]["max_points_per_triangle"] == 60 and vs["candidate_pool"]["deduplicated"] is True
    assert 0 < vs["candidate_pool"]["generated_candidate_points"] < g["strict_center_pixels"]
    assert "not all strict interior" in vs["candidate_pool"]["description"]
    assert "candidate_range" not in vs

assert res["report"]["shading"]["target"]["supported"] is True and res["report"]["shading"]["source"]["supported"] is True
bu_main = res["report"]["binding_units"]
assert bu_main["scene_unit_system"] == "METRIC" and bu_main["scene_unit_scale_length"] == 1.0
assert bu_main["scene_meters_per_bu"] == 1.0
assert bu_main["cage_extrusion_m"] == 1.2 and bu_main["max_ray_distance_m"] == 1.2
assert bu_main["cage_extrusion_world_bu"] == 1.2 and bu_main["max_ray_distance_world_bu"] == 1.2
assert bu_main["target_effective_world_uniform_scale"] == 1.0
assert bu_main["operator_cage_extrusion"] == 1.2 and bu_main["operator_max_ray_distance"] == 1.2
assert "METRIC" in bu_main["cage_range_units"] and "world BU" in bu_main["cage_range_units"]
proj = res["report"]["projection"]
rp = proj["ray_prediction"]
assert rp["passed"] is True and rp["counts"] == {
    "total_rays": 8568, "valid_source_hits": 8568, "empty_rays": 0,
    "source_backface_hits": 0, "invalid_predictions": 0
}, rp["counts"]
assert len(rp["groups"]) == 3 and all(g["valid_source_hits"] == 2856 and g["total_rays"] == 2856 and g["neighbor_risk_rays"] == 0 for g in rp["groups"])
nrisk = proj["unselected_neighbor_risk"]
assert nrisk["risk_only"] is True and nrisk["neighbors_selected"] is False
assert nrisk["counts"] == {"total_rays": 8568, "rays_with_risk": 0}, nrisk["counts"]
assert any(o["id"] == "fixture/neigh-block" for o in nrisk["neighbor_objects"])
act = proj["actual_hit_transmission"]
assert act["passed"] is True and act["operator_error"] is None
assert act["constant_linear"] == [0.2, 0.4, 0.8] and act["tolerance"] == 0.0005
assert act["strict_interior_expected"] == act["strict_interior_actual_hits"] == 8568, act
assert act["strict_interior_actual_misses"] == 0 and act["mismatch_count"] == 0, act
assert act["selected_set_matches_normal_bake"] is True
assert act["source_selected_set"] == act["normal_selected_set"] == ["BK_NormalSourceTemp", "BK_NormalTargetTemp"], act
assert act["operator_cage_extrusion"] == 1.2 and act["operator_max_ray_distance"] == 1.2
assert proj["binding"]["target_effective_world_uniform_scale"] == 1.0
assert proj["binding"]["operator_cage_extrusion"] == 1.2 and proj["binding"]["operator_max_ray_distance"] == 1.2
assert proj["alpha_evidence"]["used_for_source_hits"] is False
ao = proj["alpha_occupancy"]
assert ao["used_for_source_hits"] is False and ao["all_expected_cells_have_alpha"] is True
assert ao["expected_pixels"] == ao["actual_hit_pixels"] == 9048 and ao["source"].find("EMIT") != -1
assert res["report"]["checks"]["ray_prediction_passed"] is True
assert res["report"]["checks"]["actual_hit_transmission_passed"] is True
assert res["report"]["checks"]["actual_hits_selected_set_matches_normal_bake"] is True
assert res["report"]["checks"]["neighbor_risk_rays"] == 0

normal = res["report"]["normal"]
assert normal["normal_space"] == "TANGENT" and normal["green_channel"] == "pos_y"
assert "pos_y" in normal["green_axis_convention"] and "OpenGL" in normal["green_axis_convention"]
assert normal["baku_flags"] == {"normal_space": "TANGENT", "normal_r": "POS_X", "normal_g": "POS_Y", "normal_b": "POS_Z"}
assert normal["encoding"]["color_space"] == "Non-Color" and normal["encoding"]["transfer"].find("none") != -1
sp = normal["encoding"]["strict_interior_priority"]
assert sp["passed"] is True and sp["checked_strict_centers"] == 8568 and sp["encoded_recheck_mismatches"] == 0, sp
assert sp["alpha_below_opaque_centers"] == 0 and "alpha <= 0.5" in normal["encoding"]["background"], sp
assert "flat-shaded static target/source only" in normal["tangent_basis"]["note"]
nv = normal["actual_normal_check"]
assert nv["passed"] is True and nv["strict_interior_expected"] == nv["strict_interior_checked"] == 8568
assert nv["mismatch_count"] == 0 and nv["max_abs_channel_error"] < 0.0001, nv
assert nv["tolerance"] == 0.0005 and "all strict interior" in nv["scope"]
assert normal["decoded_within_script"] is False
assert res["report"]["output"]["encoding"] == "noncolor" and res["report"]["output"]["color_space"] == "Non-Color"
assert res["report"]["output"]["bit_depth"] == 8 and res["report"]["output"]["channels"] == "RGBA"
assert res["report"]["verification"]["final_png"]["external_decode_required"] is True

before = json.load(open(os.path.join(w, "probe_before.json.result")))
run_script_path = os.path.join(w, "probe_after.json.result")
assert os.path.exists(run_script_path), "probe_after missing"
after = json.load(open(run_script_path))
assert before == after, "normal script changed or left residue in the live scene"
assert not any(n.startswith("BK_") for n in [x["name"] for x in after["objects"] + after["meshes"] + after["materials"] + after["images"]])
assert not any(i["packed"] for i in after["images"])

# Move PNGs out before independent external decode.
moved_pos = os.path.join(moved, "normal.png")
moved_neg = os.path.join(moved, "normal_neg_y.png")
os.replace(os.path.join(delivery, "out", "normal.png"), moved_pos)
os.replace(os.path.join(delivery, "out", "normal_neg_y.png"), moved_neg)
assert os.listdir(os.path.join(delivery, "out")) == []

# Independent fixture geometry, UV tangent bases and expected raw encoded bytes.
world_normals = {
    0: norm((-0.4, 0.0, 1.0)),
    1: norm((-0.25, -0.3, 1.0)),
    2: norm((-0.3, 0.25, 1.0)),
}
# Explicit UV derivative bases for the three designed islands:
# 0: u grows with +X, v with +Y -> T=+X, B=+Y
# 1: u grows with +Y, v with +X (rotated) -> T=+Y, B=+X
# 2: u grows with -X, v with +Y (mirrored) -> T=-X, B=+Y
bases = {
    0: ((1.0, 0.0, 0.0), (0.0, 1.0, 0.0)),
    1: ((0.0, 1.0, 0.0), (1.0, 0.0, 0.0)),
    2: ((-1.0, 0.0, 0.0), (0.0, 1.0, 0.0)),
}
expected = {}
for k, n in world_normals.items():
    T, B = bases[k]
    nt = norm((dot(n, T), dot(n, B), n[2]))
    expected[k] = (nt, (0.5 + 0.5 * nt[0], 0.5 + 0.5 * nt[1], 0.5 + 0.5 * nt[2]))
island_rects = {
    0: (0.03, 0.1, 0.25, 0.9),
    1: (0.34, 0.1, 0.56, 0.9),
    2: (0.68, 0.1, 0.90, 0.9),
}
R = 128
raw = decode(moved_pos)
assert len(raw) == R * R * 4, len(raw)
assert all(raw[4 * i + 3] == 255 for i in range(R * R)), "normal PNG alpha must be opaque"
assert raw[(0) * 4:(0) * 4 + 4] == bytes([128, 128, 255, 255]), "far background should be neutral Non-Color normal"

def png_pixel(raw_bytes, x, y):
    # Baku reports pixel y bottom-up; ImageMagick raw rows are top-down.
    i = ((R - 1 - y) * R + x) * 4
    return list(raw_bytes[i:i + 4])

seen_center = 0
max_angle = 0.0
for y in range(R):
    for x in range(R):
        u = (x + 0.5) / R
        v = (y + 0.5) / R
        k = None
        for idx, (u0, v0, u1, v1) in island_rects.items():
            if u0 < u < u1 and v0 < v < v1:
                k = idx
                break
        if k is None:
            continue
        seen_center += 1
        byte = png_pixel(raw, x, y)
        assert byte[3] == 255, (x, y, byte)
        nt, enc = expected[k]
        exp_byte = [max(0, min(255, round(255 * c))) for c in enc]
        for c in range(3):
            assert abs(byte[c] - exp_byte[c]) <= 1, (k, x, y, byte, exp_byte)
        dec = [2.0 * byte[c] / 255.0 - 1.0 for c in range(3)]
        dl = math.sqrt(sum(v * v for v in dec))
        assert dl > 0.5, (x, y, byte)
        dec = [v / dl for v in dec]
        ang = math.degrees(math.acos(max(-1.0, min(1.0, dot(dec, nt)))))
        max_angle = max(max_angle, ang)
        assert ang < 2.0, (k, x, y, byte, exp_byte, ang)
assert seen_center == 8568, seen_center
assert max_angle < 1.0, max_angle

# Representative island centers: normal, rotated and mirrored produce distinct raw directions.
repr_pix = {0: (17, 64), 1: (60, 64), 2: (102, 64)}
repr_bytes = {k: png_pixel(raw, *p) for k, p in repr_pix.items()}
assert repr_bytes[0][0] < 128 and repr_bytes[0][1] == 128, repr_bytes
assert repr_bytes[1][0] < 128 and repr_bytes[1][1] < 128, repr_bytes
assert repr_bytes[2][0] > 128 and repr_bytes[2][1] > 128, repr_bytes
assert len({tuple(v[:3]) for v in repr_bytes.values()}) == 3
# Raw linear encoding is not sRGB-transformed: sweep 0.314 would encode to ~152 under sRGB, but byte is ~80.
assert repr_bytes[0][0] < 90, repr_bytes[0]
assert png_pixel(raw, 38, 64) == [128, 128, 255, 255], "gap background should remain neutral"

# Negative green convention flips only green, and still decodes to the same directions.
res_neg = json.load(open(os.path.join(w, "normal_neg_y.json.result")))
assert res_neg["ok"] is True and res_neg["report"]["checks"]["all_ok"] is True
assert res_neg["report"]["normal"]["green_channel"] == "neg_y"
assert "DirectX" in res_neg["report"]["normal"]["green_axis_convention"]
assert res_neg["report"]["normal"]["baku_flags"]["normal_g"] == "NEG_Y"
raw_neg = decode(moved_neg)
assert len(raw_neg) == R * R * 4
for y in range(R):
    for x in range(R):
        assert png_pixel(raw_neg, x, y)[3] == 255
        if any(u0 < (x + 0.5) / R < u1 and v0 < (y + 0.5) / R < v1 for u0, v0, u1, v1 in island_rects.values()):
            pos = png_pixel(raw, x, y)[:3]
            neg = png_pixel(raw_neg, x, y)[:3]
            assert abs(neg[0] - pos[0]) <= 1 and abs(neg[2] - pos[2]) <= 1, (x, y, pos, neg)
            assert abs(neg[1] - (255 - pos[1])) <= 1, (x, y, pos, neg)
print("ok: normal directions independently decoded from moved PNGs; mirror/rotated/slanted ridge and pos/neg Y green verified")
PY

# ---------------------------------------------------------------------------
# 2. Projection failure controls and independent neighbor-risk reporting
# ---------------------------------------------------------------------------
log "2. Projection failure controls and neighbor-risk reporting"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/miss-low\",\"source_part\":\"fixture/miss-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/miss.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":1.5}" "$WORK/miss.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/normal-low\",\"source_part\":\"fixture/normal-high\",\"target_uv\":\"BakeUV\",\"resolution\":64,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/range.png\",\"cage_extrusion\":1.2,\"max_ray_distance\":0.2}" "$WORK/range.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/back-low\",\"source_part\":\"fixture/back-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/back.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":1.5}" "$WORK/back.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/neigh-low\",\"source_part\":\"fixture/neigh-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out/neighbor_risk.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":1.5}" "$WORK/neigh.json"

# ---------------------------------------------------------------------------
# 3. Shared static/UV failure controls and option checks
# ---------------------------------------------------------------------------
log "3. Static shape-key/modifier and shared UV/option failure controls"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/shape-target-low\",\"source_part\":\"fixture/shape-target-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/shape_target.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":1.5}" "$WORK/shape_target.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/shape-source-low\",\"source_part\":\"fixture/shape-source-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/shape_source.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":1.5}" "$WORK/shape_source.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/shade-two-low\",\"source_part\":\"fixture/shade-two-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/shade_two.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":1.5}" "$WORK/shade_two.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/shade-six-low\",\"source_part\":\"fixture/shade-six-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/shade_six.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":1.5}" "$WORK/shade_six.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/shade-sharp-low\",\"source_part\":\"fixture/shade-sharp-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/shade_sharp.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":1.5}" "$WORK/shade_sharp.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/custom-target-low\",\"source_part\":\"fixture/custom-target-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/shade_custom_target.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":1.5}" "$WORK/shade_custom_target.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/custom-source-low\",\"source_part\":\"fixture/custom-source-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/shade_custom_source.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":1.5}" "$WORK/shade_custom_source.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/mod-low\",\"source_part\":\"fixture/mod-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/mod.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":1.5}" "$WORK/mod.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/overlap-low\",\"source_part\":\"fixture/overlap-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/overlap.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":1.5}" "$WORK/overlap.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/normal-low\",\"source_part\":\"fixture/normal-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/bad_cage.png\",\"cage_extrusion\":0,\"max_ray_distance\":1.2}" "$WORK/bad_cage.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/normal-low\",\"source_part\":\"fixture/normal-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/bad_engine.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":1.2,\"projection_engine\":\"octree\"}" "$WORK/bad_engine.json"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/normal-low\",\"source_part\":\"fixture/normal-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/bad_range.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":0}" "$WORK/bad_range.json"
printf 'SENTINEL-NORMAL-PNG' > "$DELIVERY/out_fail/sentinel.png"
run_normal "$S_MAIN" "{\"op\":\"normal\",\"part\":\"fixture/normal-low\",\"source_part\":\"fixture/normal-high\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/sentinel.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":1.2}" "$WORK/output_exists.json"

python3 - "$WORK" "$DELIVERY" <<'PY'
import json, os, sys
w, delivery = sys.argv[1:3]

def load(name):
    return json.load(open(os.path.join(w, name + ".json.result")))

def expect_error(name, code):
    r = load(name)
    assert r["ok"] is False and r["changed"] is False, (name, r)
    assert r["error"]["code"] == code, (name, r["error"])
    return r

miss = expect_error("miss", "PROJECTION_EMPTY_RAYS")
mp = miss["error"]["details"]["projection"]
c = mp["ray_prediction"]["counts"]
assert c["empty_rays"] > 0 and c["valid_source_hits"] > 0 and c["source_backface_hits"] == 0 and c["invalid_predictions"] == 0, c
ma = mp["actual_hit_transmission"]
assert ma["operator_error"] is None and ma["strict_interior_actual_hits"] == c["valid_source_hits"], ma
assert ma["strict_interior_actual_misses"] == c["empty_rays"] and ma["mismatch_count"] == 0, ma
assert ma["selected_set_matches_normal_bake"] is None, "failure occurs before normal selection snapshot; selected sets compared only on success"
ao = mp["alpha_occupancy"]
assert ao["all_expected_cells_have_alpha"] is True and ao["used_for_source_hits"] is False
assert ao["expected_pixels"] == ao["actual_hit_pixels"] == ao["raw_alpha_hit_pixels"] == 1024, ao
assert mp["alpha_evidence"]["used_for_source_hits"] is False
assert mp["ray_prediction"]["examples"]["empty_rays"]

ran = expect_error("range", "PROJECTION_EMPTY_RAYS")
rp = ran["error"]["details"]["projection"]
c = rp["ray_prediction"]["counts"]
assert c["empty_rays"] == c["total_rays"] and c["valid_source_hits"] == 0, c
ra = rp["actual_hit_transmission"]
assert ra["strict_interior_actual_hits"] == 0 and ra["strict_interior_actual_misses"] == c["total_rays"], ra
assert "wrote 0 texels" in (ra["operator_error"] or ""), ra
assert rp["alpha_occupancy"]["all_expected_cells_have_alpha"] is True
back = expect_error("back", "PROJECTION_BACKFACE_HITS")
bp = back["error"]["details"]["projection"]
c = bp["ray_prediction"]["counts"]
assert c["source_backface_hits"] == c["total_rays"] and c["empty_rays"] == 0 and c["valid_source_hits"] == 0, c
assert bp["alpha_occupancy"]["all_expected_cells_have_alpha"] is True
ex = bp["ray_prediction"]["examples"]["source_backface_hits"][0]
assert ex["category"] == "source_backface_hit" and ex["facing_dot"] >= 0, ex
ba = bp["actual_hit_transmission"]
assert ba["strict_interior_actual_hits"] == c["total_rays"] and ba["mismatch_count"] == c["total_rays"], ba
assert ba["examples"][0]["actual_rgb"] == [0.2, 0.4, 0.8] or all(abs(ba["examples"][0]["actual_rgb"][k] - [0.2,0.4,0.8][k]) < 1e-4 for k in range(3))

neigh = load("neigh")
assert neigh["ok"] is True and neigh["changed"] is False and neigh["report"]["checks"]["all_ok"] is True, neigh.get("error")
np = neigh["report"]["projection"]
assert np["ray_prediction"]["passed"] is True
nc = np["ray_prediction"]["counts"]
assert nc["total_rays"] == nc["valid_source_hits"] == 992 and nc["empty_rays"] == 0 and nc["source_backface_hits"] == 0, nc
nr = np["unselected_neighbor_risk"]
assert nr["risk_only"] is True and nr["neighbors_selected"] is False
assert nr["counts"] == {"total_rays": 992, "rays_with_risk": 992}, nr["counts"]
assert any(o["id"] == "fixture/neigh-block" for o in nr["neighbor_objects"])
assert nr["examples"][0]["neighbor_part"] == "fixture/neigh-block", nr["examples"][0]
na = np["actual_hit_transmission"]
assert na["passed"] is True and na["strict_interior_actual_hits"] == 992 and na["mismatch_count"] == 0, na
assert na["selected_set_matches_normal_bake"] is True
assert na["source_selected_set"] == ["BK_NormalSourceTemp", "BK_NormalTargetTemp"], na
assert np["alpha_occupancy"]["used_for_source_hits"] is False
assert neigh["report"]["normal"]["actual_normal_check"]["passed"] is True
assert neigh["report"]["normal"]["actual_normal_check"]["strict_interior_checked"] == 992

st = expect_error("shape_target", "UNSUPPORTED_SHAPE_KEYS")
assert st["error"]["details"]["role"] == "target" and st["error"]["details"]["count"] == 2, st["error"]["details"]
assert st["error"]["details"]["reason"] == "shape_keys_present"
ss = expect_error("shape_source", "UNSUPPORTED_SHAPE_KEYS")
assert ss["error"]["details"]["role"] == "source" and ss["error"]["details"]["count"] == 2, ss["error"]["details"]
assert ss["error"]["details"]["reason"] == "shape_keys_present"
two = expect_error("shade_two", "UNSUPPORTED_SHADING")
assert two["error"]["details"]["role"] == "target" and two["error"]["details"]["smooth_face_count"] == 2, two["error"]["details"]
assert "smooth_shading" in two["error"]["details"]["reasons"]
six = expect_error("shade_six", "UNSUPPORTED_SHADING")
assert six["error"]["details"]["role"] == "target" and six["error"]["details"]["smooth_face_count"] == 6, six["error"]["details"]
assert "smooth_shading" in six["error"]["details"]["reasons"]
sharp = expect_error("shade_sharp", "UNSUPPORTED_SHADING")
assert sharp["error"]["details"]["role"] == "source" and sharp["error"]["details"]["smooth_face_count"] == 2, sharp["error"]["details"]
assert sharp["error"]["details"]["sharp_edge_count"] > 0, sharp["error"]["details"]
assert "smooth_shading" in sharp["error"]["details"]["reasons"] and "sharp_edges" in sharp["error"]["details"]["reasons"]
cst = expect_error("shade_custom_target", "UNSUPPORTED_SHADING")
assert cst["error"]["details"]["role"] == "target" and cst["error"]["details"]["custom_normals"] is True, cst["error"]["details"]
assert "custom_normals" in cst["error"]["details"]["reasons"]
css = expect_error("shade_custom_source", "UNSUPPORTED_SHADING")
assert css["error"]["details"]["role"] == "source" and css["error"]["details"]["custom_normals"] is True, css["error"]["details"]
assert "custom_normals" in css["error"]["details"]["reasons"]
mod = expect_error("mod", "UNSUPPORTED_MODIFIER")
assert mod["error"]["details"]["role"] == "source" and mod["error"]["details"]["count"] == 1, mod["error"]["details"]
ov = expect_error("overlap", "UV_OVERLAP")
assert ov["error"]["details"]["uv"]["overlap"]["pair_count"] > 0, ov["error"]["details"]
expect_error("bad_cage", "INVALID_OPTION")
expect_error("bad_range", "INVALID_OPTION")
expect_error("bad_engine", "INVALID_OPTION")
oe = expect_error("output_exists", "OUTPUT_EXISTS")
assert oe["error"]["details"]["phase"] == "preflight"
assert open(os.path.join(delivery, "out_fail", "sentinel.png"), "rb").read() == b"SENTINEL-NORMAL-PNG"
for name in ["miss", "range", "back", "shape_target", "shape_source", "shade_two", "shade_six", "shade_sharp", "shade_custom_target", "shade_custom_source", "mod", "overlap", "bad_cage", "bad_range", "bad_engine"]:
    assert not os.path.exists(os.path.join(delivery, "out_fail", name + ".png")), name
print("ok: projection categories / neighbor risk / shading / static / UV failures isolated; alpha is never source-hit evidence")
PY

mv "$DELIVERY/out/neighbor_risk.png" "$MOVED/neighbor_risk.png"
run_script "$S_MAIN" "$WORK/probe.js" "{}" "$WORK/probe_after_failures.json"
close_session "$S_MAIN"

# ---------------------------------------------------------------------------
# 4. World-length cage/range, uniform world scales and short-range controls
# ---------------------------------------------------------------------------
log "4. World-length cage/range and 1x/object2x/parent2x scale matrix"
open_existing "$S_WORLD" "$DELIVERY/world_delivery.blend"
run_script "$S_WORLD" "$WORK/probe.js" "{}" "$WORK/probe_world_before.json"
for spec in "scale1:world/scale1:world/high-scale1:2.5" "object2:world/object2:world/high-object2:2.5" "parent2:world/parent2:world/high-parent2:2.5" "object2_range245:world/object2:world/high-object2:2.45" "object2_range150:world/object2:world/high-object2:1.5"; do
  IFS=: read -r label part src range <<< "$spec"
  run_normal "$S_WORLD" "{\"op\":\"normal\",\"part\":\"$part\",\"source_part\":\"$src\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":0,\"output\":\"$DELIVERY/out_world/$label.png\",\"cage_extrusion\":1.4,\"max_ray_distance\":$range}" "$WORK/world_$label.json"
done
for spec in "short_scale1:world/scale1:world/high-scale1" "short_object2:world/object2:world/high-object2" "short_parent2:world/parent2:world/high-parent2"; do
  IFS=: read -r label part src <<< "$spec"
  run_normal "$S_WORLD" "{\"op\":\"normal\",\"part\":\"$part\",\"source_part\":\"$src\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":0,\"output\":\"$DELIVERY/out_world_fail/$label.png\",\"cage_extrusion\":1.4,\"max_ray_distance\":1.1}" "$WORK/world_$label.json"
done
run_script "$S_WORLD" "$WORK/probe.js" "{}" "$WORK/probe_world_after.json"
close_session "$S_WORLD"

open_existing "$S_WORLD_CM" "$DELIVERY/world_cm_delivery.blend"
run_script "$S_WORLD_CM" "$WORK/probe.js" "{}" "$WORK/probe_world_cm_before.json"
for spec in "scale1:world/scale1:world/high-scale1" "object2:world/object2:world/high-object2" "parent2:world/parent2:world/high-parent2"; do
  IFS=: read -r label part src <<< "$spec"
  run_normal "$S_WORLD_CM" "{\"op\":\"normal\",\"part\":\"$part\",\"source_part\":\"$src\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":0,\"output\":\"$DELIVERY/out_world_cm/$label.png\",\"cage_extrusion\":0.014,\"max_ray_distance\":0.025}" "$WORK/world_cm_$label.json"
done
run_normal "$S_WORLD_CM" "{\"op\":\"normal\",\"part\":\"world/scale1\",\"source_part\":\"world/high-scale1\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":0,\"output\":\"$DELIVERY/out_world_cm_fail/cm_range13.png\",\"cage_extrusion\":1.4,\"max_ray_distance\":1.3}" "$WORK/world_cm_range13.json"
for spec in "short_scale1:world/scale1:world/high-scale1" "short_object2:world/object2:world/high-object2" "short_parent2:world/parent2:world/high-parent2"; do
  IFS=: read -r label part src <<< "$spec"
  run_normal "$S_WORLD_CM" "{\"op\":\"normal\",\"part\":\"$part\",\"source_part\":\"$src\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":0,\"output\":\"$DELIVERY/out_world_cm_fail/$label.png\",\"cage_extrusion\":0.014,\"max_ray_distance\":0.011}" "$WORK/world_cm_$label.json"
done
run_script "$S_WORLD_CM" "$WORK/probe.js" "{}" "$WORK/probe_world_cm_after.json"
close_session "$S_WORLD_CM"

python3 - "$WORK" "$DELIVERY" "$MOVED" "$CONVERT" <<'PY'
import collections, hashlib, json, math, os, subprocess, sys
w, delivery, moved, convert = sys.argv[1:5]
def load(name): return json.load(open(os.path.join(w, name + ".json.result")))
def decode(path): return subprocess.run([convert, path, "-depth", "8", "rgba:-"], check=True, capture_output=True).stdout
def norm(v):
    l = math.sqrt(sum(x * x for x in v)); return tuple(x / l for x in v)
def dot(a, b): return sum(x * y for x, y in zip(a, b))

R = 128
n_left = norm((-0.8, 0.0, 1.0))
n_right = norm((0.8, 0.0, 1.0))
exp_colors = {}
for n in (n_left, n_right):
    enc = (0.5 + 0.5 * n[0], 0.5, 0.5 + 0.5 * n[2])
    exp_colors[n] = tuple(max(0, min(255, round(255 * c))) for c in enc)
exp_left = exp_colors[n_left]; exp_right = exp_colors[n_right]; exp_flat = (128, 128, 255)
assert exp_left == (48, 128, 227) and exp_right == (207, 128, 227), (exp_left, exp_right)

for label, part, scale in [("scale1", "world/scale1", 1.0), ("object2", "world/object2", 2.0), ("parent2", "world/parent2", 2.0)]:
    r = load("world_" + label)
    assert r["ok"] is True and r["changed"] is False and r["report"]["checks"]["all_ok"] is True, (label, r.get("error"))
    bu = r["report"]["binding_units"]
    assert bu["scene_unit_system"] == "METRIC" and bu["scene_meters_per_bu"] == 1.0
    assert bu["cage_extrusion_m"] == 1.4 and bu["max_ray_distance_m"] == 2.5
    assert bu["cage_extrusion_world_bu"] == 1.4 and bu["max_ray_distance_world_bu"] == 2.5
    assert bu["target_effective_world_uniform_scale"] == scale
    assert abs(bu["operator_cage_extrusion"] - 1.4 / scale) < 1e-12
    assert bu["operator_max_ray_distance"] == 2.5
    pb = r["report"]["projection"]["binding"]
    assert pb["target_effective_world_uniform_scale"] == scale
    assert pb["cage_extrusion_m"] == 1.4 and pb["cage_extrusion_world_bu"] == 1.4
    assert pb["max_ray_distance_m"] == 2.5 and pb["max_ray_distance_world_bu"] == 2.5
    assert pb["operator_cage_extrusion"] == bu["operator_cage_extrusion"]
    assert pb["operator_max_ray_distance"] == 2.5
    assert "BU" in r["report"]["projection"]["ray_length_units"]
    rp = r["report"]["projection"]["ray_prediction"]
    assert rp["passed"] is True and rp["counts"] == {"total_rays": 7680, "valid_source_hits": 7680, "empty_rays": 0, "source_backface_hits": 0, "invalid_predictions": 0}, rp["counts"]
    nr = r["report"]["projection"]["unselected_neighbor_risk"]
    assert nr["counts"] == {"total_rays": 7680, "rays_with_risk": 0}, nr["counts"]
    act = r["report"]["projection"]["actual_hit_transmission"]
    assert act["passed"] is True and act["strict_interior_actual_hits"] == 7680 and act["strict_interior_actual_misses"] == 0 and act["mismatch_count"] == 0, act
    assert act["operator_cage_extrusion"] == bu["operator_cage_extrusion"] and act["operator_max_ray_distance"] == 2.5
    assert act["selected_set_matches_normal_bake"] is True
    assert act["source_selected_set"] == ["BK_NormalSourceTemp", "BK_NormalTargetTemp"], act
    nv = r["report"]["normal"]["actual_normal_check"]
    assert nv["passed"] is True and nv["strict_interior_checked"] == 7680 and nv["mismatch_count"] == 0, nv
    assert nv["max_abs_channel_error"] < 0.0001, nv

raws = {}
for label in ["scale1", "object2", "parent2"]:
    path = os.path.join(delivery, "out_world", label + ".png")
    raws[label] = decode(path)
    assert hashlib.sha256(raws[label]).hexdigest() == hashlib.sha256(raws["scale1"]).hexdigest(), label
assert raws["scale1"] == raws["object2"] == raws["parent2"]

def inspect_world(raw, label):
    assert len(raw) == R * R * 4
    counts = collections.Counter()
    max_angle = 0.0
    for y in range(R):
        v = (y + 0.5) / R
        rawrow = R - 1 - y
        for x in range(R):
            u = (x + 0.5) / R
            if not (0.125 < u < 0.875 and 0.125 < v < 0.75):
                continue
            o = (rawrow * R + x) * 4
            rgb = tuple(raw[o:o + 3])
            assert raw[o + 3] == 255
            rel = (u - 0.125) / 0.75 * 2.0 - 1.0
            if 0.0 < rel < 0.25:
                exp = exp_left; nt = norm((-0.8, 0.0, 1.0))
            elif 0.25 < rel < 0.5:
                exp = exp_right; nt = norm((0.8, 0.0, 1.0))
            else:
                exp = exp_flat; nt = (0.0, 0.0, 1.0)
            for c in range(3):
                assert abs(rgb[c] - exp[c]) <= 1, (label, x, y, rgb, exp, rel)
            dec = [2.0 * rgb[c] / 255.0 - 1.0 for c in range(3)]
            dl = math.sqrt(sum(q * q for q in dec))
            assert dl > 0.5
            dec = tuple(q / dl for q in dec)
            ang = math.degrees(math.acos(max(-1.0, min(1.0, dot(dec, nt)))))
            max_angle = max(max_angle, ang)
            counts[rgb] += 1
    assert counts[(48, 128, 227)] >= 900 and counts[(207, 128, 227)] >= 900, counts
    # Counts at ±1 byte may split a few pixels; verify total UV rect and exact dominant sets.
    assert sum(counts.values()) == 7680, counts
    assert counts[(48, 128, 227)] == 960 and counts[(207, 128, 227)] == 960 and counts[(128, 128, 255)] == 5760, counts
    assert max_angle < 1.0, (label, max_angle)
for label in ["scale1", "object2", "parent2"]:
    inspect_world(raws[label], label)

# 2.45 and 1.5 world ranges on the 2x object must hit all slopes/full ridge (old bug lost pixels or failed).
for label, rng in [("object2_range245", 2.45), ("object2_range150", 1.5)]:
    r = load("world_" + label)
    assert r["ok"] is True and r["report"]["checks"]["all_ok"] is True, (label, r.get("error"))
    assert r["report"]["binding_units"]["max_ray_distance_m"] == rng
    assert r["report"]["binding_units"]["max_ray_distance_world_bu"] == rng
    assert r["report"]["binding_units"]["operator_max_ray_distance"] == rng
    assert abs(r["report"]["binding_units"]["operator_cage_extrusion"] - 0.7) < 1e-12
    assert r["report"]["projection"]["actual_hit_transmission"]["strict_interior_actual_hits"] == 7680
    raw = decode(os.path.join(delivery, "out_world", label + ".png"))
    assert raw == raws["scale1"], label
    assert hashlib.sha256(raw).hexdigest() == hashlib.sha256(raws["scale1"]).hexdigest(), label

short_counts = []
for label, scale in [("short_scale1", 1.0), ("short_object2", 2.0), ("short_parent2", 2.0)]:
    r = load("world_" + label)
    assert r["ok"] is False and r["changed"] is False and r["error"]["code"] == "PROJECTION_EMPTY_RAYS", (label, r.get("error"))
    d = r["error"]["details"]
    assert abs(d["binding_units"]["operator_cage_extrusion"] - 1.4 / scale) < 1e-12
    assert d["binding_units"]["max_ray_distance_m"] == 1.1 and d["binding_units"]["max_ray_distance_world_bu"] == 1.1
    assert d["binding_units"]["operator_max_ray_distance"] == 1.1
    rp = d["projection"]["ray_prediction"]
    c = rp["counts"]
    assert c["empty_rays"] > 0 and c["valid_source_hits"] > 0 and c["source_backface_hits"] == 0 and c["invalid_predictions"] == 0, (label, c)
    act = d["projection"]["actual_hit_transmission"]
    assert act["strict_interior_actual_hits"] == c["valid_source_hits"], (label, act)
    assert act["strict_interior_actual_misses"] == c["empty_rays"] and act["mismatch_count"] == 0, (label, act)
    assert act["operator_error"] is None
    assert d["projection"]["alpha_occupancy"]["all_expected_cells_have_alpha"] is True
    short_counts.append((c["total_rays"], c["valid_source_hits"], c["empty_rays"], c["source_backface_hits"], c["invalid_predictions"], act["strict_interior_actual_hits"]))
    assert not os.path.exists(os.path.join(delivery, "out_world_fail", label + ".png"))
assert short_counts[0] == short_counts[1] == short_counts[2], short_counts

# METRIC scale_length=0.01 scene: metres are divided by 0.01 to world BU
# before ray prediction/operator range, and only operator cage is then divided
# by target effective world scale. Bidirectional controls:
# 1.4/1.3 m -> 140/130 BU cannot reach source, while 0.014/0.025 m -> 1.4/2.5 BU hits all.
cm_counts = None
for label, part, scale in [("scale1", "world/scale1", 1.0), ("object2", "world/object2", 2.0), ("parent2", "world/parent2", 2.0)]:
    r = load("world_cm_" + label)
    assert r["ok"] is True and r["changed"] is False and r["report"]["checks"]["all_ok"] is True, (label, r.get("error"))
    bu = r["report"]["binding_units"]
    assert bu["scene_unit_system"] == "METRIC" and abs(bu["scene_unit_scale_length"] - 0.01) < 1e-7
    mpb = bu["scene_meters_per_bu"]
    assert abs(mpb - 0.01) < 1e-7
    assert abs(bu["cage_extrusion_m"] - 0.014) < 1e-15 and abs(bu["max_ray_distance_m"] - 0.025) < 1e-15
    assert abs(bu["cage_extrusion_world_bu"] - 0.014 / mpb) < 1e-9 and abs(bu["max_ray_distance_world_bu"] - 0.025 / mpb) < 1e-9
    assert bu["target_effective_world_uniform_scale"] == scale
    assert abs(bu["operator_cage_extrusion"] - (0.014 / mpb) / scale) < 1e-9
    assert abs(bu["operator_max_ray_distance"] - 0.025 / mpb) < 1e-9
    pb = r["report"]["projection"]["binding"]
    assert pb["scene_meters_per_bu"] == bu["scene_meters_per_bu"]
    assert abs(pb["cage_extrusion_world_bu"] - 0.014 / mpb) < 1e-9 and abs(pb["max_ray_distance_world_bu"] - 0.025 / mpb) < 1e-9
    assert abs(pb["operator_cage_extrusion"] - (0.014 / mpb) / scale) < 1e-9 and abs(pb["operator_max_ray_distance"] - 0.025 / mpb) < 1e-9
    rp = r["report"]["projection"]["ray_prediction"]
    assert rp["passed"] is True and rp["counts"] == {"total_rays": 7680, "valid_source_hits": 7680, "empty_rays": 0, "source_backface_hits": 0, "invalid_predictions": 0}, (label, rp["counts"])
    act = r["report"]["projection"]["actual_hit_transmission"]
    assert act["passed"] is True and act["strict_interior_actual_hits"] == 7680 and act["mismatch_count"] == 0, (label, act)
    assert abs(act["operator_cage_extrusion"] - (0.014 / mpb) / scale) < 1e-9 and abs(act["operator_max_ray_distance"] - 0.025 / mpb) < 1e-9
    assert r["report"]["normal"]["actual_normal_check"]["strict_interior_checked"] == 7680
    raw = decode(os.path.join(delivery, "out_world_cm", label + ".png"))
    assert raw == raws["scale1"], (label, "centimetre scene should match the same physical unit-1 output")
    assert hashlib.sha256(raw).hexdigest() == hashlib.sha256(raws["scale1"]).hexdigest(), label

cm_range13 = load("world_cm_range13")
assert cm_range13["ok"] is False and cm_range13["changed"] is False
assert cm_range13["error"]["code"] == "PROJECTION_EMPTY_RAYS", cm_range13["error"]
d13 = cm_range13["error"]["details"]
bu13 = d13["binding_units"]
mpb13 = bu13["scene_meters_per_bu"]
assert abs(mpb13 - 0.01) < 1e-7
assert bu13["cage_extrusion_m"] == 1.4 and abs(bu13["cage_extrusion_world_bu"] - 1.4 / mpb13) < 1e-6
assert bu13["max_ray_distance_m"] == 1.3 and abs(bu13["max_ray_distance_world_bu"] - 1.3 / mpb13) < 1e-6
assert abs(bu13["operator_cage_extrusion"] - 1.4 / mpb13) < 1e-6 and abs(bu13["operator_max_ray_distance"] - 1.3 / mpb13) < 1e-6
c13 = d13["projection"]["ray_prediction"]["counts"]
assert c13["total_rays"] == 7680 and c13["source_backface_hits"] == 0 and c13["invalid_predictions"] == 0, c13
assert c13["empty_rays"] == 7680 and c13["valid_source_hits"] == 0, c13
assert d13["projection"]["actual_hit_transmission"]["strict_interior_actual_hits"] == 0, d13["projection"]["actual_hit_transmission"]
assert not os.path.exists(os.path.join(delivery, "out_world_cm_fail", "cm_range13.png"))

for label, scale in [("short_scale1", 1.0), ("short_object2", 2.0), ("short_parent2", 2.0)]:
    r = load("world_cm_" + label)
    assert r["ok"] is False and r["changed"] is False and r["error"]["code"] == "PROJECTION_EMPTY_RAYS", (label, r.get("error"))
    d = r["error"]["details"]
    bu = d["binding_units"]
    mpb = bu["scene_meters_per_bu"]
    assert abs(mpb - 0.01) < 1e-7
    assert abs(bu["cage_extrusion_world_bu"] - 0.014 / mpb) < 1e-9 and abs(bu["max_ray_distance_world_bu"] - 0.011 / mpb) < 1e-9
    assert abs(bu["operator_cage_extrusion"] - (0.014 / mpb) / scale) < 1e-9 and abs(bu["operator_max_ray_distance"] - 0.011 / mpb) < 1e-9
    rp = d["projection"]["ray_prediction"]
    c = rp["counts"]
    act = d["projection"]["actual_hit_transmission"]
    cm_counts = (c["total_rays"], c["valid_source_hits"], c["empty_rays"], c["source_backface_hits"], c["invalid_predictions"], act["strict_interior_actual_hits"]) if cm_counts is None else cm_counts
    short_row = (c["total_rays"], c["valid_source_hits"], c["empty_rays"], c["source_backface_hits"], c["invalid_predictions"], act["strict_interior_actual_hits"])
    assert cm_counts == short_row, (label, cm_counts, short_row)
    assert not os.path.exists(os.path.join(delivery, "out_world_cm_fail", label + ".png"))
assert cm_counts == short_counts[0], (cm_counts, short_counts)

before_cm = json.load(open(os.path.join(w, "probe_world_cm_before.json.result")))
after_cm = json.load(open(os.path.join(w, "probe_world_cm_after.json.result")))
assert before_cm == after_cm, "centimetre-scale normal script changed or left residue"
assert before_cm["unit_settings"]["system"] == "METRIC"
assert abs(before_cm["unit_settings"]["scale_length"] - 0.01) < 1e-7
for fn in ["scale1.png", "object2.png", "parent2.png"]:
    os.replace(os.path.join(delivery, "out_world_cm", fn), os.path.join(moved, "world_cm_" + fn))
assert os.listdir(os.path.join(delivery, "out_world_cm")) == []
assert os.listdir(os.path.join(delivery, "out_world_cm_fail")) == []

before = json.load(open(os.path.join(w, "probe_world_before.json.result")))
after = json.load(open(os.path.join(w, "probe_world_after.json.result")))
assert before == after, "world-scale scripts changed or left residue in the live scene"
for fn in ["scale1.png", "object2.png", "parent2.png", "object2_range245.png", "object2_range150.png"]:
    os.replace(os.path.join(delivery, "out_world", fn), os.path.join(moved, "world_" + fn))
assert os.listdir(os.path.join(delivery, "out_world")) == []
assert os.listdir(os.path.join(delivery, "out_world_fail")) == []
print("ok: world cage/range scale matrix (1x/object2x/parent2x) identical 960/960/5760 slopes; short-range controls match")
PY

# ---------------------------------------------------------------------------
# 5. BVH and naive traversal agreement on the same parallel ray set
# ---------------------------------------------------------------------------
log "5. BVH vs naive traversal: parallel rays, near ties, far neighbor"
open_existing "$S_BVH" "$DELIVERY/bvh_delivery.blend"
run_normal "$S_BVH" "{\"op\":\"normal\",\"part\":\"bvh/low\",\"source_part\":\"bvh/high\",\"target_uv\":\"BakeUV\",\"resolution\":65,\"margin_px\":0,\"output\":\"$DELIVERY/out_bvh/naive.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":2.5,\"projection_engine\":\"naive\"}" "$WORK/bvh_naive.json"
run_normal "$S_BVH" "{\"op\":\"normal\",\"part\":\"bvh/low\",\"source_part\":\"bvh/high\",\"target_uv\":\"BakeUV\",\"resolution\":65,\"margin_px\":0,\"output\":\"$DELIVERY/out_bvh/bvh.png\",\"cage_extrusion\":1.0,\"max_ray_distance\":2.5,\"projection_engine\":\"bvh\"}" "$WORK/bvh_bvh.json"
run_script "$S_BVH" "$WORK/probe.js" "{}" "$WORK/probe_bvh_after.json"
close_session "$S_BVH"

python3 - "$WORK" "$DELIVERY" "$MOVED" "$CONVERT" <<'PY'
import collections, json, math, os, subprocess, sys
w, delivery, moved, convert = sys.argv[1:5]
def load(name): return json.load(open(os.path.join(w, name + ".json.result")))
def decode(path): return subprocess.run([convert, path, "-depth", "8", "rgba:-"], check=True, capture_output=True).stdout

naive = load("bvh_naive")
bvh = load("bvh_bvh")
for label, r, engine in [("naive", naive, "naive"), ("bvh", bvh, "bvh")]:
    assert r["ok"] is True and r["changed"] is False and r["report"]["checks"]["all_ok"] is True, (label, r.get("error"))
    assert r["params"]["projection_engine"] == engine, label
    p = r["report"]["projection"]
    assert p["engine"] == engine and p["bvh"]["source_triangles"] == 34, (label, p["bvh"])
    assert p["bvh"]["neighbor_triangles"] == 64 and p["bvh"]["leaf_size"] == 8, p["bvh"]
    assert "nearest any-hit" in p["bvh"]["orientation_rule"] and p["bvh"]["world_distance_preserved"] is True
    rp = p["ray_prediction"]
    assert rp["passed"] is True and rp["counts"]["total_rays"] > 2000, rp["counts"]
    assert rp["counts"]["total_rays"] == rp["counts"]["valid_source_hits"], rp["counts"]
    assert rp["counts"]["empty_rays"] == 0 and rp["counts"]["source_backface_hits"] == 0 and rp["counts"]["invalid_predictions"] == 0
    nr = p["unselected_neighbor_risk"]
    assert nr["risk_only"] is True and nr["neighbors_selected"] is False
    assert nr["counts"]["total_rays"] == rp["counts"]["total_rays"] and nr["counts"]["rays_with_risk"] == 0, nr["counts"]
    nids = sorted(o["id"] for o in nr["neighbor_objects"])
    assert nids == ["bvh/neighbor-behind", "bvh/neighbor-far"], nids
    assert p["actual_hit_transmission"]["strict_interior_actual_hits"] == rp["counts"]["total_rays"]
    assert p["actual_hit_transmission"]["mismatch_count"] == 0
    nv = r["report"]["normal"]["actual_normal_check"]
    assert nv["passed"] is True and nv["mismatch_count"] == 0 and nv["strict_interior_checked"] == rp["counts"]["total_rays"], nv
    dg = rp["prediction_digest"]
    assert dg["engine"] == engine and dg["rays"] == rp["counts"]["total_rays"], dg

pnaive = naive["report"]["projection"]["ray_prediction"]
pbvh = bvh["report"]["projection"]["ray_prediction"]
assert pnaive["counts"] == pbvh["counts"] and pnaive["groups"] == pbvh["groups"]
assert pnaive["prediction_digest"]["hash_a"] == pbvh["prediction_digest"]["hash_a"], (pnaive["prediction_digest"], pbvh["prediction_digest"])
assert pnaive["prediction_digest"]["hash_b"] == pbvh["prediction_digest"]["hash_b"], (pnaive["prediction_digest"], pbvh["prediction_digest"])
assert naive["report"]["projection"]["actual_hit_transmission"] == bvh["report"]["projection"]["actual_hit_transmission"]
assert naive["report"]["normal"]["actual_normal_check"] == bvh["report"]["normal"]["actual_normal_check"]
assert load("bvh_naive")["report"]["projection"]["ray_prediction"]["source_triangles"] == 34

for fn in ["naive.png", "bvh.png"]:
    assert os.path.exists(os.path.join(delivery, "out_bvh", fn)), fn
raw_naive = decode(os.path.join(delivery, "out_bvh", "naive.png"))
raw_bvh = decode(os.path.join(delivery, "out_bvh", "bvh.png"))
assert raw_naive == raw_bvh, "BVH and naive produced different PNG bytes"
R = 65
def pixel(raw, x, y):
    o = ((R - 1 - y) * R + x) * 4
    return tuple(raw[o:o + 4])
# Center pixel (u=v=0.5) is where both source planes differ by 5e-4:
# A (normal x=-0.1) is nearer and must be selected. The next column right
# must stay A, the next column left must switch to B (normal x=+0.1).
xc, yc = 32, 32
assert abs((pixel(raw_bvh, xc, yc)[0]) - 115) <= 1 and pixel(raw_bvh, xc, yc)[3] == 255, pixel(raw_bvh, xc, yc)
assert abs(pixel(raw_bvh, xc + 1, yc)[0] - 115) <= 1, pixel(raw_bvh, xc + 1, yc)
assert abs(pixel(raw_bvh, xc - 1, yc)[0] - 140) <= 1, pixel(raw_bvh, xc - 1, yc)
assert pixel(raw_bvh, xc, yc)[1] == 128 and pixel(raw_bvh, xc, yc)[2] >= 253, pixel(raw_bvh, xc, yc)
assert pixel(raw_naive, xc, yc) == pixel(raw_bvh, xc, yc)
for fn in ["naive.png", "bvh.png"]:
    os.replace(os.path.join(delivery, "out_bvh", fn), os.path.join(moved, "bvh_" + fn))
print("ok: BVH and naive traverse the same parallel-ray near-tie/far-neighbor set identically")
PY

# ---------------------------------------------------------------------------
# 6. Reopen delivery copy, residue and source/delivery hash checks
# ---------------------------------------------------------------------------
log "6. Reopen delivery copy, restore check and source/delivery hashes"
open_existing "$S_REOPEN" "$DELIVERY/normal_delivery.blend"
run_script "$S_REOPEN" "$WORK/probe.js" "{}" "$WORK/probe_reopen.json"
close_session "$S_REOPEN"

python3 - "$WORK" <<'PY'
import json, os, sys
w = sys.argv[1]
before = json.load(open(os.path.join(w, "probe_before.json.result")))
after = json.load(open(os.path.join(w, "probe_after_failures.json.result")))
assert before == after, "normal scripts changed live scene state after failures"
reopen = json.load(open(os.path.join(w, "probe_reopen.json.result")))
assert before["objects"] == reopen["objects"], "reopened objects differ"
assert before["meshes"] == reopen["meshes"], "reopened meshes differ"
assert before["materials"] == reopen["materials"], "reopened materials differ"
assert before["images"] == reopen["images"], "reopened images differ"
assert not any(n.startswith("BK_") for n in [x["name"] for x in reopen["objects"]])
assert not any(i["packed"] for i in reopen["images"])
print("ok: delivery copy reopens unchanged with no temporary or packed residue")
PY

rm -f "$DELIVERY/out_fail/sentinel.png"
sha256sum -c "$WORK/source.sha256" >/dev/null
sha256sum -c "$WORK/delivery.sha256" >/dev/null
[[ -z "$(ls -A "$DELIVERY/out")" ]] || fail "delivery out directory not empty after moving PNGs"
[[ -z "$(ls -A "$DELIVERY/out_bvh")" ]] || fail "delivery out_bvh directory not empty after moving PNGs"
[[ -z "$(ls -A "$DELIVERY/out_world_cm")" ]] || fail "delivery out_world_cm directory not empty after moving PNGs"
[[ -z "$(find "$DELIVERY/out_fail" -type f)" ]] || fail "failure outputs wrote files"
[[ -z "$(find "$DELIVERY/out_world_cm_fail" -type f)" ]] || fail "centimetre failure outputs wrote files"
if [[ -n ${BK:-} ]]; then
  python3 "$ROOT/tests/bake.py" "$DELIVERY/normal_delivery.blend" "$WORK/normal.json.result" "$MOVED/normal.png"
fi
log "PASS: all normal/projection checks passed"
